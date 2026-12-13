//! Tag + stream reader (port of `src/main/tags/read.ts`, which used music-metadata).
//!
//! Each container is read with its own lofty type so nothing is lost in a generic conversion:
//! standard fields go into a [`Common`] view (music-metadata's `common`), and every custom field
//! (TXXX / Vorbis / iTunes freeform, POPM, raw lyrics) into an upper-cased map, exactly like the
//! TypeScript's `customMap`. [`map_tags`] then applies the same precedence rules as `mapTags`.

use std::collections::HashMap;
use std::fs::File;
use std::path::Path;

use lofty::config::ParseOptions;
use lofty::file::{AudioFile, FileType, TaggedFileExt};
use lofty::flac::FlacFile;
use lofty::id3::v2::{Frame, Id3v2Tag};
use lofty::mp4::{AtomData, AtomIdent, Ilst, Mp4Codec, Mp4File};
use lofty::mpeg::{Layer, MpegFile};
use lofty::ogg::tag::VorbisComments;
use lofty::ogg::{OggPictureStorage, OpusFile, SpeexFile, VorbisFile};
use lofty::picture::{MimeType, Picture, PictureType};
use lofty::probe::Probe;
use lofty::properties::FileProperties;
use lofty::tag::{Accessor, ItemKey, Tag};

use super::ProbeResult;
use crate::error::{Error, IoContext, Result};
use crate::js;
use crate::model::{Artwork, AudioFormat, TrackTags};
use crate::shared::sanitize::clean_text;
use crate::shared::tag_schema::{CUSTOM_FIELDS, RG_FIELDS, custom_is_set, parse_gain, popm_to_stars, set_custom, set_rg, string_to_multi};

/// Short, stable codec identifier (music-metadata's codec names mapped like `codecId`).
pub fn codec_id(codec: Option<&str>, container: Option<&str>) -> String {
    let c = codec.unwrap_or("").to_lowercase();
    let id = if c.contains("layer 3") || c == "mp3" {
        "mp3"
    } else if c.contains("layer 2") {
        "mp2"
    } else if c.contains("flac") {
        "flac"
    } else if c.contains("alac") {
        "alac"
    } else if c.contains("aac") || c.contains("mp4a") {
        "aac"
    } else if c.contains("opus") {
        "opus"
    } else if c.contains("vorbis") {
        "vorbis"
    } else if c.contains("pcm") || c.contains("lpcm") {
        "pcm"
    } else if c.contains("wma") || c.contains("windows media") {
        "wma"
    } else if c.contains("monkey") || c.contains("ape") {
        "ape"
    } else if c.contains("wavpack") {
        "wavpack"
    } else if c.contains("musepack") {
        "mpc"
    } else if c.contains("dsd") {
        "dsd"
    } else if c.contains("ac-3") || c.contains("ac3") {
        "ac3"
    } else if !c.is_empty() {
        return c;
    } else {
        return container.unwrap_or("unknown").to_lowercase();
    };
    id.to_string()
}

const LOSSLESS_CODECS: [&str; 7] = ["flac", "alac", "pcm", "ape", "wavpack", "dsd", "tta"];

/// music-metadata's `common` fields the mapper reads (multi-valued ones as lists).
#[derive(Debug, Default)]
pub(crate) struct Common {
    title: Option<String>,
    artist: Option<String>,
    artists: Vec<String>,
    album: Option<String>,
    albumartist: Option<String>,
    artistsort: Option<String>,
    albumartistsort: Option<String>,
    titlesort: Option<String>,
    albumsort: Option<String>,
    track_no: Option<u32>,
    track_of: Option<u32>,
    disk_no: Option<u32>,
    disk_of: Option<u32>,
    date: Option<String>,
    year: Option<u32>,
    originaldate: Option<String>,
    originalyear: Option<u32>,
    genre: Vec<String>,
    compilation: bool,
    isrc: Vec<String>,
    barcode: Option<String>,
    label: Vec<String>,
    catalognumber: Vec<String>,
    copyright: Option<String>,
    composer: Vec<String>,
    bpm: Option<f64>,
    key: Option<String>,
    comment: Vec<String>,
    media: Option<String>,
    mb_recordingid: Option<String>,
    mb_trackid: Option<String>,
    mb_albumid: Option<String>,
    mb_releasegroupid: Option<String>,
    mb_artistid: Vec<String>,
    mb_albumartistid: Vec<String>,
    releasetype: Vec<String>,
    releasestatus: Option<String>,
    releasecountry: Option<String>,
    acoustid_id: Option<String>,
    lyrics: Vec<String>,
    pictures: Vec<Artwork>,
    front: Option<usize>,
}

type CustomMap = HashMap<String, Vec<String>>;

fn push_custom(out: &mut CustomMap, k: &str, v: Option<String>) {
    let Some(v) = v.filter(|v| !v.is_empty()) else { return };
    out.entry(k.to_uppercase()).or_default().push(v);
}

/// "3/12" -> (Some(3), Some(12)) like music-metadata's track parser.
fn parse_pair(s: &str) -> (Option<u32>, Option<u32>) {
    let mut it = s.splitn(2, '/');
    let no = it.next().and_then(js::parse_int).filter(|n| *n >= 0).map(|n| n as u32);
    let of = it.next().and_then(js::parse_int).filter(|n| *n >= 0).map(|n| n as u32);
    (no, of)
}

