//! Release identification (port of `identify.ts`): MBIDs → barcode → ISRC intersection →
//! AcoustID → text search, then score.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use valence_core::model::{SourceKind, TrackTags};

use crate::acoustid::{AcoustidMatch, Fingerprint};
use crate::heuristics::clean_title;
use crate::http::{Cancel, MetaError, Result};
use crate::mapping::{
    ReleaseCandidate, album_tags_from_release, cover_art_urls, release_track_count, to_candidate, track_tags_from_release,
};
use crate::musicbrainz::{MbApi, MbRecording, MbRelease, VA_ID, credit_ids, credit_names, credit_string};
use crate::scoring::{Assigned, MatchStatus, Query, Scored, build_query, classify, pre_score, release_pref_q, score_release, track_sim};
use crate::util::{album_sim, artist_sim, dur_sim, strip_edition, strip_feat, title_sim};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct IdentifyTrackInput {
    pub index: usize,
    pub tags: TrackTags,
    pub duration_ms: u64,
    pub rel_path: Option<String>,
    /// Absolute path, used for fpcalc when AcoustID is enabled.
    pub file: Option<PathBuf>,
    /// Precomputed Chromaprint fingerprint (skips fpcalc).
    pub fingerprint: Option<Fingerprint>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IdentifyInput {
    pub source: SourceKind,
    pub album_tags: TrackTags,
    pub tracks: Vec<IdentifyTrackInput>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IdentifyResult {
    pub status: MatchStatus,
    pub score: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<ReleaseCandidate>,
    pub candidates: Vec<ReleaseCandidate>,
    pub album_tags: TrackTags,
    /// One per input track, in input order (by `index` when the indices are 0..n-1).
    pub track_tags: Vec<Option<TrackTags>>,
    pub cover_art_urls: Vec<String>,
}

/// AcoustID lookup for a fingerprint (None when AcoustID is disabled: no API key).
pub type AcoustidFn<'a> = &'a dyn Fn(&Fingerprint, Option<&Cancel>) -> Result<Vec<AcoustidMatch>>;

pub struct IdentifyDeps<'a> {
    pub mb: &'a dyn MbApi,
    pub acoustid: Option<AcoustidFn<'a>>,
    pub fingerprint: &'a dyn Fn(&Path) -> Option<Fingerprint>,
}

pub const MAX_FULL_FETCH: usize = 8;
const SINGLE_ACOUSTID_ACCEPT: f64 = 0.85;

/// The TS `safe()`: a failed lookup is logged and replaced by `fallback`, but cancellation
/// still stops the whole identification.
fn safe<T>(what: &str, r: Result<T>, fallback: T) -> Result<T> {
    match r {
        Ok(v) => Ok(v),
        Err(MetaError::Cancelled) => Err(MetaError::Cancelled),
        Err(e) => {
            tracing::warn!("metadata: {what} failed: {e}");
            Ok(fallback)
        }
    }
}

/// trackTags[i] ↔ the input track with index i when indices are 0..n-1, else input order.
fn slot_of(input: &IdentifyInput) -> Box<dyn Fn(usize) -> usize + '_> {
    let n = input.tracks.len();
    let idx: Vec<usize> = input.tracks.iter().map(|t| t.index).collect();
    let ok = idx.iter().collect::<HashSet<_>>().len() == n && idx.iter().all(|&i| i < n);
    if ok { Box::new(move |k| idx[k]) } else { Box::new(|k| k) }
}

pub fn unmatched(input: &IdentifyInput, candidates: Vec<ReleaseCandidate>) -> IdentifyResult {
    IdentifyResult {
        status: MatchStatus::Unmatched,
        score: candidates.first().map_or(0.0, |c| c.score),
        release: None,
        candidates,
        album_tags: TrackTags::default(),
        track_tags: vec![None; input.tracks.len()],
        cover_art_urls: Vec::new(),
    }
}

fn round3(x: f64) -> f64 {
    valence_core::js::round(x * 1000.0) / 1000.0
}

