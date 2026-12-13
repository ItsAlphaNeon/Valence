//! Import reports and Undo (port of `import/report.ts`). Replaced files are hard-linked into an
//! undo vault before being sent to the OS trash, so Undo can restore them even if the trash is
//! emptied.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use valence_core::db::Db;
use valence_core::library::organizer::{place_file, to_abs};

use crate::archive::{Placed, Where};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ActionKind {
    Add,
    Upgrade,
    Skip,
    Archive,
    Error,
    Review,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Restore {
    pub vault: String,
    #[serde(rename = "relPath")]
    pub rel_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rekey {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Undo {
    /// Library file to remove on undo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remove_library: Option<String>,
    /// Archive file to remove on undo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remove_archive: Option<Placed>,
    /// Vault copy of a replaced file and where it lived.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore: Option<Restore>,
    /// Plays and like moved from the replaced file's path key to the new file's Valence ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rekey: Option<Rekey>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportAction {
    pub kind: ActionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rel_path: Option<String>,
    /// Free-form details: title, artist, quality, reason, archive location, error text.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub detail: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undo: Option<Undo>,
}

impl ImportAction {
    pub fn new(kind: ActionKind) -> Self {
        ImportAction { kind, rel_path: None, detail: Map::new(), undo: None }
    }
    pub fn rel(mut self, rel: impl Into<String>) -> Self {
        self.rel_path = Some(rel.into());
        self
    }
    /// Adds a detail field; `None` and empty strings are left out, like unset keys in the TS objects.
    pub fn with(mut self, key: &str, v: impl Into<Value>) -> Self {
        let v = v.into();
        if !v.is_null() {
            self.detail.insert(key.into(), v);
        }
        self
    }
    pub fn undo(mut self, u: Undo) -> Self {
        self.undo = Some(u);
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Identified {
    Auto,
    Review,
    Unmatched,
    Source,
    Manual,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportSummary {
    pub added: u32,
    pub upgraded: u32,
    pub skipped: u32,
    pub archived: u32,
    pub errors: u32,
    pub identified: Identified,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportReport {
    pub id: String,
    pub job_id: Option<String>,
    pub title: String,
    pub source: String,
    pub created_at: i64,
    pub summary: ReportSummary,
    /// Empty in [`Reports::list`].
    #[serde(default)]
    pub actions: Vec<ImportAction>,
    pub undone_at: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UndoOutcome {
    /// Library-relative paths that changed (to re-index).
    pub changed: Vec<String>,
    pub errors: Vec<String>,
    /// Playlist entries that followed an upgrade, to put back.
    pub moved: Vec<Rekey>,
    /// Play/like keys to move back.
    pub rekeys: Vec<Rekey>,
}

pub struct UndoRoots<'a> {
    pub library_root: &'a Path,
    pub archive_root: Option<&'a Path>,
    pub pending_root: &'a Path,
    /// Sends a file to the OS trash (`organizer::trash` in the app; tests delete).
    pub trash: &'a dyn Fn(&Path) -> valence_core::Result<()>,
}

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub struct Reports {
    db: Db,
    vault_dir: PathBuf,
}

fn row_report(r: &rusqlite::Row<'_>) -> rusqlite::Result<ImportReport> {
    let summary: String = r.get("summary_json")?;
    Ok(ImportReport {
        id: r.get("id")?,
        job_id: r.get("job_id")?,
        title: r.get("title")?,
        source: r.get("source")?,
        created_at: r.get("created_at")?,
        summary: serde_json::from_str(&summary).unwrap_or(ReportSummary {
            added: 0,
            upgraded: 0,
            skipped: 0,
            archived: 0,
            errors: 0,
            identified: Identified::Source,
            release: None,
        }),
        actions: Vec::new(),
        undone_at: r.get("undone_at")?,
    })
}

impl Reports {
    pub fn new(db: Db, vault_dir: PathBuf) -> Self {
        Reports { db, vault_dir }
    }

    pub fn vault_for(&self, report_id: &str) -> PathBuf {
        self.vault_dir.join(report_id)
    }

    /// Keeps a hard link (or copy) of a file that is about to be trashed.
    pub fn vault(&self, report_id: &str, abs: &Path) -> std::io::Result<PathBuf> {
        let dir = self.vault_for(report_id);
        std::fs::create_dir_all(&dir)?;
        let name = abs.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let dest = dir.join(format!("{}-{name}", &uuid::Uuid::new_v4().simple().to_string()[..8]));
        if std::fs::hard_link(abs, &dest).is_err() {
            std::fs::copy(abs, &dest)?;
        }
        Ok(dest)
    }

    pub fn save(&self, r: &ImportReport) -> valence_core::Result<()> {
        let conn = self.db.write();
        valence_core::db::in_tx(&conn, || {
            conn.execute(
                "INSERT INTO import_reports(id, job_id, title, source, created_at, summary_json) VALUES (?, ?, ?, ?, ?, ?)",
                params![r.id, r.job_id, r.title, r.source, r.created_at, serde_json::to_string(&r.summary)?],
            )?;
            let mut ins = conn
                .prepare_cached("INSERT INTO import_actions(report_id, kind, rel_path, detail_json, undo_json) VALUES (?, ?, ?, ?, ?)")?;
            for a in &r.actions {
                let kind = serde_json::to_value(a.kind)?;
                let detail = if a.detail.is_empty() { None } else { Some(serde_json::to_string(&a.detail)?) };
                let undo = a.undo.as_ref().map(serde_json::to_string).transpose()?;
                ins.execute(params![r.id, kind.as_str(), a.rel_path, detail, undo])?;
            }
            Ok(())
        })
    }

    pub fn list(&self, limit: u32) -> rusqlite::Result<Vec<ImportReport>> {
        let conn = self.db.read();
        let mut st = conn.prepare_cached("SELECT * FROM import_reports ORDER BY created_at DESC LIMIT ?")?;
        st.query_map([limit], row_report)?.collect()
    }

    pub fn get(&self, id: &str) -> rusqlite::Result<Option<ImportReport>> {
        let conn = self.db.read();
        get_report(&conn, id)
    }

    /// Reverts a report: trashes the files it added (library + archive) and restores replaced files.
    pub fn undo(&self, id: &str, roots: &UndoRoots<'_>) -> anyhow::Result<UndoOutcome> {
        let report = self.get(id)?.ok_or_else(|| anyhow::anyhow!("No such report"))?;
        let mut out = UndoOutcome::default();
        if report.undone_at.is_some() {
            out.errors.push("Already undone".into());
            return Ok(out);
        }
        for a in report.actions.iter().rev() {
            let Some(u) = &a.undo else { continue };
            let r: anyhow::Result<()> = (|| {
                if let Some(rel) = &u.remove_library {
                    let abs = to_abs(roots.library_root, rel);
                    if abs.exists() {
                        (roots.trash)(&abs)?;
                    }
                    out.changed.push(rel.clone());
                }
                if let Some(p) = &u.remove_archive {
                    let root = match p.where_ {
                        Where::Archive => roots.archive_root,
                        Where::Pending => Some(roots.pending_root),
                    };
                    let abs = root.map(|r| to_abs(r, &p.rel));
                    if let Some(abs) = abs.filter(|a| a.exists()) {
                        (roots.trash)(&abs)?;
                    } else if p.where_ == Where::Pending
                        && let Some(ar) = roots.archive_root
                    {
                        // Flushed to the archive since the import.
                        let abs = to_abs(ar, &p.rel);
                        if abs.exists() {
                            (roots.trash)(&abs)?;
                        }
                    }
                }
                if let Some(rs) = &u.restore {
                    let vault = PathBuf::from(&rs.vault);
                    if !vault.exists() {
                        anyhow::bail!("Vault copy missing for {}", rs.rel_path);
                    }
                    let r = place_file(&vault, roots.library_root, &rs.rel_path, None, false)?;
                    out.changed.push(r.rel_path.clone());
                    if let Some(rm) = u.remove_library.as_ref().filter(|rm| **rm != r.rel_path) {
                        out.moved.push(Rekey { from: rm.clone(), to: r.rel_path.clone() });
                    }
                    if let Some(k) = &u.rekey {
                        let to = if k.from.starts_with("path:") { format!("path:{}", r.rel_path) } else { k.from.clone() };
                        out.rekeys.push(Rekey { from: k.to.clone(), to });
                    }
                }
                Ok(())
            })();
            if let Err(e) = r {
                out.errors.push(e.to_string());
            }
        }
        self.db.write().execute("UPDATE import_reports SET undone_at = ? WHERE id = ?", params![now_ms(), id])?;
        let _ = std::fs::remove_dir_all(self.vault_for(id));
        Ok(out)
    }

    /// Drops vault copies older than `days`.
    pub fn sweep_vault(&self, days: u64) {
        let Ok(rd) = std::fs::read_dir(&self.vault_dir) else { return };
        let cutoff = std::time::SystemTime::now() - std::time::Duration::from_secs(days * 86_400);
        for e in rd.flatten() {
            if e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t < cutoff) {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }
}

fn get_report(conn: &Connection, id: &str) -> rusqlite::Result<Option<ImportReport>> {
    let Some(mut r) = conn.query_row("SELECT * FROM import_reports WHERE id = ?", [id], row_report).optional()? else { return Ok(None) };
    let mut st =
        conn.prepare_cached("SELECT kind, rel_path, detail_json, undo_json FROM import_actions WHERE report_id = ? ORDER BY id")?;
    r.actions = st
        .query_map([id], |a| {
            let kind: String = a.get(0)?;
            let detail: Option<String> = a.get(2)?;
            let undo: Option<String> = a.get(3)?;
            Ok(ImportAction {
                kind: serde_json::from_value(Value::String(kind)).unwrap_or(ActionKind::Error),
                rel_path: a.get(1)?,
                detail: detail.and_then(|d| serde_json::from_str(&d).ok()).unwrap_or_default(),
                undo: undo.and_then(|u| serde_json::from_str(&u).ok()),
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Some(r))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_get_and_undo_an_add() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("lib");
        std::fs::create_dir_all(lib.join("A")).unwrap();
        std::fs::write(lib.join("A/x.mp3"), b"x").unwrap();
        let db = Db::open(&dir.path().join("t.db")).unwrap();
        let reports = Reports::new(db, dir.path().join("vault"));
        let report = ImportReport {
            id: "r1".into(),
            job_id: Some("j".into()),
            title: "T".into(),
            source: "import".into(),
            created_at: now_ms(),
            summary: ReportSummary {
                added: 1,
                upgraded: 0,
                skipped: 0,
                archived: 0,
                errors: 0,
                identified: Identified::Auto,
                release: None,
            },
            actions: vec![
                ImportAction::new(ActionKind::Add)
                    .rel("A/x.mp3")
                    .with("title", "x")
                    .undo(Undo { remove_library: Some("A/x.mp3".into()), ..Default::default() }),
            ],
            undone_at: None,
        };
        reports.save(&report).unwrap();
        let got = reports.get("r1").unwrap().unwrap();
        assert_eq!(got.actions, report.actions);
        assert_eq!(reports.list(10).unwrap().len(), 1);
        let pending = dir.path().join("pending");
        let del = |p: &Path| -> valence_core::Result<()> { Ok(std::fs::remove_file(p)?) };
        let roots = UndoRoots { library_root: &lib, archive_root: None, pending_root: &pending, trash: &del };
        let out = reports.undo("r1", &roots).unwrap();
        assert_eq!(out.changed, vec!["A/x.mp3".to_string()]);
        assert!(!lib.join("A/x.mp3").exists());
        assert_eq!(reports.undo("r1", &roots).unwrap().errors, ["Already undone"]);
    }
}