fn mime_of(p: &Picture) -> String {
    match p.mime_type() {
        Some(MimeType::Png) => "image/png".into(),
        Some(MimeType::Jpeg) => "image/jpeg".into(),
        Some(MimeType::Tiff) => "image/tiff".into(),
        Some(MimeType::Bmp) => "image/bmp".into(),
        Some(MimeType::Gif) => "image/gif".into(),
        Some(MimeType::Unknown(s)) if s.contains('/') => s.clone(),
        Some(MimeType::Unknown(s)) if !s.is_empty() => format!("image/{s}"),
        _ => crate::media::artwork::sniff_mime(p.data()).unwrap_or("image/jpeg").to_string(),
    }
}

fn add_picture(c: &mut Common, p: &Picture, covers: bool) {
    if !covers {
        return;
    }
    if c.front.is_none() && p.pic_type() == PictureType::CoverFront {
        c.front = Some(c.pictures.len());
    }
    c.pictures.push(Artwork { data: p.data().to_vec(), mime: mime_of(p) });
}

fn ts_string(t: &lofty::tag::items::Timestamp) -> String {
    let mut s = format!("{:04}", t.year);
    if let Some(m) = t.month {
        s.push_str(&format!("-{m:02}"));
        if let Some(d) = t.day {
            s.push_str(&format!("-{d:02}"));
        }
    }
    s
}

// ------------------------------------------------------------------ ID3v2

const ID3_GENRES: &[&str] = &lofty::id3::v1::GENRES;

fn id3_genres(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in value.split('\0').filter(|p| !p.is_empty()) {
        // "(17)", "(17)Rock", "17", "(RX)", "(CR)" as music-metadata/taglib parse them.
        let mut rest = part;
        let mut found = false;
        while let Some(stripped) = rest.strip_prefix('(') {
            let Some(end) = stripped.find(')') else { break };
            let inner = &stripped[..end];
            let name = match inner {
                "RX" => Some("Remix".to_string()),
                "CR" => Some("Cover".to_string()),
                n => n.parse::<usize>().ok().and_then(|i| ID3_GENRES.get(i)).map(|g| g.to_string()),
            };
            match name {
                Some(n) => {
                    out.push(n);
                    found = true;
                }
                None => break,
            }
            rest = &stripped[end + 1..];
        }
        if !rest.is_empty() {
            if found && out.last().is_some_and(|l| l == rest) {
                continue;
            }
            match rest.parse::<usize>() {
                Ok(i) if !found && rest.len() <= 3 => {
                    out.push(ID3_GENRES.get(i).map(|g| g.to_string()).unwrap_or_else(|| rest.to_string()))
                }
                _ => out.push(rest.to_string()),
            }
        }
    }
    out
}

/// music-metadata's `splitValue`: NUL-separated values, each trimmed. In ID3v2.2/2.3 tags without
/// NULs, artist-type frames and some TXXX lists split on "/" (Picard's legacy separator), so a v2.3
/// "AC/DC" artist reads as "AC". Both builds must agree, since likes sync by artist name.
fn split_value(legacy: bool, id: &str, desc: &str, text: &str) -> Vec<String> {
    const SLASH_FRAMES: [&str; 6] = ["TPE1", "TCOM", "TEXT", "TOLY", "TOPE", "TSRC"];
    const SLASH_TXXX: [&str; 5] = ["ARTISTS", "MUSICBRAINZ ARTIST ID", "MUSICBRAINZ ALBUM ARTIST ID", "MUSICBRAINZ ALBUM TYPE", "ISRC"];
    let trim = |s: &str| js::trim(s.trim_end_matches('\0')).to_string();
    let parts: Vec<&str> = text.split('\0').collect();
    let slash =
        legacy && parts.len() == 1 && (SLASH_FRAMES.contains(&id) || (id == "TXXX" && SLASH_TXXX.contains(&desc.to_uppercase().as_str())));
    if slash {
        return text.split('/').map(trim).collect();
    }
    parts.into_iter().map(trim).collect()
}

/// A text frame's values the way music-metadata read them: track/disc numbers and titles raw,
/// list-type frames through [`split_value`], everything else one value in ID3v2.2/2.3 (NULs and
/// all) and NUL-split in v2.4.
fn text_values(legacy: bool, id: &str, text: &str) -> Vec<String> {
    let text = text.trim_end_matches('\0');
    match id {
        "TRCK" | "TPOS" | "TIT1" | "TIT2" | "TIT3" => vec![text.to_string()],
        "TCOM" | "TEXT" | "TOLY" | "TOPE" | "TPE1" | "TSRC" | "TCON" => split_value(legacy, id, "", text),
        _ if legacy => vec![text.to_string()],
        _ => split_value(legacy, id, "", text),
    }
}

fn first_value(v: &[String]) -> Option<String> {
    v.first().filter(|s| !s.is_empty()).cloned()
}

/// `nativeValue` of a list: non-empty values joined by "; ".
fn joined(v: &[String]) -> Option<String> {
    let parts: Vec<&str> = v.iter().map(String::as_str).filter(|s| !s.is_empty()).collect();
    (!parts.is_empty()).then(|| parts.join("; "))
}

fn non_empty(v: Vec<String>) -> impl Iterator<Item = String> {
    v.into_iter().filter(|s| !s.is_empty())
}

