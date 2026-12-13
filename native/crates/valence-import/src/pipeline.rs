//! The import pipeline (port of `import/pipeline.ts`): SourceRelease (files + source metadata) →
//! identified, tagged, transcoded, loudness-measured files placed in the library, lossless
//! masters + original art in the archive, an import report with undo information, and ledger
//! entries for the other devices.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use valence_core::library::organizer::{choose_rel_path, place_file, to_abs};
use valence_core::media::artwork::{embeddable, ext_for_mime, load_image, pick_best, sniff_mime};
use valence_core::media::replaygain::{Loudness, album_gain, measure_loudness, track_gain};
use valence_core::media::transcode::{ProfileId, TranscodePlan, encode, plan_for, to_flac_master};
use valence_core::model::{Artwork, RIP_GENRE, SourceKind, TrackTags};
use valence_core::shared::quality::{decode_source_quality, encode_source_quality};
use valence_core::shared::sanitize::{clean_text, fold_key};
use valence_core::tags::{ArtworkChange, ProbeResult, WriteOptions, probe_file, write_tags};
use valence_core::{Env, Library, Settings};
use valence_metadata::genre::{GenreVote, pick_genre};
use valence_metadata::heuristics::LooseFile;
use valence_metadata::merge::{tags_from_map, tags_to_map};
use valence_metadata::{
    Cancel, IdentifyInput, IdentifyResult, IdentifyTrackInput, Layers, LyricsQuery, MatchStatus, MergePolicy, MetadataService,
    ReleaseCandidate, infer_loose_cluster, merge_tags,
};

use crate::archive::{Archive, Placed};
use crate::dedupe::{DedupeDecision, ExistingTrack, claim_valence_id, decide, existing_quality, find_youtube_video, format_quality};
use crate::report::{ActionKind, Identified, ImportAction, ImportReport, Rekey, ReportSummary, Reports, Restore, Undo, now_ms};
use crate::source::{CancelToken, SourceError, SourceErrorKind, SourceRelease};

pub type TrashFn = Arc<dyn Fn(&Path) -> valence_core::Result<()> + Send + Sync>;