pub fn build_result(
    status: MatchStatus,
    s: &Scored,
    q: &Query,
    input: &IdentifyInput,
    candidates: Vec<ReleaseCandidate>,
    score: Option<f64>,
) -> IdentifyResult {
    if status == MatchStatus::Unmatched {
        return unmatched(input, candidates);
    }
    let score = score.unwrap_or(s.s);
    let album_tags = album_tags_from_release(&s.release, q.genre.as_deref());
    let slot = slot_of(input);
    let mut track_tags: Vec<Option<TrackTags>> = vec![None; input.tracks.len()];
    for (k, t) in q.tracks.iter().enumerate() {
        if let Some(a) = s.assignment[k] {
            track_tags[slot(k)] = Some(track_tags_from_release(&s.flat[a.j], t.tags.isrc.as_deref(), album_tags.media.as_deref()));
        }
    }
    let release = to_candidate(&s.release, score);
    let mut cands = vec![release.clone()];
    cands.extend(candidates.into_iter().filter(|c| c.release_id != release.release_id));
    cands.truncate(5);
    IdentifyResult {
        status,
        score: round3(score),
        release: Some(release),
        candidates: cands,
        album_tags,
        track_tags,
        cover_art_urls: cover_art_urls(&s.release),
    }
}

// ---------- album flow ----------

struct Pool<'a, 'd> {
    deps: &'a IdentifyDeps<'d>,
    cancel: Option<&'a Cancel>,
    scored: Vec<(String, Scored)>,
    tried: HashSet<String>,
}

impl<'a, 'd> Pool<'a, 'd> {
    fn new(deps: &'a IdentifyDeps<'d>, cancel: Option<&'a Cancel>) -> Self {
        Self { deps, cancel, scored: Vec::new(), tried: HashSet::new() }
    }

    fn full(&self) -> bool {
        self.tried.len() >= MAX_FULL_FETCH
    }

    fn add(&mut self, q: &Query, id: &str) -> Result<()> {
        if self.tried.contains(id) || self.full() {
            return Ok(());
        }
        self.tried.insert(id.to_string());
        let r = safe(&format!("release {id}"), self.deps.mb.release(id, self.cancel), None)?;
        let Some(r) = r.filter(|r| r.media.is_some()) else { return Ok(()) };
        let s = score_release(q, &r);
        self.scored.push((id.to_string(), s));
        Ok(())
    }

    fn ranked(&self, q: &Query) -> Vec<&Scored> {
        let mut v: Vec<&Scored> = self.scored.iter().map(|(_, s)| s).collect();
        v.sort_by(|a, b| {
            b.s.partial_cmp(&a.s).unwrap_or(std::cmp::Ordering::Equal).then_with(|| {
                release_pref_q(&b.release, q).partial_cmp(&release_pref_q(&a.release, q)).unwrap_or(std::cmp::Ordering::Equal)
            })
        });
        v
    }

    fn confident(&self, q: &Query, min: f64) -> bool {
        self.ranked(q).first().is_some_and(|b| b.s >= min && classify(b) == MatchStatus::Auto)
    }
}

fn finish_album(pool: &Pool<'_, '_>, q: &Query, input: &IdentifyInput) -> IdentifyResult {
    let all = pool.ranked(q);
    let cands: Vec<ReleaseCandidate> = all.iter().take(5).map(|s| to_candidate(&s.release, s.s)).collect();
    match all.first() {
        None => unmatched(input, Vec::new()),
        Some(best) => build_result(classify(best), best, q, input, cands, None),
    }
}

fn search_artist(q: &Query) -> Option<String> {
    q.albumartist.clone().or_else(|| q.tracks.iter().find_map(|t| t.tags.artist.clone().filter(|a| !a.is_empty())))
}

fn text_candidates(deps: &IdentifyDeps<'_>, q: &Query, cancel: Option<&Cancel>) -> Result<Vec<MbRelease>> {
    let Some(album) = q.album.as_deref() else { return Ok(Vec::new()) };
    let artist = search_artist(q);
    let run = |album: &str, a: Option<&str>, tracks: Option<usize>| {
        safe("release search", deps.mb.search_releases(album, a, 15, tracks, cancel), Vec::new())
    };
    let mut rs = run(album, artist.as_deref(), None)?;
    let top = |rs: &[MbRelease]| rs.iter().map(|r| r.score.unwrap_or(0.0)).fold(0.0, f64::max);
    let stripped = strip_edition(album);
    if top(&rs) < 90.0 && !stripped.is_empty() && stripped != album {
        rs.extend(run(&stripped, artist.as_deref(), None)?);
    }
    if rs.is_empty() && artist.is_some() {
        rs = run(album, None, None)?;
    }
    // Popular albums have dozens of editions; the plain search may never surface the one with
    // this track count.
    let n = q.tracks.len().max(q.totaltracks.unwrap_or(0) as usize);
    if n > 1 && !rs.is_empty() && !rs.iter().any(|r| release_track_count(r) as usize == n) {
        let base = if stripped.is_empty() { album.to_string() } else { stripped.clone() };
        rs.extend(run(&base, artist.as_deref(), Some(n))?);
    }
    Ok(rs)
}

