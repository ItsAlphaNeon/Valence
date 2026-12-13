//! A real loose import, start to finish: a folder of WAV files goes through the queue and the
//! pipeline (transcode, tags, archive masters, report, index), then Undo takes it back out.
//! Needs ffmpeg (skipped when none is installed); MusicBrainz and lyrics are switched off, so no
//! network is used.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use valence_core::{Core, EnvOptions};
use valence_import::pipeline::{DuplicateAction, DuplicateChoice, DuplicatePick, ReviewChoice};
use valence_import::queue::JobStatus;
use valence_import::service::ImportService;

/// One second of a 440 Hz tone, 16-bit stereo 44.1 kHz.
fn write_wav(path: &Path, seconds: f32) {
    let rate = 44_100u32;
    let n = (rate as f32 * seconds) as u32;
    let mut data = Vec::with_capacity(n as usize * 4);
    for i in 0..n {
        let s = ((i as f32 / rate as f32 * 440. * std::f32::consts::TAU).sin() * 8000.) as i16;
        data.extend_from_slice(&s.to_le_bytes());
        data.extend_from_slice(&s.to_le_bytes());
    }
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 4).to_le_bytes());
    out.extend_from_slice(&4u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&data);
    std::fs::write(path, out).unwrap();
}

#[test]
fn folder_import_places_tags_archives_and_undoes() {
    if valence_core::platform::binaries::ffmpeg_path().is_none() {
        eprintln!("skipped: no ffmpeg");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let lib = tmp.path().join("Music");
    let src = tmp.path().join("drop").join("Test Artist - Test Album");
    std::fs::create_dir_all(&src).unwrap();
    write_wav(&src.join("01 - First Song.wav"), 1.5);
    write_wav(&src.join("02 - Second Song.wav"), 2.0);

    let core = Core::open_idle(EnvOptions {
        library_root: Some(lib.clone()),
        data_dir: Some(tmp.path().join("data")),
        archive_dir: Some(tmp.path().join("archive")),
        inbox_dir: Some(tmp.path().join("inbox")),
        device_id: Some("test-device".into()),
        app_version: Some("0.0.0".into()),
    })
    .unwrap();
    for (k, v) in [("metadata.musicbrainz", false), ("lyrics.fetch", false), ("import.inbox", false)] {
        core.settings.set(k, Value::Bool(v)).unwrap();
    }
    let meta = Arc::new(valence_metadata::MetadataService::new(Default::default()));
    let del: valence_import::pipeline::TrashFn = Arc::new(|p: &Path| Ok(std::fs::remove_file(p)?));
    let svc = ImportService::new(core.env.clone(), core.settings.clone(), core.library.clone(), meta, del);

    let ids = svc.import_paths(&[src.parent().unwrap().to_path_buf()]).unwrap();
    assert_eq!(ids.len(), 1, "one album, one job");
    svc.queue.idle(Duration::from_millis(100));

    let job = svc.queue.get(&ids[0]).unwrap();
    assert_eq!(job.status, JobStatus::Done, "job: {job:?}");
    let report = svc.report(job.report_id.as_deref().unwrap()).unwrap();
    assert_eq!((report.summary.added, report.summary.errors, report.summary.archived), (2, 0, 2), "{report:#?}");

    // Library files are MP3s (default profile), tagged, with ReplayGain, and indexed.
    let added: Vec<String> =
        report.actions.iter().filter(|a| a.kind == valence_import::report::ActionKind::Add).filter_map(|a| a.rel_path.clone()).collect();
    for rel in &added {
        assert!(rel.ends_with(".mp3"), "{rel}");
        let probe = valence_core::tags::probe_file(&lib.join(rel), false).unwrap();
        assert!(probe.tags.valence_id.is_some());
        assert_eq!(probe.tags.valence_owner.as_deref(), Some("test-device"));
        assert!(probe.tags.replaygain_track_gain.is_some());
        assert!(probe.tags.source_quality.as_deref().is_some_and(|q| q.starts_with("lossless:16:44100")));
    }
    assert_eq!(core.library.stats().unwrap().tracks, 2);
    // Lossless masters went to the archive as FLAC, beside the library layout.
    let masters: Vec<_> = walk(&tmp.path().join("archive")).into_iter().filter(|p| p.ends_with(".flac")).collect();
    assert_eq!(masters.len(), 2, "{masters:?}");

    // Importing the same files again stops to ask what to do with the copies.
    let again = svc.import_paths(&[src.parent().unwrap().to_path_buf()]).unwrap();
    svc.queue.idle(Duration::from_millis(100));
    let j2 = svc.queue.get(&again[0]).unwrap();
    assert!(j2.release_keys == job.release_keys);
    assert_eq!(j2.status, JobStatus::Review, "job: {j2:?}");
    let dups = j2.review.as_ref().and_then(|r| r.data.duplicates.clone()).expect("a duplicates question");
    assert_eq!((dups.tracks.len(), dups.files), (2, 2), "{dups:#?}");
    assert!(dups.tracks.iter().all(|t| t.suggested == DuplicateAction::Skip), "same quality: skip by default");

    // Keep the library's first song; add the second as a separate "Clean" edition.
    let picks = vec![
        DuplicatePick { index: dups.tracks[0].index, action: DuplicateAction::Skip },
        DuplicatePick { index: dups.tracks[1].index, action: DuplicateAction::KeepBoth },
    ];
    svc.resolve_review(
        &j2.id,
        ReviewChoice { duplicates: Some(DuplicateChoice { picks, version: Some("Clean".into()) }), ..Default::default() },
    );
    svc.queue.idle(Duration::from_millis(100));
    let j2 = svc.queue.get(&again[0]).unwrap();
    assert_eq!(j2.status, JobStatus::Done, "job: {j2:?}");
    let r2 = svc.report(j2.report_id.as_deref().unwrap()).unwrap();
    assert_eq!((r2.summary.added, r2.summary.skipped), (1, 1), "{r2:#?}");
    let kept = r2.actions.iter().find(|a| a.kind == valence_import::report::ActionKind::Add).and_then(|a| a.rel_path.clone()).unwrap();
    let probe = valence_core::tags::probe_file(&lib.join(&kept), false).unwrap();
    assert!(probe.tags.album.as_deref().is_some_and(|a| a.ends_with(" (Clean)")), "{kept}: {:?}", probe.tags.album);
    assert_eq!(core.library.stats().unwrap().tracks, 3);
    assert!(svc.undo(&r2.id).unwrap().errors.is_empty());

    // Undo removes the files from the library, the archive and the index.
    let out = svc.undo(&report.id).unwrap();
    assert!(out.errors.is_empty(), "{:?}", out.errors);
    for rel in &added {
        assert!(!lib.join(rel).exists());
    }
    assert_eq!(core.library.stats().unwrap().tracks, 0);
    assert!(walk(&tmp.path().join("archive")).iter().all(|p| !p.ends_with(".flac")));
    // The originals were only read.
    assert!(src.join("01 - First Song.wav").exists());
    svc.stop();
}

fn walk(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            if e.path().is_dir() {
                out.extend(walk(&e.path()));
            } else {
                out.push(e.path().to_string_lossy().into_owned());
            }
        }
    }
    out
}
