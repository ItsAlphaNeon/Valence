//! `settings:openPath` / `settings:openExternal` (port of the handlers in
//! `src/main/settings-ipc.ts`): open a local file or folder with the OS default app, or open an
//! https link from a short allowlist in the default browser. The folder picker is the UI's job.

use std::path::Path;
use std::process::Command;

use crate::error::{Error, Result};

/// Only links the UI itself shows (setup pages for keys and IDs).
const EXTERNAL_HOSTS: [&str; 14] = [
    "acoustid.org",
    "discord.com",
    "musicbrainz.org",
    "syncthing.net",
    "docs.syncthing.net",
    "tidal.com",
    "listen.tidal.com",
    "bandcamp.com",
    "highquality.rip",
    "sgfr.highquality.rip",
    "drive.google.com",
    "www.youtube.com",
    "youtube.com",
    "siivagunner.fandom.com",
];

fn external_ok(host: &str) -> bool {
    EXTERNAL_HOSTS.contains(&host) || host.ends_with(".bandcamp.com")
}

/// The host of an `https://` URL, lower-cased; None for anything else.
fn https_host(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://").or_else(|| url.get(..8).filter(|p| p.eq_ignore_ascii_case("https://")).map(|_| &url[8..]))?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = authority.rsplit('@').next()?.split(':').next()?.to_lowercase();
    (!host.is_empty()).then_some(host)
}

fn spawn(cmd: &mut Command) -> Result<()> {
    cmd.spawn().map(|_| ()).map_err(Error::Io)
}

fn open_with_os(target: &std::ffi::OsStr) -> Result<()> {
    if cfg!(windows) {
        // `start` needs an empty window title argument before the target.
        spawn(Command::new("cmd").arg("/C").arg("start").arg("").arg(target))
    } else if cfg!(target_os = "macos") {
        spawn(Command::new("open").arg(target))
    } else {
        spawn(Command::new("xdg-open").arg(target))
    }
}

/// Opens a file or folder with the default app (Explorer for folders).
pub fn open_path(path: &Path) -> Result<()> {
    if !path.exists() {
        return Err(Error::NotFound(path.display().to_string()));
    }
    if cfg!(windows) {
        return spawn(Command::new("explorer.exe").arg(path));
    }
    open_with_os(path.as_os_str())
}

/// Opens an https URL in the default browser if its host is on the allowlist.
pub fn open_external(url: &str) -> Result<()> {
    let host = https_host(url).ok_or_else(|| Error::invalid(format!("Not opening {url}")))?;
    if !external_ok(&host) {
        return Err(Error::invalid(format!("Not opening {host}")));
    }
    open_with_os(std::ffi::OsStr::new(url))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowlist() {
        assert_eq!(https_host("https://AcoustID.org/new-application"), Some("acoustid.org".into()));
        assert!(external_ok("someone.bandcamp.com"));
        assert!(!external_ok("evil.com"));
        assert_eq!(https_host("http://acoustid.org"), None);
        assert_eq!(https_host("https://user@musicbrainz.org:443/x"), Some("musicbrainz.org".into()));
        assert!(open_external("https://evil.com/").is_err());
        assert!(open_external("file:///C:/Windows").is_err());
    }
}
