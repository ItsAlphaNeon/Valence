//! Thin MusicBrainz WS/2 client (JSON; port of `musicbrainz.ts`). Every request goes through the
//! shared serial limiter.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use valence_core::shared::artist_credit::split_credit;

use crate::http::{Cancel, DAY, GetOptions, HttpDeps, Result, fetch_json};
use crate::limiter::RateLimiter;
use crate::util::{encode_uri_component, lucene_escape};

pub const MB_ROOT: &str = "https://musicbrainz.org/ws/2/";
pub const VA_ID: &str = "89ad4ac3-39f7-470e-963a-56509c546377";
pub const RELEASE_INC: &str = "recordings+artist-credits+labels+release-groups+media+isrcs+genres+tags";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MbArtist {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(rename = "sort-name", default, skip_serializing_if = "Option::is_none")]
    pub sort_name: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MbArtistCredit {
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub joinphrase: Option<String>,
    #[serde(default)]
    pub artist: MbArtist,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MbTag {
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MbReleaseGroup {
    #[serde(default)]
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(rename = "primary-type", default, skip_serializing_if = "Option::is_none")]
    pub primary_type: Option<String>,
    #[serde(rename = "secondary-types", default, skip_serializing_if = "Option::is_none")]
    pub secondary_types: Option<Vec<String>>,
    #[serde(rename = "first-release-date", default, skip_serializing_if = "Option::is_none")]
    pub first_release_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub genres: Option<Vec<MbTag>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<MbTag>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MbTrackRecording {
    #[serde(default)]
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isrcs: Option<Vec<String>>,
    #[serde(rename = "artist-credit", default, skip_serializing_if = "Option::is_none")]
    pub artist_credit: Option<Vec<MbArtistCredit>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MbTrack {
    #[serde(default)]
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<f64>,
    #[serde(rename = "artist-credit", default, skip_serializing_if = "Option::is_none")]
    pub artist_credit: Option<Vec<MbArtistCredit>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recording: Option<MbTrackRecording>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MbMedium {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(rename = "track-count", default, skip_serializing_if = "Option::is_none")]
    pub track_count: Option<u32>,
    #[serde(rename = "track-offset", default, skip_serializing_if = "Option::is_none")]
    pub track_offset: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracks: Option<Vec<MbTrack>>,
    /// Search summaries list the matched track under `track`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track: Option<Vec<MbTrack>>,
}

impl MbMedium {
    /// `m.tracks ?? m.track ?? []`.
    pub fn track_list(&self) -> &[MbTrack] {
        self.tracks.as_deref().or(self.track.as_deref()).unwrap_or(&[])
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MbLabel {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MbLabelInfo {
    #[serde(rename = "catalog-number", default, skip_serializing_if = "Option::is_none")]
    pub catalog_number: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<MbLabel>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MbCoverArtArchive {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub front: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artwork: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MbRelease {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub barcode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disambiguation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
    #[serde(rename = "track-count", default, skip_serializing_if = "Option::is_none")]
    pub track_count: Option<u32>,
    #[serde(rename = "artist-credit", default, skip_serializing_if = "Option::is_none")]
    pub artist_credit: Option<Vec<MbArtistCredit>>,
    #[serde(rename = "release-group", default, skip_serializing_if = "Option::is_none")]
    pub release_group: Option<MbReleaseGroup>,
    #[serde(rename = "label-info", default, skip_serializing_if = "Option::is_none")]
    pub label_info: Option<Vec<MbLabelInfo>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<Vec<MbMedium>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub genres: Option<Vec<MbTag>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<MbTag>>,
    #[serde(rename = "cover-art-archive", default, skip_serializing_if = "Option::is_none")]
    pub cover_art_archive: Option<MbCoverArtArchive>,
}

impl MbRelease {
    pub fn credit(&self) -> &[MbArtistCredit] {
        self.artist_credit.as_deref().unwrap_or(&[])
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MbRecording {
    #[serde(default)]
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
    #[serde(default)]
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disambiguation: Option<String>,
    #[serde(rename = "artist-credit", default, skip_serializing_if = "Option::is_none")]
    pub artist_credit: Option<Vec<MbArtistCredit>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isrcs: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub releases: Option<Vec<MbRelease>>,
}

pub fn credit_string(ac: &[MbArtistCredit]) -> String {
    ac.iter().map(|c| format!("{}{}", c.name, c.joinphrase.as_deref().unwrap_or(""))).collect::<String>().trim().to_string()
}

pub fn credit_sort(ac: &[MbArtistCredit]) -> String {
    ac.iter()
        .map(|c| format!("{}{}", c.artist.sort_name.as_deref().unwrap_or(&c.name), c.joinphrase.as_deref().unwrap_or("")))
        .collect::<String>()
        .trim()
        .to_string()
}

pub fn credit_names(ac: &[MbArtistCredit]) -> Vec<String> {
    ac.iter().map(|c| c.name.clone()).collect()
}

pub fn credit_ids(ac: &[MbArtistCredit]) -> Vec<String> {
    ac.iter().map(|c| c.artist.id.clone()).collect()
}

/// What identification needs from MusicBrainz (a trait so tests can fake it).
pub trait MbApi: Send + Sync {
    fn release(&self, id: &str, cancel: Option<&Cancel>) -> Result<Option<MbRelease>>;
    fn recording(&self, id: &str, cancel: Option<&Cancel>) -> Result<Option<MbRecording>>;
    fn releases_by_barcode(&self, barcode: &str, cancel: Option<&Cancel>) -> Result<Vec<MbRelease>>;
    fn recordings_by_isrc(&self, isrc: &str, cancel: Option<&Cancel>) -> Result<Vec<MbRecording>>;
    /// `tracks` filters on the total track count (used when the plain search misses the edition).
    fn search_releases(
        &self,
        album: &str,
        artist: Option<&str>,
        limit: u32,
        tracks: Option<usize>,
        cancel: Option<&Cancel>,
    ) -> Result<Vec<MbRelease>>;
    fn search_recordings(&self, title: &str, artist: Option<&str>, limit: u32, cancel: Option<&Cancel>) -> Result<Vec<MbRecording>>;
}

pub struct MbClient {
    pub http: HttpDeps,
    pub limiter: Arc<RateLimiter>,
    pub user_agent: Arc<dyn Fn() -> String + Send + Sync>,
}

#[derive(Deserialize, Default)]
struct SearchResult {
    #[serde(default)]
    releases: Option<Vec<MbRelease>>,
    #[serde(default)]
    recordings: Option<Vec<MbRecording>>,
}

fn phrase(s: &str) -> String {
    format!("\"{}\"", lucene_escape(s))
}

impl MbClient {
    fn get<T: serde::de::DeserializeOwned>(&self, path: &str, cancel: Option<&Cancel>) -> Result<Option<T>> {
        let url = format!("{MB_ROOT}{path}{}fmt=json", if path.contains('?') { "&" } else { "?" });
        let mut o = GetOptions::new(&self.limiter);
        o.headers = vec![("User-Agent".into(), (self.user_agent)()), ("Accept".into(), "application/json".into())];
        o.ttl_sec = 30 * DAY;
        o.not_found_ttl_sec = 7 * DAY;
        o.cancel = cancel;
        fetch_json(&self.http, &url, &o)
    }

    fn search(&self, entity: &str, query: &str, limit: u32, cancel: Option<&Cancel>) -> Result<SearchResult> {
        Ok(self.get::<SearchResult>(&format!("{entity}?query={}&limit={limit}", encode_uri_component(query)), cancel)?.unwrap_or_default())
    }
}

impl MbApi for MbClient {
    fn release(&self, id: &str, cancel: Option<&Cancel>) -> Result<Option<MbRelease>> {
        self.get(&format!("release/{id}?inc={RELEASE_INC}"), cancel)
    }

    fn recording(&self, id: &str, cancel: Option<&Cancel>) -> Result<Option<MbRecording>> {
        self.get(&format!("recording/{id}?inc=releases+release-groups+media+artist-credits+isrcs"), cancel)
    }

    fn releases_by_barcode(&self, barcode: &str, cancel: Option<&Cancel>) -> Result<Vec<MbRelease>> {
        Ok(self.search("release", &format!("barcode:{}", lucene_escape(barcode)), 10, cancel)?.releases.unwrap_or_default())
    }

    /// The isrc/ resource ignores inc=releases in JSON (and rejects release-groups), so search by
    /// ISRC instead.
    fn recordings_by_isrc(&self, isrc: &str, cancel: Option<&Cancel>) -> Result<Vec<MbRecording>> {
        Ok(self.search("recording", &format!("isrc:{}", lucene_escape(isrc)), 10, cancel)?.recordings.unwrap_or_default())
    }

    fn search_releases(
        &self,
        album: &str,
        artist: Option<&str>,
        limit: u32,
        tracks: Option<usize>,
        cancel: Option<&Cancel>,
    ) -> Result<Vec<MbRelease>> {
        let mut q = format!("release:{}", phrase(album));
        if let Some(a) = artist.filter(|a| !a.is_empty()) {
            q.push_str(&format!(" AND artist:{}", phrase(a)));
        }
        if let Some(n) = tracks.filter(|n| *n > 0) {
            q.push_str(&format!(" AND tracks:{n}"));
        }
        Ok(self.search("release", &q, limit, cancel)?.releases.unwrap_or_default())
    }

    fn search_recordings(&self, title: &str, artist: Option<&str>, limit: u32, cancel: Option<&Cancel>) -> Result<Vec<MbRecording>> {
        let names: Vec<String> = split_credit(artist.unwrap_or("")).into_iter().take(3).collect();
        let a = if names.len() > 1 {
            format!(" AND ({})", names.iter().map(|n| format!("artist:{}", phrase(n))).collect::<Vec<_>>().join(" OR "))
        } else if let Some(a) = artist.filter(|a| !a.is_empty()) {
            format!(" AND artist:{}", phrase(a))
        } else {
            String::new()
        };
        Ok(self.search("recording", &format!("recording:{}{a}", phrase(title)), limit, cancel)?.recordings.unwrap_or_default())
    }
}
