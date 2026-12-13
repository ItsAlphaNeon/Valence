//! Tag round trips (port of `tests/unit/tags.test.ts`): every field written into MP3 (ID3v2.3),
//! FLAC, M4A and Opus reads back the same.

mod common;

use common::{GenFormat, gen_audio, gen_image, have_ffmpeg};
use valence_core::model::{Artwork, SourceKind, TrackTags};
use valence_core::tags::{ArtworkChange, WriteOptions, probe_file, write_rating, write_tags};

fn full() -> TrackTags {
    TrackTags {
        title: Some("Ünïcødé Title: Part 2".into()),
        artist: Some("Kaos & Ethos feat. Someone".into()),
        artists: Some(vec!["Kaos & Ethos".into(), "Someone".into()]),
        album: Some("Test Album (Deluxe)".into()),
        albumartist: Some("Kaos & Ethos".into()),
        albumartistsort: Some("Kaos & Ethos".into()),
        tracknumber: Some(3),
        totaltracks: Some(12),
        discnumber: Some(1),
        totaldiscs: Some(2),
        date: Some("2021-05-14".into()),
        originaldate: Some("2020-01-01".into()),
        genre: Some("Electronic".into()),
        isrc: Some("USABC2100001".into()),
        barcode: Some("0123456789012".into()),
        label: Some("Test Label".into()),
        catalognumber: Some("TL-001".into()),
        copyright: Some("℗ 2021 Test".into()),
        bpm: Some(128),
        key: Some("Am".into()),
        comment: Some("A comment".into()),
        musicbrainz_recordingid: Some("11111111-1111-1111-1111-111111111111".into()),
        musicbrainz_trackid: Some("22222222-2222-2222-2222-222222222222".into()),
        musicbrainz_albumid: Some("33333333-3333-3333-3333-333333333333".into()),
        musicbrainz_releasegroupid: Some("44444444-4444-4444-4444-444444444444".into()),
        musicbrainz_artistid: Some(vec!["55555555-5555-5555-5555-555555555555".into(), "66666666-6666-6666-6666-666666666666".into()]),
        musicbrainz_albumartistid: Some(vec!["55555555-5555-5555-5555-555555555555".into()]),
        releasetype: Some("album".into()),
        releasestatus: Some("official".into()),
        releasecountry: Some("XW".into()),
        acoustid_id: Some("77777777-7777-7777-7777-777777777777".into()),
        replaygain_track_gain: Some(-6.52),
        replaygain_track_peak: Some(0.988547),
        replaygain_album_gain: Some(-7.1),
        replaygain_album_peak: Some(1.0),
        lyrics: Some("[00:01.00]First line\n[00:02.50]Second line".into()),
        rating: Some(4),
        explicit: Some(true),
        valence_id: Some("0193f0c2-aaaa-7bbb-8ccc-dddddddddddd".into()),
        tidal_track_id: Some("123456789".into()),
        tidal_album_id: Some("98765432".into()),
        source: Some(SourceKind::Tidal),
        source_quality: Some("lossless:16:44100".into()),
        ..Default::default()
    }
}

/// The fields every format must round-trip exactly (`CORE_KEYS` in the TypeScript test).
fn core(t: &TrackTags) -> serde_json::Value {
    let v = serde_json::to_value(t).expect("json");
    let keys = [
        "title",
        "artist",
        "album",
        "albumartist",
        "tracknumber",
        "totaltracks",
        "discnumber",
        "totaldiscs",
        "genre",
        "isrc",
        "label",
        "copyright",
        "musicbrainz_recordingid",
        "musicbrainz_albumid",
        "musicbrainz_releasegroupid",
        "acoustid_id",
        "lyrics",
        "rating",
        "valence_id",
        "tidal_track_id",
        "tidal_album_id",
        "source",
        "source_quality",
        "explicit",
        "comment",
    ];
    serde_json::Value::Object(keys.iter().map(|k| (k.to_string(), v[*k].clone())).collect())
}