fn read_id3v2(tag: &Id3v2Tag, c: &mut Common, custom: &mut CustomMap, covers: bool) {
    let legacy = !matches!(tag.original_version(), lofty::id3::v2::Id3v2Version::V4);
    let mut artist_values: Vec<String> = Vec::new();
    for frame in tag {
        let id = frame.id_str();
        match frame {
            Frame::Text(f) => {
                let v = text_values(legacy, id, &f.value);
                match id {
                    "TIT2" => c.title = first_value(&v),
                    "TPE1" => {
                        c.artist = c.artist.take().or_else(|| first_value(&v));
                        artist_values.extend(non_empty(v));
                    }
                    "TALB" => c.album = first_value(&v),
                    "TPE2" => c.albumartist = first_value(&v),
                    "TSOP" => c.artistsort = first_value(&v),
                    "TSO2" => c.albumartistsort = first_value(&v),
                    "TSOT" => c.titlesort = first_value(&v),
                    "TSOA" => c.albumsort = first_value(&v),
                    "TRCK" => (c.track_no, c.track_of) = parse_pair(&v[0]),
                    "TPOS" => (c.disk_no, c.disk_of) = parse_pair(&v[0]),
                    "TCON" => c.genre = v.iter().flat_map(|g| id3_genres(g)).collect(),
                    "TCMP" => c.compilation = first_value(&v).as_deref() == Some("1"),
                    "TSRC" => c.isrc.extend(non_empty(v)),
                    "TPUB" => c.label.extend(non_empty(v)),
                    "TCOP" => c.copyright = first_value(&v),
                    "TCOM" => c.composer.extend(non_empty(v)),
                    "TBPM" => c.bpm = first_value(&v).map(|s| js::to_number(&s)).filter(|n| n.is_finite()),
                    "TKEY" => c.key = first_value(&v),
                    "TMED" => c.media = first_value(&v),
                    // A TDRC/TDOR that didn't parse as a timestamp stays text.
                    "TDRC" | "TYER" => {
                        push_custom(custom, "ID3DATE", joined(&v));
                        c.date = first_value(&v);
                    }
                    "TDAT" => push_custom(custom, "ID3TDAT", joined(&v)),
                    "TDOR" | "TORY" => push_custom(custom, "ORIGINALDATE", joined(&v)),
                    _ => {}
                }
            }
            Frame::Timestamp(f) => {
                let s = ts_string(&f.timestamp);
                match id {
                    "TDRC" => {
                        push_custom(custom, "ID3DATE", Some(s.clone()));
                        c.date = Some(s);
                    }
                    "TDOR" => {
                        push_custom(custom, "ORIGINALDATE", Some(s.clone()));
                        if f.timestamp.month.is_some() {
                            c.originaldate = Some(s);
                        } else {
                            c.originalyear = Some(u32::from(f.timestamp.year));
                        }
                    }
                    _ => {}
                }
            }
            Frame::UserText(f) => {
                let desc = f.description.as_ref();
                let values = split_value(legacy, "TXXX", desc, f.content.trim_end_matches('\0'));
                let val = joined(&values);
                push_custom(custom, desc, val.clone());
                match desc.to_uppercase().as_str() {
                    "ARTISTS" => c.artists.extend(non_empty(values)),
                    "MUSICBRAINZ ALBUM ID" => c.mb_albumid = val,
                    "MUSICBRAINZ RELEASE GROUP ID" => c.mb_releasegroupid = val,
                    "MUSICBRAINZ RELEASE TRACK ID" => c.mb_trackid = val,
                    "MUSICBRAINZ ARTIST ID" => c.mb_artistid.extend(non_empty(values)),
                    "MUSICBRAINZ ALBUM ARTIST ID" => c.mb_albumartistid.extend(non_empty(values)),
                    "MUSICBRAINZ ALBUM TYPE" => c.releasetype.extend(non_empty(values)),
                    "MUSICBRAINZ ALBUM STATUS" => c.releasestatus = val,
                    "MUSICBRAINZ ALBUM RELEASE COUNTRY" => c.releasecountry = val,
                    "ACOUSTID ID" => c.acoustid_id = val,
                    "BARCODE" => c.barcode = val,
                    "CATALOGNUMBER" => c.catalognumber.extend(val),
                    _ => {}
                }
            }
            Frame::Comment(f) => c.comment.push(f.content.to_string()),
            Frame::UnsynchronizedText(f) => {
                push_custom(custom, "RAWLYRICS", Some(f.content.to_string()));
                c.lyrics.push(f.content.to_string());
            }
            Frame::Popularimeter(f) => push_custom(custom, &format!("POPM:{}", f.email), Some(f.rating.to_string())),
            Frame::UniqueFileIdentifier(f) if f.owner == "http://musicbrainz.org" => {
                c.mb_recordingid = Some(String::from_utf8_lossy(&f.identifier).trim_end_matches('\0').to_string());
            }
            Frame::Picture(f) => add_picture(c, &f.picture, covers),
            _ => {}
        }
    }
    // Several artist values become `artists` when no ARTISTS tag set them (music-metadata).
    if c.artists.is_empty() && artist_values.len() > 1 {
        c.artists = artist_values;
    }
}

// ------------------------------------------------------------------ Vorbis

