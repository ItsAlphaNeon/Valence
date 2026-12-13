//! The Player end to end: control thread, engine and a null sink running at 8× real time.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::Receiver;
use parking_lot::Mutex;
use valence_audio::{LibraryBridge, Player, PlayerConfig, PlayerEvent, QueueItem, QueueSource, RepeatMode, SleepRequest, SourceKind};

const SPEED: f64 = 8.0;

fn album(ff: &Path, dir: &Path, n: usize, secs: f64) -> Vec<QueueItem> {
    (0..n)
        .map(|i| {
            let p = common::gen_tone(ff, &dir.join(format!("{i}.flac")), common::Fmt::Flac48, secs, 300.0 + 100.0 * i as f64);
            common::item_in_album(i as i64 + 1, &p, (secs * 1000.0) as u64, 7, i as u32 + 1)
        })
        .collect()
}

fn config(dir: &Path) -> PlayerConfig {
    PlayerConfig {
        state_file: Some(dir.join("player.json")),
        null_output: Some((48000, SPEED)),
        ffmpeg: common::ffmpeg(),
        rng_seed: Some(1),
        ..PlayerConfig::default()
    }
}

/// Collects events until `pred` matches one (or times out).
fn wait_for(rx: &Receiver<PlayerEvent>, seen: &mut Vec<PlayerEvent>, secs: u64, pred: impl Fn(&PlayerEvent) -> bool) -> PlayerEvent {
    let t0 = Instant::now();
    loop {
        let left = Duration::from_secs(secs).saturating_sub(t0.elapsed());
        let ev = rx.recv_timeout(left).unwrap_or_else(|_| panic!("timed out; saw {} events", seen.len()));
        seen.push(ev.clone());
        if pred(&ev) {
            return ev;
        }
    }
}

