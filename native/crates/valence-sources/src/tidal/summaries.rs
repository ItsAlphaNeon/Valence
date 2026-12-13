//! TIDAL JSON → UI summaries (see [`super::ipc`]).

use valence_core::model::InLibraryBadge;
use valence_core::shared::artist_credit::join_credit;

use super::config::{ImageSize, image_url};
use super::ipc::*;
use super::mapper::{full_title, main_artists};
use super::types::{TidalAlbum, TidalArtist, TidalArtistRef, TidalPlaylist, TidalTrack};
use crate::context::QueueState;

fn refs(list: Option<&[TidalArtistRef]>, primary: Option<&TidalArtistRef>) -> Vec<TidalArtistRefSummary> {
    let src: Vec<&TidalArtistRef> = match list.filter(|l| !l.is_empty()) {
        Some(l) => l.iter().collect(),
        None => primary.into_iter().collect(),
    };
    src.into_iter().map(|a| TidalArtistRefSummary { id: a.id.to_string(), name: a.name.clone() }).collect()
}

pub fn album_summary(a: &TidalAlbum, badge: InLibraryBadge, queue: Option<QueueState>) -> TidalAlbumSummary {
    let year: i32 = a.release_date.as_deref().and_then(|d| d.get(..4)).and_then(|y| y.parse().ok()).unwrap_or(0);
    TidalAlbumSummary {
        id: a.id.to_string(),
        title: full_title(Some(&a.title), a.version.as_deref()),
        artist: join_credit(&main_artists(a.artists.as_deref(), a.artist.as_ref())),
        artists: refs(a.artists.as_deref(), a.artist.as_ref()),
        cover: image_url(a.cover.as_deref(), ImageSize::Px(640)),
        release_date: a.release_date.clone(),
        year: (year > 0).then_some(year),
        number_of_tracks: a.number_of_tracks.unwrap_or(0),
        number_of_volumes: a.number_of_volumes.unwrap_or(1),
        duration_sec: a.duration.unwrap_or(0.0),
        kind: a.kind.clone().unwrap_or_else(|| "ALBUM".into()),
        explicit: a.explicit.unwrap_or(false),
        quality: a.audio_quality.clone(),
        media_tags: a.media_metadata.as_ref().map(|m| m.tags.clone()).unwrap_or_default(),
        upc: a.upc.clone(),
        url: format!("https://tidal.com/browse/album/{}", a.id),
        badge,
        queue,
    }
}

pub fn track_summary(t: &TidalTrack, in_library: bool, queue: Option<QueueState>) -> TidalTrackSummary {
    TidalTrackSummary {
        id: t.id.to_string(),
        title: full_title(Some(&t.title), t.version.as_deref()),
        artist: join_credit(&main_artists(t.artists.as_deref(), t.artist.as_ref())),
        artists: refs(t.artists.as_deref(), t.artist.as_ref()),
        album: t.album.as_ref().map(|al| TidalTrackAlbumRef {
            id: al.id.to_string(),
            title: full_title(Some(&al.title), al.version.as_deref()),
            cover: image_url(al.cover.as_deref(), ImageSize::Px(320)),
        }),
        track_number: t.track_number,
        volume_number: if t.volume_number == 0 { 1 } else { t.volume_number },
        duration_sec: t.duration,
        explicit: t.explicit.unwrap_or(false),
        isrc: t.isrc.clone(),
        quality: t.audio_quality.clone(),
        streamable: t.streamable(),
        url: format!("https://tidal.com/browse/track/{}", t.id),
        in_library,
        queue,
    }
}

pub fn artist_summary(a: &TidalArtist, library_tracks: u32) -> TidalArtistSummary {
    TidalArtistSummary {
        id: a.id.to_string(),
        name: a.name.clone(),
        picture: image_url(a.picture.as_deref(), ImageSize::Px(320)),
        url: format!("https://tidal.com/browse/artist/{}", a.id),
        in_library: library_tracks > 0,
        library_tracks: (library_tracks > 0).then_some(library_tracks),
    }
}

pub fn playlist_summary(p: &TidalPlaylist, badge: Option<InLibraryBadge>) -> TidalPlaylistSummary {
    // Playlist `image` is 3:2 (750x500); `squareImage` is square.
    let image = match (p.square_image.as_deref().filter(|s| !s.is_empty()), p.image.as_deref().filter(|s| !s.is_empty())) {
        (Some(sq), _) => image_url(Some(sq), ImageSize::Px(640)),
        (None, Some(img)) => image_url(Some(img), ImageSize::Px(640)).map(|u| u.replace("640x640", "750x500")),
        _ => None,
    };
    TidalPlaylistSummary {
        uuid: p.uuid.clone(),
        title: p.title.clone(),
        description: p.description.clone(),
        number_of_tracks: p.number_of_tracks.unwrap_or(0),
        duration_sec: p.duration.unwrap_or(0.0),
        image,
        creator: p.creator.as_ref().and_then(|c| c.name.clone()),
        url: format!("https://tidal.com/browse/playlist/{}", p.uuid),
        badge,
        queue: None,
    }
}