fn read_vorbis(vc: &VorbisComments, c: &mut Common, custom: &mut CustomMap) {
    let mut track_total = None;
    let mut disc_total = None;
    let mut artist_values: Vec<String> = Vec::new();
    for (k, v) in vc.items() {
        let key = k.to_uppercase();
        push_custom(custom, &key, Some(v.to_string()));
        if key == "LYRICS" || key == "UNSYNCEDLYRICS" {
            push_custom(custom, "RAWLYRICS", Some(v.to_string()));
        }
        let set = |slot: &mut Option<String>| {
            if slot.is_none() && !v.is_empty() {
                *slot = Some(v.to_string());
            }
        };
        match key.as_str() {
            "TITLE" => set(&mut c.title),
            "ARTIST" => {
                set(&mut c.artist);
                artist_values.push(v.to_string());
            }
            "ARTISTS" => c.artists.push(v.to_string()),
            "ALBUM" => set(&mut c.album),
            "ALBUMARTIST" | "ALBUM ARTIST" => set(&mut c.albumartist),
            "ARTISTSORT" => set(&mut c.artistsort),
            "ALBUMARTISTSORT" => set(&mut c.albumartistsort),
            "TITLESORT" => set(&mut c.titlesort),
            "ALBUMSORT" => set(&mut c.albumsort),
            "TRACKNUMBER" => {
                let (n, of) = parse_pair(v);
                c.track_no = c.track_no.or(n);
                c.track_of = c.track_of.or(of);
            }
            "TRACKTOTAL" | "TOTALTRACKS" => track_total = track_total.or(js::parse_int(v).map(|n| n as u32)),
            "DISCNUMBER" => {
                let (n, of) = parse_pair(v);
                c.disk_no = c.disk_no.or(n);
                c.disk_of = c.disk_of.or(of);
            }
            "DISCTOTAL" | "TOTALDISCS" => disc_total = disc_total.or(js::parse_int(v).map(|n| n as u32)),
            "DATE" | "YEAR" => set(&mut c.date),
            "ORIGINALDATE" => set(&mut c.originaldate),
            "ORIGINALYEAR" => c.originalyear = c.originalyear.or(js::parse_int(v).map(|n| n as u32)),
            "GENRE" => c.genre.push(v.to_string()),
            "COMPILATION" => c.compilation |= v == "1",
            "ISRC" => c.isrc.push(v.to_string()),
            "BARCODE" | "UPC" | "EAN" => set(&mut c.barcode),
            "LABEL" | "ORGANIZATION" => c.label.push(v.to_string()),
            "CATALOGNUMBER" => c.catalognumber.push(v.to_string()),
            "COPYRIGHT" => set(&mut c.copyright),
            "COMPOSER" => c.composer.push(v.to_string()),
            "BPM" => c.bpm = c.bpm.or(Some(js::to_number(v)).filter(|n| n.is_finite())),
            "KEY" | "INITIALKEY" => set(&mut c.key),
            "COMMENT" | "DESCRIPTION" => c.comment.push(v.to_string()),
            "MEDIA" => set(&mut c.media),
            "MUSICBRAINZ_TRACKID" => set(&mut c.mb_recordingid),
            "MUSICBRAINZ_RELEASETRACKID" => set(&mut c.mb_trackid),
            "MUSICBRAINZ_ALBUMID" => set(&mut c.mb_albumid),
            "MUSICBRAINZ_RELEASEGROUPID" => set(&mut c.mb_releasegroupid),
            "MUSICBRAINZ_ARTISTID" => c.mb_artistid.push(v.to_string()),
            "MUSICBRAINZ_ALBUMARTISTID" => c.mb_albumartistid.push(v.to_string()),
            "RELEASETYPE" => c.releasetype.push(v.to_string()),
            "RELEASESTATUS" => set(&mut c.releasestatus),
            "RELEASECOUNTRY" => set(&mut c.releasecountry),
            "ACOUSTID_ID" => set(&mut c.acoustid_id),
            "LYRICS" | "UNSYNCEDLYRICS" => c.lyrics.push(v.to_string()),
            _ => {}
        }
    }
    // Several ARTIST fields become `artists` when no ARTISTS field set them (music-metadata).
    if c.artists.is_empty() && artist_values.len() > 1 {
        c.artists = artist_values;
    }
    c.track_of = c.track_of.or(track_total);
    c.disk_of = c.disk_of.or(disc_total);
}

// ------------------------------------------------------------------ MP4

const ITUNES_MEAN: &str = "com.apple.iTunes";

fn atom_strings(ilst: &Ilst, ident: &AtomIdent<'_>) -> Vec<String> {
    let Some(atom) = ilst.get(ident) else { return Vec::new() };
    atom.data()
        .filter_map(|d| match d {
            AtomData::UTF8(s) | AtomData::UTF16(s) => Some(s.clone()),
            AtomData::Unknown { data, .. } => std::str::from_utf8(data).ok().map(str::to_string),
            AtomData::SignedInteger(i) => Some(i.to_string()),
            AtomData::UnsignedInteger(i) => Some(i.to_string()),
            _ => None,
        })
        .collect()
}

fn fourcc(s: &[u8; 4]) -> AtomIdent<'static> {
    AtomIdent::Fourcc(*s)
}

fn first_of(v: Vec<String>) -> Option<String> {
    v.into_iter().find(|s| !s.is_empty())
}

fn int_pair(ilst: &Ilst, ident: &[u8; 4]) -> (Option<u32>, Option<u32>) {
    let Some(atom) = ilst.get(&fourcc(ident)) else { return (None, None) };
    for d in atom.data() {
        if let AtomData::Unknown { data, .. } = d
            && data.len() >= 6
        {
            let no = u32::from(u16::from_be_bytes([data[2], data[3]]));
            let of = u32::from(u16::from_be_bytes([data[4], data[5]]));
            return ((no != 0).then_some(no), (of != 0).then_some(of));
        }
    }
    (None, None)
}

