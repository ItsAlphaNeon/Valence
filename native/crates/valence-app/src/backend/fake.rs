//! Generated library and a simulated player, for running the UI without the real crates (and for
//! measuring big libraries: `VALENCE_FAKE=1 VALENCE_FAKE_TRACKS=50000`).

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use crossbeam_channel::{Receiver, Sender, unbounded};
use parking_lot::Mutex;
use serde_json::Value;
use valence_core::model::{
    AlbumRow, ArtistRow, FavoriteCounts, GenreRow, HistoryEntry, LibraryCollection, LibraryStats, LyricsKind, PlayedFilter, RIP_GENRE,
    RipGameRow, SortDir, TrackQuery, TrackRow, TrackSort, TrackSortKey, TrackTags,
};

use super::*;

const ARTISTS: &[&str] = &[
    "Aurora Lane",
    "The Paper Kites",
    "Nightfall Choir",
    "Mira Okafor",
    "Glass Harbor",
    "Sundial",
    "Kenji Arata",
    "Low Tide Club",
    "Velvet Static",
    "Hollow Pines",
    "Ines Duarte",
    "Polar Fields",
    "The Lanterns",
    "Noor & The Wild",
    "Copper Moth",
    "Saoirse Quinn",
    "Midnight Atlas",
    "Echo Valley",
    "Petra Lind",
    "Blue Orchard",
];
const WORDS: &[&str] = &[
    "Morning",
    "Glass",
    "River",
    "Static",
    "Golden",
    "Hours",
    "Paper",
    "Moon",
    "Signal",
    "Northern",
    "Lights",
    "Echo",
    "Velvet",
    "Summer",
    "Rain",
    "City",
    "Ghost",
    "Fire",
    "Heart",
    "Ocean",
    "Wires",
    "Satellite",
    "Dream",
    "Shadow",
    "Bloom",
    "Silver",
    "Harbor",
    "Winter",
    "Dust",
    "Wild",
    "Neon",
    "Quiet",
    "Electric",
    "Wonder",
    "Hollow",
    "Fields",
];
const GENRES: &[&str] = &["Indie Pop", "Electronic", "Folk", "Rock", "Jazz", "Ambient", "Hip-Hop", "Classical", "Soul", "Synthwave"];
const GAMES: &[&str] = &[
    "Super Mario 64",
    "The Legend of Zelda: Ocarina of Time",
    "Sonic Adventure 2",
    "Kirby Super Star",
    "Pokémon Red and Blue",
    "EarthBound",
    "Undertale",
];

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn pick<'a>(&mut self, xs: &'a [&'a str]) -> &'a str {
        xs[(self.next() % xs.len() as u64) as usize]
    }
    fn range(&mut self, lo: u64, hi: u64) -> u64 {
        lo + self.next() % (hi - lo).max(1)
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

struct Data {
    tracks: Vec<TrackRow>,
    albums: Vec<AlbumRow>,
    playlists: Vec<(PlaylistInfo, Vec<i64>)>,
    plays: Vec<(i64, i64)>,
    settings: HashMap<String, Value>,
    liked_albums: HashSet<i64>,
    liked_artists: HashSet<String>,
    lyrics: HashMap<i64, String>,
}

pub struct FakeLibrary {
    data: Mutex<Data>,
    subs: Mutex<Vec<Sender<LibraryEvent>>>,
}

const LRC: &str = "[00:00.50]♪\n[00:04.00]Morning comes in through the window\n[00:08.20]Paper skies and silver light\n[00:12.40]I can hear the river calling\n[00:16.60]Every signal burning bright\n[00:21.00]\n[00:22.00]Hold on, hold on to the static\n[00:26.30]Hold on, the night is electric\n[00:30.50]Golden hours, northern lights\n[00:34.80]Carry me home tonight\n[00:39.00]Ghosts in the wires are singing\n[00:43.20]Ocean of satellites\n[00:47.50]Hold on, hold on to the static\n[00:51.80]Hold on, the night is electric\n";

impl FakeLibrary {
    pub fn new(n: usize) -> Self {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        let mut tracks = Vec::with_capacity(n);
        let mut albums = Vec::new();
        let now = now_ms();
        let mut id = 1i64;
        let mut album_id = 1i64;
        while tracks.len() < n {
            let rip = album_id % 13 == 0;
            let artist = if rip { "SiIvaGunner".to_string() } else { rng.pick(ARTISTS).to_string() };
            let title = if rip {
                format!("{} Rips Vol. {}", rng.pick(GAMES), album_id / 13)
            } else {
                format!("{} {}", rng.pick(WORDS), rng.pick(WORDS))
            };
            let year = 1995 + (rng.next() % 30) as i32;
            let genre = if rip { RIP_GENRE.to_string() } else { rng.pick(GENRES).to_string() };
            let count = rng.range(4, 15) as u32;
            let added = now - (rng.next() % (400 * 86_400_000)) as i64;
            let lossless = rng.next().is_multiple_of(3);
            let game = rip.then(|| rng.pick(GAMES).to_string());
            let mut dur_total = 0u64;
            let start = tracks.len();
            for no in 1..=count {
                if tracks.len() >= n {
                    break;
                }
                let d = rng.range(120_000, 330_000);
                dur_total += d;
                let t_title = if rip {
                    format!("{} - {}", rng.pick(WORDS), game.clone().unwrap_or_default())
                } else {
                    format!("{} {}", rng.pick(WORDS), rng.pick(WORDS))
                };
                tracks.push(TrackRow {
                    id,
                    rel_path: format!("{artist}/{title} ({year})/{t_title}.mp3"),
                    title: t_title,
                    artist: if !rip && rng.next().is_multiple_of(9) {
                        format!("{artist} feat. {}", rng.pick(ARTISTS))
                    } else {
                        artist.clone()
                    },
                    album: title.clone(),
                    album_artist: artist.clone(),
                    track_no: Some(no),
                    track_total: Some(count),
                    disc_no: Some(if count > 10 && no > count / 2 { 2 } else { 1 }),
                    disc_total: Some(if count > 10 { 2 } else { 1 }),
                    year: Some(year),
                    date: Some(format!("{year}-0{}-1{}", 1 + rng.next() % 9, rng.next() % 9)),
                    genre: Some(genre.clone()),
                    duration_ms: d,
                    codec: if lossless { "flac".into() } else { "mp3".into() },
                    bitrate: if lossless { 900_000 } else { 320_000 },
                    sample_rate: 44_100,
                    lossless,
                    rating: [0, 0, 0, 3, 4, 5][(rng.next() % 6) as usize],
                    album_id: Some(album_id),
                    art_hash: None,
                    added_at: added,
                    lyrics_kind: if id % 3 == 0 { LyricsKind::Synced } else { LyricsKind::None },
                    play_count: (rng.next() % 40) as u32 * u32::from(!rng.next().is_multiple_of(3)),
                    last_played: rng.next().is_multiple_of(2).then(|| now - (rng.next() % (30 * 86_400_000)) as i64),
                    liked: rng.next().is_multiple_of(11),
                    hq_rip: if rip { if album_id % 26 == 0 { "YouTube".into() } else { "SiIvaGunner".into() } } else { String::new() },
                    rip_game: game.clone(),
                    composer: rng.next().is_multiple_of(4).then(|| rng.pick(ARTISTS).to_string()),
                    ..Default::default()
                });
                id += 1;
            }
            for t in &mut tracks[start..] {
                if t.liked {
                    t.liked_at = Some(now - (rng.next() % (60 * 86_400_000)) as i64);
                }
            }
            albums.push(AlbumRow {
                id: album_id,
                title: title.clone(),
                album_artist: artist.clone(),
                year: Some(year),
                track_count: (tracks.len() - start) as u32,
                track_total: Some(count),
                duration_ms: dur_total,
                art_hash: None,
                rel_dir: format!("{artist}/{title} ({year})"),
                genre: Some(genre),
                added_at: added,
                compilation: false,
                hq_rip: if rip { tracks[start].hq_rip.clone() } else { String::new() },
                liked: rng.next().is_multiple_of(7),
            });
            album_id += 1;
        }
        let liked_albums = albums.iter().filter(|a| a.liked).map(|a| a.id).collect();
        let pick_ids =
            |rng: &mut Rng, k: usize| (0..k).map(|_| tracks[(rng.next() % tracks.len().max(1) as u64) as usize].id).collect::<Vec<_>>();
        let playlists = vec![
            (pl("p1", "Late night drive", PlaylistKind::Static, None), pick_ids(&mut rng, 24)),
            (pl("p2", "Focus", PlaylistKind::Static, None), pick_ids(&mut rng, 40)),
            (pl("p3", "Gym", PlaylistKind::Static, None), pick_ids(&mut rng, 18)),
            (
                pl(
                    "s1",
                    "Five stars",
                    PlaylistKind::Smart,
                    Some(SmartRules {
                        match_: SmartMatch::All,
                        rules: vec![SmartRule { field: SmartField::Rating, op: SmartOp::Is, value: Value::from(5), value2: None }],
                        limit: None,
                        sort: None,
                    }),
                ),
                vec![],
            ),
        ];
        let plays = (0..200).map(|i| (tracks[(rng.next() % tracks.len().max(1) as u64) as usize].id, now - i * 3_600_000)).collect();
        let lyrics = tracks.iter().filter(|t| t.lyrics_kind == LyricsKind::Synced).map(|t| (t.id, LRC.to_string())).collect();
        FakeLibrary {
            data: Mutex::new(Data {
                tracks,
                albums,
                playlists,
                plays,
                settings: HashMap::new(),
                liked_albums,
                liked_artists: HashSet::new(),
                lyrics,
            }),
            subs: Mutex::new(Vec::new()),
        }
    }

    fn emit(&self, ev: LibraryEvent) {
        self.subs.lock().retain(|s| s.send(ev.clone()).is_ok());
    }

    fn changed(&self, c: LibraryChange) {
        self.emit(LibraryEvent::Changed(c));
    }

    fn filter(d: &Data, q: &TrackQuery) -> Vec<TrackRow> {
        let coll = q.collection.unwrap_or(if q.album_id.is_some() || q.playlist_id.is_some() || q.liked == Some(true) {
            LibraryCollection::All
        } else {
            LibraryCollection::Main
        });
        let search = q.search.as_ref().map(|s| s.to_lowercase());
        let playlist: Option<Vec<i64>> =
            q.playlist_id.as_ref().map(|p| d.playlists.iter().find(|(i, _)| &i.id == p).map(|(_, ids)| ids.clone()).unwrap_or_default());
        let mut rows: Vec<TrackRow> = d
            .tracks
            .iter()
            .filter(|t| match coll {
                LibraryCollection::Main => t.hq_rip.is_empty(),
                LibraryCollection::Rips => !t.hq_rip.is_empty(),
                LibraryCollection::All => true,
            })
            .filter(|t| q.album_id.is_none_or(|a| t.album_id == Some(a)))
            .filter(|t| q.album_artist.as_ref().is_none_or(|a| t.album_artist.eq_ignore_ascii_case(a)))
            .filter(|t| q.artist.as_ref().is_none_or(|a| t.artist.eq_ignore_ascii_case(a)))
            .filter(|t| q.genre.as_ref().is_none_or(|g| t.genre.as_deref() == Some(g)))
            .filter(|t| q.rip_game.as_ref().is_none_or(|g| t.rip_game.as_deref() == Some(g)))
            .filter(|t| q.rip_kinds.as_ref().is_none_or(|k| k.contains(&t.hq_rip)))
            .filter(|t| q.liked != Some(true) || t.liked)
            .filter(|t| match q.played {
                Some(PlayedFilter::Never) => t.play_count == 0,
                Some(PlayedFilter::Recent) => t.last_played.is_some(),
                Some(PlayedFilter::Most) => t.play_count > 0,
                None => true,
            })
            .filter(|t| {
                search.as_ref().is_none_or(|s| {
                    t.title.to_lowercase().contains(s) || t.artist.to_lowercase().contains(s) || t.album.to_lowercase().contains(s)
                })
            })
            .cloned()
            .collect();
        if let Some(ids) = playlist {
            let by: HashMap<i64, TrackRow> = rows.into_iter().map(|t| (t.id, t)).collect();
            rows = ids.iter().filter_map(|i| by.get(i).cloned()).collect();
        }
        let sort = q.sort.or(if q.liked == Some(true) { Some(TrackSort { key: TrackSortKey::LikedAt, dir: SortDir::Desc }) } else { None });
        let sort = sort.or(match q.played {
            Some(PlayedFilter::Recent) => Some(TrackSort { key: TrackSortKey::LastPlayed, dir: SortDir::Desc }),
            Some(PlayedFilter::Most) => Some(TrackSort { key: TrackSortKey::PlayCount, dir: SortDir::Desc }),
            _ => None,
        });
        if let Some(s) = sort {
            use std::cmp::Ordering;
            let cmp = |a: &TrackRow, b: &TrackRow| -> Ordering {
                match s.key {
                    TrackSortKey::Title => a.title.to_lowercase().cmp(&b.title.to_lowercase()),
                    TrackSortKey::Artist => a.artist.to_lowercase().cmp(&b.artist.to_lowercase()),
                    TrackSortKey::Album => a.album.to_lowercase().cmp(&b.album.to_lowercase()),
                    TrackSortKey::AlbumArtist => a.album_artist.cmp(&b.album_artist),
                    TrackSortKey::TrackNo => a.track_no.cmp(&b.track_no),
                    TrackSortKey::DiscNo => a.disc_no.cmp(&b.disc_no),
                    TrackSortKey::Year => a.year.cmp(&b.year),
                    TrackSortKey::Genre => a.genre.cmp(&b.genre),
                    TrackSortKey::DurationMs => a.duration_ms.cmp(&b.duration_ms),
                    TrackSortKey::Codec => a.codec.cmp(&b.codec),
                    TrackSortKey::Bitrate => a.bitrate.cmp(&b.bitrate),
                    TrackSortKey::Rating => a.rating.cmp(&b.rating),
                    TrackSortKey::AddedAt => a.added_at.cmp(&b.added_at),
                    TrackSortKey::PlayCount => a.play_count.cmp(&b.play_count),
                    TrackSortKey::LastPlayed => a.last_played.cmp(&b.last_played),
                    TrackSortKey::LikedAt => a.liked_at.cmp(&b.liked_at),
                    TrackSortKey::Composer => a.composer.cmp(&b.composer),
                    TrackSortKey::RipGame => a.rip_game.cmp(&b.rip_game),
                }
            };
            rows.sort_by(|a, b| if s.dir == SortDir::Asc { cmp(a, b) } else { cmp(b, a) });
        } else if q.playlist_id.is_none() {
            rows.sort_by(|a, b| {
                (a.album_artist.to_lowercase(), &a.album, a.disc_no, a.track_no).cmp(&(
                    b.album_artist.to_lowercase(),
                    &b.album,
                    b.disc_no,
                    b.track_no,
                ))
            });
        }
        if matches!(q.played, Some(PlayedFilter::Recent) | Some(PlayedFilter::Most)) {
            rows.truncate(100);
        }
        rows
    }

    fn album_rows(d: &Data, q: &AlbumQuery) -> Vec<AlbumRow> {
        let coll = q.collection.unwrap_or(if q.liked == Some(true) { LibraryCollection::All } else { LibraryCollection::Main });
        let mut v: Vec<AlbumRow> = d
            .albums
            .iter()
            .filter(|a| match coll {
                LibraryCollection::Main => a.hq_rip.is_empty(),
                LibraryCollection::Rips => !a.hq_rip.is_empty(),
                LibraryCollection::All => true,
            })
            .filter(|a| q.album_artist.as_ref().is_none_or(|x| a.album_artist.eq_ignore_ascii_case(x)))
            .filter(|a| q.genre.as_ref().is_none_or(|g| a.genre.as_deref() == Some(g)))
            .filter(|a| q.rip_kinds.as_ref().is_none_or(|k| k.contains(&a.hq_rip)))
            .filter(|a| q.liked != Some(true) || d.liked_albums.contains(&a.id))
            .filter(|a| q.search.as_ref().is_none_or(|s| a.title.to_lowercase().contains(&s.to_lowercase())))
            .cloned()
            .map(|mut a| {
                a.liked = d.liked_albums.contains(&a.id);
                a
            })
            .collect();
        match q.sort.unwrap_or(AlbumSort::Artist) {
            AlbumSort::Title => v.sort_by_key(|a| a.title.to_lowercase()),
            AlbumSort::Year => v.sort_by_key(|a| (a.year, a.title.to_lowercase())),
            AlbumSort::Added | AlbumSort::LikedAt => v.sort_by_key(|a| std::cmp::Reverse(a.added_at)),
            AlbumSort::Artist => v.sort_by_key(|a| (a.album_artist.to_lowercase(), a.year, a.title.to_lowercase())),
        }
        v
    }
}

fn pl(id: &str, name: &str, kind: PlaylistKind, rules: Option<SmartRules>) -> PlaylistInfo {
    PlaylistInfo { id: id.into(), name: name.into(), kind, rel_path: None, source_key: None, rules, count: 0, updated_at: now_ms() }
}

fn play_item(t: &TrackRow) -> PlayItem {
    PlayItem {
        id: format!("t{}", t.id),
        track_id: Some(t.id),
        path: t.rel_path.clone(),
        title: t.title.clone(),
        artist: t.artist.clone(),
        album: t.album.clone(),
        album_key: t.album_id.map(|a| format!("a{a}")),
        track_no: t.track_no,
        disc_no: t.disc_no,
        duration_ms: t.duration_ms,
        art_hash: t.art_hash.clone(),
    }
}

impl LibraryApi for FakeLibrary {
    fn stats(&self) -> LibraryStats {
        let d = self.data.lock();
        let main: Vec<&TrackRow> = d.tracks.iter().filter(|t| t.hq_rip.is_empty()).collect();
        LibraryStats {
            tracks: main.len() as u32,
            albums: d.albums.iter().filter(|a| a.hq_rip.is_empty()).count() as u32,
            artists: main.iter().map(|t| &t.album_artist).collect::<HashSet<_>>().len() as u32,
            duration_ms: main.iter().map(|t| t.duration_ms).sum(),
            bytes: main.len() as u64 * 9_000_000,
            rip_tracks: (d.tracks.len() - main.len()) as u32,
            rip_albums: d.albums.iter().filter(|a| !a.hq_rip.is_empty()).count() as u32,
            library_root: "(generated library)".into(),
            scanning: false,
        }
    }
    fn tracks(&self, q: &TrackQuery) -> TracksPage {
        let d = self.data.lock();
        let rows = Self::filter(&d, q);
        let total = rows.len() as u32;
        let off = q.offset.unwrap_or(0) as usize;
        let lim = q.limit.map(|l| l as usize).unwrap_or(usize::MAX);
        TracksPage { rows: rows.into_iter().skip(off).take(lim).collect(), total }
    }
    fn track_ids(&self, q: &TrackQuery) -> Vec<i64> {
        Self::filter(&self.data.lock(), q).iter().map(|t| t.id).collect()
    }
    fn track(&self, id: i64) -> Option<TrackRow> {
        self.data.lock().tracks.iter().find(|t| t.id == id).cloned()
    }
    fn tracks_by_ids(&self, ids: &[i64]) -> Vec<TrackRow> {
        let d = self.data.lock();
        ids.iter().filter_map(|i| d.tracks.iter().find(|t| t.id == *i).cloned()).collect()
    }
    fn album(&self, id: i64) -> Option<AlbumDetail> {
        let d = self.data.lock();
        let mut album = d.albums.iter().find(|a| a.id == id)?.clone();
        album.liked = d.liked_albums.contains(&id);
        let mut tracks: Vec<TrackRow> = d.tracks.iter().filter(|t| t.album_id == Some(id)).cloned().collect();
        tracks.sort_by_key(|t| (t.disc_no, t.track_no));
        Some(AlbumDetail { album, tracks })
    }
    fn albums(&self, q: &AlbumQuery) -> Vec<AlbumRow> {
        Self::album_rows(&self.data.lock(), q)
    }
    fn albums_page(&self, q: &AlbumQuery) -> AlbumsPage {
        let all = Self::album_rows(&self.data.lock(), q);
        let total = all.len() as u32;
        AlbumsPage {
            rows: all.into_iter().skip(q.offset.unwrap_or(0) as usize).take(q.limit.unwrap_or(u32::MAX) as usize).collect(),
            total,
        }
    }
    fn artists(&self, collection: LibraryCollection) -> Vec<ArtistRow> {
        let d = self.data.lock();
        let mut m: HashMap<String, ArtistRow> = HashMap::new();
        for a in d
            .albums
            .iter()
            .filter(|a| collection == LibraryCollection::All || a.hq_rip.is_empty() == (collection == LibraryCollection::Main))
        {
            let e = m.entry(a.album_artist.clone()).or_insert_with(|| ArtistRow {
                name: a.album_artist.clone(),
                liked: d.liked_artists.contains(&a.album_artist.to_lowercase()),
                ..Default::default()
            });
            e.album_count += 1;
            e.track_count += a.track_count;
            if e.art_hash.is_none() {
                e.art_hash = a.art_hash.clone();
            }
        }
        let mut v: Vec<ArtistRow> = m.into_values().collect();
        v.sort_by_key(|a| a.name.to_lowercase());
        v
    }
    fn genres(&self) -> Vec<GenreRow> {
        let d = self.data.lock();
        let mut m: HashMap<String, GenreRow> = HashMap::new();
        for a in d.albums.iter().filter(|a| a.hq_rip.is_empty()) {
            let g = a.genre.clone().unwrap_or_default();
            let e = m.entry(g.clone()).or_insert_with(|| GenreRow { name: g, ..Default::default() });
            e.album_count += 1;
            e.track_count += a.track_count;
        }
        let mut v: Vec<GenreRow> = m.into_values().collect();
        v.sort_by_key(|g| std::cmp::Reverse(g.track_count));
        v
    }
    fn search(&self, text: &str, collection: LibraryCollection) -> SearchResult {
        let q = TrackQuery { search: Some(text.into()), collection: Some(collection), ..Default::default() };
        let d = self.data.lock();
        let tracks = Self::filter(&d, &q);
        let s = text.to_lowercase();
        let albums = Self::album_rows(&d, &AlbumQuery { search: Some(text.into()), collection: Some(collection), ..Default::default() });
        drop(d);
        let artists = if collection == LibraryCollection::Rips {
            vec![]
        } else {
            self.artists(LibraryCollection::Main).into_iter().filter(|a| a.name.to_lowercase().contains(&s)).collect()
        };
        let games = if collection == LibraryCollection::Main {
            vec![]
        } else {
            self.rip_games().into_iter().filter(|g| g.name.to_lowercase().contains(&s)).collect()
        };
        SearchResult {
            track_total: tracks.len() as u32,
            tracks: tracks.into_iter().take(50).collect(),
            albums: albums.into_iter().take(24).collect(),
            artists,
            games,
        }
    }
    fn set_rating(&self, ids: &[i64], stars: u8) {
        let mut d = self.data.lock();
        for t in d.tracks.iter_mut().filter(|t| ids.contains(&t.id)) {
            t.rating = stars.min(5);
        }
        drop(d);
        self.changed(LibraryChange { tracks: Some(ids.to_vec()), ..Default::default() });
    }
    fn get_tags(&self, id: i64) -> Option<TrackTags> {
        let d = self.data.lock();
        let t = d.tracks.iter().find(|t| t.id == id)?;
        Some(TrackTags {
            title: Some(t.title.clone()),
            artist: Some(t.artist.clone()),
            album: Some(t.album.clone()),
            albumartist: Some(t.album_artist.clone()),
            tracknumber: t.track_no,
            totaltracks: t.track_total,
            discnumber: t.disc_no,
            totaldiscs: t.disc_total,
            date: t.date.clone(),
            genre: t.genre.clone(),
            composer: t.composer.clone(),
            lyrics: d.lyrics.get(&id).cloned(),
            rating: Some(t.rating),
            hq_rip: (!t.hq_rip.is_empty()).then(|| t.hq_rip.clone()),
            rip_game: t.rip_game.clone(),
            ..Default::default()
        })
    }
    fn edit_tags(&self, ids: &[i64], patch: &serde_json::Map<String, Value>) -> EditTagsResult {
        let mut d = self.data.lock();
        let s = |k: &str| patch.get(k).map(|v| v.as_str().map(str::to_string));
        for t in d.tracks.iter_mut().filter(|t| ids.contains(&t.id)) {
            if let Some(v) = s("title") {
                t.title = v.unwrap_or_default();
            }
            if let Some(v) = s("artist") {
                t.artist = v.unwrap_or_default();
            }
            if let Some(v) = s("album") {
                t.album = v.unwrap_or_default();
            }
            if let Some(v) = s("albumartist") {
                t.album_artist = v.unwrap_or_default();
            }
            if let Some(v) = s("genre") {
                t.genre = v;
            }
            if let Some(v) = s("composer") {
                t.composer = v;
            }
            if let Some(v) = s("hq_rip") {
                t.hq_rip = v.unwrap_or_default();
            }
        }
        if let Some(Value::String(l)) = patch.get("lyrics") {
            for id in ids {
                d.lyrics.insert(*id, l.clone());
            }
        }
        drop(d);
        self.changed(LibraryChange { tracks: Some(ids.to_vec()), ..Default::default() });
        EditTagsResult { updated: ids.len() as u32, ..Default::default() }
    }
    fn set_artwork(&self, _ids: &[i64], _image: Option<PathBuf>) -> anyhow::Result<()> {
        anyhow::bail!("Artwork editing needs the real library")
    }
    fn reveal(&self, _id: i64) {}
    fn playlists(&self) -> Vec<PlaylistInfo> {
        let d = self.data.lock();
        d.playlists
            .iter()
            .map(|(p, ids)| {
                let mut p = p.clone();
                p.count =
                    if p.kind == PlaylistKind::Smart { d.tracks.iter().filter(|t| t.rating == 5).count() as u32 } else { ids.len() as u32 };
                p
            })
            .collect()
    }
    fn playlist_tracks(&self, id: &str) -> Vec<TrackRow> {
        let d = self.data.lock();
        let Some((p, ids)) = d.playlists.iter().find(|(p, _)| p.id == id) else { return vec![] };
        if p.kind == PlaylistKind::Smart {
            return d.tracks.iter().filter(|t| t.rating == 5).cloned().collect();
        }
        ids.iter().filter_map(|i| d.tracks.iter().find(|t| t.id == *i).cloned()).collect()
    }
    fn create_playlist(&self, name: &str, ids: &[i64]) -> anyhow::Result<String> {
        let id = format!("p{}", now_ms());
        self.data.lock().playlists.push((pl(&id, name, PlaylistKind::Static, None), ids.to_vec()));
        self.changed(LibraryChange { playlists: true, ..Default::default() });
        Ok(id)
    }
    fn add_to_playlist(&self, id: &str, ids: &[i64]) -> anyhow::Result<()> {
        if let Some((_, v)) = self.data.lock().playlists.iter_mut().find(|(p, _)| p.id == id) {
            v.extend_from_slice(ids);
        }
        self.changed(LibraryChange { playlists: true, ..Default::default() });
        Ok(())
    }
    fn set_playlist_items(&self, id: &str, ids: &[i64]) -> anyhow::Result<()> {
        if let Some((_, v)) = self.data.lock().playlists.iter_mut().find(|(p, _)| p.id == id) {
            *v = ids.to_vec();
        }
        self.changed(LibraryChange { playlists: true, ..Default::default() });
        Ok(())
    }
    fn rename_playlist(&self, id: &str, name: &str) -> anyhow::Result<()> {
        if let Some((p, _)) = self.data.lock().playlists.iter_mut().find(|(p, _)| p.id == id) {
            p.name = name.into();
        }
        self.changed(LibraryChange { playlists: true, ..Default::default() });
        Ok(())
    }
    fn delete_playlist(&self, id: &str) -> anyhow::Result<()> {
        self.data.lock().playlists.retain(|(p, _)| p.id != id);
        self.changed(LibraryChange { playlists: true, ..Default::default() });
        Ok(())
    }
    fn save_smart_playlist(&self, name: &str, rules: &SmartRules, id: Option<&str>) -> anyhow::Result<String> {
        let mut d = self.data.lock();
        let id = match id.and_then(|id| d.playlists.iter_mut().find(|(p, _)| p.id == id)) {
            Some((p, _)) => {
                p.name = name.into();
                p.rules = Some(rules.clone());
                p.id.clone()
            }
            None => {
                let id = format!("s{}", now_ms());
                d.playlists.push((pl(&id, name, PlaylistKind::Smart, Some(rules.clone())), vec![]));
                id
            }
        };
        drop(d);
        self.changed(LibraryChange { playlists: true, ..Default::default() });
        Ok(id)
    }
    fn play_items(&self, ids: &[i64]) -> Vec<PlayItem> {
        let d = self.data.lock();
        let by: HashMap<i64, &TrackRow> = d.tracks.iter().map(|t| (t.id, t)).collect();
        ids.iter().filter_map(|i| by.get(i).map(|t| play_item(t))).collect()
    }
    fn set_liked(&self, target: &LikeTarget, liked: bool) {
        let mut d = self.data.lock();
        let now = now_ms();
        match target {
            LikeTarget::Tracks(ids) => {
                for t in d.tracks.iter_mut().filter(|t| ids.contains(&t.id)) {
                    t.liked = liked;
                    t.liked_at = liked.then_some(now);
                }
            }
            LikeTarget::Albums(ids) => {
                for id in ids {
                    if liked {
                        d.liked_albums.insert(*id);
                    } else {
                        d.liked_albums.remove(id);
                    }
                }
            }
            LikeTarget::Artists(names) => {
                for n in names {
                    if liked {
                        d.liked_artists.insert(n.to_lowercase());
                    } else {
                        d.liked_artists.remove(&n.to_lowercase());
                    }
                }
            }
        }
        drop(d);
        self.changed(LibraryChange { favorites: true, ..Default::default() });
    }
    fn favorite_counts(&self) -> FavoriteCounts {
        let d = self.data.lock();
        FavoriteCounts {
            tracks: d.tracks.iter().filter(|t| t.liked).count() as u32,
            albums: d.liked_albums.len() as u32,
            artists: d.liked_artists.len() as u32,
        }
    }
    fn history(&self, limit: u32) -> Vec<HistoryEntry> {
        let d = self.data.lock();
        d.plays
            .iter()
            .take(limit as usize)
            .filter_map(|(id, at)| {
                d.tracks.iter().find(|t| t.id == *id).map(|t| HistoryEntry {
                    track: t.clone(),
                    played_at: *at,
                    device_id: "this-pc".into(),
                })
            })
            .collect()
    }
    fn listening_stats(&self, _range: StatsRange) -> ListeningStats {
        let d = self.data.lock();
        let mut count: HashMap<i64, u32> = HashMap::new();
        for (id, _) in &d.plays {
            *count.entry(*id).or_default() += 1;
        }
        let mut top: Vec<(TrackRow, u32)> =
            count.iter().filter_map(|(id, n)| d.tracks.iter().find(|t| t.id == *id).map(|t| (t.clone(), *n))).collect();
        top.sort_by_key(|(t, _)| t.id);
        top.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        let mut by_artist: HashMap<String, u32> = HashMap::new();
        for (t, n) in &top {
            *by_artist.entry(t.album_artist.clone()).or_default() += n;
        }
        let mut top_artists: Vec<TopArtist> =
            by_artist.into_iter().map(|(name, plays)| TopArtist { name, plays, ms: plays as u64 * 200_000, art_hash: None }).collect();
        top_artists.sort_by_key(|a| std::cmp::Reverse(a.plays));
        let mut by_album: HashMap<i64, u32> = HashMap::new();
        for (t, n) in &top {
            if let Some(a) = t.album_id {
                *by_album.entry(a).or_default() += n;
            }
        }
        let mut top_albums: Vec<(AlbumRow, u32)> =
            by_album.into_iter().filter_map(|(id, n)| d.albums.iter().find(|a| a.id == id).map(|a| (a.clone(), n))).collect();
        top_albums.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        let mut rng = Rng(42);
        ListeningStats {
            plays: d.plays.len() as u32,
            skips: 12,
            ms: d.plays.len() as u64 * 210_000,
            distinct_tracks: count.len() as u32,
            distinct_artists: top_artists.len() as u32,
            top_tracks: top.into_iter().take(10).map(|(track, plays)| TopTrack { track, plays }).collect(),
            top_albums: top_albums.into_iter().take(10).map(|(album, plays)| TopAlbum { album, plays }).collect(),
            top_artists: top_artists.into_iter().take(10).collect(),
            by_day: (0..30).map(|i| DayStat { day: format!("2026-11-{:02}", i % 30 + 1), plays: rng.range(0, 30) as u32, ms: 0 }).collect(),
            by_hour: (0..24).map(|h| if (8..23).contains(&h) { rng.range(2, 20) as u32 } else { rng.range(0, 3) as u32 }).collect(),
            by_weekday: (0..7).map(|_| rng.range(10, 40) as u32).collect(),
            formats: vec![
                FormatCount { label: "MP3 320".into(), tracks: 2100 },
                FormatCount { label: "FLAC".into(), tracks: 700 },
                FormatCount { label: "AAC 256".into(), tracks: 200 },
            ],
            library: LibraryStats::default(),
            first_play: d.plays.last().map(|p| p.1),
        }
    }
    fn rip_games(&self) -> Vec<RipGameRow> {
        let d = self.data.lock();
        let mut m: HashMap<String, u32> = HashMap::new();
        for t in d.tracks.iter().filter(|t| !t.hq_rip.is_empty()) {
            if let Some(g) = &t.rip_game {
                *m.entry(g.clone()).or_default() += 1;
            }
        }
        let mut v: Vec<RipGameRow> = m.into_iter().map(|(name, track_count)| RipGameRow { name, track_count, art_hash: None }).collect();
        v.sort_by_key(|g| g.name.to_lowercase());
        v
    }
    fn record_play(&self, track_id: i64, played_at: i64, _ms: u64, _completed: bool, skipped: bool) {
        if skipped {
            return;
        }
        let mut d = self.data.lock();
        d.plays.insert(0, (track_id, played_at));
        if let Some(t) = d.tracks.iter_mut().find(|t| t.id == track_id) {
            t.play_count += 1;
            t.last_played = Some(played_at);
        }
        drop(d);
        self.changed(LibraryChange { plays: true, tracks: Some(vec![track_id]), ..Default::default() });
    }
    fn art_path(&self, _hash: &str, _size: u32) -> Option<PathBuf> {
        None
    }
    fn art_original(&self, _album_id: i64) -> Option<PathBuf> {
        None
    }
    fn art_color(&self, _hash: &str) -> Option<Rgb> {
        None
    }
    fn rescan(&self, _force: bool) -> Result<valence_core::model::ScanSummary, String> {
        Ok(Default::default())
    }
    fn subscribe(&self) -> Receiver<LibraryEvent> {
        let (tx, rx) = unbounded();
        self.subs.lock().push(tx);
        rx
    }
    fn settings_all(&self) -> HashMap<String, Value> {
        self.data.lock().settings.clone()
    }
    fn setting_set(&self, key: &str, value: Value) {
        self.data.lock().settings.insert(key.to_string(), value.clone());
        self.emit(LibraryEvent::SettingChanged(key.to_string(), value));
    }
    fn library_root(&self) -> PathBuf {
        std::env::var_os("VALENCE_LIBRARY_ROOT").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("(generated)"))
    }
    fn data_dir(&self) -> PathBuf {
        std::env::var_os("VALENCE_DATA_DIR").map(PathBuf::from).unwrap_or_default()
    }
}

// ---- simulated player ----

struct PState {
    st: PlayerState,
    context: Vec<PlayItem>,
    pos_in_ctx: usize,
    started: Option<(Instant, u64)>,
    play_started_at: i64,
}

pub struct FakePlayer {
    inner: Arc<Mutex<PState>>,
    subs: Arc<Mutex<Vec<Sender<PlayerEvent>>>>,
}

impl FakePlayer {
    pub fn new() -> Self {
        let inner =
            Arc::new(Mutex::new(PState { st: PlayerState::default(), context: vec![], pos_in_ctx: 0, started: None, play_started_at: 0 }));
        let subs: Arc<Mutex<Vec<Sender<PlayerEvent>>>> = Arc::new(Mutex::new(vec![]));
        let (i2, s2) = (inner.clone(), subs.clone());
        std::thread::Builder::new()
            .name("fake-player".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(Duration::from_millis(250));
                    let mut p = i2.lock();
                    if !p.st.playing {
                        continue;
                    }
                    let Some((t0, base)) = p.started else { continue };
                    let pos = base + t0.elapsed().as_millis() as u64;
                    p.st.position_ms = pos.min(p.st.duration_ms);
                    let (pos, dur) = (p.st.position_ms, p.st.duration_ms);
                    if pos >= dur && dur > 0 {
                        Self::advance(&mut p, &s2, true);
                        drop(p);
                        Self::broadcast(&s2, PlayerEvent::State);
                    } else {
                        drop(p);
                        Self::broadcast(&s2, PlayerEvent::Position { position_ms: pos, duration_ms: dur });
                    }
                }
            })
            .ok();
        FakePlayer { inner, subs }
    }

    fn broadcast(subs: &Mutex<Vec<Sender<PlayerEvent>>>, ev: PlayerEvent) {
        subs.lock().retain(|s| s.send(ev.clone()).is_ok());
    }

    fn snapshot(p: &mut PState) {
        let upcoming: Vec<PlayItem> = p.context.iter().skip(p.pos_in_ctx + 1).take(200).cloned().collect();
        p.st.queue.context.upcoming = upcoming;
        p.st.queue.context.position = p.pos_in_ctx as i64;
        p.st.queue.context.length = p.context.len() as u32;
    }

    fn load(p: &mut PState, item: Option<PlayItem>) {
        if let Some(prev) = p.st.current.take() {
            p.st.queue.history.push(prev);
            if p.st.queue.history.len() > 50 {
                p.st.queue.history.remove(0);
            }
        }
        p.st.duration_ms = item.as_ref().map(|i| i.duration_ms).unwrap_or(0);
        p.st.current = item;
        p.st.position_ms = 0;
        p.started = p.st.playing.then(|| (Instant::now(), 0));
        p.play_started_at = now_ms();
    }

    fn advance(p: &mut PState, subs: &Mutex<Vec<Sender<PlayerEvent>>>, completed: bool) {
        if let Some(cur) = &p.st.current
            && let Some(id) = cur.track_id
        {
            let played_ms = p.st.position_ms;
            Self::broadcast(
                subs,
                PlayerEvent::Played {
                    track_id: id,
                    started_at: p.play_started_at,
                    played_ms,
                    completed,
                    skipped: !completed && played_ms < 30_000,
                },
            );
        }
        if p.st.repeat == RepeatMode::One && completed {
            p.st.position_ms = 0;
            p.started = Some((Instant::now(), 0));
            return;
        }
        if !p.st.queue.up_next.is_empty() {
            let next = p.st.queue.up_next.remove(0);
            Self::load(p, Some(next));
        } else if p.pos_in_ctx + 1 < p.context.len() {
            p.pos_in_ctx += 1;
            let next = p.context[p.pos_in_ctx].clone();
            Self::load(p, Some(next));
        } else if p.st.repeat == RepeatMode::All && !p.context.is_empty() {
            p.pos_in_ctx = 0;
            let next = p.context[0].clone();
            Self::load(p, Some(next));
        } else {
            p.st.playing = false;
            p.st.position_ms = 0;
            p.started = None;
        }
        Self::snapshot(p);
    }
}

