//! Playlists (port of `src/main/library/playlists.ts`). Regular playlists live canonically as
//! `~/Music/Playlists/<Name>.m3u8` (relative paths, readable on the phone). Smart playlists and
//! source-playlist mirrors are JSON documents in `~/Music/.valence/playlists/`. The DB only
//! indexes them.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use serde_json::{Map, Value};
use sha1::{Digest, Sha1};

use super::lookup::{BadgeQueryTrack, LibraryLookup};
use super::organizer::{to_abs, trash};
use crate::db::{Db, in_tx};
use crate::error::{Error, IoContext, Result};
use crate::model::{PlaylistInfo, PlaylistKind, SmartField, SmartMatch, SmartOp, SmartRule, SmartRules, SmartSort};
use crate::shared::sanitize::{fold_key, sanitize_component};
use crate::sync::device_log::valence_dir;
use crate::sync::hlc::system_now;
use crate::sync::m3u::{M3uEntry, parse_m3u, union_merge, write_m3u};
use crate::sync::{json_pretty1, write_atomic};

pub const PLAYLISTS_DIR: &str = "Playlists";

fn field_sql(f: SmartField) -> &'static str {
    match f {
        SmartField::Title => "t.title",
        SmartField::Artist => "t.artist",
        SmartField::Album => "t.album",
        SmartField::AlbumArtist => "t.album_artist",
        SmartField::Genre => "t.genre",
        SmartField::Year => "t.year",
        SmartField::Rating => "t.rating",
        SmartField::PlayCount => "coalesce(ps.play_count, 0)",
        SmartField::SkipCount => "coalesce(ps.skip_count, 0)",
        SmartField::AddedAt => "t.added_at",
        SmartField::LastPlayed => "ps.last_played",
        SmartField::DurationMs => "t.duration_ms",
        SmartField::Codec => "t.codec",
        SmartField::Lossless => "t.lossless",
        SmartField::Source => "t.source",
        SmartField::Compilation => "t.compilation",
        SmartField::HqRip => "t.hq_rip",
        SmartField::Liked => {
            "(SELECT count(*) FROM favorites f WHERE f.kind = 't' AND f.item_key = coalesce(t.valence_id, 'path:' || t.rel_path) AND f.liked = 1)"
        }
    }
}

/// A rule value as bound to SQL: booleans become 1/0, strings stay text.
fn rule_value(v: &Value) -> SqlValue {
    match v {
        Value::Bool(b) => SqlValue::Integer(i64::from(*b)),
        Value::Number(n) => n.as_i64().map(SqlValue::Integer).unwrap_or_else(|| SqlValue::Real(n.as_f64().unwrap_or(0.0))),
        Value::String(s) => SqlValue::Text(s.clone()),
        Value::Null => SqlValue::Null,
        other => SqlValue::Text(other.to_string()),
    }
}

/// `String(v)` for a rule value inside a LIKE pattern.
fn rule_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Bool(b) => {
            if *b {
                "1".into()
            } else {
                "0".into()
            }
        }
        Value::Number(n) => n.as_f64().map(crate::js::number_to_string).unwrap_or_default(),
        Value::Null => "null".into(),
        other => other.to_string(),
    }
}

fn rule_number(v: &Value) -> f64 {
    crate::sync::plays::js_number(Some(v))
}