#[test]
fn writes_and_reads_back_every_field() {
    if !have_ffmpeg() {
        eprintln!("ffmpeg missing; skipping");
        return;
    }
    let sb = tempfile::tempdir().expect("tmp");
    let art = std::fs::read(gen_image(&sb.path().join("art.jpg"), 600, "teal")).expect("art");
    for (fmt, ext) in [
        (GenFormat::Mp3_320, "mp3"),
        (GenFormat::Flac16, "flac"),
        (GenFormat::Aac, "m4a"),
        (GenFormat::Opus, "opus"),
        (GenFormat::Vorbis, "ogg"),
    ] {
        let path = gen_audio(&sb.path().join(format!("rt.{ext}")), fmt, 2.0, 440, &[("title", "junk"), ("artist", "junk")]);
        let opts =
            WriteOptions { artwork: ArtworkChange::Set(Some(Artwork { data: art.clone(), mime: "image/jpeg".into() })), clean: true };
        write_tags(&path, &full(), &opts).expect("write");
        let r = probe_file(&path, true).expect("probe");
        assert_eq!(core(&r.tags), core(&full()), "{ext}");
        assert_eq!(r.tags.artists, full().artists, "{ext}");
        assert!((r.tags.replaygain_track_gain.expect("rg") + 6.52).abs() < 0.005, "{ext}");
        assert!((r.tags.replaygain_album_peak.expect("peak") - 1.0).abs() < 0.0001, "{ext}");
        assert_eq!(r.tags.date.as_deref().map(|d| &d[..4]), Some("2021"), "{ext}");
        assert_eq!(r.tags.originaldate.as_deref().map(|d| &d[..4]), Some("2020"), "{ext}");
        assert_eq!(r.picture.as_ref().map(|p| p.data.len()), Some(art.len()), "{ext}");
        assert_eq!(r.tags.musicbrainz_artistid, full().musicbrainz_artistid, "{ext}");
        assert_eq!(r.tags.musicbrainz_trackid, full().musicbrainz_trackid, "{ext}");
        assert_eq!(r.tags.barcode, full().barcode, "{ext}");
        assert_eq!(r.tags.catalognumber, full().catalognumber, "{ext}");
        assert_eq!(r.tags.bpm, Some(128), "{ext}");
        if ext == "mp3" {
            assert!(r.tag_types.contains(&"ID3v2.3".to_string()), "{:?}", r.tag_types);
            assert_eq!(r.tags.date.as_deref(), Some("2021-05-14"));
        }
        assert!(r.format.duration_ms > 1800 && r.format.duration_ms < 2300, "{ext}: {}", r.format.duration_ms);
    }
}

#[test]
fn mp3_rating_rewrite_keeps_file_size() {
    if !have_ffmpeg() {
        return;
    }
    let sb = tempfile::tempdir().expect("tmp");
    let path = gen_audio(&sb.path().join("rate.mp3"), GenFormat::Mp3_320, 2.0, 440, &[]);
    write_tags(&path, &TrackTags { rating: Some(2), ..full() }, &WriteOptions::default()).expect("write");
    let before = std::fs::metadata(&path).expect("meta").len();
    write_rating(&path, 5).expect("rate");
    assert_eq!(std::fs::metadata(&path).expect("meta").len(), before);
    assert_eq!(probe_file(&path, false).expect("probe").tags.rating, Some(5));
    write_rating(&path, 0).expect("rate");
    assert_eq!(probe_file(&path, false).expect("probe").tags.rating, None);
}

#[test]
fn ratings_on_every_format() {
    if !have_ffmpeg() {
        return;
    }
    let sb = tempfile::tempdir().expect("tmp");
    for (fmt, ext) in [(GenFormat::Flac16, "flac"), (GenFormat::Aac, "m4a"), (GenFormat::Opus, "opus")] {
        let path = gen_audio(&sb.path().join(format!("r.{ext}")), fmt, 1.0, 440, &[]);
        write_tags(&path, &TrackTags { title: Some("x".into()), ..Default::default() }, &WriteOptions::default()).expect("write");
        write_rating(&path, 3).expect("rate");
        let t = probe_file(&path, false).expect("probe").tags;
        assert_eq!(t.rating, Some(3), "{ext}");
        assert_eq!(t.title.as_deref(), Some("x"), "{ext}");
    }
}

#[test]
fn mp3_has_no_id3v1_or_ape_after_write() {
    if !have_ffmpeg() {
        return;
    }
    let sb = tempfile::tempdir().expect("tmp");
    let path = gen_audio(&sb.path().join("v1.mp3"), GenFormat::Mp3_128, 2.0, 440, &[]);
    write_tags(&path, &TrackTags { title: Some("x".into()), ..Default::default() }, &WriteOptions::default()).expect("write");
    let r = probe_file(&path, false).expect("probe");
    assert_eq!(r.tag_types, vec!["ID3v2.3".to_string()]);
    let buf = std::fs::read(&path).expect("read");
    assert_ne!(&buf[buf.len() - 128..buf.len() - 125], b"TAG");
}

#[test]
fn clean_write_keeps_pictures_unless_replaced() {
    if !have_ffmpeg() {
        return;
    }
    let sb = tempfile::tempdir().expect("tmp");
    let art = std::fs::read(gen_image(&sb.path().join("art.png"), 64, "red")).expect("art");
    for (fmt, ext) in [(GenFormat::Mp3_128, "mp3"), (GenFormat::Flac16, "flac"), (GenFormat::Aac, "m4a"), (GenFormat::Opus, "opus")] {
        let path = gen_audio(&sb.path().join(format!("p.{ext}")), fmt, 1.0, 440, &[]);
        let set = WriteOptions { artwork: ArtworkChange::Set(Some(Artwork { data: art.clone(), mime: "image/png".into() })), clean: true };
        write_tags(&path, &TrackTags { title: Some("a".into()), ..Default::default() }, &set).expect("write");
        write_tags(&path, &TrackTags { title: Some("b".into()), ..Default::default() }, &WriteOptions::default()).expect("rewrite");
        let r = probe_file(&path, true).expect("probe");
        assert_eq!(r.tags.title.as_deref(), Some("b"), "{ext}");
        assert_eq!(r.picture.map(|p| p.data), Some(art.clone()), "{ext}");
        let remove = WriteOptions { artwork: ArtworkChange::Set(None), clean: true };
        write_tags(&path, &TrackTags { title: Some("c".into()), ..Default::default() }, &remove).expect("remove art");
        assert!(probe_file(&path, true).expect("probe").picture.is_none(), "{ext}");
    }
}

