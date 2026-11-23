//! Pure playback policy helpers: volume curve, ReplayGain, smart crossfade, balance, prefs, sleep
//! timer (port of `src/renderer/audio/policy.ts`).

use serde_json::Value;

use crate::types::{PlaybackPrefs, QueueItem, RgMode, SleepRequest, SleepTimer};

pub fn clamp(x: f64, lo: f64, hi: f64) -> f64 {
    hi.min(lo.max(x))
}

pub fn db_to_gain(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

/// JavaScript's `Math.round`: halves round toward +infinity (Rust's `round` goes away from zero).
pub fn js_round(x: f64) -> f64 {
    (x + 0.5).floor()
}

/// Perceptual volume (0..1) -> linear gain; cubic gives ~-60 dB at 10% and -18 dB at 50%.
pub fn volume_to_gain(v: f64) -> f64 {
    let x = clamp(if v.is_finite() { v } else { 0.0 }, 0.0, 1.0);
    x * x * x
}

/// ReplayGain as a linear factor, clamped by the peak so the result never clips.
pub fn rg_gain(item: Option<&QueueItem>, mode: RgMode, album_context: bool) -> f64 {
    let Some(item) = item else { return 1.0 };
    let rg = item.replay_gain();
    if rg.is_empty() || mode == RgMode::Off {
        return 1.0;
    }
    let album = mode == RgMode::Album || (mode == RgMode::Auto && album_context);
    let (gain, peak) = if album {
        (rg.album_gain.or(rg.track_gain), rg.album_peak.or(rg.track_peak))
    } else {
        (rg.track_gain.or(rg.album_gain), rg.track_peak.or(rg.album_peak))
    };
    let Some(gain) = gain.filter(|g| g.is_finite()) else { return 1.0 };
    let mut g = db_to_gain(clamp(gain, -24.0, 24.0));
    if let Some(p) = peak.filter(|p| *p > 0.0) {
        g = g.min(1.0 / p);
    }
    g
}

/// `b` directly follows `a` on the same album (next track, or first track of the next disc).
pub fn is_album_continuation(a: Option<&QueueItem>, b: Option<&QueueItem>) -> bool {
    let (Some(a), Some(b)) = (a, b) else { return false };
    if a.album_key().is_none() || a.album_key() != b.album_key() {
        return false;
    }
    let (Some(at), Some(bt)) = (a.track.track_no, b.track.track_no) else { return false };
    let ad = a.track.disc_no.unwrap_or(1);
    let bd = b.track.disc_no.unwrap_or(1);
    (bd == ad && bt == at + 1) || (bd == ad + 1 && bt == 1)
}

/// Smart crossfade: none between consecutive album tracks (gapless) or when repeating a track.
pub fn crossfade_sec_for(a: Option<&QueueItem>, b: Option<&QueueItem>, sec: f64) -> f64 {
    let (Some(ai), Some(bi)) = (a, b) else { return 0.0 };
    if sec.is_nan() || sec <= 0.0 || ai.id() == bi.id() || is_album_continuation(a, b) {
        return 0.0;
    }
    sec
}

/// Balance in [-1, 1] -> [left, right] gains: the far channel is attenuated, the near one stays
/// at unity.
pub fn balance_gains(balance: f64) -> [f64; 2] {
    let b = clamp(if balance.is_finite() { balance } else { 0.0 }, -1.0, 1.0);
    [if b > 0.0 { 1.0 - b } else { 1.0 }, if b < 0.0 { 1.0 + b } else { 1.0 }]
}

// ---- preferences ------------------------------------------------------------------------------

pub const DEFAULT_PREFS: PlaybackPrefs =
    PlaybackPrefs { autoplay: true, sleep_fade: true, mono: false, balance: 0.0, fade_ms: 120, prev_restart_ms: 3000 };

/// Shared settings keys (and defaults) of the playback preferences the Player follows live.
pub mod settings_keys {
    pub const AUTOPLAY: &str = "playback.autoplay";
    pub const SLEEP_FADE: &str = "playback.sleepFade";
    pub const MONO: &str = "playback.mono";
    pub const BALANCE: &str = "playback.balance";
    pub const FADE_PAUSE_MS: &str = "playback.fadePauseMs";
    pub const PREV_RESTART_SEC: &str = "playback.prevRestartSec";
    pub const GLOBAL_MEDIA_KEYS: &str = "playback.globalMediaKeys";
}

fn num_of(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) if !s.trim().is_empty() => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

/// Coerces untrusted preference values (settings files, JSON) into range. Keys are the
/// `PlaybackPrefs` field names in camelCase; missing or junk values keep `base`.
pub fn normalize_prefs(p: &serde_json::Map<String, Value>, base: &PlaybackPrefs) -> PlaybackPrefs {
    let boolean = |k: &str, d: bool| p.get(k).and_then(Value::as_bool).unwrap_or(d);
    let num =
        |k: &str, lo: f64, hi: f64, d: f64| p.get(k).and_then(num_of).filter(|n| n.is_finite()).map(|n| clamp(n, lo, hi)).unwrap_or(d);
    PlaybackPrefs {
        autoplay: boolean("autoplay", base.autoplay),
        sleep_fade: boolean("sleepFade", base.sleep_fade),
        mono: boolean("mono", base.mono),
        balance: num("balance", -1.0, 1.0, base.balance),
        fade_ms: js_round(num("fadeMs", 0.0, 2000.0, base.fade_ms as f64)) as u32,
        prev_restart_ms: js_round(num("prevRestartMs", 0.0, 60_000.0, base.prev_restart_ms as f64)) as u32,
    }
}

impl PlaybackPrefs {
    /// Reads the preferences from shared Settings by the TS keys (`readPrefs` in
    /// `src/renderer/state/player.ts`). `get` returns the stored JSON value, or None when unset.
    pub fn from_settings(get: impl Fn(&str) -> Option<Value>) -> PlaybackPrefs {
        use settings_keys as k;
        // Number(v) in the TS: strings parse (empty -> 0), booleans are 0/1, null is 0.
        let js_number = |v: Option<Value>, fallback: f64| -> Value {
            match v {
                None => Value::from(fallback),
                Some(Value::Number(n)) => Value::Number(n),
                Some(Value::String(s)) if s.trim().is_empty() => Value::from(0.0),
                Some(Value::String(s)) => s.trim().parse::<f64>().map(Value::from).unwrap_or(Value::Null),
                Some(Value::Bool(b)) => Value::from(if b { 1.0 } else { 0.0 }),
                Some(Value::Null) => Value::from(0.0),
                Some(_) => Value::Null,
            }
        };
        let mut m = serde_json::Map::new();
        m.insert("autoplay".into(), Value::Bool(get(k::AUTOPLAY) != Some(Value::Bool(false))));
        m.insert("sleepFade".into(), Value::Bool(get(k::SLEEP_FADE) != Some(Value::Bool(false))));
        m.insert("mono".into(), Value::Bool(get(k::MONO) == Some(Value::Bool(true))));
        m.insert("balance".into(), js_number(get(k::BALANCE), 0.0));
        m.insert("fadeMs".into(), js_number(get(k::FADE_PAUSE_MS), 120.0));
        let prev = js_number(get(k::PREV_RESTART_SEC), 3.0);
        m.insert("prevRestartMs".into(), prev.as_f64().map(|s| Value::from(s * 1000.0)).unwrap_or(Value::Null));
        normalize_prefs(&m, &DEFAULT_PREFS)
    }
}

// ---- album boundaries / sleep timer -----------------------------------------------------------

fn norm(s: &str) -> String {
    s.trim().to_lowercase()
}

/// Same album: by album key when either has one, else by album title.
pub fn same_album(a: Option<&QueueItem>, b: Option<&QueueItem>) -> bool {
    let (Some(a), Some(b)) = (a, b) else { return false };
    if a.album_key().is_some() || b.album_key().is_some() {
        return a.album_key() == b.album_key();
    }
    let na = norm(&a.track.album);
    !na.is_empty() && na == norm(&b.track.album)
}

/// Where the next item comes from (`PlayQueue::peek_from`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NextFrom {
    Repeat,
    UpNext,
    Context,
    Wrap,
    Continuation,
}

