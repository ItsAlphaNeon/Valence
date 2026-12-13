//! The `bandcamp` acquirer: album page + FLAC download → SourceRelease.

use std::sync::{Arc, LazyLock};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use valence_import::source::{
    AcquireContext, AcquirePhase, AcquireProgress, AcquireResult, Acquirer, CancelToken, SourceError, SourceErrorKind, SourceRelease,
};

use super::client::BandcampClient;
use super::downloader::{DownloadOptions, download_release, probe_and_match};
use super::ipc::TralbumType;
use super::mapper::{MapInput, map_release, tralbum_from_digital};
use super::parse::{BcTralbum, parse_tralbum};
use crate::clock::SharedClock;

/// Import-queue job payload (JSON; survives restarts).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BandcampPayload {
    pub item_key: String,
    pub sale_item_type: String,
    pub sale_item_id: i64,
    pub redownload_url: String,
    pub item_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tralbum_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tralbum_type: Option<TralbumType>,
}

pub fn fetch_tralbum(client: &BandcampClient, url: &str, cancel: &CancelToken) -> Result<BcTralbum, SourceError> {
    let (text, final_url) = client.text(url, cancel)?;
    parse_tralbum(&text, Some(&final_url)).ok_or_else(|| SourceError::new(SourceErrorKind::Parse, format!("No release data on {url}")))
}

static IMAGE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.(jpe?g|png|gif|webp)$").expect("static regex"));
static COVER_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(^|[\\/])cover\.[a-z]+$").expect("static regex"));

pub type RefreshFn = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

pub struct BandcampAcquirer {
    pub client: Arc<BandcampClient>,
    pub clock: SharedClock,
    /// Fresh redownload link for a purchase key (collection refresh), when the stored one is dead.
    pub refresh_redownload_url: Option<RefreshFn>,
    pub poll_base_ms: u64,
    pub max_wait_ms: u64,
}

impl Acquirer for BandcampAcquirer {
    fn acquire(&self, payload: &Value, ctx: &AcquireContext) -> AcquireResult<SourceRelease> {
        let p: BandcampPayload = serde_json::from_value(payload.clone())
            .map_err(|e| SourceError::new(SourceErrorKind::Parse, format!("Bad Bandcamp job: {e}")))?;
        Ok(self.run(&p, ctx)?)
    }
}

impl BandcampAcquirer {
    fn try_tralbum(&self, url: Option<&str>, cancel: &CancelToken) -> Result<Option<BcTralbum>, SourceError> {
        let Some(url) = url.filter(|u| !u.is_empty()) else { return Ok(None) };
        match fetch_tralbum(&self.client, url, cancel) {
            Ok(t) => Ok(Some(t)),
            Err(e) if matches!(e.kind, SourceErrorKind::Cancelled | SourceErrorKind::RateLimit | SourceErrorKind::Auth) => Err(e),
            Err(e) => {
                tracing::warn!(url, "bandcamp: release page unreadable, using download page metadata: {}", e.message);
                Ok(None)
            }
        }
    }

    pub fn run(&self, payload: &BandcampPayload, ctx: &AcquireContext) -> Result<SourceRelease, SourceError> {
        ctx.progress(AcquireProgress::new(AcquirePhase::Resolving).message("Reading Bandcamp release page"));
        let mut tralbum = self.try_tralbum(payload.item_url.as_deref(), &ctx.cancel)?;
        let progress = |p: AcquireProgress| ctx.progress(p);
        let key = payload.item_key.clone();
        let refresh = self.refresh_redownload_url.clone();
        let refresh_fn = move || refresh.as_ref().and_then(|f| f(&key));
        let mut o = DownloadOptions::new(
            &self.client,
            payload.redownload_url.clone(),
            &ctx.staging_dir,
            &ctx.cancel,
            &progress,
            self.clock.clone(),
        );
        o.sale_item_id = Some(payload.sale_item_id);
        o.tralbum_id = payload.tralbum_id;
        o.poll_base_ms = self.poll_base_ms;
        o.max_wait_ms = self.max_wait_ms;
        if self.refresh_redownload_url.is_some() {
            o.refresh_redownload_url = Some(&refresh_fn);
        }
        let dl = download_release(&o)?;
        if tralbum.is_none()
            && let Some(page) = dl.digital.page_url.as_deref().filter(|u| Some(*u) != payload.item_url.as_deref())
        {
            tralbum = self.try_tralbum(Some(page), &ctx.cancel)?;
        }
        let tralbum = tralbum.unwrap_or_else(|| tralbum_from_digital(&dl.digital));

        let mut p = AcquireProgress::new(AcquirePhase::Processing).message("Matching tracks");
        p.track_count = Some(dl.audio.len());
        ctx.progress(p);
        let files = probe_and_match(&dl.audio, &tralbum.tracks)?;
        let unmatched = files.iter().filter(|f| f.track.is_none()).count();
        if unmatched > 0 && !tralbum.tracks.is_empty() {
            tracing::warn!(unmatched, release = tralbum.id, "bandcamp: some files did not match the tracklist");
        }
        let s = |p: &std::path::PathBuf| p.to_string_lossy().into_owned();
        let cover_file =
            dl.extras.iter().find(|f| COVER_RE.is_match(&s(f))).or_else(|| dl.extras.iter().find(|f| IMAGE_RE.is_match(&s(f)))).cloned();
        let mut raw = serde_json::Map::new();
        raw.insert(
            "purchase".into(),
            json!({ "key": payload.item_key, "saleItemType": payload.sale_item_type, "saleItemId": payload.sale_item_id }),
        );
        raw.insert("digital".into(), json!(dl.digital));
        let item_url = payload.item_url.clone().or_else(|| tralbum.url.clone());
        Ok(map_release(MapInput {
            tralbum: &tralbum,
            files: &files,
            extras: dl.extras.clone(),
            item_url: item_url.as_deref(),
            cover_file,
            raw,
        }))
    }
}