impl Default for FakePlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl PlayerApi for FakePlayer {
    fn state(&self) -> PlayerState {
        self.inner.lock().st.clone()
    }
    fn command(&self, c: PlayerCommand) {
        let mut p = self.inner.lock();
        let now_pos = |p: &PState| p.started.map(|(t, b)| b + t.elapsed().as_millis() as u64).unwrap_or(p.st.position_ms);
        match c {
            PlayerCommand::Toggle | PlayerCommand::Play => {
                if p.st.current.is_none() {
                    return;
                }
                let play = match c {
                    PlayerCommand::Play => true,
                    _ => !p.st.playing,
                };
                if play {
                    p.started = Some((Instant::now(), p.st.position_ms));
                } else {
                    p.st.position_ms = now_pos(&p);
                    p.started = None;
                }
                p.st.playing = play;
            }
            PlayerCommand::Next => {
                p.st.position_ms = now_pos(&p);
                Self::advance(&mut p, &self.subs, false)
            }
            PlayerCommand::Prev => {
                if now_pos(&p) > 3000 || p.pos_in_ctx == 0 {
                    p.st.position_ms = 0;
                    if p.st.playing {
                        p.started = Some((Instant::now(), 0));
                    }
                } else {
                    p.pos_in_ctx -= 1;
                    let item = p.context.get(p.pos_in_ctx).cloned();
                    Self::load(&mut p, item);
                    Self::snapshot(&mut p);
                }
            }
            PlayerCommand::Seek(ms) => {
                p.st.position_ms = ms.min(p.st.duration_ms);
                if p.st.playing {
                    p.started = Some((Instant::now(), p.st.position_ms));
                }
            }
            PlayerCommand::SeekBy(d) => {
                let pos = (now_pos(&p) as i64 + d).clamp(0, p.st.duration_ms as i64) as u64;
                p.st.position_ms = pos;
                if p.st.playing {
                    p.started = Some((Instant::now(), pos));
                }
            }
            PlayerCommand::SetVolume(v) => p.st.volume = v.clamp(0., 1.),
            PlayerCommand::SetMuted(m) => p.st.muted = m,
            PlayerCommand::SetQueue { items, start, source } => {
                p.context = items;
                p.pos_in_ctx = start.min(p.context.len().saturating_sub(1));
                p.st.queue.context.source = source;
                p.st.playing = true;
                let item = p.context.get(p.pos_in_ctx).cloned();
                Self::load(&mut p, item);
                Self::snapshot(&mut p);
            }
            PlayerCommand::PlayNext(items) => {
                let mut v = items;
                v.extend(std::mem::take(&mut p.st.queue.up_next));
                p.st.queue.up_next = v;
            }
            PlayerCommand::AddToQueue(items) => p.st.queue.up_next.extend(items),
            PlayerCommand::RemoveUpNext(i) => {
                if i < p.st.queue.up_next.len() {
                    p.st.queue.up_next.remove(i);
                }
            }
            PlayerCommand::MoveUpNext(a, b) => {
                let q = &mut p.st.queue.up_next;
                if a < q.len() {
                    let x = q.remove(a);
                    q.insert(b.min(q.len()), x);
                }
            }
            PlayerCommand::ClearUpNext => p.st.queue.up_next.clear(),
            PlayerCommand::RemoveUpcoming(i) => {
                let at = p.pos_in_ctx + 1 + i;
                if at < p.context.len() {
                    p.context.remove(at);
                }
                Self::snapshot(&mut p);
            }
            PlayerCommand::MoveUpcoming(a, b) => {
                let base = p.pos_in_ctx + 1;
                if base + a < p.context.len() {
                    let x = p.context.remove(base + a);
                    let to = (base + b).min(p.context.len());
                    p.context.insert(to, x);
                }
                Self::snapshot(&mut p);
            }
            PlayerCommand::PlayUpNextAt(i) => {
                if i < p.st.queue.up_next.len() {
                    let item = p.st.queue.up_next.remove(i);
                    p.st.playing = true;
                    Self::load(&mut p, Some(item));
                }
            }
            PlayerCommand::JumpTo(pos) => {
                if (pos as usize) < p.context.len() {
                    p.pos_in_ctx = pos as usize;
                    p.st.playing = true;
                    let item = p.context.get(p.pos_in_ctx).cloned();
                    Self::load(&mut p, item);
                    Self::snapshot(&mut p);
                }
            }
            PlayerCommand::SetShuffle(s) => p.st.shuffle = s,
            PlayerCommand::CycleRepeat => {
                p.st.repeat = match p.st.repeat {
                    RepeatMode::Off => RepeatMode::All,
                    RepeatMode::All => RepeatMode::One,
                    RepeatMode::One => RepeatMode::Off,
                }
            }
            PlayerCommand::SetCrossfade(s) => p.st.crossfade_sec = s,
            PlayerCommand::SetRgMode(m) => p.st.rg_mode = m,
            PlayerCommand::SetPreamp(db) => p.st.preamp_db = db,
            PlayerCommand::SetEqEnabled(e) => p.st.eq.enabled = e,
            PlayerCommand::SetEqPreset(name) => {
                p.st.eq.gains = eq_preset(&name);
                p.st.eq.preset = name;
            }
            PlayerCommand::SetEqBand(i, g) => {
                if let Some(x) = p.st.eq.gains.get_mut(i) {
                    *x = g;
                }
                p.st.eq.preset = "Custom".into();
            }
            PlayerCommand::SetOutputDevice(d) => p.st.output_device = d,
            PlayerCommand::SetSleepTimer(t) => p.st.sleep = t,
            PlayerCommand::SetStopAfterCurrent(on) => p.st.stop_after_current = on,
        }
        drop(p);
        Self::broadcast(&self.subs, PlayerEvent::State);
    }
    fn subscribe(&self) -> Receiver<PlayerEvent> {
        let (tx, rx) = unbounded();
        self.subs.lock().push(tx);
        rx
    }
}

pub fn eq_preset(name: &str) -> Vec<f32> {
    match name {
        "Bass Boost" => vec![6., 5., 4., 2., 0., 0., 0., 0., 0., 0.],
        "Treble Boost" => vec![0., 0., 0., 0., 0., 1., 2., 4., 5., 6.],
        "Vocal" => vec![-2., -1., 0., 2., 4., 4., 3., 1., 0., -1.],
        "Loudness" => vec![5., 4., 2., 0., -1., -1., 0., 2., 4., 5.],
        "Electronic" => vec![4., 3., 1., 0., -2., 1., 0., 1., 3., 4.],
        "Rock" => vec![4., 3., 2., 0., -1., -1., 1., 2., 3., 4.],
        "Acoustic" => vec![3., 2., 1., 1., 2., 2., 2., 2., 1., 1.],
        _ => vec![0.; 10],
    }
}