/// An album sleep timer ends between `cur` and `next`: the album changes, the context ends or
/// wraps, or a track repeats.
pub fn album_ends_between(cur: Option<&QueueItem>, next: Option<&QueueItem>, from: Option<NextFrom>) -> bool {
    match (cur, next, from) {
        (Some(_), Some(_), Some(NextFrom::UpNext | NextFrom::Context)) => !same_album(cur, next),
        _ => true,
    }
}

pub const SLEEP_FADE_MS: f64 = 20_000.0;

/// Validates a sleep timer request; a time request starts now from `minutes`.
pub fn normalize_sleep(req: SleepRequest, now: i64) -> SleepTimer {
    match req {
        SleepRequest::Off => SleepTimer::Off,
        SleepRequest::Track => SleepTimer::Track,
        SleepRequest::Album => SleepTimer::Album,
        SleepRequest::Minutes(m) => normalize_time(None, Some(m), now),
        SleepRequest::EndsAt(e) => normalize_time(Some(e as f64), None, now),
    }
}

/// The TS `normalizeSleep` for `{ mode: 'time', endsAt?, minutes? }`.
pub fn normalize_time(ends_at: Option<f64>, minutes: Option<f64>, now: i64) -> SleepTimer {
    let minutes = minutes.filter(|m| m.is_finite() && *m > 0.0);
    let ends = match (ends_at.filter(|e| e.is_finite()), minutes) {
        (Some(e), _) => e,
        (None, Some(m)) => now as f64 + m * 60_000.0,
        _ => return SleepTimer::Off,
    };
    if ends <= now as f64 {
        return SleepTimer::Off;
    }
    SleepTimer::Time { ends_at: ends as i64, minutes: minutes.unwrap_or_else(|| js_round((ends - now as f64) / 60_000.0)) }
}

