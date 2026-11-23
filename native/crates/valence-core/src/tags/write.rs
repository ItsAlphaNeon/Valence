//! Tag writer (port of `src/main/tags/write.ts`, which used node-taglib-sharp). MP3 gets ID3v2.3
//! UTF-16 (best Android/Windows compatibility), FLAC/Ogg/Opus get Vorbis comments, M4A gets iTunes
//! atoms. Field naming follows Picard. Frames and fields are written in the same order as the
//! TypeScript so files from both builds look alike.

use std::borrow::Cow;
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::path::Path;

use lofty::TextEncoding;
use lofty::config::{ParseOptions, WriteOptions as LoftyWriteOptions};
use lofty::file::{AudioFile, FileType};
use lofty::flac::FlacFile;
use lofty::id3::v2::{
    AttachedPictureFrame, CommentFrame, ExtendedTextFrame, Frame, FrameId, Id3v2Tag, PopularimeterFrame, TextInformationFrame,
    UniqueFileIdentifierFrame, UnsynchronizedTextFrame,
};
use lofty::mp4::{Atom, AtomData, AtomIdent, DataType, Ilst, Mp4File};
use lofty::mpeg::MpegFile;
use lofty::ogg::tag::VorbisComments;
use lofty::ogg::{OggPictureStorage, OpusFile, VorbisFile};
use lofty::picture::{MimeType, Picture, PictureType};
use lofty::probe::Probe;
use lofty::tag::{TagExt, TagType};

use super::{ArtworkChange, WriteOptions};
use crate::error::{Error, IoContext, Result};
use crate::model::{Artwork, TrackTags};
use crate::shared::tag_schema::{CUSTOM_FIELDS, POPM_EMAIL, RG_FIELDS, custom_value, gain_str, stars_to_popm};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Mp3,
    Flac,
    Ogg,
    Mp4,
    Other,
}

fn kind_of(path: &Path) -> Kind {
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "mp3" => Kind::Mp3,
        "flac" => Kind::Flac,
        "ogg" | "opus" | "oga" => Kind::Ogg,
        "m4a" | "mp4" | "aac" | "alac" => Kind::Mp4,
        _ => Kind::Other,
    }
}

fn s(v: &Option<String>) -> Option<String> {
    v.clone().filter(|x| !x.is_empty())
}

fn make_picture(art: &Artwork) -> Picture {
    Picture::unchecked(art.data.clone()).pic_type(PictureType::CoverFront).mime_type(MimeType::from_str(&art.mime)).description("").build()
}

fn parse_opts() -> ParseOptions {
    ParseOptions::new().read_cover_art(true)
}

fn open_rw(path: &Path) -> Result<File> {
    OpenOptions::new().read(true).write(true).open(path).at(path)
}

// ---------------------------------------------------------------- ID3v2.3

const UTF16: TextEncoding = TextEncoding::UTF16;