fn wait_state(p: &Player, secs: u64, pred: impl Fn(&valence_audio::PlayerState) -> bool) {
    let t0 = Instant::now();
    while !pred(&p.state()) {
        assert!(t0.elapsed() < Duration::from_secs(secs), "state never matched: {:?}", p.state());
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn plays_an_album_through_logging_each_play() {
    let ff = need_ffmpeg!();
    let dir = tempfile::tempdir().unwrap();
    let items = album(&ff, dir.path(), 3, 1.5);
    let p = Player::new(config(dir.path()));
    let rx = p.subscribe();
    let mut seen = Vec::new();
    p.play_queue(items, 0, Some(QueueSource::new(SourceKind::Album).with_id("7")));
    wait_for(&rx, &mut seen, 20, |e| matches!(e, PlayerEvent::Ended));
    let tracks: Vec<i64> =
        seen.iter().filter_map(|e| if let PlayerEvent::TrackChanged(Some(i)) = e { Some(i.id()) } else { None }).collect();
    assert_eq!(tracks, vec![1, 2, 3]);
    let played: Vec<(i64, bool)> =
        seen.iter().filter_map(|e| if let PlayerEvent::Played(l) = e { Some((l.item.id(), l.completed)) } else { None }).collect();
    assert_eq!(played, vec![(1, true), (2, true), (3, true)]);
    for e in &seen {
        if let PlayerEvent::Played(l) = e {
            assert!(l.played_ms >= 1300 && l.played_ms <= 1600, "listened {} ms", l.played_ms);
        }
    }
    let s = p.state();
    assert!(!s.playing);
    assert!(seen.iter().any(|e| matches!(e, PlayerEvent::Position { .. })));
    assert!(!seen.iter().any(|e| matches!(e, PlayerEvent::Error { .. })));
}

#[test]
fn skips_are_logged_and_controls_update_state() {
    let ff = need_ffmpeg!();
    let dir = tempfile::tempdir().unwrap();
    let items = album(&ff, dir.path(), 4, 20.0);
    let p = Player::new(config(dir.path()));
    let rx = p.subscribe();
    let mut seen = Vec::new();
    p.play_queue(items.clone(), 1, None);
    wait_state(&p, 10, |s| s.playing && !s.buffering && s.position_ms > 300);
    assert_eq!(p.state().current.as_ref().unwrap().id(), 2);
    p.next();
    wait_for(&rx, &mut seen, 10, |e| matches!(e, PlayerEvent::Skipped(l) if l.item.id() == 2));
    wait_state(&p, 10, |s| s.current.as_ref().is_some_and(|c| c.id() == 3) && s.playing);
    // seek, and the frame clock follows
    p.seek(10_000);
    wait_state(&p, 10, |s| s.position_ms >= 10_000 && s.position_ms < 15_000 && !s.buffering);
    let pos = p.position_ms();
    assert!((10_000..15_000).contains(&pos), "position {pos}");
    // previous restarts after 3 s
    p.prev();
    wait_state(&p, 10, |s| s.position_ms < 3000 && s.current.as_ref().is_some_and(|c| c.id() == 3));
    p.prev();
    wait_state(&p, 10, |s| s.current.as_ref().is_some_and(|c| c.id() == 2));
    p.set_shuffle(true);
    p.set_repeat(RepeatMode::All);
    p.set_volume(0.5);
    wait_state(&p, 5, |s| s.shuffle && s.repeat == RepeatMode::All && s.volume == 0.5);
    p.cycle_repeat();
    wait_state(&p, 5, |s| s.repeat == RepeatMode::One);
    p.pause();
    wait_state(&p, 5, |s| !s.playing);
    // the pause fades out over prefs.fade_ms (120 ms of audio) before the clock stops
    std::thread::sleep(Duration::from_millis(100));
    let a = p.position_ms();
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(p.position_ms(), a, "position moved while paused");
    p.play();
    wait_state(&p, 5, |s| s.playing);
    // queue edits
    p.add_to_queue(vec![items[0].clone()]);
    wait_state(&p, 5, |s| s.queue.up_next.len() == 1);
    p.command(valence_audio::PlayerCommand::ClearUpNext);
    wait_state(&p, 5, |s| s.queue.up_next.is_empty());
}

#[test]
fn settings_and_the_queue_survive_a_restart() {
    let ff = need_ffmpeg!();
    let dir = tempfile::tempdir().unwrap();
    let items = album(&ff, dir.path(), 3, 30.0);
    {
        let p = Player::new(config(dir.path()));
        p.set_volume(0.3);
        p.command(valence_audio::PlayerCommand::SetRgMode(valence_audio::RgMode::Track));
        p.command(valence_audio::PlayerCommand::SetEqPreset(valence_audio::EqPreset::Rock));
        p.play_queue(items.clone(), 1, Some(QueueSource::new(SourceKind::Album).with_id("7")));
        wait_state(&p, 10, |s| s.playing && s.position_ms > 2000);
        p.shutdown();
    }
    let text = std::fs::read_to_string(dir.path().join("player.json")).unwrap();
    assert!(text.contains("valence.player.volume") && text.contains("valence.player.resume"), "{text}");

    struct Lib(Vec<QueueItem>);
    impl LibraryBridge for Lib {
        fn items(&self, ids: &[i64]) -> Vec<QueueItem> {
            ids.iter().filter_map(|id| self.0.iter().find(|i| i.id() == *id).cloned()).collect()
        }
        fn similar(&self, _: &[i64], _: &[i64], _: usize) -> Vec<i64> {
            Vec::new()
        }
    }
    let p = Player::new(PlayerConfig { bridge: Some(Arc::new(Lib(items.clone()))), ..config(dir.path()) });
    wait_state(&p, 10, |s| s.current.is_some());
    let s = p.state();
    assert_eq!(s.volume, 0.3);
    assert_eq!(s.rg_mode, valence_audio::RgMode::Track);
    assert_eq!(s.eq.preset, valence_audio::EqPreset::Rock);
    assert_eq!(s.current.as_ref().unwrap().id(), 2);
    assert!(!s.playing, "a restored queue waits for play");
    assert!(s.position_ms >= 2000, "resumed at {}", s.position_ms);
    assert_eq!(s.queue.context.source, Some(QueueSource::new(SourceKind::Album).with_id("7")));
    p.play();
    wait_state(&p, 10, |s| s.playing && s.position_ms > s.position_ms.min(2000) + 200);
}

#[test]
fn autoplay_continues_with_similar_tracks() {
    let ff = need_ffmpeg!();
    let dir = tempfile::tempdir().unwrap();
    let items = album(&ff, dir.path(), 4, 1.0);
    struct Lib {
        items: Vec<QueueItem>,
        asked: Mutex<Vec<(Vec<i64>, Vec<i64>)>>,
    }
    impl LibraryBridge for Lib {
        fn items(&self, ids: &[i64]) -> Vec<QueueItem> {
            ids.iter().filter_map(|id| self.items.iter().find(|i| i.id() == *id).cloned()).collect()
        }
        fn similar(&self, seed: &[i64], exclude: &[i64], _: usize) -> Vec<i64> {
            self.asked.lock().push((seed.to_vec(), exclude.to_vec()));
            vec![3, 4]
        }
    }
    let lib = Arc::new(Lib { items: items.clone(), asked: Mutex::new(Vec::new()) });
    let p = Player::new(PlayerConfig { bridge: Some(lib.clone()), restore: false, ..config(dir.path()) });
    let rx = p.subscribe();
    let mut seen = Vec::new();
    p.play_queue(items[..2].to_vec(), 0, None);
    wait_for(&rx, &mut seen, 20, |e| matches!(e, PlayerEvent::TrackChanged(Some(i)) if i.id() == 4));
    let asked = lib.asked.lock().clone();
    assert!(!asked.is_empty());
    assert_eq!(asked[0].0, vec![1]);
    assert!(asked[0].1.contains(&1) && asked[0].1.contains(&2));
    assert_eq!(p.state().queue.context.source.as_ref().map(|s| s.kind), Some(SourceKind::Autoplay));
}

#[test]
fn sleep_timer_and_stop_after_current_pause_at_the_boundary() {
    let ff = need_ffmpeg!();
    let dir = tempfile::tempdir().unwrap();
    let items = album(&ff, dir.path(), 3, 1.0);
    let p = Player::new(config(dir.path()));
    p.play_queue(items.clone(), 0, None);
    p.set_sleep_timer(SleepRequest::Track);
    wait_state(&p, 10, |s| s.current.as_ref().is_some_and(|c| c.id() == 2) && !s.playing);
    assert_eq!(p.state().sleep, valence_audio::SleepTimer::Off);
    p.set_stop_after_current(true);
    p.play();
    wait_state(&p, 10, |s| s.current.as_ref().is_some_and(|c| c.id() == 3) && !s.playing && !s.stop_after_current);
    // a timed sleep timer pauses (after its fade)
    p.play_queue(items, 0, None);
    p.set_sleep_timer(SleepRequest::Minutes(0.003));
    wait_state(&p, 10, |s| !s.playing && s.sleep == valence_audio::SleepTimer::Off);
}

#[test]
fn bad_files_are_reported_and_skipped() {
    let ff = need_ffmpeg!();
    let dir = tempfile::tempdir().unwrap();
    let mut items = album(&ff, dir.path(), 2, 1.0);
    let bad = dir.path().join("broken.flac");
    std::fs::write(&bad, b"not audio at all").unwrap();
    items.insert(1, common::item_in_album(99, &bad, 1000, 7, 9));
    let p = Player::new(config(dir.path()));
    let rx = p.subscribe();
    let mut seen = Vec::new();
    p.play_queue(items, 0, None);
    wait_for(&rx, &mut seen, 20, |e| matches!(e, PlayerEvent::Ended));
    assert!(seen.iter().any(|e| matches!(e, PlayerEvent::Error { item: Some(i), .. } if i.id() == 99)));
    let tracks: Vec<i64> =
        seen.iter().filter_map(|e| if let PlayerEvent::TrackChanged(Some(i)) = e { Some(i.id()) } else { None }).collect();
    assert!(tracks.contains(&2), "played on past the broken file: {tracks:?}");
}

#[allow(dead_code)]
fn unused(_: PathBuf) {}