fn read_mp4(ilst: &Ilst, c: &mut Common, custom: &mut CustomMap, covers: bool) {
    let s = |id: &[u8; 4]| first_of(atom_strings(ilst, &fourcc(id)));
    c.title = s(b"\xa9nam");
    c.artist = s(b"\xa9ART");
    c.album = s(b"\xa9alb");
    c.albumartist = s(b"aART");
    c.albumartistsort = s(b"soaa");
    c.artistsort = s(b"soar");
    c.titlesort = s(b"sonm");
    c.albumsort = s(b"soal");
    c.date = s(b"\xa9day");
    c.copyright = s(b"cprt");
    c.composer = atom_strings(ilst, &fourcc(b"\xa9wrt"));
    c.comment = atom_strings(ilst, &fourcc(b"\xa9cmt"));
    let lyr = atom_strings(ilst, &fourcc(b"\xa9lyr"));
    for l in &lyr {
        push_custom(custom, "RAWLYRICS", Some(l.clone()));
    }
    c.lyrics = lyr;
    c.genre = atom_strings(ilst, &fourcc(b"\xa9gen"));
    if c.genre.is_empty()
        && let Some(atom) = ilst.get(&fourcc(b"gnre"))
    {
        for d in atom.data() {
            if let AtomData::Unknown { data, .. } = d
                && data.len() >= 2
            {
                let i = usize::from(u16::from_be_bytes([data[0], data[1]]));
                if let Some(g) = i.checked_sub(1).and_then(|i| ID3_GENRES.get(i)) {
                    c.genre.push(g.to_string());
                }
            }
        }
    }
    (c.track_no, c.track_of) = int_pair(ilst, b"trkn");
    (c.disk_no, c.disk_of) = int_pair(ilst, b"disk");
    if let Some(atom) = ilst.get(&fourcc(b"cpil")) {
        c.compilation = atom.data().any(|d| match d {
            AtomData::Bool(b) => *b,
            AtomData::SignedInteger(i) => *i != 0,
            AtomData::UnsignedInteger(i) => *i != 0,
            AtomData::Unknown { data, .. } => data.iter().any(|b| *b != 0),
            _ => false,
        });
    }
    if let Some(atom) = ilst.get(&fourcc(b"tmpo")) {
        for d in atom.data() {
            let v = match d {
                AtomData::SignedInteger(i) => Some(f64::from(*i)),
                AtomData::UnsignedInteger(i) => Some(f64::from(*i)),
                AtomData::Unknown { data, .. } if data.len() == 2 => Some(f64::from(u16::from_be_bytes([data[0], data[1]]))),
                AtomData::Unknown { data, .. } if data.len() == 1 => Some(f64::from(data[0])),
                _ => None,
            };
            if let Some(v) = v.filter(|v| *v != 0.0) {
                c.bpm = Some(v);
                break;
            }
        }
    }
    if let Some(pics) = ilst.pictures() {
        for p in pics {
            add_picture(c, p, covers);
        }
    }
    // Freeform atoms (----:mean:name) go into the custom map by name, like the TypeScript.
    for atom in ilst {
        if let AtomIdent::Freeform { mean, name } = atom.ident() {
            for d in atom.data() {
                let text = match d {
                    AtomData::UTF8(s) | AtomData::UTF16(s) => Some(s.clone()),
                    AtomData::Unknown { data, .. } => std::str::from_utf8(data).ok().map(str::to_string),
                    _ => None,
                };
                push_custom(custom, name, text.clone());
                if mean != ITUNES_MEAN {
                    continue;
                }
                let Some(t) = text else { continue };
                match name.to_uppercase().as_str() {
                    "MUSICBRAINZ TRACK ID" => c.mb_recordingid = c.mb_recordingid.take().or(Some(t)),
                    "MUSICBRAINZ RELEASE TRACK ID" => c.mb_trackid = c.mb_trackid.take().or(Some(t)),
                    "MUSICBRAINZ ALBUM ID" => c.mb_albumid = c.mb_albumid.take().or(Some(t)),
                    "MUSICBRAINZ RELEASE GROUP ID" => c.mb_releasegroupid = c.mb_releasegroupid.take().or(Some(t)),
                    "MUSICBRAINZ ARTIST ID" => c.mb_artistid.push(t),
                    "MUSICBRAINZ ALBUM ARTIST ID" => c.mb_albumartistid.push(t),
                    "MUSICBRAINZ ALBUM TYPE" => c.releasetype.push(t),
                    "MUSICBRAINZ ALBUM STATUS" => c.releasestatus = c.releasestatus.take().or(Some(t)),
                    "MUSICBRAINZ ALBUM RELEASE COUNTRY" => c.releasecountry = c.releasecountry.take().or(Some(t)),
                    "ACOUSTID ID" => c.acoustid_id = c.acoustid_id.take().or(Some(t)),
                    "ISRC" => c.isrc.push(t),
                    "LABEL" => c.label.push(t),
                    "MEDIA" => c.media = c.media.take().or(Some(t)),
                    // music-metadata doesn't map iTunes "initialkey" to `key`; neither do we.
                    "BARCODE" => c.barcode = c.barcode.take().or(Some(t)),
                    "CATALOGNUMBER" => c.catalognumber.push(t),
                    "ARTISTS" => c.artists.push(t),
                    "ORIGINALDATE" => c.originaldate = c.originaldate.take().or(Some(t)),
                    _ => {}
                }
            }
        }
    }
}

// ------------------------------------------------------------------ generic (APE, WAV, AIFF...)

fn read_generic(tag: &Tag, c: &mut Common, custom: &mut CustomMap, covers: bool) {
    let get = |k: ItemKey| tag.get_string(k).map(str::to_string).filter(|s| !s.is_empty());
    c.title = tag.title().map(|s| s.to_string());
    c.artist = tag.artist().map(|s| s.to_string());
    c.album = tag.album().map(|s| s.to_string());
    c.albumartist = get(ItemKey::AlbumArtist);
    c.track_no = tag.track();
    c.track_of = tag.track_total();
    c.disk_no = tag.disk();
    c.disk_of = tag.disk_total();
    c.date = get(ItemKey::RecordingDate).or_else(|| get(ItemKey::Year));
    c.genre = tag.genre().map(|g| vec![g.to_string()]).unwrap_or_default();
    c.comment = tag.comment().map(|g| vec![g.to_string()]).unwrap_or_default();
    c.isrc = get(ItemKey::Isrc).into_iter().collect();
    c.label = get(ItemKey::Label).into_iter().collect();
    c.copyright = get(ItemKey::CopyrightMessage);
    c.composer = get(ItemKey::Composer).into_iter().collect();
    c.lyrics = get(ItemKey::Lyrics).into_iter().collect();
    if let Some(l) = c.lyrics.first().cloned() {
        push_custom(custom, "RAWLYRICS", Some(l));
    }
    for p in tag.pictures() {
        add_picture(c, p, covers);
    }
}