/// The SQL (selecting `t.rel_path`) and parameters for a smart playlist.
pub fn smart_sql(rules: &SmartRules, now: i64) -> (String, Vec<SqlValue>) {
    let mut parts: Vec<String> = Vec::new();
    let mut params: Vec<SqlValue> = Vec::new();
    for r in &rules.rules {
        let col = field_sql(r.field);
        let v = rule_value(&r.value);
        let is_text = matches!(v, SqlValue::Text(_));
        match r.op {
            SmartOp::Is => {
                parts.push(if is_text { format!("{col} = ? COLLATE NOCASE") } else { format!("{col} = ?") });
                params.push(v);
            }
            SmartOp::IsNot => {
                parts.push(if is_text { format!("coalesce({col}, '') <> ? COLLATE NOCASE") } else { format!("coalesce({col}, -1) <> ?") });
                params.push(v);
            }
            SmartOp::Contains => {
                parts.push(format!("{col} LIKE ?"));
                params.push(SqlValue::Text(format!("%{}%", rule_text(&r.value))));
            }
            SmartOp::NotContains => {
                parts.push(format!("coalesce({col}, '') NOT LIKE ?"));
                params.push(SqlValue::Text(format!("%{}%", rule_text(&r.value))));
            }
            SmartOp::StartsWith => {
                parts.push(format!("{col} LIKE ?"));
                params.push(SqlValue::Text(format!("{}%", rule_text(&r.value))));
            }
            SmartOp::Gt => {
                parts.push(format!("{col} > ?"));
                params.push(v);
            }
            SmartOp::Lt => {
                parts.push(format!("{col} < ?"));
                params.push(v);
            }
            SmartOp::Between => {
                parts.push(format!("{col} BETWEEN ? AND ?"));
                let hi = r.value2.map(|x| rule_value(&Value::from(x))).unwrap_or_else(|| v.clone());
                params.push(v);
                params.push(hi);
            }
            SmartOp::InLast => {
                parts.push(format!("{col} > ?"));
                params.push(SqlValue::Real(now as f64 - rule_number(&r.value) * 86_400_000.0));
            }
            SmartOp::NotInLast => {
                parts.push(format!("({col} IS NULL OR {col} <= ?)"));
                params.push(SqlValue::Real(now as f64 - rule_number(&r.value) * 86_400_000.0));
            }
        }
    }
    let where_ =
        if parts.is_empty() { "1".to_string() } else { parts.join(if rules.match_ == SmartMatch::Any { " OR " } else { " AND " }) };
    let order = match rules.sort {
        Some(SmartSort::Random) => "random()",
        Some(SmartSort::AddedAt) => "t.added_at DESC",
        Some(SmartSort::LastPlayed) => "ps.last_played DESC",
        Some(SmartSort::PlayCount) => "coalesce(ps.play_count, 0) DESC",
        Some(SmartSort::Rating) => "t.rating DESC",
        Some(SmartSort::LikedAt) => {
            "(SELECT f.at FROM favorites f WHERE f.kind = 't' AND f.item_key = coalesce(t.valence_id, 'path:' || t.rel_path) AND f.liked = 1) DESC"
        }
        Some(SmartSort::Title) => "t.title COLLATE NOCASE",
        Some(SmartSort::Artist) | None => {
            "t.album_artist COLLATE NOCASE, t.year, t.album COLLATE NOCASE, coalesce(t.disc_no, 1), t.track_no"
        }
    };
    // Rips stay out of smart playlists unless a rule asks about them.
    let rips = if rules.rules.iter().any(|r| r.field == SmartField::HqRip) { "" } else { " AND t.hq_rip = ''" };
    let limit = match rules.limit {
        Some(l) if l != 0.0 && l.is_finite() => format!(" LIMIT {}", l.floor() as i64),
        _ => String::new(),
    };
    let sql = format!(
        "SELECT t.rel_path FROM tracks t LEFT JOIN play_stats ps ON ps.track_key = coalesce(t.valence_id, 'path:' || t.rel_path)
    WHERE ({where_}){rips} ORDER BY {order}{limit}"
    );
    (sql, params)
}

/// Parses rules leniently: a rule this build doesn't understand is skipped, not the whole list.
pub fn parse_rules(v: &Value) -> SmartRules {
    let Value::Object(o) = v else { return SmartRules::default() };
    let rules = match o.get("rules") {
        Some(Value::Array(a)) => a.iter().filter_map(|r| serde_json::from_value::<SmartRule>(r.clone()).ok()).collect(),
        _ => Vec::new(),
    };
    SmartRules {
        match_: o.get("match").and_then(|m| serde_json::from_value(m.clone()).ok()).unwrap_or_default(),
        rules,
        limit: o.get("limit").and_then(Value::as_f64),
        sort: o.get("sort").and_then(|s| serde_json::from_value(s.clone()).ok()),
    }
}

