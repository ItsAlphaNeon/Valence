//! Discord Rich Presence: "Listening to `<title>`" with artist, album and elapsed/remaining time
//! (port of `src/main/integrations/discord.ts`). Uses Valence's own Discord application unless
//! Settings → Discord names another; off unless `discord.enabled`. Updates are debounced (Discord
//! allows ~5 per 20 s) and the activity is cleared while paused.

use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, select, unbounded};
use discord_rich_presence::activity::{Activity, ActivityType, Assets, StatusDisplayType, Timestamps};
use discord_rich_presence::{DiscordIpc, DiscordIpcClient};
use serde_json::Value;

use crate::player::Player;
use crate::types::{PlayerEvent, PlayerState, QueueItem};

const RETRY: Duration = Duration::from_secs(30);
const DEBOUNCE: Duration = Duration::from_millis(1500);
/// A jump bigger than the ~250 ms between state updates allows is a seek.
const SEEK_JUMP_MS: i64 = 3000;

pub const KEY_ENABLED: &str = "discord.enabled";
pub const KEY_CLIENT_ID: &str = "discord.clientId";
/// Valence's own Discord application (a public ID, used when the setting is blank).
pub const DEFAULT_CLIENT_ID: &str = "1573183579163459594";

/// A public https URL for a track's cover (Discord can't load local files), or None.
pub type PublicArtUrl = Arc<dyn Fn(&QueueItem) -> Option<String> + Send + Sync>;

#[derive(Clone, Default)]
pub struct DiscordConfig {
    pub enabled: bool,
    pub client_id: String,
    pub public_art_url: Option<PublicArtUrl>,
}

impl DiscordConfig {
    /// Reads `discord.enabled` and `discord.clientId` from shared settings; a blank ID means
    /// Valence's own application.
    pub fn from_settings(get: impl Fn(&str) -> Option<Value>) -> DiscordConfig {
        let id = get(KEY_CLIENT_ID).and_then(|v| v.as_str().map(|s| s.trim().to_string())).unwrap_or_default();
        DiscordConfig {
            enabled: get(KEY_ENABLED).and_then(|v| v.as_bool()).unwrap_or(false),
            client_id: if id.is_empty() { DEFAULT_CLIENT_ID.to_string() } else { id },
            public_art_url: None,
        }
    }

    /// On only with a plausible client ID (a Discord snowflake).
    fn on(&self) -> bool {
        self.enabled && (15..=25).contains(&self.client_id.len()) && self.client_id.bytes().all(|b| b.is_ascii_digit())
    }
}

enum Msg {
    Config(DiscordConfig),
    Stop,
}

/// The presence updater; stops (and clears the activity) when dropped.
pub struct Discord {
    tx: Sender<Msg>,
    thread: Option<JoinHandle<()>>,
}

impl Discord {
    pub fn start(player: &Player, cfg: DiscordConfig) -> Discord {
        let (tx, rx) = unbounded();
        let events = player.subscribe();
        let first = player.state();
        let thread = std::thread::Builder::new()
            .name("valence-discord".into())
            .spawn(move || {
                Worker { cfg, client: None, retry_at: None, debounce_at: None, last_key: String::new(), state: Some(first), prev: None }
                    .run(rx, events)
            })
            .ok();
        Discord { tx, thread }
    }

    /// New settings (the app calls this when a `discord.*` key changes): reconnects.
    pub fn set_config(&self, cfg: DiscordConfig) {
        let _ = self.tx.send(Msg::Config(cfg));
    }
}

impl Drop for Discord {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Stop);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

struct Worker {
    cfg: DiscordConfig,
    client: Option<DiscordIpcClient>,
    retry_at: Option<Instant>,
    debounce_at: Option<Instant>,
    last_key: String,
    state: Option<Arc<PlayerState>>,
    prev: Option<Arc<PlayerState>>,
}

impl Worker {
    fn run(mut self, rx: Receiver<Msg>, events: Receiver<PlayerEvent>) {
        self.connect();
        loop {
            let deadline = [self.retry_at, self.debounce_at].into_iter().flatten().min();
            let wait = deadline.map_or(Duration::from_secs(3600), |d| d.saturating_duration_since(Instant::now()));
            select! {
                recv(rx) -> m => match m {
                    Ok(Msg::Config(c)) => {
                        self.disconnect();
                        self.cfg = c;
                        self.connect();
                    }
                    Ok(Msg::Stop) | Err(_) => break,
                },
                recv(events) -> ev => match ev {
                    Ok(PlayerEvent::State(s)) => self.on_state(s),
                    Ok(_) => {}
                    Err(_) => break,
                },
                default(wait) => {}
            }
            let now = Instant::now();
            if self.retry_at.is_some_and(|t| now >= t) {
                self.retry_at = None;
                self.connect();
            }
            if self.debounce_at.is_some_and(|t| now >= t) {
                self.debounce_at = None;
                self.update();
            }
        }
        self.disconnect();
    }

