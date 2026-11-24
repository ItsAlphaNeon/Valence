//! SiIvaGunner rip albums from highquality.rip and SGFR, downloaded from public Google Drive folders
//! (port of `src/main/sources/hqrip`).

pub mod acquirer;
pub mod catalog;
pub mod drive;
pub mod ipc;
pub mod parse;
pub mod service;

use std::sync::{Arc, Weak};

use valence_core::model::SourceKind;

pub use ipc::*;
pub use service::HqripService;

use crate::context::SourceDeps;
use crate::http::ReqwestHttp;

/// Wires the Drive client, the `hqrip` acquirer (one album at a time, two files in parallel inside
/// it: plenty for Drive, polite enough not to be throttled) and the catalog service. Catalog
/// changes go out as [`crate::SourceEvent::HqripCatalogUpdated`].
pub fn register(deps: &SourceDeps) -> Arc<HqripService> {
    let http: crate::http::Http = Arc::new(ReqwestHttp::new());
    let clock = crate::clock::system();
    let drive = Arc::new(drive::DriveClient::new(http.clone(), clock.clone(), 400));
    let service = HqripService::new(service::HqripServiceDeps {
        library: deps.library.clone(),
        queue: deps.queue.clone(),
        events: deps.events.clone(),
        http,
        drive: drive.clone(),
        clock,
        cache_file: deps.env.data_dir.join("cache").join("hqrip-catalog.json"),
        fill_details: true,
    });
    let weak: Weak<HqripService> = Arc::downgrade(&service);
    deps.queue.register_acquirer(
        SourceKind::Hqrip,
        Arc::new(acquirer::HqripAcquirer {
            drive,
            on_listed: Some(Arc::new(move |id: &str, n: u32, cover: Option<String>| {
                if let Some(s) = weak.upgrade() {
                    s.note_listed(id, n, cover);
                }
            })),
            parallel: 2,
        }),
        1,
    );
    service
}

#[cfg(test)]
pub(crate) mod testdata {
    use std::path::PathBuf;

    pub fn fx(name: &str) -> String {
        std::fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/hqrip").join(name))
            .expect("fixture")
    }

    pub fn folder_page(title: &str, files: &[(&str, &str)]) -> String {
        let entries: String = files
            .iter()
            .map(|(id, name)| {
                format!(
                    r#"<div class="flip-entry" id="entry-{id}" tabindex="0"><div class="flip-entry-info"><a href="https://drive.google.com/file/d/{id}/view?usp=drive_web"><div class="flip-entry-title">{name}</div></a></div></div>"#
                )
            })
            .collect();
        format!(r#"<html><head><title>{title}</title></head><body><div class="flip-entries">{entries}</div></body></html>"#)
    }
}

#[cfg(test)]
mod acquirer_tests {
    use std::sync::Arc;

    use parking_lot::Mutex;
    use valence_import::source::{AcquireContext, CancelToken};

    use super::acquirer::{HqripAcquirer, HqripPayload};
    use super::drive::DriveClient;
    use super::ipc::HqrCollection;
    use super::testdata::folder_page;
    use crate::clock::manual::ManualClock;
    use crate::http::fake::{FakeHttp, html, with_headers};

    #[test]
    fn stages_an_album_with_cover_and_extras() {
        let http = FakeHttp::one(|c| {
            if c.url.host_str() == Some("drive.google.com") {
                return Some(html(
                    200,
                    &folder_page(
                        "Volume",
                        &[
                            ("A", "01 HOW TO MO BAMBA.mp3"),
                            ("B", "02 SICKO GLOW.mp3"),
                            ("C", "cover.png"),
                            ("G", "September Mystery.png"),
                            ("D", "desktop.ini"),
                        ],
                    ),
                ));
            }
            let id = c.query("id").unwrap();
            Some(with_headers(200, &[("content-type", "application/octet-stream")], format!("bytes of {id}")))
        });
        type Listed = Vec<(String, u32, Option<String>)>;
        let listed: Arc<Mutex<Listed>> = Arc::default();
        let l2 = listed.clone();
        let acq = HqripAcquirer {
            drive: Arc::new(DriveClient::new(http, ManualClock::new(0), 0)),
            on_listed: Some(Arc::new(move |id: &str, n: u32, cover: Option<String>| l2.lock().push((id.into(), n, cover)))),
            parallel: 2,
        };
        let dir = tempfile::tempdir().unwrap();
        let ctx = AcquireContext { staging_dir: dir.path().to_path_buf(), progress: Arc::new(|_| {}), cancel: CancelToken::new() };
        let rel = acq
            .run(
                &HqripPayload {
                    release_id: "hqr:FOLDER".into(),
                    collection: HqrCollection::SiIvaGunner,
                    title: "Volume 🔥".into(),
                    folder_id: "FOLDER".into(),
                    catalog_number: None,
                },
                &ctx,
            )
            .unwrap();
        assert_eq!(*listed.lock(), vec![("hqr:FOLDER".to_string(), 2, Some("C".to_string()))]);
        assert_eq!(rel.release_keys, vec!["hqr:FOLDER"]);
        assert!(rel.skip_lookups);
        // The test files have no album tags, so the catalog title and SiIvaGunner fill in.
        assert_eq!(rel.album_tags.hq_rip.as_deref(), Some("SiIvaGunner"));
        assert_eq!(rel.album_tags.hqr_release.as_deref(), Some("hqr:FOLDER"));
        assert_eq!(rel.album_tags.album.as_deref(), Some("Volume 🔥"));
        assert_eq!(rel.album_tags.albumartist.as_deref(), Some("SiIvaGunner"));
        assert_eq!(rel.title, "SiIvaGunner · Volume 🔥");
        assert_eq!(rel.tracks.iter().map(|t| t.tags.gdrive_file_id.clone().unwrap()).collect::<Vec<_>>(), vec!["A", "B"]);
        assert!(rel.tracks.iter().all(|t| t.file.exists()));
        assert!(rel.artwork.unwrap().file.unwrap().exists());
        assert_eq!(rel.extras.len(), 1);
    }
}
