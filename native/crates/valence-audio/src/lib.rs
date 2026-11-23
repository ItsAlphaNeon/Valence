//! Valence audio: playback engine, queue, DSP (EQ / ReplayGain) and OS media integrations.
//!
//! A port of the Electron build's playback stack (`src/renderer/audio`, `src/main/audio`,
//! `src/main/integrations`), behaviour for behaviour, without a browser in the way.
//!
//! # Using it
//!
//! ```no_run
//! use valence_audio::{Player, PlayerConfig, PlayerEvent, QueueItem, QueueSource, SourceKind};
//! # fn items() -> Vec<QueueItem> { Vec::new() }
//! let player = Player::new(PlayerConfig::new("C:/Users/me/AppData/Local/Valence"));
//! let events = player.subscribe();
//! player.play_queue(items(), 0, Some(QueueSource::new(SourceKind::Album).with_id("12")));
//! for ev in events.iter() {
//!     match ev {
//!         PlayerEvent::State(s) => { /* re-render: s.current, s.playing, s.queue, … */ }
//!         PlayerEvent::Played(p) => { /* library.record_play(p.item.id(), p.started_at, p.played_ms, p.completed, false) */ }
//!         PlayerEvent::Skipped(s) => { /* library.record_play(s.item.id(), s.started_at, s.played_ms, false, true) */ }
//!         _ => {}
//!     }
//! }
//! ```
//!
//! - [`Player`] is a cloneable handle; every command is a non-blocking message to the player's
//!   control thread. [`Player::state`] returns the latest [`PlayerState`] snapshot,
//!   [`Player::subscribe`] a stream of [`PlayerEvent`]s, and [`Player::position_ms`] a
//!   sample-accurate position cheap enough to poll every frame.
//! - Library-backed behaviour (resume after restart, autoplay) goes through a
//!   [`LibraryBridge`] the app implements over `valence_core`'s `Library`.
//! - Shared playback preferences (`playback.*` settings) come in through
//!   [`Player::set_prefs`] / [`PlaybackPrefs::from_settings`]; device-local settings (volume, EQ,
//!   ReplayGain, crossfade, output device, shuffle/repeat) and the resume point persist in
//!   `player.json` under the TS localStorage keys.
//! - [`integrations`] holds the OS media controls, Discord presence and the global media-key
//!   grab.
//!
//! # How playback works
//!
//! ```text
//!  decoder threads (symphonia / ffmpeg, resampled to the device rate)
//!        │  lock-free SPSC ring per voice (rtrb)
//!        ▼
//!  audio callback: core (voices, gapless joins, crossfades, ramps) → DSP graph
//!        │  rtrb queues: commands in, events + released buffers out
//!        ▼
//!  control thread: engine (streams, prefetch) + player logic (queue, policy, logging)
//! ```
//!
//! - **Gapless**: the next item is decoded before the current one ends (when < 30 s remain or the
//!   current decoder finished) and joined sample-accurately in the audio callback; at the device
//!   rate the join is bit-exact.
//! - **Real-time safety**: the callback never locks, allocates or frees; voices and rings it lets
//!   go of are handed back to the control thread to drop.
//! - **Output**: cpal (WASAPI shared mode on Windows), following the default device or a chosen
//!   one, rebuilt in place when the device disappears or the default changes. The stream sleeps
//!   while paused. `VALENCE_MUTE=1` renders silence; without any device a null sink keeps the
//!   clock running.

pub mod core;
pub mod decode;
pub mod dsp;
pub mod engine;
pub mod integrations;
pub mod output;
pub mod player;
pub mod policy;
pub mod queue;
pub mod store;
pub mod types;

pub use dsp::{EQ_FREQS, eq_preset_gains};
pub use output::list_output_devices;
pub use player::{LibraryBridge, Player, PlayerCommand, PlayerConfig, WeakPlayer};
pub use types::*;

#[cfg(test)]
mod api_tests {
    // The UI shares these across threads (its PlayerApi trait requires Send + Sync).
    fn send_sync<T: Send + Sync>() {}

    #[test]
    fn handles_are_send_and_sync() {
        send_sync::<crate::Player>();
        send_sync::<crate::WeakPlayer>();
        send_sync::<crate::PlayerState>();
        send_sync::<crate::PlayerEvent>();
        send_sync::<crate::integrations::Discord>();
    }
}