pub struct PipelineDeps {
    pub env: Arc<Env>,
    pub settings: Arc<Settings>,
    pub library: Arc<Library>,
    pub archive: Arc<Archive>,
    pub reports: Arc<Reports>,
    /// MusicBrainz/AcoustID/LRCLIB; the `metadata.musicbrainz` setting is checked on each run.
    pub metadata: Option<Arc<MetadataService>>,
    pub http: reqwest::blocking::Client,
    pub trash: TrashFn,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewTrack {
    pub index: usize,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rel_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewData {
    pub status: MatchStatus,
    pub score: f64,
    pub candidates: Vec<ReleaseCandidate>,
    pub tracks: Vec<ReviewTrack>,
    /// Set when the import waits on what to do with tracks the library already has, rather than
    /// on which release it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duplicates: Option<DuplicateReview>,
}

/// What to do with an incoming track that matches one already in the library.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DuplicateAction {
    /// Keep the library copy; don't import this file.
    Skip,
    /// Import this file in place of the library copy (it keeps the copy's plays and rating).
    Replace,
    /// Import it as a track of its own, next to the library copy.
    KeepBoth,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateTrack {
    /// Position among the import's readable files (stable across re-runs).
    pub index: usize,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: u64,
    /// Encoded source quality ("lossless:16:44100", "lossy:mp3:320").
    pub quality: String,
    pub explicit: bool,
    pub existing_rel_path: String,
    pub existing_album: String,
    pub existing_quality: String,
    pub existing_explicit: bool,
    pub existing_duration_ms: u64,
    /// What Valence would pick by itself.
    pub suggested: DuplicateAction,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateReview {
    pub tracks: Vec<DuplicateTrack>,
    /// Readable files in the import, duplicates or not.
    pub files: usize,
    /// A version name to suggest ("Clean", "Explicit") when the copies look like two editions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicatePick {
    pub index: usize,
    pub action: DuplicateAction,
}

/// The answer to a [`DuplicateReview`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateChoice {
    pub picks: Vec<DuplicatePick>,
    /// Added to the album title of every imported track ("Album (Clean)"), so a second edition
    /// becomes an album of its own instead of sharing one with the library copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

impl DuplicateChoice {
    fn action(&self, index: usize) -> Option<DuplicateAction> {
        self.picks.iter().find(|p| p.index == index).map(|p| p.action)
    }
    fn version(&self) -> Option<&str> {
        self.version.as_deref().map(str::trim).filter(|v| !v.is_empty())
    }
}

/// Resolution chosen in the Review UI.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewChoice {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_id: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub as_is: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duplicates: Option<DuplicateChoice>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PipelineOutcome {
    Done { report_id: String, summary: ReportSummary },
    Review(ReviewData),
}

pub type PipelineProgress = Arc<dyn Fn(f64, &str) + Send + Sync>;

#[derive(Clone)]
pub struct PipelineOptions {
    pub job_id: String,
    pub cancel: CancelToken,
    pub progress: PipelineProgress,
    pub choice: Option<ReviewChoice>,
    /// Loose imports: park ambiguous matches for review instead of importing as-is.
    pub review_ambiguous: bool,
    /// Ask before skipping or replacing tracks the library already has. Loose imports ask about
    /// every match; downloads only when the copies differ in being explicit (clean vs explicit
    /// editions), since a better copy of the same download should replace the old one by itself.
    pub review_duplicates: bool,
}

const VIDEO_IN_LIBRARY: &str = "This video is already in the library";

struct Prepared {
    index: usize,
    src: PathBuf,
    probe: ProbeResult,
    tags: TrackTags,
    decision: DedupeDecision,
    loudness: Option<Loudness>,
}

fn apply_duplicate_action(action: DuplicateAction, existing: ExistingTrack) -> DedupeDecision {
    match action {
        DuplicateAction::Skip => DedupeDecision::Skip { existing, reason: "You chose to keep the library copy".into() },
        DuplicateAction::Replace => DedupeDecision::Upgrade(existing),
        DuplicateAction::KeepBoth => DedupeDecision::Add,
    }
}

/// "Album" + "Clean" → "Album (Clean)", unless the title already says so.
fn with_version(album: &str, version: &str) -> String {
    if album.to_lowercase().contains(&version.to_lowercase()) { album.to_string() } else { format!("{album} ({version})") }
}

/// `{ ...a, ...b, ... }` over tags: later layers win where they have a value.
pub fn overlay(layers: &[&TrackTags]) -> TrackTags {
    let mut m = Map::new();
    for l in layers {
        m.extend(tags_to_map(l));
    }
    tags_from_map(m)
}

fn single_genre(g: Option<&str>) -> Option<String> {
    let g = g?;
    let first = g.split([';', '/', ',', '|']).next().unwrap_or("").trim();
    Some(clean_text(first)).filter(|s| !s.is_empty())
}

fn ensure_totals(tracks: &mut [Prepared]) {
    let mut by_disc: HashMap<u32, u32> = HashMap::new();
    for t in tracks.iter() {
        let d = t.tags.discnumber.unwrap_or(1);
        let e = by_disc.entry(d).or_default();
        *e = (*e).max(t.tags.tracknumber.unwrap_or(0));
    }
    for t in tracks.iter_mut() {
        if t.tags.tracknumber.is_some_and(|n| n > 0) && t.tags.totaltracks.is_none() {
            t.tags.totaltracks = by_disc.get(&t.tags.discnumber.unwrap_or(1)).copied().filter(|n| *n > 0);
        }
    }
}

/// Most common embedded picture (by size) wins; ties go to the largest.
fn pick_embedded(pics: &[Option<&Artwork>]) -> Option<Artwork> {
    let mut counts: Vec<(usize, &Artwork, usize)> = Vec::new();
    for p in pics.iter().flatten() {
        match counts.iter_mut().find(|c| c.0 == p.data.len()) {
            Some(c) => c.2 += 1,
            None => counts.push((p.data.len(), p, 1)),
        }
    }
    counts.into_iter().max_by(|a, b| a.2.cmp(&b.2).then(a.0.cmp(&b.0))).map(|c| c.1.clone())
}

/// Runs `f` over `items` on up to `n` threads; results in input order. Stops taking new items
/// once cancelled (their results are `None`).
fn pool_map<T: Sync, R: Send>(items: &[T], n: usize, cancel: &CancelToken, f: impl Fn(&T) -> R + Sync) -> Vec<Option<R>> {
    let next = AtomicUsize::new(0);
    let out: Vec<Mutex<Option<R>>> = items.iter().map(|_| Mutex::new(None)).collect();
    std::thread::scope(|s| {
        for _ in 0..n.max(1).min(items.len().max(1)) {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::SeqCst);
                    if i >= items.len() || cancel.is_cancelled() {
                        return;
                    }
                    *out[i].lock() = Some(f(&items[i]));
                }
            });
        }
    });
    out.into_iter().map(Mutex::into_inner).collect()
}

/// Downloads the first URL that gives an image.
pub fn fetch_image(http: &reqwest::blocking::Client, urls: &[String], cancel: &CancelToken) -> Option<Artwork> {
    for url in urls {
        if cancel.is_cancelled() {
            return None;
        }
        let Ok(r) = http.get(url).timeout(std::time::Duration::from_secs(30)).send() else { continue };
        if !r.status().is_success() {
            continue;
        }
        let Ok(data) = r.bytes() else { continue };
        if let Some(mime) = sniff_mime(&data) {
            return Some(Artwork { data: data.to_vec(), mime: mime.into() });
        }
    }
    None
}

fn rel_of(t: &crate::source::SourceTrack) -> String {
    if let Some(r) = t.raw.get("relPath").and_then(Value::as_str) {
        return r.to_string();
    }
    let parts: Vec<String> = t.file.iter().map(|c| c.to_string_lossy().into_owned()).collect();
    parts[parts.len().saturating_sub(2)..].join("/")
}