/// A regular playlist's id: `m3u-` + the first 16 hex chars of sha1(fold_key(relPath)), the
/// same on every device and on the phone.
pub fn static_id(rel_path: &str) -> String {
    format!("m3u-{}", &hex::encode(Sha1::digest(fold_key(rel_path).as_bytes()))[..16])
}

fn mirror_id(source_key: &str) -> String {
    format!("mirror-{}", &hex::encode(Sha1::digest(source_key.as_bytes()))[..16])
}

/// A regular playlist's name: its file name.
fn name_of(rel_path: &str) -> String {
    let name = rel_path.rsplit('/').next().unwrap_or(rel_path);
    strip_m3u_ext(name)
}

fn strip_m3u_ext(name: &str) -> String {
    let lower = name.to_lowercase();
    if lower.ends_with(".m3u8") {
        name[..name.len() - 5].to_string()
    } else if lower.ends_with(".m3u") {
        name[..name.len() - 4].to_string()
    } else {
        name.to_string()
    }
}

fn is_m3u(name: &str) -> bool {
    let l = name.to_lowercase();
    l.ends_with(".m3u8") || l.ends_with(".m3u")
}

/// `name.replace(/\.sync-conflict-[^.]*/, '')`.
fn conflict_base(name: &str) -> String {
    match name.find(".sync-conflict-") {
        Some(i) => {
            let rest = &name[i + 1..];
            let end = rest.find('.').map(|j| i + 1 + j).unwrap_or(name.len());
            format!("{}{}", &name[..i], &name[end..])
        }
        None => name.to_string(),
    }
}

#[derive(Debug, Clone)]
struct MirrorDoc {
    id: String,
    name: String,
    source_key: String,
    tracks: Vec<BadgeQueryTrack>,
    rel_path: String,
    /// The whole document, so fields this build doesn't know survive rewrites.
    raw: Map<String, Value>,
}

impl MirrorDoc {
    fn from_value(v: Value) -> Option<Self> {
        let Value::Object(raw) = v else { return None };
        let s = |k: &str| raw.get(k).and_then(Value::as_str).map(str::to_string);
        Some(MirrorDoc {
            id: s("id")?,
            name: s("name").unwrap_or_default(),
            source_key: s("sourceKey").unwrap_or_default(),
            tracks: raw.get("tracks").and_then(|t| serde_json::from_value(t.clone()).ok()).unwrap_or_default(),
            rel_path: s("relPath")?,
            raw,
        })
    }
}

/// Playlist operations on one library (cheap to create per call).
pub struct PlaylistStore<'a> {
    db: &'a Db,
    root: &'a Path,
}

struct Row {
    name: String,
    kind: String,
    m3u_rel_path: Option<String>,
    source_key: Option<String>,
    rules_json: Option<String>,
}

impl<'a> PlaylistStore<'a> {
    pub fn new(db: &'a Db, root: &'a Path) -> Self {
        Self { db, root }
    }

    fn docs_dir(&self) -> PathBuf {
        valence_dir(self.root).join("playlists")
    }

