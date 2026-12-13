//! OS integrations, each behind a small start/stop handle the app owns: system media controls
//! (SMTC / MPRIS / Now Playing), Discord Rich Presence, and the optional global media-key grab.
//! Each runs on its own thread, follows the player through
//! [`Player::subscribe`](crate::Player::subscribe), and stops when its handle is dropped. They
//! hold only a weak player handle, so dropping the last [`Player`](crate::Player) still shuts
//! playback down.

pub mod discord;
pub mod media_keys;
pub mod media_session;

pub use discord::{Discord, DiscordConfig};
pub use media_keys::GlobalMediaKeys;
pub use media_session::{ArtResolver, MediaSession, MediaSessionConfig};