/// The Electron build's reader (music-metadata) splits ID3v2.3 TPE1/TCOM/TSRC (and the ARTISTS /
/// MusicBrainz id TXXX lists) on "/", but not TPE2 or TALB. Both builds must index the same names
/// (likes sync by artist name), so this build does the same, quirk included: a v2.3 "AC/DC"
/// track artist reads as "AC".
#[test]
fn id3v23_slash_values_read_like_the_electron_build() {
    if !have_ffmpeg() {
        return;
    }
    let sb = tempfile::tempdir().expect("tmp");
    let path = gen_audio(&sb.path().join("acdc.mp3"), GenFormat::Mp3_128, 1.0, 440, &[]);
    let tags = TrackTags {
        title: Some("Back in Black".into()),
        artist: Some("AC/DC".into()),
        albumartist: Some("AC/DC".into()),
        album: Some("Back/Black".into()),
        composer: Some("Young/Johnson".into()),
        ..Default::default()
    };
    write_tags(&path, &tags, &WriteOptions::default()).expect("write");
    let t = probe_file(&path, false).expect("probe").tags;
    assert_eq!(t.artist.as_deref(), Some("AC"));
    assert_eq!(t.artists, Some(vec!["AC".to_string(), "DC".to_string()]));
    assert_eq!(t.albumartist.as_deref(), Some("AC/DC"));
    assert_eq!(t.album.as_deref(), Some("Back/Black"));
    assert_eq!(t.composer.as_deref(), Some("Young"));
    // Vorbis comments keep the slash.
    let flac = gen_audio(&sb.path().join("acdc.flac"), GenFormat::Flac16, 1.0, 440, &[]);
    write_tags(&flac, &tags, &WriteOptions::default()).expect("write");
    assert_eq!(probe_file(&flac, false).expect("probe").tags.artist.as_deref(), Some("AC/DC"));
}

#[test]
fn reads_formats_lofty_cannot_through_ffmpeg() {
    if !have_ffmpeg() {
        return;
    }
    let sb = tempfile::tempdir().expect("tmp");
    let path = gen_audio(&sb.path().join("x.wma"), GenFormat::Wma, 1.5, 440, &[("title", "Windows Song"), ("artist", "Someone")]);
    let r = probe_file(&path, false).expect("probe wma");
    assert_eq!(r.format.codec, "wma");
    assert_eq!(r.tags.title.as_deref(), Some("Windows Song"));
    assert_eq!(r.tags.artist.as_deref(), Some("Someone"));
    assert!(r.format.duration_ms > 1300, "{}", r.format.duration_ms);
    let wav = gen_audio(&sb.path().join("x.wav"), GenFormat::Wav, 1.0, 440, &[]);
    let w = probe_file(&wav, false).expect("probe wav");
    assert!(w.format.lossless);
    assert_eq!(w.format.codec, "pcm");
}

#[test]
fn formats_and_qualities() {
    if !have_ffmpeg() {
        return;
    }
    let sb = tempfile::tempdir().expect("tmp");
    let f24 = probe_file(&gen_audio(&sb.path().join("hi.flac"), GenFormat::Flac24, 1.0, 440, &[]), false).expect("flac24");
    assert_eq!((f24.format.codec.as_str(), f24.format.lossless, f24.format.bit_depth, f24.format.sample_rate), ("flac", true, 24, 96000));
    let mp3 = probe_file(&gen_audio(&sb.path().join("cbr.mp3"), GenFormat::Mp3_320, 1.0, 440, &[]), false).expect("mp3");
    assert_eq!((mp3.format.codec.as_str(), mp3.format.lossless, mp3.format.bitrate), ("mp3", false, 320_000));
    let alac = probe_file(&gen_audio(&sb.path().join("a.m4a"), GenFormat::Alac, 1.0, 440, &[]), false).expect("alac");
    assert_eq!((alac.format.codec.as_str(), alac.format.lossless), ("alac", true));
    let opus = probe_file(&gen_audio(&sb.path().join("o.opus"), GenFormat::Opus, 1.0, 440, &[]), false).expect("opus");
    assert_eq!(opus.format.codec, "opus");
}