/// One breakpoint of a sleep fade: reach `gain` at `at` ms from now.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FadePoint {
    pub at: f64,
    pub gain: f64,
}

/// Gain breakpoints (ms from now) for a timed sleep fade: unity until the last `window_ms`, then
/// down the volume curve to 0 at `remaining_ms`. The first point settles from whatever level is
/// current. Each is a linear ramp from the previous point.
pub fn sleep_fade_plan(remaining_ms: f64, window_ms: f64, steps: u32, settle_ms: f64) -> Vec<FadePoint> {
    let rem = remaining_ms.max(0.0);
    let g = |left: f64| if left >= window_ms { 1.0 } else { volume_to_gain(left.max(0.0) / window_ms) };
    let settle = settle_ms.min(rem);
    let mut pts = vec![FadePoint { at: settle, gain: g(rem - settle) }];
    for k in 0..=steps {
        let left = window_ms * (1.0 - k as f64 / steps as f64);
        let at = rem - left;
        if at > settle {
            pts.push(FadePoint { at, gain: g(left) });
        }
    }
    pts
}

/// `sleep_fade_plan` with the TS defaults (20 s window, 24 steps, 250 ms settle).
pub fn sleep_fade_plan_default(remaining_ms: f64) -> Vec<FadePoint> {
    sleep_fade_plan(remaining_ms, SLEEP_FADE_MS, 24, 250.0)
}

#[cfg(test)]
mod tests {
    // Port of tests/unit/audio-policy.test.ts.
    use super::*;
    use crate::types::QueueItem;
    use serde_json::json;
    use valence_core::model::TrackRow;

    fn item(id: i64, album_id: Option<i64>, album: &str) -> QueueItem {
        QueueItem::new(
            TrackRow {
                id,
                title: id.to_string(),
                artist: "A".into(),
                album: album.into(),
                album_id,
                duration_ms: 180_000,
                ..Default::default()
            },
            format!("/m/{id}.flac"),
        )
    }

    fn close(a: f64, b: f64, eps: f64) -> bool {
        (a - b).abs() < eps
    }

    #[test]
    fn balance_is_unity_at_center() {
        assert_eq!(balance_gains(0.0), [1.0, 1.0]);
    }

    #[test]
    fn balance_attenuates_only_the_far_channel() {
        assert_eq!(balance_gains(-1.0), [1.0, 0.0]);
        assert_eq!(balance_gains(1.0), [0.0, 1.0]);
        let [l, r] = balance_gains(0.25);
        assert!(close(l, 0.75, 1e-9));
        assert_eq!(r, 1.0);
        let [l2, r2] = balance_gains(-0.5);
        assert_eq!(l2, 1.0);
        assert!(close(r2, 0.5, 1e-9));
    }

    #[test]
    fn balance_clamps_junk() {
        assert_eq!(balance_gains(5.0), [0.0, 1.0]);
        assert_eq!(balance_gains(-5.0), [1.0, 0.0]);
        assert_eq!(balance_gains(f64::NAN), [1.0, 1.0]);
    }

    #[test]
    fn prefs_fill_defaults() {
        assert_eq!(normalize_prefs(&serde_json::Map::new(), &DEFAULT_PREFS), DEFAULT_PREFS);
        assert_eq!(
            DEFAULT_PREFS,
            PlaybackPrefs { autoplay: true, sleep_fade: true, mono: false, balance: 0.0, fade_ms: 120, prev_restart_ms: 3000 }
        );
    }

