//! Public Google Drive folders without an account: list via embeddedfolderview, download via
//! drive.usercontent.google.com. Requests are paced; quota and CAPTCHA pages become errors the
//! import queue understands (rate-limit backs off; a CAPTCHA pauses the source for the user).

use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::sync::LazyLock;

use parking_lot::Mutex;
use regex::Regex;
use valence_import::source::{CancelToken, SourceError, SourceErrorKind};

use super::parse::{DRIVE_DOWNLOAD_BASE, DriveEntry, DriveHtmlKind, DriveListing, classify_drive_html, parse_drive_folder};
use crate::clock::SharedClock;
use crate::http::{DOWNLOAD_TIMEOUT, Http, Request, Response, copy_body};

const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";
const LIST_URL: &str = "https://drive.google.com/embeddedfolderview?id=";
const FILE_URL: &str = "https://drive.usercontent.google.com/download?export=download&confirm=t&id=";
const QUOTA_RETRY_MS: u64 = 60 * 60_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriveFile {
    pub entry: DriveEntry,
    /// Path inside the release folder ("Disc 2/01 Track.flac").
    pub path: String,
}

fn err(kind: SourceErrorKind, m: impl Into<String>) -> SourceError {
    SourceError::new(kind, m)
}

fn captcha_error() -> SourceError {
    // Abuse pauses the whole source with this message until the user resumes it from Import.
    err(
        SourceErrorKind::Abuse,
        "Google Drive asked for a CAPTCHA (it suspects automated downloads). Wait a while, then resume from Import.",
    )
}

static SIGN_IN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)accounts\.google\.com|ServiceLogin").expect("static regex"));

pub struct DriveClient {
    http: Http,
    clock: SharedClock,
    gap_ms: u64,
    last: Mutex<u64>,
}

fn enc(id: &str) -> String {
    percent_encoding::utf8_percent_encode(id, percent_encoding::NON_ALPHANUMERIC).to_string()
}

impl DriveClient {
    /// `gap_ms`: at most one request start per gap (default 400 ms).
    pub fn new(http: Http, clock: SharedClock, gap_ms: u64) -> Self {
        DriveClient { http, clock, gap_ms, last: Mutex::new(0) }
    }

    fn pace(&self, cancel: &CancelToken) -> Result<(), SourceError> {
        let wait = {
            let mut last = self.last.lock();
            let now = self.clock.now_ms();
            let wait = (*last + self.gap_ms).saturating_sub(now);
            *last = now.max(*last + self.gap_ms);
            wait
        };
        if wait > 0 {
            self.clock.sleep(wait, cancel)?;
        }
        Ok(())
    }

    fn get(&self, url: &str, cancel: &CancelToken, timeout: std::time::Duration) -> Result<Response, SourceError> {
        self.pace(cancel)?;
        self.http.send(Request::get(url).header("User-Agent", UA).header("Accept-Language", "en-US,en;q=0.9").timeout(timeout)).map_err(
            |e| {
                if cancel.is_cancelled() {
                    SourceError::cancelled()
                } else {
                    err(SourceErrorKind::Network, format!("Google Drive request failed: {e}"))
                }
            },
        )
    }

    pub fn list_folder(&self, id: &str, cancel: &CancelToken) -> Result<DriveListing, SourceError> {
        let res = self.get(&format!("{LIST_URL}{}", enc(id)), cancel, crate::http::DEFAULT_TIMEOUT)?;
        match res.status {
            404 => return Err(err(SourceErrorKind::Unavailable, "This Google Drive folder no longer exists")),
            429 => return Err(SourceError::rate_limit("Google Drive is rate limiting requests", Some(5 * 60_000))),
            s if !res.ok() => {
                return Err(err(
                    if s >= 500 { SourceErrorKind::Network } else { SourceErrorKind::Unavailable },
                    format!("Google Drive folder listing failed: HTTP {s}"),
                ));
            }
            _ => {}
        }
        let final_url = res.url.clone();
        let html = res.text().map_err(|e| err(SourceErrorKind::Network, format!("Google Drive request failed: {e}")))?;
        if let Some(l) = parse_drive_folder(&html) {
            return Ok(l);
        }
        if classify_drive_html(&html, DRIVE_DOWNLOAD_BASE) == DriveHtmlKind::Captcha {
            return Err(captcha_error());
        }
        let head: String = html.chars().take(4000).collect();
        if SIGN_IN.is_match(&format!("{final_url}{head}")) {
            return Err(err(SourceErrorKind::Unavailable, "This Google Drive folder is not public"));
        }
        Err(err(SourceErrorKind::Parse, "Google Drive returned an unexpected page for this folder"))
    }

