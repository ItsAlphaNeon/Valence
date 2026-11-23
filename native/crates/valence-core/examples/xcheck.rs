//! Cross-check against the Electron build's tag code (driven by a vitest harness outside the
//! repo): `xcheck write <dir>` writes the FULL test tags into fresh files under `<dir>/rust` and
//! `<dir>/full.json`; `xcheck read <dir>` reads `<dir>/ts` and `<dir>/rust` into
//! `<dir>/rust-read.json` for comparison with the TypeScript reader's `ts-read.json`.
use std::path::Path;

use valence_core::media::ffmpeg::{FfmpegOptions, ffmpeg_or_throw};
use valence_core::model::{Artwork, TrackTags};
use valence_core::tags::{ArtworkChange, WriteOptions, probe_file, write_tags};

const FULL: &str = r#"{
  "title": "Ünïcødé Title: Part 2", "artist": "Kaos & Ethos feat. Someone", "artists": ["Kaos & Ethos", "Someone"],
  "album": "Test Album (Deluxe)", "albumartist": "Kaos & Ethos", "albumartistsort": "Kaos & Ethos",
  "tracknumber": 3, "totaltracks": 12, "discnumber": 1, "totaldiscs": 2, "date": "2021-05-14", "originaldate": "2020-01-01",
  "genre": "Electronic", "isrc": "USABC2100001", "barcode": "0123456789012", "label": "Test Label", "catalognumber": "TL-001",
  "copyright": "℗ 2021 Test", "bpm": 128, "key": "Am", "comment": "A comment",
  "musicbrainz_recordingid": "11111111-1111-1111-1111-111111111111", "musicbrainz_trackid": "22222222-2222-2222-2222-222222222222",
  "musicbrainz_albumid": "33333333-3333-3333-3333-333333333333", "musicbrainz_releasegroupid": "44444444-4444-4444-4444-444444444444",
  "musicbrainz_artistid": ["55555555-5555-5555-5555-555555555555", "66666666-6666-6666-6666-666666666666"],
  "musicbrainz_albumartistid": ["55555555-5555-5555-5555-555555555555"], "releasetype": "album", "releasestatus": "official",
  "releasecountry": "XW", "acoustid_id": "77777777-7777-7777-7777-777777777777",
  "replaygain_track_gain": -6.52, "replaygain_track_peak": 0.988547, "replaygain_album_gain": -7.1, "replaygain_album_peak": 1.0,
  "lyrics": "[00:01.00]First line\n[00:02.50]Second line", "rating": 4, "explicit": true,
  "valence_id": "0193f0c2-aaaa-7bbb-8ccc-dddddddddddd", "valence_owner": "abcdef0123456789", "tidal_track_id": "123456789", "tidal_album_id": "98765432",
  "source": "tidal", "source_quality": "lossless:16:44100", "composer": "Some Composer", "media": "Digital Media",
  "hq_rip": "SiIvaGunner", "youtube_video_id": "dQw4w9WgXcQ", "youtube_uploaded": "2020-02-02T10:00:00Z", "rip_game": "Kirby Super Star",
  "rip_platform": "SNES", "hqr_release": "sgfr:0016", "gdrive_file_id": "1AbC", "bandcamp_item_id": "42", "bandcamp_track_id": "43",
  "bandcamp_url": "https://x.bandcamp.com/track/y", "titlesort": "Title, The", "albumsort": "Album, Test", "artistsort": "Ethos, Kaos"
}"#;