    #[test]
    fn prefs_clamp_round_and_ignore_junk() {
        let m = json!({ "balance": 3, "fadeMs": "87.6", "prevRestartMs": -10, "mono": "yes", "autoplay": false });
        let p = normalize_prefs(m.as_object().unwrap(), &DEFAULT_PREFS);
        assert_eq!(p.balance, 1.0);
        assert_eq!(p.fade_ms, 88);
        assert_eq!(p.prev_restart_ms, 0);
        assert!(!p.mono);
        assert!(!p.autoplay);
        assert_eq!(normalize_prefs(json!({ "fadeMs": 99999 }).as_object().unwrap(), &DEFAULT_PREFS).fade_ms, 2000);
        assert_eq!(normalize_prefs(json!({ "balance": "" }).as_object().unwrap(), &DEFAULT_PREFS).balance, 0.0);
        assert_eq!(normalize_prefs(json!({ "balance": "abc" }).as_object().unwrap(), &DEFAULT_PREFS).balance, 0.0);
    }

    #[test]
    fn prefs_keep_base_for_missing_keys() {
        let base = PlaybackPrefs { mono: true, balance: -0.4, ..DEFAULT_PREFS };
        assert_eq!(normalize_prefs(json!({ "fadeMs": 0 }).as_object().unwrap(), &base), PlaybackPrefs { fade_ms: 0, ..base });
    }

    #[test]
    fn prefs_from_settings_keys() {
        let p = PlaybackPrefs::from_settings(|k| match k {
            "playback.autoplay" => Some(json!(false)),
            "playback.mono" => Some(json!(true)),
            "playback.balance" => Some(json!("-0.5")),
            "playback.fadePauseMs" => Some(json!(250)),
            "playback.prevRestartSec" => Some(json!(5)),
            _ => None,
        });
        assert_eq!(p, PlaybackPrefs { autoplay: false, sleep_fade: true, mono: true, balance: -0.5, fade_ms: 250, prev_restart_ms: 5000 });
        assert_eq!(PlaybackPrefs::from_settings(|_| None), DEFAULT_PREFS);
    }

    #[test]
    fn same_album_by_key_else_title() {
        let a1 = item(1, Some(1), "One");
        let a2 = item(2, Some(1), "One");
        let b1 = item(3, Some(2), "One");
        assert!(same_album(Some(&a1), Some(&a2)));
        assert!(!same_album(Some(&a1), Some(&b1)));
        assert!(!same_album(Some(&a1), Some(&item(9, None, "One"))));
        assert!(same_album(Some(&item(8, None, " one ")), Some(&item(9, None, "One"))));
        assert!(!same_album(Some(&item(8, None, "")), Some(&item(9, None, ""))));
        assert!(!same_album(Some(&a1), None));
    }

    #[test]
    fn album_ends_on_change_end_wrap_continuation_or_repeat() {
        let a1 = item(1, Some(1), "One");
        let a2 = item(2, Some(1), "One");
        let b1 = item(3, Some(2), "One");
        assert!(!album_ends_between(Some(&a1), Some(&a2), Some(NextFrom::Context)));
        assert!(!album_ends_between(Some(&a1), Some(&a2), Some(NextFrom::UpNext)));
        assert!(album_ends_between(Some(&a1), Some(&b1), Some(NextFrom::Context)));
        assert!(album_ends_between(Some(&a1), None, None));
        assert!(album_ends_between(Some(&a1), Some(&a2), Some(NextFrom::Wrap)));
        assert!(album_ends_between(Some(&a1), Some(&a2), Some(NextFrom::Continuation)));
        assert!(album_ends_between(Some(&a1), Some(&a1), Some(NextFrom::Repeat)));
    }

    #[test]
    fn sleep_passes_track_and_album() {
        let now = 1_000_000;
        assert_eq!(normalize_sleep(SleepRequest::Track, now), SleepTimer::Track);
        assert_eq!(normalize_sleep(SleepRequest::Album, now), SleepTimer::Album);
        assert_eq!(normalize_sleep(SleepRequest::Off, now), SleepTimer::Off);
    }