    fn connect(&mut self) {
        if !self.cfg.on() || self.client.is_some() {
            return;
        }
        let mut c = DiscordIpcClient::new(&self.cfg.client_id);
        match c.connect() {
            Ok(()) => {
                self.client = Some(c);
                self.last_key.clear();
                self.push();
            }
            // Discord isn't running (or the client ID is wrong); try again later.
            Err(_) => self.retry_at = Some(Instant::now() + RETRY),
        }
    }

    fn disconnect(&mut self) {
        self.retry_at = None;
        self.last_key.clear();
        if let Some(mut c) = self.client.take() {
            let _ = c.clear_activity();
            let _ = c.close();
        }
    }

    fn push(&mut self) {
        if self.debounce_at.is_none() {
            self.debounce_at = Some(Instant::now() + DEBOUNCE);
        }
    }

    fn on_state(&mut self, s: Arc<PlayerState>) {
        let prev = self.state.replace(s.clone());
        self.prev = prev;
        if self.client.is_none() {
            return;
        }
        let p = self.prev.as_deref();
        let changed = s.current.as_ref().map(|c| c.id()) != p.and_then(|p| p.current.as_ref().map(|c| c.id()))
            || Some(s.playing) != p.map(|p| p.playing)
            || p.is_some_and(|p| (s.position_ms as i64 - p.position_ms as i64).abs() > SEEK_JUMP_MS);
        if changed {
            self.push();
        }
    }

    fn update(&mut self) {
        let Some(s) = self.state.clone() else { return };
        let Some(client) = self.client.as_mut() else { return };
        let result = match s.current.as_deref().filter(|_| s.playing) {
            None => {
                if self.last_key == "clear" {
                    return;
                }
                self.last_key = "clear".into();
                client.clear_activity()
            }
            Some(c) => {
                let now = chrono_ms();
                let start = now - s.position_ms as i64;
                // Rounded so tiny position drift doesn't count as a change.
                let key = format!("{}|{}", c.id(), (start as f64 / 2000.0).round());
                if key == self.last_key {
                    return;
                }
                self.last_key = key;
                let dur = if s.duration_ms > 0 { s.duration_ms } else { c.duration_ms() } as i64;
                let art = self.cfg.public_art_url.as_ref().and_then(|f| f(c));
                let large = art.unwrap_or_else(|| "valence".into());
                let album = if c.track.album.trim().is_empty() { &c.track.title } else { &c.track.album };
                let mut ts = Timestamps::new().start(start);
                if dur > 0 {
                    ts = ts.end(start + dur);
                }
                let activity = Activity::new()
                    .activity_type(ActivityType::Listening)
                    // the member list shows the song title
                    .status_display_type(StatusDisplayType::Details)
                    .details(clip(&c.track.title))
                    .state(clip(&c.track.artist))
                    .assets(Assets::new().large_image(large).large_text(clip(album)))
                    .timestamps(ts);
                client.set_activity(activity)
            }
        };
        if result.is_err() {
            // The pipe broke (Discord quit): reconnect later.
            self.client = None;
            self.last_key.clear();
            self.retry_at = Some(Instant::now() + RETRY);
        }
    }
}

fn chrono_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Discord rejects activity strings shorter than 2 or longer than 128 characters.
pub fn clip(s: &str) -> String {
    let t = s.trim();
    let n = t.chars().count();
    if n < 2 {
        return format!("{t}  ").chars().take(2).collect();
    }
    if n > 128 {
        let mut out: String = t.chars().take(127).collect();
        out.push('…');
        return out;
    }
    t.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn clips_to_discords_limits() {
        assert_eq!(clip(""), "  ");
        assert_eq!(clip("a"), "a ");
        assert_eq!(clip("  ok "), "ok");
        let long = "x".repeat(200);
        let c = clip(&long);
        assert_eq!(c.chars().count(), 128);
        assert!(c.ends_with('…'));
    }

    #[test]
    fn config_needs_a_snowflake() {
        let c = DiscordConfig::from_settings(|k| match k {
            KEY_ENABLED => Some(json!(true)),
            KEY_CLIENT_ID => Some(json!(" 123456789012345678 ")),
            _ => None,
        });
        assert!(c.on());
        assert!(!DiscordConfig { client_id: "abc".into(), ..c.clone() }.on());
        assert!(!DiscordConfig { enabled: false, ..c }.on());
    }

    #[test]
    fn blank_id_uses_valences_own_application() {
        let c = DiscordConfig::from_settings(|k| match k {
            KEY_ENABLED => Some(json!(true)),
            KEY_CLIENT_ID => Some(json!("  ")),
            _ => None,
        });
        assert_eq!(c.client_id, DEFAULT_CLIENT_ID);
        assert!(c.on());
        assert_eq!(DiscordConfig::from_settings(|_| None).client_id, DEFAULT_CLIENT_ID);
    }
}