fn file_ext(p: &Path) -> String {
    p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

fn s(v: &Option<String>) -> Value {
    v.clone().map(Value::String).unwrap_or(Value::Null)
}

/// Everything shared by the placement threads.
struct Shared {
    taken: HashSet<String>,
    placed: Vec<String>,
    actions: Vec<ImportAction>,
    summary: ReportSummary,
    album_rel_dir: Option<String>,
    done: usize,
}

enum PlaceError {
    /// Another device's copy of a YouTube video turned up while this one was being filed.
    Arrived(Box<ExistingTrack>),
    Failed(anyhow::Error),
}

impl<E: Into<anyhow::Error>> From<E> for PlaceError {
    fn from(e: E) -> Self {
        PlaceError::Failed(e.into())
    }
}

pub fn run_pipeline(release: &SourceRelease, deps: &PipelineDeps, opts: &PipelineOptions) -> anyhow::Result<PipelineOutcome> {
    let PipelineDeps { env, settings, library, .. } = deps;
    let cancel = &opts.cancel;
    let progress = |f: f64, m: &str| (opts.progress)(f, m);
    let work_dir = env.staging_dir.join(format!("job-{}", opts.job_id)).join("out");
    std::fs::create_dir_all(&work_dir)?;
    let report_id = uuid::Uuid::new_v4().to_string();
    let is_loose = release.source == SourceKind::Import;
    let mut actions: Vec<ImportAction> = Vec::new();
    let mut summary = ReportSummary {
        added: 0,
        upgraded: 0,
        skipped: 0,
        archived: 0,
        errors: 0,
        identified: if is_loose { Identified::Unmatched } else { Identified::Source },
        release: Some(release.title.clone()),
    };

    // A YouTube import goes by video alone, so a copy never becomes "Title (2)", an upgrade or a
    // re-download on every sync. Another device's copy can reach this folder through Syncthing at
    // any point in the job and the watcher reports it late, so this looks at the folder as well as
    // the index.
    let youtube_video = |tags: &TrackTags| -> Option<String> {
        if release.source == SourceKind::Youtube { tags.youtube_video_id.clone().filter(|v| !v.is_empty()) } else { None }
    };
    let youtube_copy = |tags: &TrackTags, video_id: &str| -> Option<ExistingTrack> {
        let dir = valence_core::library::organizer::rel_dir_for(&env.library_root, tags, &library.template_for(tags));
        let _ = library.index_new_in(&dir);
        find_youtube_video(&library.db().read(), video_id).ok().flatten()
    };

    // 1. Probe.
    progress(0.02, "Reading files");
    let probes = pool_map(&release.tracks, 4, cancel, |t| match probe_file(&t.file, true) {
        Ok(p) => Some(p),
        Err(e) => {
            tracing::warn!("import: unreadable {}: {e}", t.file.display());
            None
        }
    });
    cancel.check()?;
    let mut live: Vec<(usize, &crate::source::SourceTrack, ProbeResult)> = Vec::new();
    for (i, p) in probes.into_iter().enumerate() {
        match p.flatten() {
            Some(p) => live.push((i, &release.tracks[i], p)),
            None => {
                actions.push(
                    ImportAction::new(ActionKind::Error)
                        .with("file", release.tracks[i].file.to_string_lossy().into_owned())
                        .with("error", "Unreadable audio file"),
                );
                summary.errors += 1;
            }
        }
    }
    if live.is_empty() {
        anyhow::bail!("No readable audio files in this release");
    }

    // 2. Layers: source (tidal/bandcamp), existing tags, filename/folder heuristics.
    let source_layers: Vec<Option<TrackTags>> =
        live.iter().map(|(_, t, _)| (!is_loose).then(|| overlay(&[&release.album_tags, &t.tags]))).collect();
    let existing_layers: Vec<TrackTags> =
        live.iter().map(|(_, t, p)| if is_loose { overlay(&[&p.tags, &t.tags]) } else { p.tags.clone() }).collect();
    let rel_paths: Vec<String> = live.iter().map(|(_, t, _)| rel_of(t)).collect();
    let heuristic_layers: Vec<Option<TrackTags>> = if is_loose {
        let files: Vec<LooseFile> = live
            .iter()
            .enumerate()
            .map(|(k, (_, _, p))| LooseFile {
                rel_path: rel_paths[k].clone(),
                tags: existing_layers[k].clone(),
                duration_ms: p.format.duration_ms,
            })
            .collect();
        infer_loose_cluster(&files).into_iter().map(Some).collect()
    } else {
        live.iter().map(|_| None).collect()
    };
    let heur = |k: usize| heuristic_layers.get(k).cloned().flatten().unwrap_or_default();

    // 3. Identify with MusicBrainz.
    let choice = opts.choice.clone().unwrap_or_default();
    let mut ident: Option<IdentifyResult> = None;
    let metadata = deps.metadata.as_ref().filter(|_| settings.get_or("metadata.musicbrainz", true));
    if let Some(meta) = metadata.filter(|_| !release.skip_lookups && !choice.as_is) {
        progress(0.08, "Looking up MusicBrainz");
        let album_tags = if is_loose { overlay(&[&heur(0), &existing_layers[0], &release.album_tags]) } else { release.album_tags.clone() };
        let input = IdentifyInput {
            source: release.source,
            album_tags,
            tracks: live
                .iter()
                .enumerate()
                .map(|(k, (_, t, p))| IdentifyTrackInput {
                    index: k,
                    tags: overlay(&[&heur(k), if is_loose { &existing_layers[k] } else { source_layers[k].as_ref().unwrap_or(&t.tags) }]),
                    duration_ms: p.format.duration_ms,
                    rel_path: Some(rel_paths[k].clone()),
                    file: Some(t.file.clone()),
                    fingerprint: None,
                })
                .collect(),
        };
        let mcancel = Cancel::from(cancel.flag());
        let r = match &choice.release_id {
            Some(id) => meta.apply_release(id, &input),
            None => meta.identify(&input, Some(&mcancel)),
        };
        match r {
            Ok(r) => ident = Some(r),
            Err(e) => {
                cancel.check()?;
                tracing::warn!("import: MusicBrainz lookup failed; continuing with existing metadata: {e}");
            }
        }
        if let Some(id) = &ident
            && is_loose
        {
            summary.identified = if choice.release_id.is_some() {
                Identified::Manual
            } else {
                match id.status {
                    MatchStatus::Auto => Identified::Auto,
                    MatchStatus::Review => Identified::Review,
                    MatchStatus::Unmatched => Identified::Unmatched,
                }
            };
            if id.status == MatchStatus::Review && opts.review_ambiguous && opts.choice.is_none() {
                let pick = |k: usize, f: fn(&TrackTags) -> &Option<String>| {
                    f(&existing_layers[k]).clone().or_else(|| f(&heur(k)).clone()).unwrap_or_default()
                };
                return Ok(PipelineOutcome::Review(ReviewData {
                    status: MatchStatus::Review,
                    score: id.score,
                    candidates: id.candidates.clone(),
                    tracks: live
                        .iter()
                        .enumerate()
                        .map(|(k, (_, _, p))| ReviewTrack {
                            index: k,
                            title: pick(k, |t| &t.title),
                            artist: pick(k, |t| &t.artist),
                            album: pick(k, |t| &t.album),
                            duration_ms: p.format.duration_ms,
                            rel_path: Some(rel_paths[k].clone()),
                        })
                        .collect(),
                    duplicates: None,
                }));
            }
        }
    }
    let mb_confident = ident.as_ref().is_some_and(|i| i.status == MatchStatus::Auto || choice.release_id.is_some());

    // 4. Merge per track.
    let mut prepared: Vec<Prepared> = Vec::new();
    let mut claimed_ids = HashSet::new();
    let dup_choice = choice.duplicates.clone();
    let version = dup_choice.as_ref().and_then(|c| c.version()).map(str::to_string);
    let mut duplicates: Vec<DuplicateTrack> = Vec::new();
    let bandcamp_tags: Vec<GenreVote> = release
        .raw
        .get("tags")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(|n| GenreVote::new(n, None)).collect())
        .unwrap_or_default();
    for (k, (_, t, probe)) in live.iter().enumerate() {
        let mb_tags = ident.as_ref().and_then(|id| {
            let track = id.track_tags.get(k).cloned().flatten();
            if mb_confident || !is_loose {
                Some(overlay(&[&id.album_tags, &track.unwrap_or_default()]))
            } else {
                track.map(|tr| overlay(&[&id.album_tags, &tr]))
            }
        });
        let heuristic = heuristic_layers[k].clone();
        let merged = merge_tags(
            Layers {
                user: None,
                source: source_layers[k].as_ref(),
                mb: mb_tags.as_ref(),
                existing: Some(&existing_layers[k]),
                heuristic: heuristic.as_ref(),
            },
            if is_loose { MergePolicy::MusicbrainzFirst } else { MergePolicy::SourceFirst },
            mb_confident,
        )
        .tags;
        let mut genre = single_genre(merged.genre.as_deref());
        if genre.is_none() && !bandcamp_tags.is_empty() {
            genre = pick_genre(&bandcamp_tags, None);
        }
        if genre.is_none() {
            genre = single_genre(probe.tags.genre.as_deref());
        }
        // Rips carry one fixed genre so players that only read standard tags can still separate them.
        if merged.hq_rip.as_deref().is_some_and(|s| !s.is_empty()) {
            genre = Some(RIP_GENRE.into());
        }
        let own_quality = (!is_loose).then(|| t.tags.source_quality.clone()).flatten().filter(|q| !q.is_empty());
        let mut tags = TrackTags {
            genre,
            rating: probe.tags.rating.or(merged.rating),
            valence_id: probe.tags.valence_id.clone().or(merged.valence_id.clone()).or_else(|| Some(uuid::Uuid::new_v4().to_string())),
            valence_owner: Some(env.device_id.clone()),
            source: Some(release.source),
            source_quality: Some(own_quality.unwrap_or_else(|| encode_source_quality(&format_quality(&probe.format)))),
            ..merged
        };
        if tags.title.as_deref().is_none_or(str::is_empty) {
            let name = rel_paths[k].rsplit('/').next().unwrap_or("");
            let stem = name.rfind('.').map_or(name, |i| &name[..i]);
            tags.title = Some(if stem.is_empty() { "Untitled".into() } else { stem.to_string() });
        }
        let quality = decode_source_quality(tags.source_quality.as_deref()).unwrap_or_else(|| format_quality(&probe.format));
        let mut decision = match youtube_video(&tags) {
            Some(vid) => match youtube_copy(&tags, &vid) {
                Some(copy) => DedupeDecision::Skip { existing: copy, reason: VIDEO_IN_LIBRARY.into() },
                None => DedupeDecision::Add,
            },
            None => decide(&library.db().read(), &tags, probe.format.duration_ms, &quality)?,
        };
        if youtube_video(&tags).is_none()
            && let Some(existing) = decision.existing().cloned()
        {
            match dup_choice.as_ref().map(|c| c.action(k)) {
                Some(Some(action)) => decision = apply_duplicate_action(action, existing),
                Some(None) => {}
                None => {
                    let explicit = tags.explicit.unwrap_or(false);
                    let editions = explicit != existing.explicit;
                    if opts.review_duplicates && (is_loose || editions) {
                        duplicates.push(DuplicateTrack {
                            index: k,
                            title: tags.title.clone().unwrap_or_default(),
                            artist: tags.artist.clone().or(tags.albumartist.clone()).unwrap_or_default(),
                            album: tags.album.clone().unwrap_or_default(),
                            duration_ms: probe.format.duration_ms,
                            quality: encode_source_quality(&quality),
                            explicit,
                            existing_rel_path: existing.rel_path.clone(),
                            existing_album: existing.album.clone(),
                            existing_quality: encode_source_quality(&existing_quality(&existing)),
                            existing_explicit: existing.explicit,
                            existing_duration_ms: existing.duration_ms,
                            suggested: if editions {
                                DuplicateAction::KeepBoth
                            } else if decision.upgrading().is_some() {
                                DuplicateAction::Replace
                            } else {
                                DuplicateAction::Skip
                            },
                        });
                    }
                }
            }
        }
        if let (Some(v), DedupeDecision::Add) = (&version, &decision) {
            tags.album = tags.album.as_deref().filter(|a| !a.trim().is_empty()).map(|a| with_version(a, v));
        }
        if let DedupeDecision::Upgrade(existing) = &decision {
            // A better copy replaces the track rather than starting a new one: it keeps the
            // track's Valence ID (plays, likes and playlists follow on every device) and its rating.
            if existing.valence_id.is_some() {
                tags.valence_id = existing.valence_id.clone();
            }
            if tags.rating.unwrap_or(0) == 0 && existing.rating > 0 {
                tags.rating = Some(existing.rating);
            }
        }
        if !decision.is_skip() {
            let replacing = decision.upgrading().map(|e| e.id);
            tags.valence_id = Some(claim_valence_id(&library.db().read(), tags.valence_id.as_deref(), replacing, &mut claimed_ids));
        }
        prepared.push(Prepared { index: k, src: t.file.clone(), probe: probe.clone(), tags, decision, loudness: None });
    }
    if !duplicates.is_empty() {
        let names = |t: &DuplicateTrack| format!("{} {}", t.album, rel_paths[t.index]).to_lowercase();
        let version = if duplicates.iter().any(|t| t.explicit != t.existing_explicit) {
            Some(if duplicates.iter().any(|t| t.explicit) { "Explicit" } else { "Clean" })
        } else if duplicates.iter().any(|t| names(t).contains("clean")) {
            Some("Clean")
        } else if duplicates.iter().any(|t| names(t).contains("explicit")) {
            Some("Explicit")
        } else {
            None
        };
        return Ok(PipelineOutcome::Review(ReviewData {
            status: ident.as_ref().map_or(MatchStatus::Unmatched, |i| i.status),
            score: ident.as_ref().map_or(0., |i| i.score),
            candidates: Vec::new(),
            tracks: Vec::new(),
            duplicates: Some(DuplicateReview { tracks: duplicates, files: live.len(), version: version.map(str::to_string) }),
        }));
    }
    ensure_totals(&mut prepared);

    // 5. Lyrics (only for tracks being imported).
    for p in &prepared {
        if let DedupeDecision::Skip { existing, reason } = &p.decision {
            actions.push(
                ImportAction::new(ActionKind::Skip)
                    .rel(existing.rel_path.clone())
                    .with("title", s(&p.tags.title))
                    .with("artist", s(&p.tags.artist))
                    .with("reason", reason.clone()),
            );
            summary.skipped += 1;
        }
    }
    if let Some(meta) = deps.metadata.as_ref().filter(|_| !release.skip_lookups && settings.get_or("lyrics.fetch", true)) {
        progress(0.15, "Fetching lyrics");
        let lyrics = pool_map(&prepared, 2, cancel, |p| {
            if p.decision.is_skip() || p.tags.lyrics.as_deref().is_some_and(|l| !l.is_empty()) {
                return None;
            }
            let l = meta.lyrics(&LyricsQuery {
                artist: p.tags.artist.clone().or(p.tags.albumartist.clone()).unwrap_or_default(),
                title: p.tags.title.clone().unwrap_or_default(),
                album: p.tags.album.clone(),
                duration_ms: p.probe.format.duration_ms,
            })?;
            l.synced.or(l.plain).filter(|t| !t.is_empty())
        });
        for (p, l) in prepared.iter_mut().zip(lyrics) {
            if let Some(text) = l.flatten() {
                p.tags.lyrics = Some(text);
            }
        }
    }
    cancel.check()?;

    let todo_count = prepared.iter().filter(|p| !p.decision.is_skip()).count();
    let save = |actions: Vec<ImportAction>, summary: ReportSummary| -> anyhow::Result<PipelineOutcome> {
        report_and_ledger(deps, release, &report_id, &opts.job_id, &summary, actions)?;
        Ok(PipelineOutcome::Done { report_id: report_id.clone(), summary })
    };
    if todo_count == 0 {
        return save(actions, summary);
    }

    // Masters have nowhere to go while the archive drive is away: wait for it before writing anything.
    let profile: ProfileId = settings.get_or("transcode.profile", ProfileId::Mp3_320);
    let needs_master = |p: &Prepared| {
        let plan = plan_for(&p.probe.format, profile, &file_ext(&p.src));
        p.probe.format.lossless && !matches!(plan, TranscodePlan::Encode { profile } if profile.lossless)
    };
    if !deps.archive.accepting() && prepared.iter().any(|p| !p.decision.is_skip() && needs_master(p)) {
        return Err(SourceError::new(SourceErrorKind::ArchiveOffline, "Waiting for the archive drive").into());
    }

    // 6. Artwork.
    progress(0.2, "Artwork");
    let max_art: u32 = settings.get_or("art.maxSize", 2000);
    let source_art = match &release.artwork {
        Some(a) if a.file.is_some() => a.file.as_deref().and_then(load_image),
        Some(a) if a.url.is_some() => {
            let urls: Vec<String> = a.url.iter().chain(a.fallback_urls.iter()).cloned().collect();
            fetch_image(&deps.http, &urls, cancel)
        }
        _ => None,
    };
    let embedded_art = pick_embedded(&prepared.iter().map(|p| p.probe.picture.as_ref()).collect::<Vec<_>>());
    let mut original = source_art.clone();
    if original.is_none() || (is_loose && mb_confident) {
        let caa = match &ident {
            Some(id) if !id.cover_art_urls.is_empty() && (mb_confident || original.is_none()) => {
                fetch_image(&deps.http, &id.cover_art_urls, cancel)
            }
            _ => None,
        };
        original = pick_best(&[original, caa, embedded_art.clone()]);
    }
    let original = original.or(embedded_art);
    let embed_art = original.as_ref().map(|o| embeddable(o, max_art, 90).unwrap_or_else(|_| o.clone()));
    cancel.check()?;

    // 7. Loudness (on the source; ReplayGain differences vs. the transcode are negligible).
    let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    let concurrency = cpus.saturating_sub(2).clamp(1, 8);
    if settings.get_or("import.replaygain", true) {
        progress(0.25, "Measuring loudness");
        let flag = cancel.flag();
        let l = pool_map(&prepared, concurrency, cancel, |p| measure_loudness(&p.src, Some(flag.clone())).ok().flatten());
        for (p, l) in prepared.iter_mut().zip(l) {
            p.loudness = l.flatten();
        }
        let all: Vec<Loudness> = prepared.iter().filter_map(|p| p.loudness).collect();
        let album = album_gain(&all);
        for p in prepared.iter_mut().filter(|p| !p.decision.is_skip()) {
            let Some(l) = &p.loudness else { continue };
            let (gain, peak) = track_gain(l);
            p.tags.replaygain_track_gain = Some(gain);
            p.tags.replaygain_track_peak = Some(peak);
            if let Some((g, pk)) = album {
                p.tags.replaygain_album_gain = Some(g);
                p.tags.replaygain_album_peak = Some(pk);
            }
        }
    }
    cancel.check()?;

    // 8. Transcode/copy, tag, archive, place.
    let todo: Vec<&Prepared> = prepared.iter().filter(|p| !p.decision.is_skip()).collect();
    let shared = Mutex::new(Shared { taken: HashSet::new(), placed: Vec::new(), actions, summary, album_rel_dir: None, done: 0 });
    let write_opts = WriteOptions { artwork: ArtworkChange::Set(embed_art.clone()), clean: true };
    let flag = cancel.flag();
    pool_map(&todo, concurrency, cancel, |p| {
        let p = *p;
        let r =
            place_one(deps, p, profile, &work_dir, &report_id, &write_opts, &shared, &flag, &youtube_video, &youtube_copy, &needs_master);
        let mut sh = shared.lock();
        match r {
            Ok(()) => {}
            Err(PlaceError::Arrived(existing)) => {
                sh.summary.skipped += 1;
                sh.actions.push(
                    ImportAction::new(ActionKind::Skip)
                        .rel(existing.rel_path)
                        .with("title", s(&p.tags.title))
                        .with("artist", s(&p.tags.artist))
                        .with("reason", VIDEO_IN_LIBRARY),
                );
            }
            Err(PlaceError::Failed(e)) => {
                if !cancel.is_cancelled() {
                    sh.summary.errors += 1;
                    sh.actions.push(
                        ImportAction::new(ActionKind::Error)
                            .with("title", s(&p.tags.title))
                            .with("file", p.src.to_string_lossy().into_owned())
                            .with("error", e.to_string()),
                    );
                    tracing::error!("import: failed {}: {e:#}", p.src.display());
                }
            }
        }
        sh.done += 1;
        let done = sh.done;
        drop(sh);
        progress(0.3 + 0.65 * (done as f64 / todo.len() as f64), &format!("Imported {done} of {}", todo.len()));
    });
    cancel.check()?;
    let Shared { placed, mut actions, summary, album_rel_dir, .. } = shared.into_inner();

    // 9. Original art + extras to the archive album folder.
    if let (Some(dir), Some(orig)) = (&album_rel_dir, &original) {
        let resized = embed_art.as_ref().is_none_or(|e| e.data != orig.data);
        if resized || settings.get_or("art.archiveOriginals", true) {
            let rel = format!("{dir}/cover-original.{}", ext_for_mime(&orig.mime));
            if let Ok(Some(r)) = deps.archive.put_buffer(&orig.data, &rel, &work_dir) {
                actions.push(archive_action(&r, "cover"));
            }
        }
    }
    if let Some(dir) = &album_rel_dir {
        for x in &release.extras {
            let name = x.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let r = (|| -> anyhow::Result<Placed> {
                let ext = x.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
                let tmp = work_dir.join(format!("extra-{}{ext}", &uuid::Uuid::new_v4().simple().to_string()[..6]));
                std::fs::copy(x, &tmp)?;
                deps.archive.put(&tmp, &format!("{dir}/extras/{name}"))
            })();
            match r {
                Ok(r) => actions.push(archive_action(&r, "extra")),
                Err(e) => tracing::warn!("import: extra not archived: {e}"),
            }
        }
    }

    // 10. Index, report, ledger.
    progress(0.97, "Indexing");
    if !placed.is_empty() {
        library.index_paths(&placed)?;
    }
    let out = save(actions, summary);
    let _ = std::fs::remove_dir_all(&work_dir);
    progress(1., "Done");
    out
}