// ------------------------------------------------------------------ mapping (mapTags)

fn parse_date(c: &Common, custom: &CustomMap) -> Option<String> {
    // ID3v2.3: TYER (YYYY) + TDAT (DDMM)
    let four_digits = |s: &str| s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit());
    if let (Some(tyer), Some(tdat)) = (custom.get("ID3DATE").and_then(|v| v.first()), custom.get("ID3TDAT").and_then(|v| v.first()))
        && four_digits(tyer)
        && four_digits(tdat)
    {
        return Some(format!("{tyer}-{}-{}", &tdat[2..], &tdat[..2]));
    }
    if let Some(d) = c.date.as_deref().filter(|d| !d.is_empty()) {
        return Some(d.chars().take(10).collect());
    }
    c.year.map(|y| y.to_string())
}

pub(crate) fn map_tags(c: &Common, custom: &CustomMap) -> TrackTags {
    let cv = |k: &str| custom.get(&k.to_uppercase()).and_then(|v| v.first()).cloned();
    let s = |v: &Option<String>| v.as_deref().map(clean_text).filter(|v| !v.is_empty());
    let first = |v: &Vec<String>| v.first().map(|x| clean_text(x)).filter(|x| !x.is_empty());
    let mut t = TrackTags { title: s(&c.title), artist: s(&c.artist), ..Default::default() };
    let artists_src: Vec<String> = custom.get("ARTISTS").cloned().unwrap_or_else(|| c.artists.clone());
    if let Some(artists) = string_to_multi(&artists_src)
        && (artists.len() > 1 || Some(&artists[0]) != c.artist.as_ref())
    {
        t.artists = Some(artists);
    }
    t.album = s(&c.album);
    t.albumartist = s(&c.albumartist);
    t.artistsort = s(&c.artistsort);
    t.albumartistsort = s(&c.albumartistsort);
    t.titlesort = s(&c.titlesort);
    t.albumsort = s(&c.albumsort);
    t.tracknumber = c.track_no;
    t.totaltracks = c.track_of;
    t.discnumber = c.disk_no;
    t.totaldiscs = c.disk_of;
    t.date = parse_date(c, custom).map(|d| clean_text(&d)).filter(|d| !d.is_empty());
    t.originaldate = c
        .originaldate
        .clone()
        .or_else(|| cv("ORIGINALDATE"))
        .or_else(|| c.originalyear.map(|y| y.to_string()))
        .map(|d| clean_text(&d))
        .filter(|d| !d.is_empty());
    t.genre = first(&c.genre);
    if c.compilation {
        t.compilation = Some(true);
    }
    t.isrc = first(&c.isrc);
    t.barcode = c.barcode.clone().or_else(|| cv("BARCODE")).map(|v| clean_text(&v)).filter(|v| !v.is_empty());
    t.label = first(&c.label);
    t.catalognumber = c.catalognumber.first().cloned().or_else(|| cv("CATALOGNUMBER")).map(|v| clean_text(&v)).filter(|v| !v.is_empty());
    t.copyright = s(&c.copyright);
    t.composer = first(&c.composer);
    t.bpm = c.bpm.filter(|b| b.is_finite() && *b > 0.0).map(|b| js::round(b) as u32);
    t.key = s(&c.key);
    t.comment = first(&c.comment);
    t.media = s(&c.media);
    t.musicbrainz_recordingid = s(&c.mb_recordingid);
    t.musicbrainz_trackid = c
        .mb_trackid
        .clone()
        .or_else(|| cv("MusicBrainz Release Track Id"))
        .or_else(|| cv("MUSICBRAINZ_RELEASETRACKID"))
        .map(|v| clean_text(&v))
        .filter(|v| !v.is_empty());
    t.musicbrainz_albumid = s(&c.mb_albumid);
    t.musicbrainz_releasegroupid = s(&c.mb_releasegroupid);
    if !c.mb_artistid.is_empty() {
        t.musicbrainz_artistid = string_to_multi(&c.mb_artistid);
    }
    if !c.mb_albumartistid.is_empty() {
        t.musicbrainz_albumartistid = string_to_multi(&c.mb_albumartistid);
    }
    t.releasetype = first(&c.releasetype);
    t.releasestatus = s(&c.releasestatus);
    t.releasecountry = s(&c.releasecountry);
    t.acoustid_id = s(&c.acoustid_id);

    for (key, name) in RG_FIELDS {
        if let Some(v) = parse_gain(cv(name).as_deref()).filter(|v| v.is_finite()) {
            set_rg(&mut t, key, v);
        }
    }

    // Raw lyric text keeps LRC timestamps.
    let text = cv("RAWLYRICS").or_else(|| c.lyrics.first().cloned());
    if let Some(text) = text.filter(|t| !js::trim(t).is_empty()) {
        t.lyrics = Some(text.replace("\r\n", "\n"));
    }

    // Rating: prefer our POPM owner, then any POPM, then RATING (0..100) fields.
    let popm = cv("POPM:WINDOWS MEDIA PLAYER 9 SERIES").or_else(|| {
        let mut keys: Vec<&String> = custom.keys().filter(|k| k.starts_with("POPM:")).collect();
        keys.sort();
        keys.first().and_then(|k| custom[*k].first().cloned())
    });
    match popm {
        Some(p) => {
            let stars = popm_to_stars(js::to_number(&p));
            if stars != 0 {
                t.rating = Some(stars);
            }
        }
        None => {
            let r = cv("RATING").map(|r| js::to_number(&r)).unwrap_or(f64::NAN);
            if r > 0.0 {
                t.rating = Some(if r <= 5.0 { js::round(r) as u8 } else { js::round(r / 20.0).clamp(1.0, 5.0) as u8 });
            }
        }
    }
    if cv("ITUNESADVISORY").as_deref() == Some("1") {
        t.explicit = Some(true);
    }

    for (key, id3, vorbis, mp4) in CUSTOM_FIELDS {
        if custom_is_set(&t, key) {
            continue;
        }
        if let Some(v) = cv(id3).or_else(|| cv(vorbis)).or_else(|| cv(mp4)) {
            set_custom(&mut t, key, v);
        }
    }
    t
}