/// Insertion-ordered summaries with their id-evidence hint.
type Hits = Vec<(String, MbRelease, f64)>;

fn id_hits(deps: &IdentifyDeps<'_>, q: &mut Query, input: &IdentifyInput, cancel: Option<&Cancel>) -> Result<Hits> {
    let mut out: Hits = Vec::new();
    let tally = |out: &mut Hits, lists: &[Vec<MbRelease>]| {
        let mut counts: Vec<(String, MbRelease, usize)> = Vec::new();
        for list in lists {
            let mut seen = HashSet::new();
            for r in list {
                if !seen.insert(r.id.clone()) {
                    continue;
                }
                match counts.iter_mut().find(|c| c.0 == r.id) {
                    Some(c) => c.2 += 1,
                    None => counts.push((r.id.clone(), r.clone(), 1)),
                }
            }
        }
        for (id, r, n) in counts {
            let hint = n as f64 / lists.len() as f64;
            match out.iter_mut().find(|e| e.0 == id) {
                Some(e) if e.2 < hint => e.2 = hint,
                Some(_) => {}
                None => out.push((id, r, hint)),
            }
        }
    };
    // ISRC intersection across up to 3 tracks.
    let mut isrcs: Vec<String> = Vec::new();
    for i in q.tracks.iter().filter_map(|t| t.tags.isrc.as_deref()).filter(|i| !i.is_empty()).map(str::to_uppercase) {
        if !isrcs.contains(&i) {
            isrcs.push(i);
        }
    }
    isrcs.truncate(3);
    if !isrcs.is_empty() {
        let mut lists = Vec::new();
        for isrc in &isrcs {
            let recs = safe(&format!("isrc {isrc}"), deps.mb.recordings_by_isrc(isrc, cancel), Vec::new())?;
            lists.push(recs.into_iter().flat_map(|r| r.releases.unwrap_or_default()).collect::<Vec<_>>());
        }
        tally(&mut out, &lists);
    }
    // AcoustID (only with a key).
    if let Some(ac) = deps.acoustid {
        let mut lists = Vec::new();
        let with_fp: Vec<usize> =
            (0..input.tracks.len()).filter(|&i| input.tracks[i].fingerprint.is_some() || input.tracks[i].file.is_some()).take(3).collect();
        for i in with_fp {
            let t = &input.tracks[i];
            let fp = t.fingerprint.clone().or_else(|| t.file.as_deref().and_then(|f| (deps.fingerprint)(f)));
            let Some(fp) = fp else { continue };
            let matches = safe("acoustid", ac(&fp, cancel), Vec::new())?;
            lists.push(matches.iter().flat_map(|m| m.releases.clone()).collect::<Vec<_>>());
            // fingerprint evidence counts like a recording id when scoring releases
            if let Some(qt) = q.tracks.get_mut(i) {
                qt.acoustid = Some(matches.iter().map(|m| m.recording_id.clone()).collect());
            }
        }
        if !lists.is_empty() {
            tally(&mut out, &lists);
        }
    }
    Ok(out)
}