fn fid(id: &'static str) -> FrameId<'static> {
    FrameId::Valid(Cow::Borrowed(id))
}

fn id3_text(tag: &mut Id3v2Tag, id: &'static str, value: Option<String>) {
    let _ = tag.remove(&fid(id)).count();
    if let Some(v) = value {
        tag.insert(Frame::Text(TextInformationFrame::new(fid(id), UTF16, v)));
    }
}

fn id3_txxx(tag: &mut Id3v2Tag, desc: &str, value: Option<String>) {
    let lower = desc.to_lowercase();
    tag.retain(|f| !matches!(f, Frame::UserText(t) if t.description.to_lowercase() == lower));
    if let Some(v) = value {
        tag.insert(Frame::UserText(ExtendedTextFrame::new(UTF16, desc.to_string(), v)));
    }
}

fn num_pair(n: Option<u32>, total: Option<u32>) -> Option<String> {
    let n = n.filter(|n| *n != 0)?;
    Some(match total.filter(|t| *t != 0) {
        Some(t) => format!("{n}/{t}"),
        None => n.to_string(),
    })
}

/// `/^(\d{4})(?:-(\d{2})(?:-(\d{2}))?)?/` -> (year, month, day).
fn split_date(d: &str) -> Option<(String, Option<String>, Option<String>)> {
    let b = d.as_bytes();
    let digits = |r: std::ops::Range<usize>| b.get(r.clone()).is_some_and(|x| x.iter().all(u8::is_ascii_digit));
    if !digits(0..4) {
        return None;
    }
    let year = d[..4].to_string();
    if b.get(4) != Some(&b'-') || !digits(5..7) {
        return Some((year, None, None));
    }
    let month = d[5..7].to_string();
    if b.get(7) != Some(&b'-') || !digits(8..10) {
        return Some((year, Some(month), None));
    }
    Some((year, Some(month), Some(d[8..10].to_string())))
}

fn write_id3(tag: &mut Id3v2Tag, t: &TrackTags) {
    id3_text(tag, "TIT2", s(&t.title));
    id3_text(tag, "TPE1", s(&t.artist));
    id3_text(tag, "TALB", s(&t.album));
    id3_text(tag, "TPE2", s(&t.albumartist));
    id3_text(tag, "TSO2", s(&t.albumartistsort));
    id3_text(tag, "TRCK", num_pair(t.tracknumber, t.totaltracks));
    id3_text(tag, "TPOS", num_pair(t.discnumber, t.totaldiscs));
    // ID3v2.3 dates: TYER = YYYY, TDAT = DDMM; TORY = original year.
    let d = t.date.as_deref().and_then(split_date);
    id3_text(tag, "TYER", d.as_ref().map(|d| d.0.clone()));
    id3_text(
        tag,
        "TDAT",
        d.as_ref().and_then(|d| match (&d.1, &d.2) {
            (Some(m), Some(day)) => Some(format!("{day}{m}")),
            _ => None,
        }),
    );
    let _ = tag.remove(&fid("TDOR")).count();
    id3_text(tag, "TORY", t.originaldate.as_deref().filter(|o| !o.is_empty()).map(|o| o.chars().take(4).collect()));
    id3_text(tag, "TCON", s(&t.genre));
    id3_text(tag, "TCMP", t.compilation.unwrap_or(false).then(|| "1".to_string()));
    id3_text(tag, "TSRC", s(&t.isrc));
    id3_text(tag, "TPUB", s(&t.label));
    id3_text(tag, "TCOP", s(&t.copyright));
    id3_text(tag, "TCOM", s(&t.composer));
    id3_text(tag, "TBPM", t.bpm.filter(|b| *b != 0).map(|b| b.to_string()));
    id3_text(tag, "TKEY", s(&t.key));
    id3_text(tag, "TMED", s(&t.media));

    for (key, desc, _, _) in CUSTOM_FIELDS {
        id3_txxx(tag, desc, custom_value(t, key));
    }
    for (key, name) in RG_FIELDS {
        id3_txxx(tag, name, gain_str(t, key));
    }
    id3_txxx(tag, "ITUNESADVISORY", t.explicit.unwrap_or(false).then(|| "1".to_string()));

    let _ = tag.remove(&fid("COMM")).count();
    if let Some(c) = s(&t.comment) {
        tag.insert(Frame::Comment(CommentFrame::new(UTF16, *b"eng", String::new(), c)));
    }

    // MusicBrainz recording id lives in UFID (Picard convention).
    tag.retain(|f| !matches!(f, Frame::UniqueFileIdentifier(u) if u.owner == "http://musicbrainz.org"));
    if let Some(id) = s(&t.musicbrainz_recordingid) {
        tag.insert(Frame::UniqueFileIdentifier(UniqueFileIdentifierFrame::new("http://musicbrainz.org", id.into_bytes())));
    }

    // Lyrics: LRC text when synced (Android players parse it from USLT), else plain.
    let _ = tag.remove(&fid("USLT")).count();
    if let Some(l) = s(&t.lyrics) {
        tag.insert(Frame::UnsynchronizedText(UnsynchronizedTextFrame::new(UTF16, *b"eng", String::new(), l)));
    }

    tag.retain(|f| !matches!(f, Frame::Popularimeter(_)));
    if let Some(r) = t.rating.filter(|r| *r != 0) {
        tag.insert(Frame::Popularimeter(PopularimeterFrame::new(POPM_EMAIL, stars_to_popm(f64::from(r)), 0)));
    }
}

fn set_id3_art(tag: &mut Id3v2Tag, art: Option<&Artwork>) {
    let _ = tag.remove(&fid("APIC")).count();
    if let Some(a) = art {
        tag.insert(Frame::Picture(AttachedPictureFrame::new(TextEncoding::Latin1, make_picture(a))));
    }
}

/// Total size (header + body + footer) of the ID3v2 tag at the start of the file, if any.
fn existing_id3_size(path: &Path) -> Option<u64> {
    let mut f = File::open(path).ok()?;
    let mut h = [0u8; 10];
    f.read_exact(&mut h).ok()?;
    if &h[..3] != b"ID3" {
        return None;
    }
    let size = h[6..10].iter().fold(0u64, |acc, b| (acc << 7) | u64::from(b & 0x7f));
    let footer = if h[5] & 0x10 != 0 { 10 } else { 0 };
    Some(10 + size + footer)
}

fn v23() -> LoftyWriteOptions {
    LoftyWriteOptions::new().use_id3v23(true)
}

/// Saves an ID3v2.3 tag, reusing the existing tag's space (padding) when the new one fits, so a
/// rating change rewrites a few bytes instead of the whole file.
fn save_id3(path: &Path, tag: &Id3v2Tag) -> Result<()> {
    let mut opts = v23();
    if let Some(old) = existing_id3_size(path) {
        let mut bytes = Vec::new();
        tag.dump_to(&mut bytes, v23().preferred_padding(0)).map_err(|e| Error::Tags(e.to_string()))?;
        let content = bytes.len() as u64;
        if content <= old && old - content <= u64::from(u32::MAX) {
            opts = opts.preferred_padding((old - content) as u32);
        }
    }
    if tag.is_empty() {
        if existing_id3_size(path).is_some() {
            TagType::Id3v2.remove_from_path(path, LoftyWriteOptions::new()).map_err(|e| Error::Tags(e.to_string()))?;
        }
        return Ok(());
    }
    tag.save_to_path(path, opts).map_err(|e| Error::Tags(e.to_string()))?;
    Ok(())
}

fn existing_id3(path: &Path) -> Result<Option<Id3v2Tag>> {
    let mut f = File::open(path).at(path)?;
    let mpeg = MpegFile::read_from(&mut f, parse_opts())?;
    Ok(mpeg.id3v2().cloned())
}

/// Strips ID3v1 and APE tags from an MP3 (the Electron build kept only ID3v2). Only tags that
/// exist are removed: lofty 0.25 appends an empty ID3v1 tag when asked to remove one that isn't
/// there.
fn strip_v1_and_ape(path: &Path) -> Result<()> {
    let mut f = File::open(path).at(path)?;
    let mpeg = MpegFile::read_from(&mut f, ParseOptions::new().read_properties(false).read_cover_art(false))?;
    let (has_v1, has_ape) = (mpeg.id3v1().is_some(), mpeg.ape().is_some());
    drop(f);
    if has_ape {
        TagType::Ape.remove_from_path(path, LoftyWriteOptions::new())?;
    }
    if has_v1 {
        TagType::Id3v1.remove_from_path(path, LoftyWriteOptions::new())?;
    }
    Ok(())
}

fn write_mp3(path: &Path, tags: &TrackTags, opts: &WriteOptions) -> Result<()> {
    let existing = existing_id3(path)?;
    strip_v1_and_ape(path)?;
    let pictures: Vec<Frame<'static>> =
        existing.as_ref().map(|t| t.into_iter().filter(|f| matches!(f, Frame::Picture(_))).cloned().collect()).unwrap_or_default();
    let mut tag = if opts.clean { Id3v2Tag::new() } else { existing.unwrap_or_default() };
    write_id3(&mut tag, tags);
    match &opts.artwork {
        ArtworkChange::Set(art) => set_id3_art(&mut tag, art.as_ref()),
        // A clean write keeps the pictures the file had (the Electron build dropped them unless
        // the caller passed them back in).
        ArtworkChange::Keep if opts.clean => {
            for p in pictures {
                tag.insert(p);
            }
        }
        ArtworkChange::Keep => {}
    }
    save_id3(path, &tag)
}

// ---------------------------------------------------------------- Vorbis

fn v_set(x: &mut VorbisComments, key: &str, value: Option<String>) {
    let _ = x.remove(key).count();
    if let Some(v) = value.filter(|v| !v.is_empty()) {
        x.push(key.to_string(), v);
    }
}

fn v_set_many(x: &mut VorbisComments, key: &str, values: &Option<Vec<String>>) {
    let _ = x.remove(key).count();
    for v in values.iter().flatten().filter(|v| !v.is_empty()) {
        x.push(key.to_string(), v.clone());
    }
}

fn write_vorbis(x: &mut VorbisComments, t: &TrackTags) {
    let n = |v: Option<u32>| v.filter(|n| *n != 0).map(|n| n.to_string());
    v_set(x, "TITLE", s(&t.title));
    v_set(x, "ARTIST", s(&t.artist));
    v_set_many(x, "ARTISTS", &t.artists);
    v_set(x, "ALBUM", s(&t.album));
    v_set(x, "ALBUMARTIST", s(&t.albumartist));
    v_set(x, "ARTISTSORT", s(&t.artistsort));
    v_set(x, "ALBUMARTISTSORT", s(&t.albumartistsort));
    v_set(x, "TITLESORT", s(&t.titlesort));
    v_set(x, "ALBUMSORT", s(&t.albumsort));
    v_set(x, "TRACKNUMBER", n(t.tracknumber));
    v_set(x, "TRACKTOTAL", n(t.totaltracks));
    v_set(x, "TOTALTRACKS", n(t.totaltracks));
    v_set(x, "DISCNUMBER", n(t.discnumber));
    v_set(x, "DISCTOTAL", n(t.totaldiscs));
    v_set(x, "TOTALDISCS", n(t.totaldiscs));
    v_set(x, "DATE", s(&t.date));
    v_set(x, "ORIGINALDATE", s(&t.originaldate));
    v_set(x, "ORIGINALYEAR", t.originaldate.as_deref().filter(|o| !o.is_empty()).map(|o| o.chars().take(4).collect()));
    v_set(x, "GENRE", s(&t.genre));
    v_set(x, "COMPILATION", t.compilation.unwrap_or(false).then(|| "1".to_string()));
    v_set(x, "ISRC", s(&t.isrc));
    v_set(x, "BARCODE", s(&t.barcode));
    v_set(x, "LABEL", s(&t.label));
    v_set(x, "CATALOGNUMBER", s(&t.catalognumber));
    v_set(x, "COPYRIGHT", s(&t.copyright));
    v_set(x, "COMPOSER", s(&t.composer));
    v_set(x, "BPM", n(t.bpm));
    v_set(x, "KEY", s(&t.key));
    v_set(x, "COMMENT", s(&t.comment));
    v_set(x, "MEDIA", s(&t.media));
    v_set(x, "MUSICBRAINZ_TRACKID", s(&t.musicbrainz_recordingid));
    v_set(x, "MUSICBRAINZ_RELEASETRACKID", s(&t.musicbrainz_trackid));
    v_set(x, "MUSICBRAINZ_ALBUMID", s(&t.musicbrainz_albumid));
    v_set(x, "MUSICBRAINZ_RELEASEGROUPID", s(&t.musicbrainz_releasegroupid));
    v_set_many(x, "MUSICBRAINZ_ARTISTID", &t.musicbrainz_artistid);
    v_set_many(x, "MUSICBRAINZ_ALBUMARTISTID", &t.musicbrainz_albumartistid);
    v_set(x, "RELEASETYPE", s(&t.releasetype));
    v_set(x, "RELEASESTATUS", s(&t.releasestatus));
    v_set(x, "RELEASECOUNTRY", s(&t.releasecountry));
    v_set(x, "ACOUSTID_ID", s(&t.acoustid_id));
    v_set(x, "LYRICS", s(&t.lyrics));
    v_set(x, "RATING", t.rating.filter(|r| *r != 0).map(|r| (u32::from(r) * 20).to_string()));
    v_set(x, "ITUNESADVISORY", t.explicit.unwrap_or(false).then(|| "1".to_string()));
    for (key, name) in RG_FIELDS {
        v_set(x, name, gain_str(t, key));
    }
    for (key, _, vorbis, _) in CUSTOM_FIELDS {
        if ["artists", "catalognumber", "barcode", "originaldate"].contains(&key)
            || key.starts_with("musicbrainz_")
            || ["releasetype", "releasestatus", "releasecountry", "acoustid_id"].contains(&key)
        {
            continue;
        }
        v_set(x, vorbis, custom_value(t, key));
    }
}

fn clear_vorbis(x: &mut VorbisComments) {
    let keys: Vec<String> = x.items().map(|(k, _)| k.to_string()).collect();
    for k in keys {
        let _ = x.remove(&k).count();
    }
}

fn set_ogg_pictures<P: OggPictureStorage>(store: &mut P, art: Option<&Artwork>) -> Result<()> {
    while !store.pictures().is_empty() {
        store.remove_picture(0);
    }
    if let Some(a) = art {
        store.insert_picture(make_picture(a), None).map_err(|e| Error::Tags(e.to_string()))?;
    }
    Ok(())
}

fn write_flac(path: &Path, tags: &TrackTags, opts: &WriteOptions) -> Result<()> {
    let mut f = FlacFile::read_from(&mut File::open(path).at(path)?, parse_opts())?;
    let mut x = f.vorbis_comments().cloned().unwrap_or_default();
    if opts.clean {
        clear_vorbis(&mut x);
    }
    write_vorbis(&mut x, tags);
    f.set_vorbis_comments(x);
    if let ArtworkChange::Set(art) = &opts.artwork {
        set_ogg_pictures(&mut f, art.as_ref())?;
    }
    f.save_to(&mut open_rw(path)?, LoftyWriteOptions::new())?;
    Ok(())
}

fn write_ogg(path: &Path, tags: &TrackTags, opts: &WriteOptions) -> Result<()> {
    edit_ogg(path, |x: &mut VorbisComments| -> Result<()> {
        if opts.clean {
            // Pictures live in the comment block too; keep them unless they're being replaced.
            clear_vorbis(x);
        }
        write_vorbis(x, tags);
        if let ArtworkChange::Set(art) = &opts.artwork {
            set_ogg_pictures(x, art.as_ref())?;
        }
        Ok(())
    })
}

/// Applies `edit` to an Ogg Vorbis / Opus file's comment block and saves it.
fn edit_ogg(path: &Path, edit: impl FnOnce(&mut VorbisComments) -> Result<()>) -> Result<()> {
    let ft = Probe::open(path)?.guess_file_type().at(path)?.file_type();
    match ft {
        Some(FileType::Opus) => {
            let mut f = OpusFile::read_from(&mut File::open(path).at(path)?, parse_opts())?;
            edit(f.vorbis_comments_mut())?;
            f.save_to(&mut open_rw(path)?, ogg_write_options())?;
        }
        Some(FileType::Vorbis) => {
            let mut f = VorbisFile::read_from(&mut File::open(path).at(path)?, parse_opts())?;
            edit(f.vorbis_comments_mut())?;
            f.save_to(&mut open_rw(path)?, ogg_write_options())?;
        }
        _ => return Err(Error::Tags(format!("Tag writing not supported for {}", path.display()))),
    }
    Ok(())
}

// ---------------------------------------------------------------- MP4

const ITUNES: &str = "com.apple.iTunes";

fn four(id: &[u8; 4]) -> AtomIdent<'static> {
    AtomIdent::Fourcc(*id)
}