fn archive_action(r: &Placed, kind: &str) -> ImportAction {
    ImportAction::new(ActionKind::Archive)
        .rel(r.rel.clone())
        .with("where", serde_json::to_value(r.where_).unwrap_or(Value::Null))
        .with("kind", kind)
        .undo(Undo { remove_archive: Some(r.clone()), ..Default::default() })
}

#[allow(clippy::too_many_arguments)]
fn place_one(
    deps: &PipelineDeps,
    p: &Prepared,
    profile: ProfileId,
    work_dir: &Path,
    report_id: &str,
    write_opts: &WriteOptions,
    shared: &Mutex<Shared>,
    flag: &Arc<std::sync::atomic::AtomicBool>,
    youtube_video: &(dyn Fn(&TrackTags) -> Option<String> + Sync),
    youtube_copy: &(dyn Fn(&TrackTags, &str) -> Option<ExistingTrack> + Sync),
    needs_master: &(dyn Fn(&Prepared) -> bool + Sync),
) -> Result<(), PlaceError> {
    let env = &deps.env;
    let library = &deps.library;
    let n = format!("{:03}", p.index);
    let fmt = &p.probe.format;
    let plan = plan_for(fmt, profile, &file_ext(&p.src));
    let stop_if_arrived = || -> Result<(), PlaceError> {
        match youtube_video(&p.tags).and_then(|v| youtube_copy(&p.tags, &v)) {
            Some(copy) => Err(PlaceError::Arrived(Box::new(copy))),
            None => Ok(()),
        }
    };

    // Library file.
    let ext = match &plan {
        TranscodePlan::Encode { profile } => profile.ext.to_string(),
        TranscodePlan::Copy { ext } => ext.clone(),
    };
    let out = work_dir.join(format!("{n}.{ext}"));
    match &plan {
        TranscodePlan::Encode { profile } => encode(&p.src, &out, profile, fmt, Some(flag.clone()))?,
        TranscodePlan::Copy { .. } => {
            std::fs::copy(&p.src, &out)?;
        }
    }
    write_tags(&out, &p.tags, write_opts)?;

    // Lossless master to the archive.
    let template = library.template_for(&p.tags);
    stop_if_arrived()?;
    let upgrading = p.decision.upgrading();
    let lib_rel = {
        let mut sh = shared.lock();
        // fold_key: the file being upgraded may be spelled with another case or Unicode normalization.
        let is_self = |r: &str| upgrading.is_some_and(|e| fold_key(r) == fold_key(&e.rel_path));
        let rel = choose_rel_path(&env.library_root, &p.tags, &ext, &template, &is_self, &sh.taken);
        sh.taken.insert(fold_key(&rel));
        rel
    };
    let mut archived: Option<Placed> = None;
    if needs_master(p) {
        let master = work_dir.join(format!("{n}.master.flac"));
        if fmt.codec == "flac" {
            std::fs::copy(&p.src, &master)?;
        } else {
            to_flac_master(&p.src, &master, Some(flag.clone()))?;
        }
        write_tags(&master, &p.tags, write_opts)?;
        let stem = lib_rel.rfind('.').map_or(lib_rel.as_str(), |i| &lib_rel[..i]);
        let r = deps.archive.put(&master, &format!("{stem}.flac"))?;
        let mut sh = shared.lock();
        sh.actions.push(
            ImportAction::new(ActionKind::Archive)
                .rel(r.rel.clone())
                .with("where", serde_json::to_value(r.where_).unwrap_or(Value::Null))
                .with("title", s(&p.tags.title)),
        );
        sh.summary.archived += 1;
        archived = Some(r);
    }

    // Upgrade: vault + trash the old file first so the new one can take its path.
    let mut restore: Option<Restore> = None;
    if let Some(old) = upgrading {
        let old_abs = to_abs(&env.library_root, &old.rel_path);
        let vault = deps.reports.vault(report_id, &old_abs)?;
        restore = Some(Restore { vault: vault.to_string_lossy().into_owned(), rel_path: old.rel_path.clone() });
        (deps.trash)(&old_abs)?;
        library.remove_from_index(&old.rel_path)?;
    }
    let arrived: Mutex<Option<ExistingTrack>> = Mutex::new(None);
    let mut rechoose = || -> valence_core::Result<String> {
        if let Err(PlaceError::Arrived(e)) = stop_if_arrived() {
            *arrived.lock() = Some(*e);
            return Err(valence_core::Error::Invalid(VIDEO_IN_LIBRARY.into()));
        }
        let mut sh = shared.lock();
        let rel = choose_rel_path(&env.library_root, &p.tags, &ext, &template, &|_| false, &sh.taken);
        sh.taken.insert(fold_key(&rel));
        Ok(rel)
    };
    let final_rel = match place_file(&out, &env.library_root, &lib_rel, Some(&mut rechoose), true) {
        Ok(r) => r.rel_path,
        Err(e) => {
            if let Some(r) = &restore {
                let _ = place_file(Path::new(&r.vault), &env.library_root, &r.rel_path, None, false);
            }
            if let Some(a) = arrived.into_inner() {
                return Err(PlaceError::Arrived(Box::new(a)));
            }
            return Err(e.into());
        }
    };
    let quality = s(&p.tags.source_quality);
    let mut sh = shared.lock();
    sh.placed.push(final_rel.clone());
    if sh.album_rel_dir.is_none() {
        sh.album_rel_dir = Some(final_rel.rfind('/').map_or(String::new(), |i| final_rel[..i].to_string()));
    }
    match upgrading {
        Some(old) => {
            sh.summary.upgraded += 1;
            // Playlists point at paths, and the better copy may sit at a new one (another extension).
            if final_rel != old.rel_path {
                let _ = library.path_moved(&old.rel_path, &final_rel);
            }
            // A track without a Valence ID kept its plays and like under its path; move them to the ID.
            let rekey = match (&old.valence_id, &p.tags.valence_id) {
                (None, Some(to)) => Some(Rekey { from: format!("path:{}", old.rel_path), to: to.clone() }),
                _ => None,
            };
            if let Some(k) = &rekey {
                let _ = library.rekey_track(&k.from, &k.to);
            }
            sh.actions.push(
                ImportAction::new(ActionKind::Upgrade)
                    .rel(final_rel.clone())
                    .with("title", s(&p.tags.title))
                    .with("artist", s(&p.tags.artist))
                    .with("quality", quality)
                    .with("replaced", old.rel_path.clone())
                    .with("oldQuality", s(&old.source_quality))
                    .undo(Undo { remove_library: Some(final_rel), remove_archive: archived, restore, rekey }),
            );
        }
        None => {
            sh.summary.added += 1;
            sh.actions.push(
                ImportAction::new(ActionKind::Add)
                    .rel(final_rel.clone())
                    .with("title", s(&p.tags.title))
                    .with("artist", s(&p.tags.artist))
                    .with("quality", quality)
                    .undo(Undo { remove_library: Some(final_rel), remove_archive: archived, ..Default::default() }),
            );
        }
    }
    Ok(())
}

