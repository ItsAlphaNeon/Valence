//! Media helpers run as child processes or in-process image code (port of `src/main/media/*`):
//! the ffmpeg wrapper, transcode profiles, ReplayGain measurement and artwork helpers.

pub mod artwork;
pub mod ffmpeg;
pub mod replaygain;
pub mod transcode;