fn mp4_text(a: &mut Ilst, id: &[u8; 4], value: Option<String>) {
    let _ = a.remove(&four(id)).count();
    if let Some(v) = value.filter(|v| !v.is_empty()) {
        a.replace_atom(Atom::new(four(id), AtomData::UTF8(v)));
    }
}

fn mp4_free(a: &mut Ilst, name: &str, value: Option<String>) {
    let ident = AtomIdent::Freeform { mean: Cow::Borrowed(ITUNES), name: Cow::Owned(name.to_string()) };
    let _ = a.remove(&ident).count();
    if let Some(v) = value.filter(|v| !v.is_empty()) {
        a.replace_atom(Atom::new(ident.into_owned(), AtomData::UTF8(v)));
    }
}

fn mp4_raw(a: &mut Ilst, id: &[u8; 4], data: Option<Vec<u8>>, code: DataType) {
    let _ = a.remove(&four(id)).count();
    if let Some(d) = data {
        a.replace_atom(Atom::new(four(id), AtomData::Unknown { code, data: d }));
    }
}

fn write_mp4(a: &mut Ilst, t: &TrackTags) {
    mp4_text(a, b"\xa9nam", s(&t.title));
    mp4_text(a, b"\xa9ART", s(&t.artist));
    mp4_text(a, b"\xa9alb", s(&t.album));
    mp4_text(a, b"aART", s(&t.albumartist));
    mp4_text(a, b"soaa", s(&t.albumartistsort));
    mp4_text(a, b"soar", s(&t.artistsort));
    mp4_text(a, b"sonm", s(&t.titlesort));
    mp4_text(a, b"soal", s(&t.albumsort));
    let pair = |n: Option<u32>, of: Option<u32>, len: usize| -> Option<Vec<u8>> {
        let (n, of) = (n.unwrap_or(0) as u16, of.unwrap_or(0) as u16);
        if n == 0 && of == 0 {
            return None;
        }
        let mut d = vec![0, 0];
        d.extend(n.to_be_bytes());
        d.extend(of.to_be_bytes());
        d.resize(len, 0);
        Some(d)
    };
    mp4_raw(a, b"trkn", pair(t.tracknumber, t.totaltracks, 8), DataType::Reserved);
    mp4_raw(a, b"disk", pair(t.discnumber, t.totaldiscs, 6), DataType::Reserved);
    let _ = a.remove(&four(b"gnre")).count();
    mp4_text(a, b"\xa9gen", s(&t.genre));
    mp4_text(a, b"\xa9cmt", s(&t.comment));
    mp4_text(a, b"cprt", s(&t.copyright));
    mp4_text(a, b"\xa9wrt", s(&t.composer));
    mp4_raw(
        a,
        b"tmpo",
        t.bpm.filter(|b| *b != 0).map(|b| (b.min(u32::from(u16::MAX)) as u16).to_be_bytes().to_vec()),
        DataType::BeSignedInteger,
    );
    mp4_text(a, b"\xa9lyr", s(&t.lyrics));
    mp4_raw(a, b"cpil", t.compilation.unwrap_or(false).then(|| vec![1]), DataType::BeSignedInteger);
    mp4_text(
        a,
        b"\xa9day",
        t.date.as_deref().and_then(|d| d.get(..4)).filter(|y| y.parse::<u32>().is_ok_and(|n| n != 0)).map(str::to_string),
    );
    mp4_free(a, "ISRC", s(&t.isrc));
    mp4_free(a, "LABEL", s(&t.label));
    mp4_free(a, "MEDIA", s(&t.media));
    mp4_free(a, "initialkey", s(&t.key));
    mp4_free(a, "MusicBrainz Track Id", s(&t.musicbrainz_recordingid));
    mp4_free(a, "RATING", t.rating.filter(|r| *r != 0).map(|r| (u32::from(r) * 20).to_string()));
    mp4_free(a, "ITUNESADVISORY", t.explicit.unwrap_or(false).then(|| "1".to_string()));
    for (key, name) in RG_FIELDS {
        mp4_free(a, name, gain_str(t, key));
    }
    for (key, _, _, mp4) in CUSTOM_FIELDS {
        mp4_free(a, mp4, custom_value(t, key));
    }
}