fn identify_album(deps: &IdentifyDeps<'_>, mut q: Query, input: &IdentifyInput, cancel: Option<&Cancel>) -> Result<IdentifyResult> {
    let mut pool = Pool::new(deps, cancel);
    for id in q.mb_album_ids.clone().iter().take(2) {
        pool.add(&q, id)?;
    }
    if pool.confident(&q, 0.9) {
        return Ok(finish_album(&pool, &q, input));
    }
    if let Some(barcode) = q.barcode.clone() {
        let mut rs = safe("barcode search", deps.mb.releases_by_barcode(&barcode, cancel), Vec::new())?;
        rs.sort_by(|a, b| pre_score(&q, b, 1.0).partial_cmp(&pre_score(&q, a, 1.0)).unwrap_or(std::cmp::Ordering::Equal));
        for r in rs.iter().take(3) {
            pool.add(&q, &r.id)?;
        }
        if pool.confident(&q, 0.9) {
            return Ok(finish_album(&pool, &q, input));
        }
    }
    let mut summaries = id_hits(deps, &mut q, input, cancel)?;
    if !pool.confident(&q, 0.95) {
        for r in text_candidates(deps, &q, cancel)? {
            if !summaries.iter().any(|e| e.0 == r.id) {
                summaries.push((r.id.clone(), r, 0.0));
            }
        }
    }
    let mut ranked: Vec<(String, f64)> = summaries.iter().map(|(id, r, hint)| (id.clone(), pre_score(&q, r, *hint))).collect();
    ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    for (id, _) in ranked {
        if pool.full() {
            break;
        }
        pool.add(&q, &id)?;
        if pool.confident(&q, 0.97) {
            break;
        }
    }
    Ok(finish_album(&pool, &q, input))
}

// ---------- singleton flow ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Mbid,
    Isrc,
    Acoustid,
    Text,
}

#[derive(Debug, Clone)]
struct RecCand {
    rec: MbRecording,
    conf: f64,
    accepted: bool,
    origin: Origin,
}

const SECONDARY_DEMOTE: [&str; 7] = ["live", "remix", "demo", "mixtape/street", "interview", "audiobook", "spokenword"];

/// Lower is better: tag album → official Album → Single/EP → other → compilation (only when tags
/// say so).
pub fn singleton_tier(r: &MbRelease, q: &Query, rec_id: &str, origin: Option<Origin>) -> u32 {
    let rg = r.release_group.as_ref();
    let primary = rg.and_then(|g| g.primary_type.as_deref()).unwrap_or("").to_lowercase();
    let sec: Vec<String> = rg.and_then(|g| g.secondary_types.clone()).unwrap_or_default().iter().map(|s| s.to_lowercase()).collect();
    let status = r.status.as_deref().unwrap_or("").to_lowercase();
    let comp = sec.iter().any(|s| s == "compilation" || s == "dj-mix") || credit_ids(r.credit()).iter().any(|i| i == VA_ID);
    if let Some(album) = q.album.as_deref()
        && album_sim(Some(album), Some(&r.title), r.disambiguation.as_deref()) >= 0.9
        && status != "bootleg"
        && (q.source == SourceKind::Import || origin == Some(Origin::Isrc) || position_matches(r, q, rec_id))
    {
        return 0;
    }
    if !status.is_empty() && status != "official" {
        return if status == "promotion" { 6 } else { 8 };
    }
    if comp {
        return if q.compilation { 3 } else { 7 };
    }
    if sec.iter().any(|s| SECONDARY_DEMOTE.contains(&s.as_str())) {
        return 5;
    }
    match primary.as_str() {
        "album" => 1,
        "single" | "ep" => 2,
        _ => 4,
    }
}

/// Search summaries list only the matched track; full releases are checked by recording id.
fn position_matches(r: &MbRelease, q: &Query, rec_id: &str) -> bool {
    let Some(tn) = q.tracks.first().and_then(|t| t.tags.tracknumber).filter(|n| *n != 0) else { return true };
    r.media.as_deref().unwrap_or(&[]).iter().any(|m| {
        m.track_list().iter().any(|t| {
            t.recording.as_ref().is_none_or(|rec| rec.id == rec_id)
                && (t.number.as_deref().and_then(|n| n.trim().parse::<u32>().ok()) == Some(tn) || t.position == Some(tn))
        })
    })
}

struct Pair<'a> {
    rec: &'a RecCand,
    r: MbRelease,
    tier: u32,
    score: f64,
}

