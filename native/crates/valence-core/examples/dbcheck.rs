//! Runs the library queries against a database file and dumps the results as JSON, for comparing
//! with the Electron build on a copy of a real database: `dbcheck <db file> <out.json> <now ms>`.
use std::path::Path;

use serde_json::{Value, json};
use valence_core::db::Db;
use valence_core::library::{insights, playlists::PlaylistStore, queries};
use valence_core::model::*;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let db = Db::open(Path::new(&args[1])).expect("open db");
    let now: i64 = args[3].parse().expect("now");
    let conn = db.read();
    let t0 = std::time::Instant::now();
    let mut out = serde_json::Map::new();
    let mut put = |k: &str, v: Value| {
        out.insert(k.to_string(), v);
    };
    let tracks = |q: TrackQuery| serde_json::to_value(queries::query_tracks(&conn, &q).expect("tracks")).expect("json");
    let first_album: i64 = conn.query_row("SELECT id FROM albums ORDER BY id LIMIT 1", [], |r| r.get(0)).unwrap_or(0);
    let first_game: String = conn
        .query_row("SELECT rip_game FROM tracks WHERE hq_rip <> '' AND rip_game IS NOT NULL ORDER BY id LIMIT 1", [], |r| r.get(0))
        .unwrap_or_default();
    let some_artist: String = conn
        .query_row("SELECT album_artist FROM tracks WHERE hq_rip = '' ORDER BY id LIMIT 1 OFFSET 7", [], |r| r.get(0))
        .unwrap_or_default();
    let some_genre: String =
        conn.query_row("SELECT genre FROM tracks WHERE genre IS NOT NULL ORDER BY id LIMIT 1", [], |r| r.get(0)).unwrap_or_default();
    put("stats", serde_json::to_value(queries::library_stats(&conn, Path::new("ROOT"), false).expect("stats")).expect("json"));
    put("tracks.default", tracks(TrackQuery { limit: Some(200), ..Default::default() }));
    put(
        "tracks.titleDesc",
        tracks(TrackQuery {
            limit: Some(100),
            sort: Some(TrackSort { key: TrackSortKey::Title, dir: SortDir::Desc }),
            ..Default::default()
        }),
    );
    put(
        "tracks.playCount",
        tracks(TrackQuery {
            limit: Some(100),
            sort: Some(TrackSort { key: TrackSortKey::PlayCount, dir: SortDir::Desc }),
            ..Default::default()
        }),
    );
    put("tracks.searchThe", tracks(TrackQuery { search: Some("the".into()), limit: Some(50), ..Default::default() }));
    put("tracks.liked", tracks(TrackQuery { liked: Some(true), ..Default::default() }));
    put("tracks.most", tracks(TrackQuery { played: Some(PlayedFilter::Most), ..Default::default() }));
    put("tracks.recent", tracks(TrackQuery { played: Some(PlayedFilter::Recent), ..Default::default() }));
    put("tracks.never", tracks(TrackQuery { played: Some(PlayedFilter::Never), limit: Some(100), ..Default::default() }));
    put("tracks.rips", tracks(TrackQuery { collection: Some(LibraryCollection::Rips), limit: Some(200), ..Default::default() }));
    put(
        "tracks.ripsYouTube",
        tracks(TrackQuery {
            collection: Some(LibraryCollection::Rips),
            rip_kinds: Some(vec!["YouTube".into()]),
            limit: Some(100),
            ..Default::default()
        }),
    );
    put("tracks.ripGame", tracks(TrackQuery { rip_game: Some(first_game.clone()), ..Default::default() }));
    put("tracks.artist", tracks(TrackQuery { artist: Some(some_artist.clone()), ..Default::default() }));
    put("tracks.genre", tracks(TrackQuery { genre: Some(some_genre.clone()), limit: Some(100), ..Default::default() }));
    put("tracks.album", tracks(TrackQuery { album_id: Some(first_album), ..Default::default() }));
    let albums = |q: AlbumQuery| serde_json::to_value(queries::query_albums(&conn, &q).expect("albums")).expect("json");
    put("albums.default", albums(AlbumQuery { limit: Some(300), ..Default::default() }));
    put("albums.year", albums(AlbumQuery { sort: Some(AlbumSort::Year), limit: Some(100), ..Default::default() }));
    put("albums.added", albums(AlbumQuery { sort: Some(AlbumSort::Added), limit: Some(100), ..Default::default() }));
    put("albums.liked", albums(AlbumQuery { liked: Some(true), ..Default::default() }));
    put("albums.rips", albums(AlbumQuery { collection: Some(LibraryCollection::Rips), ..Default::default() }));
    put("albums.search", albums(AlbumQuery { search: Some("love".into()), ..Default::default() }));
    put(
        "albumsPage",
        serde_json::to_value(
            queries::query_albums_page(&conn, &AlbumQuery { offset: Some(100), limit: Some(50), ..Default::default() }).expect("page"),
        )
        .expect("json"),
    );
    put("artists", serde_json::to_value(queries::query_artists(&conn, &ArtistQuery::default()).expect("artists")).expect("json"));
    put(
        "artists.liked",
        serde_json::to_value(queries::query_artists(&conn, &ArtistQuery { liked: Some(true), ..Default::default() }).expect("artists"))
            .expect("json"),
    );
    put("genres", serde_json::to_value(queries::query_genres(&conn, &GenreQuery::default()).expect("genres")).expect("json"));
    put(
        "genres.rips",
        serde_json::to_value(queries::query_genres(&conn, &GenreQuery { collection: Some(LibraryCollection::Rips) }).expect("genres"))
            .expect("json"),
    );
    for (name, text, coll) in [
        ("search.a", "a", LibraryCollection::Main),
        ("search.love", "love", LibraryCollection::Main),
        ("search.ripsMario", "mario", LibraryCollection::Rips),
        ("search.allPoke", "pokemon", LibraryCollection::All),
    ] {
        put(name, serde_json::to_value(queries::search_library(&conn, text, coll).expect("search")).expect("json"));
    }
    for (name, c) in [("fav.all", LibraryCollection::All), ("fav.main", LibraryCollection::Main), ("fav.rips", LibraryCollection::Rips)] {
        put(name, serde_json::to_value(queries::favorite_counts(&conn, c).expect("fav")).expect("json"));
    }
    put("ripGames", serde_json::to_value(queries::rip_games(&conn).expect("games")).expect("json"));
    put("history", serde_json::to_value(queries::listening_history(&conn, 300).expect("history")).expect("json"));
    let lib = queries::library_stats(&conn, Path::new("ROOT"), false).expect("stats");
    for (name, r) in [
        ("stats.7d", StatsRange::Days7),
        ("stats.30d", StatsRange::Days30),
        ("stats.90d", StatsRange::Days90),
        ("stats.year", StatsRange::Year),
        ("stats.all", StatsRange::All),
    ] {
        put(name, serde_json::to_value(insights::listening_stats(&conn, r, lib.clone(), now).expect("listening")).expect("json"));
    }
    drop(conn);
    put("playlists", serde_json::to_value(PlaylistStore::new(&db, Path::new("ROOT")).list().expect("playlists")).expect("json"));
    let ids: Vec<i64> = db
        .read()
        .prepare("SELECT id FROM tracks WHERE hq_rip = '' ORDER BY random() LIMIT 20")
        .expect("ids")
        .query_map([], |r| r.get(0))
        .expect("q")
        .collect::<Result<_, _>>()
        .expect("ids");
    let similar = insights::similar_tracks(&db.read(), &ids[..3.min(ids.len())], &[], 25, &mut insights::SeededRandom::from_seed("x"), now)
        .expect("similar");
    put("similar.count", json!(similar.len()));
    put(
        "meta",
        json!({ "firstAlbum": first_album, "firstGame": first_game, "artist": some_artist, "genre": some_genre, "elapsedMs": t0.elapsed().as_millis() as u64 }),
    );
    std::fs::write(&args[2], serde_json::to_string_pretty(&Value::Object(out)).expect("json")).expect("write");
}