fn write_m4a(path: &Path, tags: &TrackTags, opts: &WriteOptions) -> Result<()> {
    let mut f = Mp4File::read_from(&mut File::open(path).at(path)?, parse_opts())?;
    let mut a = f.ilst().cloned().unwrap_or_default();
    let pictures: Vec<Picture> = a.pictures().map(|p| p.cloned().collect()).unwrap_or_default();
    if opts.clean {
        a = Ilst::default();
        if opts.artwork == ArtworkChange::Keep {
            for p in pictures {
                a.insert_picture(p);
            }
        }
    }
    write_mp4(&mut a, tags);
    if let ArtworkChange::Set(art) = &opts.artwork {
        a.remove_pictures();
        if let Some(art) = art {
            a.insert_picture(make_picture(art));
        }
    }
    f.set_ilst(a);
    f.save_to(&mut open_rw(path)?, LoftyWriteOptions::new())?;
    Ok(())
}

// ---------------------------------------------------------------- entry points

/// Writes `tags` into the file at `path` in place. Fails on formats without tag support here
/// (WAV, WMA, ...), like the Electron build.
pub fn write_tags(path: &Path, tags: &TrackTags, opts: &WriteOptions) -> Result<()> {
    match kind_of(path) {
        Kind::Mp3 => write_mp3(path, tags, opts),
        Kind::Flac => write_flac(path, tags, opts),
        Kind::Ogg => write_ogg(path, tags, opts),
        Kind::Mp4 => write_m4a(path, tags, opts),
        Kind::Other => Err(Error::Tags(format!("Tag writing not supported for {}", path.display()))),
    }
}

