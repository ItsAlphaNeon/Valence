//! Builds the rip album catalog from highquality.rip (album index) and sgfr.highquality.rip
//! (release list + one page per release). Releases carry Drive folder ids; badges are added by the
//! service.

use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use valence_import::source::{CancelToken, SourceError, SourceErrorKind};

use super::ipc::{HqrCollection, HqrSgfrType};
use super::parse::{DriveFolders, parse_album_index, parse_sgfr_list, parse_sgfr_page, pick_format};
use crate::http::{Http, Request, url_host};

pub const ALBUMS_URL: &str = "https://highquality.rip/albums.html";
pub const SGFR_BASE: &str = "https://sgfr.highquality.rip";

/// One catalog entry (also the on-disk cache format, shared with the Electron build).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogRelease {
    pub id: String,
    pub collection: HqrCollection,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_number: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sgfr_type: Option<HqrSgfrType>,
    pub folders: DriveFolders,
    /// Artwork URL known without listing the folder (SGFR publishes one per release).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bandcamp_url: Option<String>,
}

pub fn release_folder(r: &CatalogRelease) -> Option<String> {
    pick_format(&r.folders).and_then(|f| r.folders.get(f).cloned())
}

fn text(http: &Http, url: &str, cancel: &CancelToken) -> Result<String, SourceError> {
    cancel.check()?;
    let res = http
        .send(Request::get(url).header("Accept", "text/html,*/*"))
        .map_err(|e| SourceError::new(SourceErrorKind::Network, format!("Couldn't reach {}: {e}", url_host(url))))?;
    if !res.ok() {
        let kind = if res.status >= 500 { SourceErrorKind::Network } else { SourceErrorKind::Unavailable };
        return Err(SourceError::new(kind, format!("{} answered HTTP {}", url_host(url), res.status)));
    }
    res.text().map_err(|e| SourceError::new(SourceErrorKind::Network, format!("Couldn't reach {}: {e}", url_host(url))))
}

pub fn fetch_album_index(http: &Http, cancel: &CancelToken) -> Result<Vec<CatalogRelease>, SourceError> {
    let entries = parse_album_index(&text(http, ALBUMS_URL, cancel)?);
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for e in entries {
        let Some(folder) = e.folders.flac.clone().or_else(|| e.folders.ogg.clone()).or_else(|| e.folders.mp3.clone()) else { continue };
        if !seen.insert(folder.clone()) {
            continue;
        }
        out.push(CatalogRelease {
            id: format!("hqr:{folder}"),
            collection: HqrCollection::SiIvaGunner,
            title: e.title,
            catalog_number: None,
            sgfr_type: None,
            folders: e.folders,
            cover: None,
            bandcamp_url: None,
        });
    }
    Ok(out)
}

/// SGFR list plus each release page (three at a time). Releases whose page fails are skipped.
pub fn fetch_sgfr(http: &Http, cancel: &CancelToken) -> Result<Vec<CatalogRelease>, SourceError> {
    let list = parse_sgfr_list(&text(http, &format!("{SGFR_BASE}/albumpage.js"), cancel)?);
    let out: Mutex<Vec<Option<CatalogRelease>>> = Mutex::new(vec![None; list.len()]);
    let next = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..3 {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::SeqCst);
                    let Some(e) = list.get(i) else { break };
                    if cancel.is_cancelled() {
                        break;
                    }
                    match text(http, &format!("{SGFR_BASE}/sgfr-{}/index.html", e.id), cancel) {
                        Ok(html) => {
                            let page = parse_sgfr_page(&html);
                            if pick_format(&page.folders).is_none() {
                                continue;
                            }
                            out.lock()[i] = Some(CatalogRelease {
                                id: format!("sgfr:{}", e.id),
                                collection: HqrCollection::Sgfr,
                                title: e.title.clone(),
                                catalog_number: Some(format!("SGFR-{}", e.id.to_uppercase())),
                                sgfr_type: Some(e.kind),
                                folders: page.folders,
                                cover: Some(format!("{SGFR_BASE}/sgfr-{}/bc.jpg", e.id)),
                                bandcamp_url: page.bandcamp_url,
                            });
                        }
                        Err(err) => tracing::warn!("hqrip: SGFR page {} unreadable: {}", e.id, err.message),
                    }
                }
            });
        }
    });
    cancel.check()?;
    Ok(out.into_inner().into_iter().flatten().collect())
}