fn report_and_ledger(
    deps: &PipelineDeps,
    release: &SourceRelease,
    report_id: &str,
    job_id: &str,
    summary: &ReportSummary,
    actions: Vec<ImportAction>,
) -> anyhow::Result<()> {
    let source = crate::queue::source_str(release.source);
    for a in &actions {
        if !matches!(a.kind, ActionKind::Add | ActionKind::Upgrade) {
            continue;
        }
        let mut ev = Map::new();
        ev.insert("op".into(), Value::String(if a.kind == ActionKind::Add { "add" } else { "upgrade" }.into()));
        ev.insert("rel".into(), a.rel_path.clone().map(Value::String).unwrap_or(Value::Null));
        ev.insert("keys".into(), serde_json::to_value(&release.release_keys)?);
        ev.insert("report".into(), Value::String(report_id.into()));
        if let Some(q) = a.detail.get("quality") {
            ev.insert("q".into(), q.clone());
        }
        if let Err(e) = deps.library.append_log("ledger", ev) {
            tracing::warn!("import: ledger write failed: {e}");
        }
    }
    deps.reports.save(&ImportReport {
        id: report_id.into(),
        job_id: Some(job_id.into()),
        title: release.title.clone(),
        source,
        created_at: now_ms(),
        summary: summary.clone(),
        actions,
        undone_at: None,
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn genre_takes_the_first_of_a_list() {
        assert_eq!(single_genre(Some("Rock; Pop")).as_deref(), Some("Rock"));
        assert_eq!(single_genre(Some(" / ")), None);
    }

    #[test]
    fn totals_fill_per_disc() {
        let mk = |d, n| Prepared {
            index: 0,
            src: PathBuf::new(),
            probe: ProbeResult::default(),
            tags: TrackTags { discnumber: Some(d), tracknumber: Some(n), ..Default::default() },
            decision: DedupeDecision::Add,
            loudness: None,
        };
        let mut v = vec![mk(1, 1), mk(1, 3), mk(2, 1)];
        ensure_totals(&mut v);
        assert_eq!(v.iter().map(|p| p.tags.totaltracks).collect::<Vec<_>>(), [Some(3), Some(3), Some(1)]);
    }

    #[test]
    fn overlay_keeps_earlier_values_unless_overridden() {
        let a = TrackTags { title: Some("A".into()), album: Some("X".into()), ..Default::default() };
        let b = TrackTags { title: Some("B".into()), ..Default::default() };
        let o = overlay(&[&a, &b]);
        assert_eq!((o.title.as_deref(), o.album.as_deref()), (Some("B"), Some("X")));
    }
}