    /// Every file below a folder (subfolders flattened into paths), at most `depth` levels deep.
    pub fn list_tree(&self, id: &str, cancel: &CancelToken, depth: u32) -> Result<(Option<String>, Vec<DriveFile>), SourceError> {
        self.list_tree_at(id, cancel, depth, "")
    }

    fn list_tree_at(
        &self,
        id: &str,
        cancel: &CancelToken,
        depth: u32,
        prefix: &str,
    ) -> Result<(Option<String>, Vec<DriveFile>), SourceError> {
        let listing = self.list_folder(id, cancel)?;
        let mut files = Vec::new();
        for e in listing.entries {
            if !e.folder {
                files.push(DriveFile { path: format!("{prefix}{}", e.name), entry: e });
            } else if depth > 0 {
                files.extend(self.list_tree_at(&e.id, cancel, depth - 1, &format!("{prefix}{}/", e.name))?.1);
            }
        }
        Ok((listing.title, files))
    }

    /// Downloads one file to `dest` (via a .part file). Returns the byte count.
    pub fn download(&self, id: &str, dest: &Path, cancel: &CancelToken, on_bytes: &mut dyn FnMut(u64, u64)) -> Result<u64, SourceError> {
        let mut url = format!("{FILE_URL}{}", enc(id));
        for hop in 0..2 {
            let res = self.get(&url, cancel, DOWNLOAD_TIMEOUT)?;
            match res.status {
                404 => return Err(err(SourceErrorKind::Unavailable, "A file in this Google Drive folder no longer exists")),
                429 => return Err(SourceError::rate_limit("Google Drive is rate limiting downloads", Some(10 * 60_000))),
                403 => {
                    return Err(SourceError::rate_limit(
                        "Google Drive refused the download (quota or sharing limit)",
                        Some(QUOTA_RETRY_MS),
                    ));
                }
                s if !res.ok() => {
                    return Err(err(
                        if s >= 500 { SourceErrorKind::Network } else { SourceErrorKind::Unavailable },
                        format!("Google Drive download failed: HTTP {s}"),
                    ));
                }
                _ => {}
            }
            if res.header("content-type").is_some_and(|c| c.to_lowercase().starts_with("text/html")) {
                let html = res.text().unwrap_or_default();
                match classify_drive_html(&html, DRIVE_DOWNLOAD_BASE) {
                    DriveHtmlKind::Confirm(u) if hop == 0 => {
                        url = u;
                        continue;
                    }
                    DriveHtmlKind::Captcha => return Err(captcha_error()),
                    DriveHtmlKind::Quota => {
                        return Err(SourceError::rate_limit(
                            "Google Drive download quota for this file is used up; retrying later",
                            Some(QUOTA_RETRY_MS),
                        ));
                    }
                    DriveHtmlKind::Missing => {
                        return Err(err(SourceErrorKind::Unavailable, "A file in this Google Drive folder no longer exists"));
                    }
                    _ => return Err(err(SourceErrorKind::Network, "Google Drive returned a web page instead of the file")),
                }
            }
            return write_body(res, dest, cancel, on_bytes);
        }
        Err(err(SourceErrorKind::Network, "Google Drive kept asking for confirmation"))
    }
}

