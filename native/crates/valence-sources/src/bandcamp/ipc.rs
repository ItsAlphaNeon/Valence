//! UI-facing Bandcamp types (port of `src/shared/ipc/bandcamp.ts`; JSON spelling matches).

use serde::{Deserialize, Serialize};
use valence_core::model::InLibraryBadge;

use crate::context::QueueState;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BandcampStatus {
    pub logged_in: bool,
    pub fan_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
}

/// What was bought: a digital album/track, or a physical package (which may include a download).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BandcampItemType {
    Album,
    Track,
    Package,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TralbumType {
    Album,
    Track,
}

impl TralbumType {
    pub fn as_str(self) -> &'static str {
        match self {
            TralbumType::Album => "album",
            TralbumType::Track => "track",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BandcampItemSummary {
    /// Stable purchase key `${sale_item_type}${sale_item_id}`; pass to `item` / `download`.
    pub key: String,
    pub item_type: BandcampItemType,
    /// The release the purchase maps to (packages map to their album).
    pub tralbum_type: TralbumType,
    pub tralbum_id: i64,
    pub title: String,
    pub artist: String,
    pub item_url: Option<String>,
    /// ~350px cover thumbnail on f4.bcbits.com.
    pub art_url: Option<String>,
    /// ISO timestamp of the purchase, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purchased: Option<String>,
    pub hidden: bool,
    pub preorder: bool,
    /// Physical package without a digital download.
    pub physical_only: bool,
    /// Has a redownload link and is not a pre-order.
    pub downloadable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track_count: Option<u32>,
    pub badge: InLibraryBadge,
    /// Present while the release is queued or downloading in the import queue.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue: Option<QueueState>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BandcampTrackSummary {
    pub track_id: i64,
    pub track_num: u32,
    pub title: String,
    pub artist: String,
    pub duration_ms: u64,
    pub in_library: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BandcampItemDetail {
    #[serde(flatten)]
    pub summary: BandcampItemSummary,
    pub tracks: Vec<BandcampTrackSummary>,
    /// YYYY-MM-DD when known (only after the album page was fetched).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BandcampCollection {
    pub items: Vec<BandcampItemSummary>,
    /// ms epoch of the last network fetch.
    pub fetched_at: u64,
}