fn generate(path: &Path, codec: &[&str]) {
    let mut args: Vec<String> =
        ["-y", "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=2", "-ac", "2"].map(String::from).to_vec();
    args.extend(codec.iter().map(|s| s.to_string()));
    if path.extension().is_some_and(|e| e == "mp3") {
        args.extend(["-id3v2_version", "3", "-write_id3v1", "0"].map(String::from));
    }
    args.push(path.to_string_lossy().into_owned());
    ffmpeg_or_throw(&args, &FfmpegOptions::default()).expect("ffmpeg");
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dir = Path::new(&args[2]);
    match args[1].as_str() {
        "write" => {
            let rust = dir.join("rust");
            std::fs::create_dir_all(&rust).expect("mkdir");
            std::fs::write(dir.join("full.json"), FULL).expect("full.json");
            let full: TrackTags = serde_json::from_str(FULL).expect("full");
            let img = dir.join("art-rust.jpg");
            let a =
                ["-y", "-f", "lavfi", "-i", "color=c=teal:s=300x300:d=1", "-frames:v", "1", &img.to_string_lossy()].map(|s| s.to_string());
            ffmpeg_or_throw(&a, &FfmpegOptions::default()).expect("img");
            let art = Artwork { data: std::fs::read(&img).expect("art"), mime: "image/jpeg".into() };
            let formats: [(&str, &[&str]); 5] = [
                ("mp3", &["-c:a", "libmp3lame", "-b:a", "320k", "-ar", "44100"]),
                ("flac", &["-c:a", "flac", "-sample_fmt", "s16", "-ar", "44100"]),
                ("m4a", &["-c:a", "aac", "-b:a", "256k", "-ar", "44100"]),
                ("opus", &["-c:a", "libopus", "-b:a", "160k"]),
                ("ogg", &["-c:a", "libvorbis", "-q:a", "6", "-ar", "44100"]),
            ];
            for (ext, codec) in formats {
                let p = rust.join(format!("full.{ext}"));
                generate(&p, codec);
                write_tags(&p, &full, &WriteOptions { artwork: ArtworkChange::Set(Some(art.clone())), clean: true }).expect("write full");
                let q = rust.join(format!("min.{ext}"));
                generate(&q, codec);
                let min = TrackTags {
                    title: Some("Only Title".into()),
                    rating: Some(3),
                    date: Some("1999".into()),
                    originaldate: Some("1990-04-05".into()),
                    ..Default::default()
                };
                write_tags(&q, &min, &WriteOptions::default()).expect("write min");
            }
        }
        "rewrite" => {
            // Rewrite the Electron build's files with this writer (a Get Info edit plus a rating).
            let tr = dir.join("ts-then-rust");
            std::fs::create_dir_all(&tr).expect("mkdir");
            for e in std::fs::read_dir(dir.join("ts")).expect("ts dir").flatten() {
                let dst = tr.join(e.file_name());
                std::fs::copy(e.path(), &dst).expect("copy");
                let p = probe_file(&dst, true).expect("probe");
                let t = TrackTags { title: p.tags.title.clone().map(|t| format!("{t} (edited)")), ..p.tags.clone() };
                write_tags(&dst, &t, &WriteOptions { artwork: ArtworkChange::Set(p.picture.clone()), clean: true }).expect("rewrite");
                valence_core::tags::write_rating(&dst, 5).expect("rating");
            }
        }
        "read" => {
            let mut out = serde_json::Map::new();
            for sub in ["ts", "rust", "rust-then-ts", "ts-then-rust"] {
                let Ok(rd) = std::fs::read_dir(dir.join(sub)) else { continue };
                let mut names: Vec<String> = rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
                names.sort();
                for n in names {
                    let p = dir.join(sub).join(&n);
                    let v = match probe_file(&p, true) {
                        Ok(r) => {
                            serde_json::json!({ "tags": r.tags, "format": r.format, "picture": r.picture.map(|p| serde_json::json!({"mime": p.mime, "len": p.data.len()})), "tagTypes": r.tag_types })
                        }
                        Err(e) => serde_json::json!({ "error": e.to_string() }),
                    };
                    out.insert(format!("{sub}/{n}"), v);
                }
            }
            std::fs::write(dir.join("rust-read.json"), serde_json::to_string_pretty(&out).expect("json")).expect("write");
        }
        other => panic!("unknown command {other}"),
    }
}