fn write_body(res: Response, dest: &Path, cancel: &CancelToken, on_bytes: &mut dyn FnMut(u64, u64)) -> Result<u64, SourceError> {
    let total = res.content_length();
    let part = dest.with_file_name(format!("{}.part", dest.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir).map_err(|e| err(SourceErrorKind::Network, format!("Google Drive download: {e}")))?;
    }
    let result = (|| {
        let mut f = File::create(&part).map_err(|e| err(SourceErrorKind::Network, format!("Google Drive download: {e}")))?;
        let n = copy_body(res, &mut f, cancel, on_bytes, "Google Drive download")?;
        f.flush().map_err(|e| err(SourceErrorKind::Network, format!("Google Drive download: {e}")))?;
        if total > 0 && n < total {
            return Err(err(SourceErrorKind::Network, format!("Google Drive download truncated ({n} of {total} bytes)")));
        }
        Ok(n)
    })();
    match result {
        Ok(n) => {
            std::fs::rename(&part, dest).map_err(|e| err(SourceErrorKind::Network, format!("Google Drive download: {e}")))?;
            Ok(n)
        }
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::manual::ManualClock;
    use crate::hqrip::testdata::folder_page;
    use crate::http::fake::{FakeHttp, html, with_headers};

    fn client(http: std::sync::Arc<FakeHttp>) -> DriveClient {
        DriveClient::new(http, ManualClock::new(0), 0)
    }

    #[test]
    fn follows_the_large_file_confirmation_once() {
        let http = FakeHttp::one(|c| {
            Some(if c.query("uuid").is_some() {
                with_headers(200, &[("content-type", "application/octet-stream")], "fLaC-bytes")
            } else {
                html(
                    200,
                    r#"<form id="download-form" action="/download"><input type="hidden" name="id" value="F1"><input type="hidden" name="uuid" value="u"></form>"#,
                )
            })
        });
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("a.flac");
        assert_eq!(client(http.clone()).download("F1", &dest, &CancelToken::new(), &mut |_, _| {}).unwrap(), 10);
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), "fLaC-bytes");
        assert_eq!(http.count(), 2);
    }

    #[test]
    fn maps_quota_captcha_and_missing() {
        let dir = tempfile::tempdir().unwrap();
        let get = |body: &'static str, status: u16| {
            client(FakeHttp::one(move |_| Some(html(status, body))))
                .download("F", &dir.path().join("x"), &CancelToken::new(), &mut |_, _| {})
                .unwrap_err()
                .kind
        };
        assert_eq!(get("Too many users have viewed or downloaded this file recently", 200), SourceErrorKind::RateLimit);
        assert_eq!(get("unusual traffic captcha", 200), SourceErrorKind::Abuse);
        assert_eq!(get("nope", 404), SourceErrorKind::Unavailable);
        let l = client(FakeHttp::one(|_| Some(html(200, "<html>Sign in to continue</html>")))).list_folder("F", &CancelToken::new());
        assert_eq!(l.unwrap_err().kind, SourceErrorKind::Parse);
    }

    #[test]
    fn flattens_subfolders_into_paths() {
        let http = FakeHttp::one(|c| {
            Some(match c.query("id").as_deref() {
                Some("root") => html(
                    200,
                    &folder_page("Root", &[("f1", "01 A.flac")]).replace(
                        "</div></body>",
                        r#"<div class="flip-entry" id="entry-sub"><a href="https://drive.google.com/drive/folders/sub123456789"><div class="flip-entry-title">Disc 2</div></a></div></div></body>"#,
                    ),
                ),
                _ => html(200, &folder_page("Disc 2", &[("f2", "01 B.flac")])),
            })
        });
        let (_, files) = client(http).list_tree("root", &CancelToken::new(), 3).unwrap();
        assert_eq!(files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), vec!["01 A.flac", "Disc 2/01 B.flac"]);
    }
}