    #[test]
    fn sleep_time_from_minutes_or_ends_at() {
        let now = 1_000_000;
        assert_eq!(normalize_time(None, Some(15.0), now), SleepTimer::Time { ends_at: now + 15 * 60_000, minutes: 15.0 });
        assert_eq!(normalize_time(Some((now + 60_000) as f64), Some(30.0), now), SleepTimer::Time { ends_at: now + 60_000, minutes: 30.0 });
        assert_eq!(
            normalize_time(Some((now + 10 * 60_000) as f64), None, now),
            SleepTimer::Time { ends_at: now + 10 * 60_000, minutes: 10.0 }
        );
        assert_eq!(normalize_time(Some((now - 1) as f64), Some(5.0), now), SleepTimer::Off);
        assert_eq!(normalize_time(None, Some(0.0), now), SleepTimer::Off);
        assert_eq!(normalize_time(None, None, now), SleepTimer::Off);
    }

    #[test]
    fn sleep_fade_holds_then_falls() {
        let rem = 5.0 * 60_000.0;
        let plan = sleep_fade_plan_default(rem);
        assert_eq!(plan[0], FadePoint { at: 250.0, gain: 1.0 });
        assert_eq!(*plan.last().unwrap(), FadePoint { at: rem, gain: 0.0 });
        for w in plan.windows(2) {
            assert!(w[1].at > w[0].at);
            assert!(w[1].gain <= w[0].gain);
        }
        let start = plan.iter().find(|p| p.at >= rem - SLEEP_FADE_MS).unwrap();
        assert_eq!(start.at, rem - SLEEP_FADE_MS);
        assert_eq!(start.gain, 1.0);
        let mid = plan.iter().find(|p| p.at == rem - SLEEP_FADE_MS / 2.0).unwrap();
        assert!(close(mid.gain, volume_to_gain(0.5), 1e-9));
    }

    #[test]
    fn sleep_fade_starts_partway_down() {
        let plan = sleep_fade_plan_default(10_000.0);
        assert_eq!(plan[0].at, 250.0);
        assert!(close(plan[0].gain, volume_to_gain((10_000.0 - 250.0) / SLEEP_FADE_MS), 1e-9));
        assert_eq!(*plan.last().unwrap(), FadePoint { at: 10_000.0, gain: 0.0 });
        for w in plan.windows(2) {
            assert!(w[1].gain <= w[0].gain);
        }
    }

    #[test]
    fn sleep_fade_straight_to_silence() {
        assert_eq!(sleep_fade_plan_default(100.0), vec![FadePoint { at: 100.0, gain: 0.0 }]);
        assert_eq!(sleep_fade_plan_default(-5.0), vec![FadePoint { at: 0.0, gain: 0.0 }]);
    }

    #[test]
    fn rg_gain_modes_and_peak_clamp() {
        let mut it = item(1, Some(1), "X");
        assert_eq!(rg_gain(Some(&it), RgMode::Auto, true), 1.0);
        it.track.rg_track_gain = Some(-6.0);
        it.track.rg_album_gain = Some(3.0);
        it.track.rg_album_peak = Some(0.9);
        assert!(close(rg_gain(Some(&it), RgMode::Track, true), db_to_gain(-6.0), 1e-12));
        // album gain +3 dB would clip a 0.9 peak: clamped to 1/0.9
        assert!(close(rg_gain(Some(&it), RgMode::Album, false), 1.0 / 0.9, 1e-12));
        assert!(close(rg_gain(Some(&it), RgMode::Auto, true), 1.0 / 0.9, 1e-12));
        assert!(close(rg_gain(Some(&it), RgMode::Auto, false), db_to_gain(-6.0), 1e-12));
        assert_eq!(rg_gain(Some(&it), RgMode::Off, true), 1.0);
        assert_eq!(rg_gain(None, RgMode::Track, false), 1.0);
    }

    #[test]
    fn smart_crossfade() {
        let mut a = item(1, Some(7), "X");
        a.track.track_no = Some(3);
        let mut b = item(2, Some(7), "X");
        b.track.track_no = Some(4);
        assert_eq!(crossfade_sec_for(Some(&a), Some(&b), 5.0), 0.0);
        b.track.track_no = Some(1);
        b.track.disc_no = Some(2);
        assert_eq!(crossfade_sec_for(Some(&a), Some(&b), 5.0), 0.0);
        b.track.disc_no = Some(1);
        assert_eq!(crossfade_sec_for(Some(&a), Some(&b), 5.0), 5.0);
        assert_eq!(crossfade_sec_for(Some(&a), Some(&a), 5.0), 0.0);
        assert_eq!(crossfade_sec_for(Some(&a), None, 5.0), 0.0);
    }
}