    fn read_docs(&self, prefix: &str) -> Vec<(String, Value)> {
        let Ok(rd) = std::fs::read_dir(self.docs_dir()) else { return Vec::new() };
        let mut names: Vec<String> = rd
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|f| f.starts_with(prefix) && f.ends_with(".json") && !f.contains(".sync-conflict-"))
            .collect();
        names.sort();
        names
            .into_iter()
            .filter_map(|f| {
                let bytes = std::fs::read(self.docs_dir().join(&f)).ok()?;
                let v: Value = serde_json::from_slice(&bytes).ok()?;
                Some((f, v))
            })
            .collect()
    }

    fn write_doc(&self, name: &str, doc: &Value) -> Result<()> {
        let dir = self.docs_dir();
        std::fs::create_dir_all(&dir).at(&dir)?;
        write_atomic(&dir.join(name), json_pretty1(doc).as_bytes(), ".valence-tmp")
    }

    fn write_playlist_file(&self, conn: &Connection, rel_path: &str, items: &[String]) -> Result<()> {
        let mut stmt = conn.prepare_cached("SELECT title, artist, duration_ms FROM tracks WHERE rel_path = ?")?;
        let mut entries = Vec::with_capacity(items.len());
        for rel in items {
            let row: Option<(String, String, f64)> = stmt
                .query_row([rel], |r| Ok((r.get(0)?, r.get(1)?, super::queries::col_f64(r, "duration_ms")?.unwrap_or(0.0))))
                .optional()?;
            entries.push(match row {
                Some((title, artist, ms)) => {
                    M3uEntry { rel_path: rel.clone(), title: Some(format!("{artist} - {title}")), duration_sec: Some(ms / 1000.0) }
                }
                None => M3uEntry { rel_path: rel.clone(), title: None, duration_sec: None },
            });
        }
        let dir = self.root.join(PLAYLISTS_DIR);
        std::fs::create_dir_all(&dir).at(&dir)?;
        write_atomic(&to_abs(self.root, rel_path), write_m3u(rel_path, &entries).as_bytes(), ".valence-tmp")
    }

    #[allow(clippy::too_many_arguments)]
    fn upsert_row(
        &self,
        conn: &Connection,
        id: &str,
        name: &str,
        kind: &str,
        rel_path: Option<&str>,
        rules: Option<&SmartRules>,
        source_key: Option<&str>,
        items: &[String],
    ) -> Result<()> {
        let rules_json = rules.map(crate::js::json_stringify);
        in_tx(conn, || {
            conn.prepare_cached(
                "INSERT INTO playlists(id, name, kind, m3u_rel_path, rules_json, source_key, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT(id) DO UPDATE SET name = excluded.name, kind = excluded.kind, m3u_rel_path = excluded.m3u_rel_path,
                   rules_json = excluded.rules_json, source_key = excluded.source_key, updated_at = excluded.updated_at",
            )?
            .execute(params![id, name, kind, rel_path, rules_json, source_key, system_now() as i64])?;
            conn.prepare_cached("DELETE FROM playlist_items WHERE playlist_id = ?")?.execute([id])?;
            let mut ins = conn.prepare_cached("INSERT INTO playlist_items(playlist_id, pos, rel_path) VALUES (?, ?, ?)")?;
            for (i, rel) in items.iter().enumerate() {
                ins.execute(params![id, i as i64, rel])?;
            }
            Ok(())
        })
    }

    fn read_m3u(&self, rel: &str) -> Vec<M3uEntry> {
        let text = std::fs::read(to_abs(self.root, rel)).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        parse_m3u(&text, rel, Some(&self.root.to_string_lossy()))
    }

    /// Re-indexes every playlist from disk (m3u files + smart/mirror docs).
    pub fn index_all(&self) -> Result<()> {
        let conn = self.db.write();
        let mut seen: HashSet<String> = HashSet::new();
        let mirrors: Vec<MirrorDoc> = self.read_docs("mirror-").into_iter().filter_map(|(_, v)| MirrorDoc::from_value(v)).collect();
        let dir = self.root.join(PLAYLISTS_DIR);
        if let Ok(rd) = std::fs::read_dir(&dir) {
            let mut files: Vec<String> = rd
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|f| is_m3u(f) && !f.contains(".valence-tmp"))
                .collect();
            files.sort();
            // Union-merge Syncthing conflict copies into their playlist.
            for f in files.iter().filter(|f| f.contains(".sync-conflict-")) {
                let base_rel = format!("{PLAYLISTS_DIR}/{}", conflict_base(f));
                let conf_rel = format!("{PLAYLISTS_DIR}/{f}");
                if !to_abs(self.root, &base_rel).exists() {
                    continue;
                }
                let merged: Vec<String> =
                    union_merge(&self.read_m3u(&base_rel), &self.read_m3u(&conf_rel)).into_iter().map(|e| e.rel_path).collect();
                self.write_playlist_file(&conn, &base_rel, &merged)?;
                if let Err(e) = trash(&to_abs(self.root, &conf_rel)) {
                    tracing::warn!("playlists: could not trash {conf_rel}: {e}");
                }
            }
            for f in files.iter().filter(|f| !f.contains(".sync-conflict-")) {
                let rel = format!("{PLAYLISTS_DIR}/{f}");
                let mirror = mirrors.iter().find(|m| fold_key(&m.rel_path) == fold_key(&rel));
                let id = mirror.map(|m| m.id.clone()).unwrap_or_else(|| static_id(&rel));
                let items: Vec<String> = self.read_m3u(&rel).into_iter().map(|e| e.rel_path).collect();
                let name = mirror.map(|m| m.name.clone()).unwrap_or_else(|| strip_m3u_ext(f));
                let kind = if mirror.is_some() { "mirror" } else { "static" };
                self.upsert_row(&conn, &id, &name, kind, Some(&rel), None, mirror.map(|m| m.source_key.as_str()), &items)?;
                seen.insert(id);
            }
        }
        for (_, v) in self.read_docs("smart-") {
            let Some(id) = v.get("id").and_then(Value::as_str).map(str::to_string) else { continue };
            let name = v.get("name").and_then(Value::as_str).unwrap_or_default().to_string();
            let rules = v.get("rules").map(parse_rules).unwrap_or_default();
            self.upsert_row(&conn, &id, &name, "smart", None, Some(&rules), None, &[])?;
            seen.insert(id);
        }
        let all: Vec<String> = conn.prepare("SELECT id FROM playlists")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        for id in all {
            if !seen.contains(&id) {
                conn.execute("DELETE FROM playlists WHERE id = ?", [&id])?;
            }
        }
        Ok(())
    }

    pub fn list(&self) -> Result<Vec<PlaylistInfo>> {
        let conn = self.db.read();
        let mut stmt = conn.prepare("SELECT p.*, (SELECT count(*) FROM playlist_items i WHERE i.playlist_id = p.id) AS n FROM playlists p ORDER BY p.name COLLATE NOCASE")?;
        type ListRow = (String, String, String, Option<String>, Option<String>, Option<String>, i64, i64);
        let rows: Vec<ListRow> = stmt
            .query_map([], |r| {
                Ok((
                    r.get("id")?,
                    r.get("name")?,
                    r.get("kind")?,
                    r.get("m3u_rel_path")?,
                    r.get("source_key")?,
                    r.get("rules_json")?,
                    super::queries::col_i64(r, "updated_at")?.unwrap_or(0),
                    r.get("n")?,
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut out = Vec::with_capacity(rows.len());
        for (id, name, kind, rel, source, rules_json, updated_at, n) in rows {
            let rules = rules_json.as_deref().and_then(|j| serde_json::from_str::<Value>(j).ok()).map(|v| parse_rules(&v));
            let mut count = n;
            if let Some(r) = &rules {
                let (sql, params) = smart_sql(r, system_now() as i64);
                count = conn.query_row(&format!("SELECT count(*) n FROM ({sql})"), params_from_iter(params.iter()), |x| x.get(0))?;
            }
            out.push(PlaylistInfo {
                id,
                name,
                kind: PlaylistKind::parse(&kind).unwrap_or(PlaylistKind::Static),
                rel_path: rel,
                source_key: source,
                rules,
                count: count.max(0) as u32,
                updated_at,
            });
        }
        Ok(out)
    }

    fn row(conn: &Connection, id: &str) -> Result<Option<Row>> {
        Ok(conn
            .prepare_cached("SELECT name, kind, m3u_rel_path, source_key, rules_json FROM playlists WHERE id = ?")?
            .query_row([id], |r| {
                Ok(Row { name: r.get(0)?, kind: r.get(1)?, m3u_rel_path: r.get(2)?, source_key: r.get(3)?, rules_json: r.get(4)? })
            })
            .optional()?)
    }

    fn items_with(conn: &Connection, id: &str) -> Result<Vec<String>> {
        let Some(p) = Self::row(conn, id)? else { return Ok(Vec::new()) };
        if p.kind == "smart"
            && let Some(j) = p.rules_json.as_deref()
        {
            let rules = serde_json::from_str::<Value>(j).map(|v| parse_rules(&v)).unwrap_or_default();
            let (sql, params) = smart_sql(&rules, system_now() as i64);
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params_from_iter(params.iter()), |r| r.get::<_, String>(0))?;
            return Ok(rows.collect::<rusqlite::Result<_>>()?);
        }
        let mut stmt = conn.prepare_cached("SELECT rel_path FROM playlist_items WHERE playlist_id = ? ORDER BY pos")?;
        let rows = stmt.query_map([id], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Library-relative paths in playlist order (smart playlists are evaluated now).
    pub fn items(&self, id: &str) -> Result<Vec<String>> {
        Self::items_with(&self.db.read(), id)
    }

    fn free_name(&self, name: &str) -> String {
        let base = sanitize_component(if name.is_empty() { "Playlist" } else { name }, 60);
        let existing: HashSet<String> = std::fs::read_dir(self.root.join(PLAYLISTS_DIR))
            .map(|rd| rd.flatten().map(|e| fold_key(&e.file_name().to_string_lossy())).collect())
            .unwrap_or_default();
        for n in 1..1000 {
            let file = format!("{base}{}.m3u8", if n > 1 { format!(" ({n})") } else { String::new() });
            if !existing.contains(&fold_key(&file)) {
                return format!("{PLAYLISTS_DIR}/{file}");
            }
        }
        format!("{PLAYLISTS_DIR}/{base} {}.m3u8", &uuid::Uuid::new_v4().to_string()[..6])
    }

    pub fn create(&self, name: &str, items: &[String]) -> Result<String> {
        let rel = self.free_name(name);
        let conn = self.db.write();
        self.write_playlist_file(&conn, &rel, items)?;
        let id = static_id(&rel);
        self.upsert_row(&conn, &id, &name_of(&rel), "static", Some(&rel), None, None, items)?;
        Ok(id)
    }

    /// Replaces a playlist's songs. Editing a mirrored playlist makes it a regular one (see
    /// `detach`); returns the playlist's id afterwards.
    pub fn set_items(&self, id: &str, items: &[String]) -> Result<String> {
        self.write_items(id, items, true)
    }

    pub fn add_items(&self, id: &str, items: &[String]) -> Result<String> {
        let mut all = self.items(id)?;
        all.extend_from_slice(items);
        self.set_items(id, &all)
    }

    fn write_items(&self, id: &str, items: &[String], user_edit: bool) -> Result<String> {
        let conn = self.db.write();
        let p = Self::row(&conn, id)?;
        let Some((p, rel)) = p.and_then(|p| if p.kind == "smart" { None } else { p.m3u_rel_path.clone().map(|r| (p, r)) }) else {
            return Err(Error::invalid("Not an editable playlist"));
        };
        self.write_playlist_file(&conn, &rel, items)?;
        if user_edit && p.kind == "mirror" {
            let new_id = self.detach(&conn, id, &rel)?;
            self.upsert_row(&conn, &new_id, &name_of(&rel), "static", Some(&rel), None, None, items)?;
            return Ok(new_id);
        }
        self.upsert_row(&conn, id, &p.name, &p.kind, Some(&rel), None, p.source_key.as_deref(), items)?;
        Ok(id.to_string())
    }

    /// The docs in .valence/playlists that belong to playlist `id`, found by the id inside (as on
    /// the phone), Syncthing conflict copies included.
    fn doc_files_for(&self, prefix: &str, id: &str) -> Vec<PathBuf> {
        let dir = self.docs_dir();
        let Ok(rd) = std::fs::read_dir(&dir) else { return Vec::new() };
        let mut out: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|f| f.starts_with(prefix) && f.ends_with(".json"))
            .map(|f| dir.join(f))
            .filter(|file| {
                std::fs::read(file)
                    .ok()
                    .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                    .is_some_and(|v| v.get("id").and_then(Value::as_str) == Some(id))
            })
            .collect();
        out.sort();
        out
    }

    /// Merges `patch` into playlist `id`'s docs where they are (not into conflict copies).
    fn update_docs(&self, prefix: &str, id: &str, patch: Map<String, Value>) -> Result<()> {
        for f in self.doc_files_for(prefix, id) {
            let name = f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if name.contains(".sync-conflict-") {
                continue;
            }
            let Some(Value::Object(mut doc)) = std::fs::read(&f).ok().and_then(|b| serde_json::from_slice(&b).ok()) else { continue };
            for (k, v) in patch.clone() {
                doc.insert(k, v);
            }
            doc.insert("updatedAt".into(), Value::from(system_now() as i64));
            self.write_doc(&name, &Value::Object(doc))?;
        }
        Ok(())
    }

    /// Cuts a mirrored playlist loose from its source: its doc goes, so downloading the source
    /// again and `refresh_mirrors()` no longer rewrite it, and from then on it's a regular playlist
    /// with the id every device derives from its file. Drops the old row and returns the new id.
    fn detach(&self, conn: &Connection, id: &str, rel_path: &str) -> Result<String> {
        for f in self.doc_files_for("mirror-", id) {
            let _ = std::fs::remove_file(f);
        }
        conn.execute("DELETE FROM playlist_items WHERE playlist_id = ?", [id])?;
        conn.execute("DELETE FROM playlists WHERE id = ?", [id])?;
        Ok(static_id(rel_path))
    }

    pub fn rename(&self, id: &str, name: &str) -> Result<String> {
        let conn = self.db.write();
        let Some(p) = Self::row(&conn, id)? else { return Err(Error::NotFound("No such playlist".into())) };
        if p.kind == "smart" {
            let mut patch = Map::new();
            patch.insert("name".into(), Value::String(name.into()));
            self.update_docs("smart-", id, patch)?;
            conn.execute("UPDATE playlists SET name = ? WHERE id = ?", params![name, id])?;
            return Ok(id.to_string());
        }
        let items = Self::items_with(&conn, id)?;
        let rel = self.free_name(name);
        self.write_playlist_file(&conn, &rel, &items)?;
        if let Some(old) = &p.m3u_rel_path {
            trash(&to_abs(self.root, old))?;
        }
        conn.execute("DELETE FROM playlists WHERE id = ?", [id])?;
        if p.kind == "mirror" {
            // Renaming isn't editing: the mirror keeps its source (as on the phone) and its id.
            let mut patch = Map::new();
            patch.insert("name".into(), Value::String(name_of(&rel)));
            patch.insert("relPath".into(), Value::String(rel.clone()));
            self.update_docs("mirror-", id, patch)?;
            self.upsert_row(&conn, id, &name_of(&rel), "mirror", Some(&rel), None, p.source_key.as_deref(), &items)?;
            return Ok(id.to_string());
        }
        let new_id = static_id(&rel);
        self.upsert_row(&conn, &new_id, &name_of(&rel), "static", Some(&rel), None, None, &items)?;
        Ok(new_id)
    }

    pub fn remove(&self, id: &str) -> Result<()> {
        let conn = self.db.write();
        let Some(p) = Self::row(&conn, id)? else { return Ok(()) };
        if let Some(rel) = &p.m3u_rel_path {
            trash(&to_abs(self.root, rel))?;
        }
        if p.kind == "smart" || p.kind == "mirror" {
            for f in self.doc_files_for(&format!("{}-", p.kind), id) {
                trash(&f)?;
            }
        }
        conn.execute("DELETE FROM playlists WHERE id = ?", [id])?;
        Ok(())
    }

    pub fn save_smart(&self, name: &str, rules: &SmartRules, id: Option<&str>) -> Result<String> {
        let doc_id = id.map(str::to_string).unwrap_or_else(|| format!("smart-{}", uuid::Uuid::new_v4()));
        let mut doc = Map::new();
        doc.insert("id".into(), Value::String(doc_id.clone()));
        doc.insert("name".into(), Value::String(name.into()));
        doc.insert("rules".into(), serde_json::to_value(rules)?);
        doc.insert("updatedAt".into(), Value::from(system_now() as i64));
        let file = format!("smart-{}.json", doc_id.strip_prefix("smart-").unwrap_or(&doc_id));
        self.write_doc(&file, &Value::Object(doc))?;
        let conn = self.db.write();
        self.upsert_row(&conn, &doc_id, name, "smart", None, Some(rules), None, &[])?;
        Ok(doc_id)
    }

    /// Mirrors a source playlist: writes the m3u8 with whatever is in the library now;
    /// `refresh_mirrors()` fills in later imports.
    pub fn mirror(&self, name: &str, source_key: &str, tracks: &[BadgeQueryTrack]) -> Result<()> {
        let id = mirror_id(source_key);
        let existing = self.read_docs("mirror-").into_iter().filter_map(|(_, v)| MirrorDoc::from_value(v)).find(|m| m.id == id);
        let rel_path = existing.map(|m| m.rel_path).unwrap_or_else(|| self.free_name(name));
        let mut raw = Map::new();
        raw.insert("id".into(), Value::String(id.clone()));
        raw.insert("name".into(), Value::String(name.into()));
        raw.insert("sourceKey".into(), Value::String(source_key.into()));
        raw.insert("tracks".into(), serde_json::to_value(tracks)?);
        raw.insert("relPath".into(), Value::String(rel_path.clone()));
        raw.insert("updatedAt".into(), Value::from(system_now() as i64));
        self.write_doc(&format!("{id}.json"), &Value::Object(raw.clone()))?;
        let doc = MirrorDoc { id, name: name.into(), source_key: source_key.into(), tracks: tracks.to_vec(), rel_path, raw };
        self.write_mirror(&doc)?;
        Ok(())
    }

    fn write_mirror(&self, doc: &MirrorDoc) -> Result<usize> {
        let lookup = LibraryLookup::new(self.db);
        let mut items = Vec::new();
        for t in &doc.tracks {
            if let Some(p) = lookup.resolve(t)? {
                items.push(p);
            }
        }
        let conn = self.db.write();
        self.write_playlist_file(&conn, &doc.rel_path, &items)?;
        self.upsert_row(&conn, &doc.id, &doc.name, "mirror", Some(&doc.rel_path), None, Some(&doc.source_key), &items)?;
        let _ = &doc.raw;
        Ok(doc.tracks.len() - items.len())
    }

    /// Re-resolves mirrors that are still missing tracks (call after imports).
    pub fn refresh_mirrors(&self) -> Result<()> {
        for (_, v) in self.read_docs("mirror-") {
            let Some(doc) = MirrorDoc::from_value(v) else { continue };
            let have: i64 =
                self.db.read().query_row("SELECT count(*) n FROM playlist_items WHERE playlist_id = ?", [&doc.id], |r| r.get(0))?;
            if (have as usize) < doc.tracks.len() {
                self.write_mirror(&doc)?;
            }
        }
        Ok(())
    }

    /// Rewrites playlist entries after a file moved inside the library.
    pub fn path_moved(&self, from_rel: &str, to_rel: &str) -> Result<()> {
        let ids: Vec<String> = {
            let conn = self.db.read();
            let mut stmt = conn.prepare_cached("SELECT DISTINCT playlist_id FROM playlist_items WHERE rel_path = ?")?;
            stmt.query_map([from_rel], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
        };
        for id in ids {
            let items: Vec<String> = self.items(&id)?.into_iter().map(|r| if r == from_rel { to_rel.to_string() } else { r }).collect();
            // Not an edit: a mirror stays a mirror. Smart playlists need no rewrite.
            let _ = self.write_items(&id, &items, false);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_and_names() {
        assert!(static_id("Playlists/Mix.m3u8").starts_with("m3u-"));
        assert_eq!(static_id("Playlists/Mix.m3u8"), static_id("playlists/MIX.m3u8"));
        assert_eq!(name_of("Playlists/Road Trip.m3u8"), "Road Trip");
        assert_eq!(conflict_base("Mix.sync-conflict-20250101-120000-ABC.m3u8"), "Mix.m3u8");
        let rules: SmartRules =
            serde_json::from_value(serde_json::json!({ "match": "all", "rules": [{ "field": "liked", "op": "is", "value": true }] }))
                .expect("rules");
        let (sql, params) = smart_sql(&rules, 0);
        assert!(sql.contains("AND t.hq_rip = ''"));
        assert_eq!(params, vec![SqlValue::Integer(1)]);
    }
}
