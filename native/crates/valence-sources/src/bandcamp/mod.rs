//! Bandcamp: the purchase collection with in-library badges, and FLAC downloads through the import
//! queue (port of `src/main/sources/bandcamp`).

pub mod acquirer;
pub mod client;
pub mod downloader;
pub mod ipc;
pub mod mapper;
pub mod parse;
pub mod service;
pub mod session;

use std::sync::{Arc, Weak};

use valence_core::model::SourceKind;

pub use ipc::*;
pub use service::BandcampService;

use crate::context::SourceDeps;

/// Wires the persistent session, client, the `bandcamp` acquirer (two jobs at a time) and the
/// service. Status changes go out as [`crate::SourceEvent::BandcampStatus`], collection changes as
/// [`crate::SourceEvent::BandcampCollectionUpdated`].
pub fn register(deps: &SourceDeps) -> Arc<BandcampService> {
    let session = session::BandcampSession::open(&deps.env.data_dir, deps.secrets.clone(), deps.login.clone());
    let clock = crate::clock::system();
    let gate = Arc::new(client::RateGate::standard(clock.clone()));
    let client = Arc::new(client::BandcampClient::new(session.http(), gate, clock.clone(), None, None));
    let service = Arc::new(BandcampService::new(service::BandcampServiceDeps {
        library: deps.library.clone(),
        queue: deps.queue.clone(),
        events: deps.events.clone(),
        client: client.clone(),
        auth: session,
        clock: clock.clone(),
        ttl_ms: 10 * 60_000,
    }));
    let weak: Weak<BandcampService> = Arc::downgrade(&service);
    deps.queue.register_acquirer(
        SourceKind::Bandcamp,
        Arc::new(acquirer::BandcampAcquirer {
            client,
            clock,
            refresh_redownload_url: Some(Arc::new(move |key: &str| weak.upgrade().and_then(|s| s.redownload_url_for(key)))),
            poll_base_ms: 5000,
            max_wait_ms: 10 * 60_000,
        }),
        2,
    );
    service
}

#[cfg(test)]
pub(crate) mod testdata {
    use std::path::PathBuf;

    use serde_json::Value;

    pub fn dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/bandcamp")
    }
    pub fn fixture(name: &str) -> String {
        std::fs::read_to_string(dir().join(name)).expect("fixture")
    }
    pub fn fixture_json(name: &str) -> Value {
        serde_json::from_str(&fixture(name)).expect("fixture json")
    }
    pub fn stat_jsonp(payload: &Value) -> String {
        format!("if ( window.Downloads ) {{ Downloads.statResult ( {payload} ) }};")
    }
    fn encode_attr(s: &str) -> String {
        s.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;").replace('>', "&gt;").replace('\'', "&#39;")
    }
    pub fn download_page_html(items: &[Value]) -> String {
        let data = serde_json::json!({ "identities": { "fan": { "id": 5550001, "username": "synthfan", "verified": true } }, "digital_items": items });
        format!(
            "<!DOCTYPE html><html><head><title>Bandcamp</title></head><body>\n<div id=\"pagedata\" data-blob=\"{}\"></div>\n<div class=\"email-reauth-error\" style=\"display:none\">Please confirm your email.</div>\n</body></html>",
            encode_attr(&data.to_string())
        )
    }

    /// Store-only zip with UTF-8 names.
    pub fn make_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        use std::io::Write;
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut z = zip::ZipWriter::new(&mut buf);
            let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            for (name, data) in entries {
                if name.ends_with('/') {
                    z.add_directory(name.trim_end_matches('/'), opts).expect("zip dir");
                } else {
                    z.start_file(*name, opts).expect("zip entry");
                    z.write_all(data).expect("zip write");
                }
            }
            z.finish().expect("zip finish");
        }
        buf.into_inner()
    }
}

#[cfg(test)]
mod e2e_tests;