/// Rewrites only the rating (POPM / RATING). Used for in-place rating edits.
pub fn write_rating(path: &Path, stars: u8) -> Result<()> {
    match kind_of(path) {
        Kind::Mp3 => {
            let existing = existing_id3(path)?;
            strip_v1_and_ape(path)?;
            let mut tag = existing.unwrap_or_default();
            tag.retain(|f| !matches!(f, Frame::Popularimeter(_)));
            if stars != 0 {
                tag.insert(Frame::Popularimeter(PopularimeterFrame::new(POPM_EMAIL, stars_to_popm(f64::from(stars)), 0)));
            }
            save_id3(path, &tag)
        }
        Kind::Flac => {
            let mut f = FlacFile::read_from(&mut File::open(path).at(path)?, parse_opts())?;
            let mut x = f.vorbis_comments().cloned().unwrap_or_default();
            v_set(&mut x, "RATING", (stars != 0).then(|| (u32::from(stars) * 20).to_string()));
            f.set_vorbis_comments(x);
            f.save_to(&mut open_rw(path)?, LoftyWriteOptions::new())?;
            Ok(())
        }
        Kind::Ogg => edit_ogg(path, |x| {
            v_set(x, "RATING", (stars != 0).then(|| (u32::from(stars) * 20).to_string()));
            Ok(())
        }),
        Kind::Mp4 => {
            let mut f = Mp4File::read_from(&mut File::open(path).at(path)?, parse_opts())?;
            let mut a = f.ilst().cloned().unwrap_or_default();
            mp4_free(&mut a, "RATING", (stars != 0).then(|| (u32::from(stars) * 20).to_string()));
            f.set_ilst(a);
            f.save_to(&mut open_rw(path)?, LoftyWriteOptions::new())?;
            Ok(())
        }
        Kind::Other => Err(Error::Tags(format!("Rating not supported for {}", path.display()))),
    }
}

/// Ogg comment packets get no padding. lofty pads them to a page boundary by default, which
/// makes every packet a multiple of 255 bytes, the exact case node-taglib-sharp (the Electron
/// build's writer) mis-handled; without padding the files look like the Electron build's.
fn ogg_write_options() -> LoftyWriteOptions {
    LoftyWriteOptions::new().preferred_padding(0)
}