// ------------------------------------------------------------------ entry point

fn format_from(props: &FileProperties, codec: &str, container: &str, lossless: Option<bool>) -> AudioFormat {
    let lossless = lossless.unwrap_or(false) || LOSSLESS_CODECS.contains(&codec);
    AudioFormat {
        container: container.to_string(),
        codec: codec.to_string(),
        lossless,
        bitrate: props.audio_bitrate().or(props.overall_bitrate()).unwrap_or(0) * 1000,
        sample_rate: props.sample_rate().unwrap_or(0),
        bit_depth: props.bit_depth().map(u32::from).unwrap_or(0),
        channels: props.channels().map(u32::from).unwrap_or(2),
        duration_ms: js::round(props.duration().as_secs_f64() * 1000.0) as u64,
    }
}

fn parse_options(covers: bool) -> ParseOptions {
    ParseOptions::new().read_cover_art(covers)
}

fn open(path: &Path) -> Result<File> {
    File::open(path).at(path)
}

/// Reads tags, stream format and the front cover (`covers`) of an audio file.
pub fn probe_file(path: &Path, covers: bool) -> Result<ProbeResult> {
    let probe = Probe::open(path)?.guess_file_type().at(path)?;
    let file_type = probe.file_type();
    let mut c = Common::default();
    let mut custom = CustomMap::new();
    let mut tag_types: Vec<String> = Vec::new();
    let opts = parse_options(covers);
    let format = match file_type {
        Some(FileType::Mpeg) => {
            let f = MpegFile::read_from(&mut open(path)?, opts)?;
            let layer = *f.properties().layer();
            if let Some(tag) = f.id3v2() {
                tag_types.push(format!(
                    "ID3v2.{}",
                    match tag.original_version() {
                        lofty::id3::v2::Id3v2Version::V2 => 2,
                        lofty::id3::v2::Id3v2Version::V3 => 3,
                        _ => 4,
                    }
                ));
                read_id3v2(tag, &mut c, &mut custom, covers);
            }
            if f.ape().is_some() {
                tag_types.push("APEv2".into());
            }
            if f.id3v1().is_some() {
                tag_types.push("ID3v1".into());
            }
            if f.id3v2().is_none() && (f.id3v1().is_some() || f.ape().is_some()) {
                let tagged = Probe::open(path)?.options(opts).read()?;
                if let Some(tag) = tagged.primary_tag().or_else(|| tagged.first_tag()) {
                    read_generic(tag, &mut c, &mut custom, covers);
                }
            }
            let codec = match layer {
                Layer::Layer1 => "mpeg 1 layer 1",
                Layer::Layer2 => "mp2",
                Layer::Layer3 => "mp3",
            };
            let props: FileProperties = (*f.properties()).into();
            format_from(&props, codec, "mpeg", Some(false))
        }
        Some(FileType::Flac) => {
            let f = FlacFile::read_from(&mut open(path)?, opts)?;
            if let Some(vc) = f.vorbis_comments() {
                tag_types.push("vorbis".into());
                read_vorbis(vc, &mut c, &mut custom);
            }
            if let Some(tag) = f.id3v2() {
                tag_types.push("ID3v2".into());
                if f.vorbis_comments().is_none() {
                    read_id3v2(tag, &mut c, &mut custom, covers);
                }
            }
            for (p, _) in f.pictures() {
                add_picture(&mut c, p, covers);
            }
            let props: FileProperties = (*f.properties()).into();
            let mut fmt = format_from(&props, "flac", "flac", Some(true));
            if let Some(off) = super::containers::flac_audio_offset(path) {
                fmt.bitrate = data_bitrate(path, off, &fmt).unwrap_or(fmt.bitrate);
            }
            fmt
        }
        Some(FileType::Vorbis) | Some(FileType::Opus) | Some(FileType::Speex) => {
            let (vc, props, codec): (VorbisComments, FileProperties, &str) = match file_type {
                Some(FileType::Opus) => {
                    let f = OpusFile::read_from(&mut open(path)?, opts)?;
                    (f.vorbis_comments().clone(), (*f.properties()).into(), "opus")
                }
                Some(FileType::Speex) => {
                    let f = SpeexFile::read_from(&mut open(path)?, opts)?;
                    (f.vorbis_comments().clone(), (*f.properties()).into(), "speex")
                }
                _ => {
                    let f = VorbisFile::read_from(&mut open(path)?, opts)?;
                    (f.vorbis_comments().clone(), (*f.properties()).into(), "vorbis")
                }
            };
            tag_types.push("vorbis".into());
            read_vorbis(&vc, &mut c, &mut custom);
            for (p, _) in vc.pictures() {
                add_picture(&mut c, p, covers);
            }
            let mut fmt = format_from(&props, codec, "ogg", Some(false));
            if codec == "opus"
                && let Some(off) = super::containers::opus_data_offset(path)
            {
                fmt.bitrate = data_bitrate(path, off, &fmt).unwrap_or(fmt.bitrate);
            }
            fmt
        }
        Some(FileType::Mp4) => {
            let f = Mp4File::read_from(&mut open(path)?, opts)?;
            if let Some(ilst) = f.ilst() {
                tag_types.push("iTunes".into());
                read_mp4(ilst, &mut c, &mut custom, covers);
            }
            let codec = match f.properties().codec() {
                Some(Mp4Codec::ALAC) => "alac",
                Some(Mp4Codec::FLAC) => "flac",
                Some(Mp4Codec::MP3) => "mp3",
                _ => "aac",
            };
            let props: FileProperties = f.properties().clone().into();
            let mut fmt = format_from(&props, codec, &super::containers::mp4_container(path).unwrap_or_else(|| "m4a".into()), None);
            if fmt.bit_depth == 0 {
                // The sample entry's sample size (music-metadata's bitsPerSample) is 16 for AAC.
                fmt.bit_depth = 16;
            }
            fmt
        }
        Some(ft) => {
            let tagged = Probe::open(path)?.options(opts).read()?;
            for tag in tagged.tags() {
                tag_types.push(format!("{:?}", tag.tag_type()));
            }
            if let Some(tag) = tagged.primary_tag().or_else(|| tagged.first_tag()) {
                read_generic(tag, &mut c, &mut custom, covers);
            }
            let (codec, container, lossless) = match ft {
                FileType::Wav | FileType::Aiff => ("pcm", if ft == FileType::Wav { "wave" } else { "aiff" }, true),
                FileType::Ape => ("ape", "monkey's audio", true),
                FileType::WavPack => ("wavpack", "wavpack", true),
                FileType::Mpc => ("mpc", "musepack", false),
                FileType::Aac => ("aac", "adts", false),
                _ => ("unknown", "unknown", false),
            };
            format_from(tagged.properties(), codec, container, Some(lossless))
        }
        None => return super::ffprobe::probe_with_ffmpeg(path, covers),
    };
    let mut format = format;
    if format.codec == "mp3"
        && let Some(b) = super::mpeg_header::cbr_bitrate(path)
    {
        format.bitrate = b;
    }
    if format.bitrate == 0 && format.duration_ms > 0 {
        let size = std::fs::metadata(path).at(path)?.len();
        format.bitrate = js::round(size as f64 * 8.0 / (format.duration_ms as f64 / 1000.0)) as u32;
    }
    let picture = c.front.or((!c.pictures.is_empty()).then_some(0)).and_then(|i| c.pictures.get(i).cloned());
    Ok(ProbeResult { tags: map_tags(&c, &custom), format, picture, tag_types })
}

