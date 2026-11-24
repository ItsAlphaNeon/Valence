//! YouTube rips: the user's SiIvaGunner playlist filed into one album per channel season, through
//! yt-dlp (port of `src/main/sources/youtube`).

pub mod acquirer;
pub mod duplicates;
pub mod ipc;
pub mod metadata;
pub mod playlist;
pub mod seasons;
pub mod service;
pub mod ytdlp;

use std::sync::{Arc, Weak};

use valence_core::model::SourceKind;

pub use ipc::*;
pub use service::YoutubeService;

use crate::context::SourceDeps;
use crate::http::ReqwestHttp;

/// Wires yt-dlp, the `youtube` acquirer (two videos at a time) and the playlist/season service,
/// and starts its timers. Status changes go out as [`crate::SourceEvent::YoutubeStatus`]. Call
/// [`YoutubeService::stop`] on shutdown.
pub fn register(deps: &SourceDeps) -> Arc<YoutubeService> {
    let ytdlp: Arc<dyn ytdlp::YtDlpRunner> = Arc::new(ytdlp::YtDlp::new(
        &deps.env.data_dir,
        Arc::new(ReqwestHttp::new()),
        Some(Arc::new(service::KvLastUpdate(deps.library.clone()))),
    ));
    let svc = YoutubeService::new(service::YoutubeServiceDeps {
        env: deps.env.clone(),
        settings: deps.settings.clone(),
        library: deps.library.clone(),
        queue: deps.queue.clone(),
        events: deps.events.clone(),
        ytdlp: ytdlp.clone(),
    });
    let w = |s: &Arc<YoutubeService>| -> Weak<YoutubeService> { Arc::downgrade(s) };
    let (w1, w2, w3, w4, w5) = (w(&svc), w(&svc), w(&svc), w(&svc), w(&svc));
    deps.queue.register_acquirer(
        SourceKind::Youtube,
        Arc::new(acquirer::YoutubeAcquirer {
            ytdlp,
            seasons: Arc::new(move || w1.upgrade().map(|s| s.seasons.list()).unwrap_or_else(seasons::default_seasons)),
            cover_for: Arc::new(move |s, dir| w2.upgrade().ok_or_else(|| "shutting down".to_string())?.cover_for(s, dir)),
            position_for: Arc::new(move |album, up| w3.upgrade().map(|s| s.position_for(album, up)).unwrap_or((1, 1))),
            skip_reason: Some(Arc::new(move |id| w4.upgrade().and_then(|s| s.skip_reason(id)))),
            after_done: Some(Arc::new(move |album| {
                if let Some(s) = w5.upgrade() {
                    s.schedule_renumber(album);
                }
            })),
        }),
        2,
    );
    svc.start();
    svc
}

#[cfg(test)]
pub(crate) mod testdata {
    use std::path::PathBuf;

    use super::metadata::YtInfo;

    pub fn fx(name: &str) -> String {
        std::fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/youtube").join(name))
            .expect("fixture")
    }

    pub fn info() -> YtInfo {
        serde_json::from_str(&fx("video-info.json")).expect("fixture json")
    }
}

#[cfg(test)]
mod ledger_tests {
    use valence_core::sync::ledger::keys_filed_elsewhere;

    #[test]
    fn reads_the_keys_other_devices_filed() {
        let dir = tempfile::tempdir().unwrap();
        let device = |id: &str, lines: &str| {
            let d = dir.path().join(".valence").join("devices").join(id);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("ledger.jsonl"), lines).unwrap();
        };
        device("me", "{\"op\":\"add\",\"keys\":[\"youtube:mine\"]}\n");
        device(
            "windows",
            "{\"op\":\"add\",\"keys\":[\"youtube:a\"]}\n{\"op\":\"add\",\"keys\":[\"tidal:album:1\",\"upc:2\"]}\n{\"op\":\"upgrade\",\"keys\":[\"youtube:b\"]}\n{\"op\":\"add\",\"keys\":[\"youtube:cut-off\"",
        );
        std::fs::create_dir_all(dir.path().join(".valence").join("devices").join("phone")).unwrap();
        assert_eq!(keys_filed_elsewhere(dir.path(), "me", "youtube:").into_iter().collect::<Vec<_>>(), vec!["youtube:a", "youtube:b"]);
        assert!(keys_filed_elsewhere(&dir.path().join("nowhere"), "me", "youtube:").is_empty());
    }
}
