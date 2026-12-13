//! OS media controls: Windows SMTC, Linux MPRIS, macOS Now Playing via `souvlaki` (port of
//! `src/renderer/audio/media-session.ts`). Shows title, artist, album, artwork and position, and
//! turns the overlay's / media keys' play, pause, next, previous, stop and seek into player
//! commands.

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{Sender, bounded, select};
use souvlaki::{MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig, SeekDirection};

use crate::player::{Player, PlayerCommand, WeakPlayer};
use crate::types::{PlayerEvent, PlayerState, QueueItem};

/// Finds a track's cover as an image file (e.g. `Library::art_path(hash, 512)`).
pub type ArtResolver = Arc<dyn Fn(&QueueItem) -> Option<PathBuf> + Send + Sync>;

pub struct MediaSessionConfig {
    /// The main window (required on Windows: SMTC attaches to a window).
    pub hwnd: Option<*mut c_void>,
    pub display_name: String,
    /// D-Bus name (Linux), e.g. "valence".
    pub dbus_name: String,
    pub art: Option<ArtResolver>,
}

/// How far the shown position may drift before it is corrected (the TS used 1.5 s).
const DRIFT_SEC: f64 = 1.5;
/// Seek step for the overlay's skip buttons (Media Session's default seekOffset).
const SEEK_STEP_MS: i64 = 10_000;

/// A running media-controls bridge; stops when dropped.
pub struct MediaSession {
    stop: Option<Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl MediaSession {
    /// Registers with the OS and starts mirroring `player`.
    pub fn start(player: &Player, cfg: MediaSessionConfig) -> Result<MediaSession, String> {
        let weak = player.downgrade();
        let events = player.subscribe();
        let (stop_tx, stop_rx) = bounded::<()>(1);
        let (ready_tx, ready_rx) = bounded::<Result<(), String>>(1);
        // Raw window handles aren't Send; the address is all SMTC needs.
        let hwnd = cfg.hwnd.map(|h| h as usize);
        let (name, dbus, art) = (cfg.display_name, cfg.dbus_name, cfg.art);
        let thread = std::thread::Builder::new()
            .name("valence-media-session".into())
            .spawn(move || {
                let config = PlatformConfig { display_name: &name, dbus_name: &dbus, hwnd: hwnd.map(|h| h as *mut c_void) };
                if cfg!(windows) && hwnd.is_none() {
                    let _ = ready_tx.send(Err("media controls need the main window handle".into()));
                    return;
                }
                let mut controls = match MediaControls::new(config) {
                    Ok(c) => c,
                    Err(e) => {
                        let _ = ready_tx.send(Err(format!("{e:?}")));
                        return;
                    }
                };
                let cmd_player = weak.clone();
                if let Err(e) = controls.attach(move |ev| handle_event(&cmd_player, ev)) {
                    let _ = ready_tx.send(Err(format!("{e:?}")));
                    return;
                }
                let _ = ready_tx.send(Ok(()));
                let mut bridge = Bridge { controls, art, key: None, last: None };
                if let Some(p) = weak.upgrade() {
                    bridge.update(&p.state());
                }
                loop {
                    select! {
                        recv(stop_rx) -> _ => break,
                        recv(events) -> ev => match ev {
                            Ok(PlayerEvent::State(s)) => bridge.update(&s),
                            Ok(_) => {}
                            Err(_) => break,
                        },
                    }
                }
                let _ = bridge.controls.set_playback(MediaPlayback::Stopped);
                let _ = bridge.controls.detach();
            })
            .map_err(|e| e.to_string())?;
        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => Ok(MediaSession { stop: Some(stop_tx), thread: Some(thread) }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => Err("media controls did not start".into()),
        }
    }

    pub fn stop(self) {}
}

impl Drop for MediaSession {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn handle_event(p: &WeakPlayer, ev: MediaControlEvent) {
    let c = match ev {
        MediaControlEvent::Play => PlayerCommand::Play,
        MediaControlEvent::Pause => PlayerCommand::Pause,
        MediaControlEvent::Toggle => PlayerCommand::Toggle,
        MediaControlEvent::Next => PlayerCommand::Next,
        MediaControlEvent::Previous => PlayerCommand::Prev,
        MediaControlEvent::Stop => PlayerCommand::Stop,
        MediaControlEvent::Seek(SeekDirection::Forward) => PlayerCommand::SeekBy(SEEK_STEP_MS),
        MediaControlEvent::Seek(SeekDirection::Backward) => PlayerCommand::SeekBy(-SEEK_STEP_MS),
        MediaControlEvent::SeekBy(dir, d) => {
            let ms = d.as_millis() as i64;
            PlayerCommand::SeekBy(if dir == SeekDirection::Forward { ms } else { -ms })
        }
        MediaControlEvent::SetPosition(MediaPosition(d)) => PlayerCommand::Seek(d.as_millis() as u64),
        MediaControlEvent::SetVolume(v) => PlayerCommand::SetVolume(v as f32),
        MediaControlEvent::SetShuffle(on) => PlayerCommand::SetShuffle(on),
        _ => return,
    };
    p.command(c);
}

struct Shown {
    pos: f64,
    dur: f64,
    playing: bool,
    at: Instant,
}

struct Bridge {
    controls: MediaControls,
    art: Option<ArtResolver>,
    key: Option<(i64, String, String, String, Option<String>)>,
    last: Option<Shown>,
}

impl Bridge {
    fn update(&mut self, s: &PlayerState) {
        let item = s.current.as_deref();
        let key = item.map(|i| (i.id(), i.track.title.clone(), i.track.artist.clone(), i.track.album.clone(), i.track.art_hash.clone()));
        if key != self.key {
            self.key = key;
            self.last = None;
            if let Some(i) = item {
                let cover = self.art.as_ref().and_then(|f| f(i)).filter(|p| p.exists()).map(|p| format!("file://{}", p.display()));
                let dur = if s.duration_ms > 0 { s.duration_ms } else { i.duration_ms() };
                let meta = MediaMetadata {
                    title: Some(&i.track.title),
                    artist: Some(&i.track.artist),
                    album: Some(&i.track.album),
                    cover_url: cover.as_deref(),
                    duration: (dur > 0).then(|| Duration::from_millis(dur)),
                };
                if let Err(e) = self.controls.set_metadata(meta) {
                    tracing::debug!("media controls metadata: {e:?}");
                }
            }
        }
        let Some(_) = item else {
            let _ = self.controls.set_playback(MediaPlayback::Stopped);
            return;
        };
        let dur = s.duration_ms as f64 / 1000.0;
        let pos = (s.position_ms as f64 / 1000.0).clamp(0.0, if dur > 0.0 { dur } else { f64::MAX });
        // Only correct the shown position when it drifted or the state changed, like the TS.
        if let Some(l) = &self.last {
            let expected = if l.playing { l.pos + l.at.elapsed().as_secs_f64() } else { l.pos };
            if l.playing == s.playing && (l.dur - dur).abs() < 0.01 && (expected - pos).abs() < DRIFT_SEC {
                return;
            }
        }
        self.last = Some(Shown { pos, dur, playing: s.playing, at: Instant::now() });
        let progress = Some(MediaPosition(Duration::from_secs_f64(pos)));
        let pb = if s.playing { MediaPlayback::Playing { progress } } else { MediaPlayback::Paused { progress } };
        if let Err(e) = self.controls.set_playback(pb) {
            tracing::debug!("media controls playback: {e:?}");
        }
    }
}
