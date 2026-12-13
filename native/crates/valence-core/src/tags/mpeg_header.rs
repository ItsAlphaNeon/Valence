//! The bitrate of a CBR MP3 from its first frame header. music-metadata reported that (320 kbps
//! for an MP3 320); lofty derives the bitrate from the stream length, which lands a few kbps off.
//! VBR files (a Xing or VBRI header) return None and keep lofty's average.

use std::io::Read;
use std::path::Path;

const V1_L1: [u32; 15] = [0, 32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448];
const V1_L2: [u32; 15] = [0, 32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384];
const V1_L3: [u32; 15] = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];
const V2_L1: [u32; 15] = [0, 32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256];
const V2_L23: [u32; 15] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];

/// Bits per second from the first frame header, when the stream is CBR.
pub(crate) fn cbr_bitrate(path: &Path) -> Option<u32> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut buf = vec![0u8; 256 * 1024];
    let n = f.read(&mut buf).ok()?;
    buf.truncate(n);
    let mut pos = 0usize;
    if buf.len() >= 10 && &buf[..3] == b"ID3" {
        let size = buf[6..10].iter().fold(0usize, |acc, b| (acc << 7) | usize::from(b & 0x7f));
        pos = 10 + size + if buf[5] & 0x10 != 0 { 10 } else { 0 };
        if pos >= buf.len() {
            // A tag bigger than the buffer: read the frame header from after it.
            let mut rest = Vec::new();
            use std::io::{Seek, SeekFrom};
            f.seek(SeekFrom::Start(pos as u64)).ok()?;
            f.take(64 * 1024).read_to_end(&mut rest).ok()?;
            buf = rest;
            pos = 0;
        }
    }
    while pos + 4 <= buf.len() {
        let h = &buf[pos..pos + 4];
        if h[0] == 0xFF && h[1] & 0xE0 == 0xE0 {
            let version = (h[1] >> 3) & 0b11; // 3 = MPEG1, 2 = MPEG2, 0 = MPEG2.5
            let layer = (h[1] >> 1) & 0b11; // 3 = L1, 2 = L2, 1 = L3
            let index = usize::from(h[2] >> 4);
            let rate_index = (h[2] >> 2) & 0b11;
            if version != 1 && layer != 0 && index != 0 && index != 15 && rate_index != 3 {
                let table = match (version, layer) {
                    (3, 3) => &V1_L1,
                    (3, 2) => &V1_L2,
                    (3, 1) => &V1_L3,
                    (_, 3) => &V2_L1,
                    _ => &V2_L23,
                };
                let mono = (h[3] >> 6) == 0b11;
                let side = match (version == 3, mono) {
                    (true, false) => 32,
                    (true, true) => 17,
                    (false, false) => 17,
                    (false, true) => 9,
                };
                let at = |off: usize, tag: &[u8]| buf.get(pos + off..pos + off + tag.len()) == Some(tag);
                if at(4 + side, b"Xing") || at(36, b"VBRI") {
                    return None;
                }
                return Some(table[index] * 1000);
            }
        }
        pos += 1;
    }
    None
}