/// Fallback for containers lofty doesn't read (WMA, Matroska/WebM, DSF/DFF, AC-3, TTA): the
/// `ffmpeg -i` report gives duration, stream format and the common metadata keys.
pub(crate) fn tags_from_ffmpeg_metadata(meta: &[(String, String)]) -> TrackTags {
    let mut c = Common::default();
    let mut custom = CustomMap::new();
    for (k, v) in meta {
        let key = k.to_uppercase();
        push_custom(&mut custom, &key, Some(v.clone()));
        match key.as_str() {
            "TITLE" => c.title = Some(v.clone()),
            "ARTIST" | "AUTHOR" => c.artist = c.artist.take().or(Some(v.clone())),
            "ALBUM" => c.album = Some(v.clone()),
            "ALBUM_ARTIST" | "ALBUMARTIST" | "WM/ALBUMARTIST" => c.albumartist = Some(v.clone()),
            "TRACK" | "TRACKNUMBER" | "WM/TRACKNUMBER" => (c.track_no, c.track_of) = parse_pair(v),
            "DISC" | "DISCNUMBER" | "WM/PARTOFSET" => (c.disk_no, c.disk_of) = parse_pair(v),
            "DATE" | "YEAR" | "WM/YEAR" => c.date = c.date.take().or(Some(v.clone())),
            "GENRE" | "WM/GENRE" => c.genre.push(v.clone()),
            "COMMENT" | "DESCRIPTION" => c.comment.push(v.clone()),
            "COMPOSER" => c.composer.push(v.clone()),
            "COPYRIGHT" => c.copyright = Some(v.clone()),
            "LYRICS" => c.lyrics.push(v.clone()),
            "ISRC" | "TSRC" | "WM/ISRC" => c.isrc.push(v.clone()),
            "PUBLISHER" | "LABEL" | "WM/PUBLISHER" => c.label.push(v.clone()),
            _ => {}
        }
    }
    map_tags(&c, &custom)
}

pub(crate) fn unsupported(path: &Path) -> Error {
    Error::Tags(format!("unsupported audio format: {}", path.display()))
}

/// `8 * (file size - offset) / duration`, the way music-metadata computed FLAC and Opus bitrates.
fn data_bitrate(path: &Path, offset: u64, fmt: &AudioFormat) -> Option<u32> {
    let size = std::fs::metadata(path).ok()?.len();
    if fmt.duration_ms == 0 || size < offset {
        return None;
    }
    Some(js::round((size - offset) as f64 * 8.0 / (fmt.duration_ms as f64 / 1000.0)) as u32)
}
