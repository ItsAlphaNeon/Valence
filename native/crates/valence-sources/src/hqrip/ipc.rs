//! UI-facing rip catalog types (port of the catalog half of `src/shared/ipc/hqrip.ts`).

use serde::{Deserialize, Serialize};
use valence_core::model::InLibraryBadge;

use super::parse::{DriveFolders, DriveFormat};
use crate::context::QueueState;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum HqrCollection {
    SiIvaGunner,
    #[serde(rename = "SGFR")]
    Sgfr,
}

impl HqrCollection {
    pub fn as_str(self) -> &'static str {
        match self {
            HqrCollection::SiIvaGunner => "SiIvaGunner",
            HqrCollection::Sgfr => "SGFR",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HqrSgfrType {
    Album,
    Single,
    Soundtrack,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HqrRelease {
    /// Stable id: `hqr:<Drive folder id>` or `sgfr:<SGFR id>`, also the HQR_RELEASE tag of its tracks.
    pub id: String,
    pub collection: HqrCollection,
    pub title: String,
    /// "SGFR-0016"
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_number: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sgfr_type: Option<HqrSgfrType>,
    /// Drive folder ids per format offered.
    pub folders: DriveFolders,
    /// Cover image URL when known (SGFR artwork, or a Drive thumbnail after the folder was listed).
    pub cover: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bandcamp_url: Option<String>,
    /// Audio files in the folder Valence downloads; known once listed.
    pub track_count: Option<u32>,
    /// Which format a download uses.
    pub format: Option<DriveFormat>,
    pub badge: InLibraryBadge,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue: Option<QueueState>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HqrCatalog {
    pub releases: Vec<HqrRelease>,
    pub fetched_at: u64,
    /// Set when a refresh failed and the cached catalog is shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HqrDownloadResult {
    pub job_id: String,
    pub release_keys: Vec<String>,
    pub title: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HqrDownloadAllResult {
    pub queued: u32,
    pub job_ids: Vec<String>,
    pub already_in_library: u32,
    pub already_queued: u32,
}
