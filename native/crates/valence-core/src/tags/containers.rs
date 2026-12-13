//! Small container probes for the format details music-metadata reported and lofty doesn't
//! expose the same way: FLAC/Opus bitrates computed from the audio data size, and the MP4 `ftyp`
//! brand list used as the container name.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// Offset of the first audio frame of a FLAC file (after the last metadata block).
pub(crate) fn flac_audio_offset(path: &Path) -> Option<u64> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut head = [0u8; 10];
    f.read_exact(&mut head[..4]).ok()?;
    let mut pos: u64 = 0;
    if &head[..3] == b"ID3" {
        f.read_exact(&mut head[4..10]).ok()?;
        let size = head[6..10].iter().fold(0u64, |acc, b| (acc << 7) | u64::from(b & 0x7f));
        pos = 10 + size;
        f.seek(SeekFrom::Start(pos)).ok()?;
        f.read_exact(&mut head[..4]).ok()?;
    }
    if &head[..4] != b"fLaC" {
        return None;
    }
    pos += 4;
    loop {
        let mut bh = [0u8; 4];
        f.read_exact(&mut bh).ok()?;
        let last = bh[0] & 0x80 != 0;
        let len = (u64::from(bh[1]) << 16) | (u64::from(bh[2]) << 8) | u64::from(bh[3]);
        pos += 4 + len;
        if last {
            return Some(pos);
        }
        f.seek(SeekFrom::Start(pos)).ok()?;
    }
}

/// Where music-metadata started counting an Opus stream's data: the payload of the last header
/// page (granule position 0) before the audio.
pub(crate) fn opus_data_offset(path: &Path) -> Option<u64> {
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let mut pos: u64 = 0;
    let mut last_header_data: Option<u64> = None;
    for _ in 0..10_000 {
        if pos + 27 > len {
            break;
        }
        f.seek(SeekFrom::Start(pos)).ok()?;
        let mut h = [0u8; 27];
        f.read_exact(&mut h).ok()?;
        if &h[..4] != b"OggS" {
            return None;
        }
        let granule = i64::from_le_bytes(h[6..14].try_into().ok()?);
        let segments = usize::from(h[26]);
        let mut lacing = vec![0u8; segments];
        f.read_exact(&mut lacing).ok()?;
        let body: u64 = lacing.iter().map(|b| u64::from(*b)).sum();
        let data_start = pos + 27 + segments as u64;
        if granule != 0 {
            break;
        }
        last_header_data = Some(data_start);
        pos = data_start + body;
    }
    last_header_data
}

/// The `ftyp` brands joined by "/" (major brand first, duplicates dropped), lower-cased:
/// "m4a/isom/iso2".
pub(crate) fn mp4_container(path: &Path) -> Option<String> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut h = [0u8; 8];
    f.read_exact(&mut h).ok()?;
    if &h[4..8] != b"ftyp" {
        return None;
    }
    let size = u32::from_be_bytes(h[..4].try_into().ok()?) as usize;
    if !(16..=4096).contains(&size) {
        return None;
    }
    let mut body = vec![0u8; size - 8];
    f.read_exact(&mut body).ok()?;
    let mut types: Vec<String> = Vec::new();
    for chunk in body.chunks(4) {
        let v: String = chunk.iter().map(|b| *b as char).filter(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
        if !v.is_empty() && !types.contains(&v) {
            types.push(v);
        }
    }
    (!types.is_empty()).then(|| types.join("/").to_lowercase())
}