fn rank_singleton<'a>(cands: &[&'a RecCand], q: &Query) -> Vec<Pair<'a>> {
    let mut sorted: Vec<&RecCand> = cands.to_vec();
    sorted.sort_by(|a, b| b.conf.partial_cmp(&a.conf).unwrap_or(std::cmp::Ordering::Equal));
    let mut pairs = Vec::new();
    let mut seen = HashSet::new();
    for c in sorted {
        for r in c.rec.releases.iter().flatten() {
            if !seen.insert(r.id.clone()) {
                continue;
            }
            let tier = singleton_tier(r, q, &c.rec.id, Some(c.origin));
            pairs.push(Pair { rec: c, r: r.clone(), tier, score: c.conf * (1.0 - 0.04 * tier as f64) });
        }
    }
    pairs.sort_by(|a, b| {
        a.tier
            .cmp(&b.tier)
            .then_with(|| {
                a.r.date
                    .clone()
                    .filter(|d| !d.is_empty())
                    .unwrap_or_else(|| "9999".into())
                    .cmp(&b.r.date.clone().filter(|d| !d.is_empty()).unwrap_or_else(|| "9999".into()))
            })
            .then_with(|| release_pref_q(&b.r, q).partial_cmp(&release_pref_q(&a.r, q)).unwrap_or(std::cmp::Ordering::Equal))
            .then_with(|| b.rec.conf.partial_cmp(&a.rec.conf).unwrap_or(std::cmp::Ordering::Equal))
    });
    pairs
}

fn recording_candidates(deps: &IdentifyDeps<'_>, q: &Query, input: &IdentifyInput, cancel: Option<&Cancel>) -> Result<Vec<RecCand>> {
    let t = &q.tracks[0];
    let tags = &t.tags;
    let title = tags.title.as_deref().filter(|s| !s.is_empty()).map(|s| clean_title(s).title);
    let mut out: Vec<RecCand> = Vec::new();
    let has = |out: &[RecCand]| out.iter().any(|c| c.accepted);
    if let Some(id) = tags.musicbrainz_recordingid.as_deref().filter(|s| !s.is_empty())
        && let Some(rec) = safe("recording lookup", deps.mb.recording(id, cancel), None)?
    {
        out.push(RecCand { rec, conf: 1.0, accepted: true, origin: Origin::Mbid });
    }
    if !has(&out)
        && let Some(isrc) = tags.isrc.as_deref().filter(|s| !s.is_empty())
    {
        for rec in safe("isrc search", deps.mb.recordings_by_isrc(isrc, cancel), Vec::new())? {
            let ok = title.as_deref().is_none_or(|ti| title_sim(Some(ti), Some(&rec.title)) >= 0.7);
            out.push(RecCand { rec, conf: if ok { 0.95 } else { 0.6 }, accepted: ok, origin: Origin::Isrc });
        }
    }
    if !has(&out)
        && let Some(ac) = deps.acoustid
    {
        let it = &input.tracks[0];
        let fp = it.fingerprint.clone().or_else(|| it.file.as_deref().and_then(|f| (deps.fingerprint)(f)));
        if let Some(fp) = fp {
            let matches = safe("acoustid", ac(&fp, cancel), Vec::new())?;
            for m in matches.iter().take(3) {
                let accepted = m.score >= SINGLE_ACOUSTID_ACCEPT;
                let mut rec = MbRecording {
                    id: m.recording_id.clone(),
                    title: m.title.clone().unwrap_or_default(),
                    length: m.duration_sec.map(|d| d * 1000.0),
                    releases: Some(m.releases.clone()),
                    ..Default::default()
                };
                if accepted
                    && !m
                        .releases
                        .iter()
                        .any(|r| r.release_group.as_ref().and_then(|g| g.primary_type.as_deref()).is_some_and(|p| !p.is_empty()))
                    && let Some(full) = safe("recording lookup", deps.mb.recording(&m.recording_id, cancel), None)?
                {
                    rec = full;
                }
                out.push(RecCand { rec, conf: m.score, accepted, origin: Origin::Acoustid });
            }
        }
    }
    if !has(&out)
        && let Some(title) = title.as_deref()
    {
        let sf = strip_feat(title);
        let query = if sf.is_empty() { title.to_string() } else { sf };
        let recs = safe("recording search", deps.mb.search_recordings(&query, tags.artist.as_deref(), 15, cancel), Vec::new())?;
        for rec in recs {
            let ac = rec.artist_credit.clone().unwrap_or_default();
            let ts = title_sim(Some(title), Some(&rec.title));
            let as_ = tags
                .artist
                .as_deref()
                .filter(|a| !a.is_empty())
                .map_or(0.0, |a| artist_sim(Some(a), Some(&credit_string(&ac)), tags.artists.as_deref(), Some(&credit_names(&ac))));
            let delta = match (t.duration_ms, rec.length) {
                (d, Some(l)) if d != 0.0 && l != 0.0 => (d - l).abs(),
                _ => f64::INFINITY,
            };
            let sc = rec.score.unwrap_or(0.0);
            let conf = 0.4 * (sc / 100.0) + 0.3 * ts + 0.15 * dur_sim(Some(t.duration_ms), rec.length) + 0.15 * as_;
            let accepted = sc >= 95.0 && delta <= 3000.0 && as_ >= 0.8 && ts >= 0.85;
            if accepted || (sc >= 70.0 && ts >= 0.75 && delta <= 7000.0) {
                out.push(RecCand { rec, conf, accepted, origin: Origin::Text });
            }
        }
    }
    Ok(out)
}

fn identify_single(deps: &IdentifyDeps<'_>, q: Query, input: &IdentifyInput, cancel: Option<&Cancel>) -> Result<IdentifyResult> {
    // Release-level ids first: a source single/EP with a barcode maps by ISRC or position.
    let mut pool = Pool::new(deps, cancel);
    for id in q.mb_album_ids.iter().take(1) {
        pool.add(&q, id)?;
    }
    if let Some(barcode) = q.barcode.as_deref()
        && !pool.confident(&q, 0.85)
    {
        let rs = safe("barcode search", deps.mb.releases_by_barcode(barcode, cancel), Vec::new())?;
        for r in rs.iter().take(2) {
            pool.add(&q, &r.id)?;
        }
    }
    if let Some(direct) = pool.ranked(&q).into_iter().find(|s| s.assignment.first().copied().flatten().map_or(0.0, |a| a.sim) >= 0.75) {
        return Ok(build_result(MatchStatus::Auto, direct, &q, input, Vec::new(), None));
    }
    let recs = recording_candidates(deps, &q, input, cancel)?;
    let accepted: Vec<&RecCand> = recs.iter().filter(|c| c.accepted).collect();
    let all: Vec<&RecCand> = recs.iter().collect();
    let ranked = rank_singleton(if accepted.is_empty() { &all } else { &accepted }, &q);
    let cands: Vec<ReleaseCandidate> = ranked.iter().take(5).map(|p| to_candidate(&p.r, p.score)).collect();
    for p in ranked.iter().take(2) {
        let full = safe(&format!("release {}", p.r.id), deps.mb.release(&p.r.id, cancel), None)?;
        let Some(full) = full.filter(|f| f.media.is_some()) else { continue };
        let mut s = score_release(&q, &full);
        let Some(j) = s.flat.iter().position(|f| f.recording_id.as_deref() == Some(p.rec.rec.id.as_str())) else { continue };
        let sim = track_sim(&q.tracks[0], &s.flat[j]).max(if p.rec.accepted { p.rec.conf } else { 0.0 });
        s.assignment[0] = Some(Assigned { j, sim });
        let status = if accepted.is_empty() { MatchStatus::Review } else { MatchStatus::Auto };
        return Ok(build_result(status, &s, &q, input, cands, Some(p.rec.conf)));
    }
    Ok(unmatched(input, cands))
}

fn query_of(input: &IdentifyInput) -> Query {
    let tracks: Vec<(usize, TrackTags, f64)> = input.tracks.iter().map(|t| (t.index, t.tags.clone(), t.duration_ms as f64)).collect();
    build_query(input.source, &input.album_tags, &tracks)
}

// ---------- entry points ----------

pub fn identify_release(deps: &IdentifyDeps<'_>, input: &IdentifyInput, cancel: Option<&Cancel>) -> Result<IdentifyResult> {
    if input.tracks.is_empty() {
        return Ok(unmatched(input, Vec::new()));
    }
    let q = query_of(input);
    if input.tracks.len() == 1 { identify_single(deps, q, input, cancel) } else { identify_album(deps, q, input, cancel) }
}

/// The user picked a candidate in Review.
pub fn apply_release(deps: &IdentifyDeps<'_>, release_id: &str, input: &IdentifyInput, cancel: Option<&Cancel>) -> Result<IdentifyResult> {
    let q = query_of(input);
    let Some(r) = deps.mb.release(release_id, cancel)?.filter(|r| r.media.is_some()) else { return Ok(unmatched(input, Vec::new())) };
    let s = score_release(&q, &r);
    Ok(build_result(MatchStatus::Auto, &s, &q, input, Vec::new(), None))
}
