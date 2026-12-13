//! Album art for the UI, served as cached image files (port of `src/main/library/art.ts`, which
//! served the same images on the `valence-art://` protocol):
//!
//! - `path(hash, size)`: a square JPEG thumbnail rendered on demand from the embedded picture of
//!   any track carrying that hash, cached in `<dataDir>/cache/art/<hash>-<size>.jpg` (the same
//!   cache folder and names as the Electron build, so its thumbnails are reused).
//! - `path(hash, 0)`: the embedded picture itself, full size (`<hash>-0.<ext>`).
//! - `path(hash, BLUR)`: a soft, blurred wash of the cover for full-window backdrops
//!   (`<hash>-blur.png`); the UI has no blur filter of its own.
//! - `original_for(albumId)`: the album's archived `cover-original.*`, else the embedded picture.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use image::{DynamicImage, GenericImageView, imageops::FilterType};
use parking_lot::Mutex;
use rusqlite::OptionalExtension;

use super::organizer::to_abs;
use crate::db::Db;
use crate::error::{IoContext, Result};
use crate::model::{ArtColor, ArtOriginal, ArtSource, Artwork};
use crate::platform::Env;
use crate::tags::probe_file;

const SIZES: [u32; 5] = [64, 128, 300, 600, 1200];
/// The `size` that asks `path` for the blurred backdrop instead of a thumbnail.
pub const BLUR: u32 = u32::MAX;
/// Side of the blurred backdrop: smooth enough that stretching it across a window shows no edges.
const BLUR_SIDE: u32 = 256;
const ORIGINAL_NAMES: [&str; 4] = ["cover-original.jpg", "cover-original.png", "cover-original.webp", "cover-original.jpeg"];

pub fn snap_size(s: u32) -> u32 {
    SIZES.iter().copied().find(|x| *x >= s).unwrap_or(SIZES[SIZES.len() - 1])
}

/// `rel` resolved under `root`, or None if it would leave it.
pub fn inside_root(root: &Path, rel: &str) -> Option<PathBuf> {
    let mut out = root.to_path_buf();
    let mut depth = 0usize;
    for part in rel.split('/').filter(|p| !p.is_empty() && *p != ".") {
        if part == ".." {
            if depth == 0 {
                return None;
            }
            out.pop();
            depth -= 1;
            continue;
        }
        if Path::new(part).components().any(|c| !matches!(c, Component::Normal(_))) {
            return None;
        }
        out.push(part);
        depth += 1;
    }
    (depth > 0).then_some(out)
}

fn ext_for_mime(mime: &str) -> &'static str {
    if mime.contains("png") {
        "png"
    } else if mime.contains("webp") {
        "webp"
    } else if mime.contains("gif") {
        "gif"
    } else {
        "jpg"
    }
}

pub struct ArtCache {
    env: Arc<Env>,
    inflight: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    colors: Mutex<HashMap<String, Option<ArtColor>>>,
}

impl ArtCache {
    pub fn new(env: Arc<Env>) -> Result<Self> {
        std::fs::create_dir_all(&env.art_cache_dir).at(&env.art_cache_dir)?;
        Ok(Self { env, inflight: Mutex::new(HashMap::new()), colors: Mutex::new(HashMap::new()) })
    }

    fn cache_dir(&self) -> &Path {
        &self.env.art_cache_dir
    }

    /// The embedded picture of any track carrying this hash.
    pub fn original(&self, db: &Db, hash: &str) -> Result<Option<Artwork>> {
        let rels: Vec<String> = {
            let conn = db.read();
            let mut stmt = conn.prepare_cached("SELECT rel_path FROM tracks WHERE art_hash = ? LIMIT 3")?;
            stmt.query_map([hash], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
        };
        for rel in rels {
            if let Ok(p) = probe_file(&to_abs(&self.env.library_root, &rel), true)
                && let Some(pic) = p.picture
            {
                return Ok(Some(pic));
            }
        }
        Ok(None)
    }

    fn lock_for(&self, key: &str) -> Arc<Mutex<()>> {
        self.inflight.lock().entry(key.to_string()).or_insert_with(|| Arc::new(Mutex::new(()))).clone()
    }

    /// Path of a cached rendition (see the module docs). None when no track carries the hash or
    /// the picture can't be decoded.
    pub fn path(&self, db: &Db, hash: &str, size: u32) -> Result<Option<PathBuf>> {
        let hash: String = hash.chars().filter(char::is_ascii_hexdigit).collect();
        if hash.is_empty() {
            return Ok(None);
        }
        if size == 0 {
            return self.full_size(db, &hash);
        }
        let blur = size == BLUR;
        let s = snap_size(size);
        let key = if blur { format!("{hash}-blur") } else { format!("{hash}-{s}") };
        let file = self.cache_dir().join(if blur { format!("{key}.png") } else { format!("{key}.jpg") });
        if file.exists() {
            return Ok(Some(file));
        }
        // One render per key at a time; others wait for it and then find the file.
        let lock = self.lock_for(&key);
        let result = {
            let _guard = lock.lock();
            if file.exists() {
                Ok(Some(file.clone()))
            } else if blur {
                self.render_blur(db, &hash, &file)
            } else {
                self.render(db, &hash, s, &file)
            }
        };
        self.inflight.lock().remove(&key);
        result
    }

    fn render(&self, db: &Db, hash: &str, size: u32, file: &Path) -> Result<Option<PathBuf>> {
        let Some(orig) = self.original(db, hash)? else { return Ok(None) };
        let out = match render_square(&orig.data, size) {
            Ok(bytes) => bytes,
            // The image crate can fail on odd images; ffmpeg handles almost anything.
            Err(_) => match render_with_ffmpeg(&orig.data, size, file) {
                Some(bytes) => bytes,
                None => return Ok(None),
            },
        };
        crate::sync::write_atomic(file, &out, ".valence-tmp")?;
        Ok(Some(file.to_path_buf()))
    }

    /// The blurred backdrop, made from the 128 px thumbnail (Electron draws the same with a CSS
    /// `blur(60px)` over the window, about 8 px at this size). PNG, so no JPEG blocks show.
    fn render_blur(&self, db: &Db, hash: &str, file: &Path) -> Result<Option<PathBuf>> {
        let Some(thumb) = self.path(db, hash, 128)? else { return Ok(None) };
        let img = image::open(&thumb)?;
        let out = blur_backdrop(&img);
        let mut buf = std::io::Cursor::new(Vec::new());
        out.write_to(&mut buf, image::ImageFormat::Png)?;
        crate::sync::write_atomic(file, buf.get_ref(), ".valence-tmp")?;
        Ok(Some(file.to_path_buf()))
    }

    fn full_size(&self, db: &Db, hash: &str) -> Result<Option<PathBuf>> {
        for ext in ["jpg", "png", "webp", "gif"] {
            let f = self.cache_dir().join(format!("{hash}-0.{ext}"));
            if f.exists() {
                return Ok(Some(f));
            }
        }
        let Some(orig) = self.original(db, hash)? else { return Ok(None) };
        let file = self.cache_dir().join(format!("{hash}-0.{}", ext_for_mime(&orig.mime)));
        crate::sync::write_atomic(&file, &orig.data, ".valence-tmp")?;
        Ok(Some(file))
    }

    /// The archived cover-original file of an album, if an archive folder holds one.
    pub fn archived_cover(&self, db: &Db, album_id: i64) -> Result<Option<PathBuf>> {
        let rel_dir: Option<String> =
            db.read().prepare_cached("SELECT rel_dir FROM albums WHERE id = ?")?.query_row([album_id], |r| r.get(0)).optional()?;
        let Some(rel_dir) = rel_dir.filter(|r| !r.is_empty()) else { return Ok(None) };
        let roots = [self.env.archive_dir(), Some(self.env.archive_pending_dir.clone())];
        for root in roots.into_iter().flatten() {
            let Some(dir) = inside_root(&root, &rel_dir) else { continue };
            for name in ORIGINAL_NAMES {
                let f = dir.join(name);
                if f.is_file() {
                    return Ok(Some(f));
                }
            }
        }
        Ok(None)
    }

    /// Best full-resolution cover for an album: the archived original, else the embedded picture.
    pub fn original_for(&self, db: &Db, album_id: i64) -> Result<Option<ArtOriginal>> {
        if let Some(path) = self.archived_cover(db, album_id)? {
            return Ok(Some(ArtOriginal { path, source: ArtSource::Archive }));
        }
        let hash: Option<String> =
            db.read().prepare_cached("SELECT art_hash FROM albums WHERE id = ?")?.query_row([album_id], |r| r.get(0)).optional()?.flatten();
        let Some(hash) = hash else { return Ok(None) };
        Ok(self.path(db, &hash, 0)?.map(|path| ArtOriginal { path, source: ArtSource::Embedded }))
    }

    /// A vibrant representative color for UI tinting (hue histogram weighted by saturation/value).
    pub fn color(&self, db: &Db, hash: &str) -> Option<ArtColor> {
        if let Some(c) = self.colors.lock().get(hash) {
            return *c;
        }
        let out =
            self.path(db, hash, 64).ok().flatten().and_then(|p| std::fs::read(p).ok()).and_then(|b| image::load_from_memory(&b).ok()).map(
                |img| {
                    let small = img.resize_to_fill(32, 32, FilterType::Triangle).to_rgb8();
                    pick_vibrant(small.as_raw(), 3)
                },
            );
        self.colors.lock().insert(hash.to_string(), out);
        out
    }
}

/// Square JPEG (quality 85): scaled to cover `size` x `size` and center-cropped; a picture smaller
/// than that is cropped square but never enlarged.
pub fn render_square(data: &[u8], size: u32) -> Result<Vec<u8>> {
    let img = image::load_from_memory(data)?;
    let (w, h) = img.dimensions();
    let out: DynamicImage = if w.min(h) <= size {
        let side = w.min(h);
        img.crop_imm((w - side) / 2, (h - side) / 2, side, side)
    } else {
        img.resize_to_fill(size, size, FilterType::Lanczos3)
    };
    encode_jpeg(&out, 85)
}

/// A square, heavily blurred copy of `img`, `BLUR_SIDE` px a side.
pub fn blur_backdrop(img: &DynamicImage) -> DynamicImage {
    // Shrinking first drops the detail a blur this wide would smear anyway, and keeps it fast.
    let small = img.resize_to_fill(64, 64, FilterType::Triangle);
    let big = small.resize_exact(BLUR_SIDE, BLUR_SIDE, FilterType::Triangle);
    DynamicImage::ImageRgb8(image::imageops::blur(&big.to_rgb8(), 8.))
}

pub fn encode_jpeg(img: &DynamicImage, quality: u8) -> Result<Vec<u8>> {
    let rgb = img.to_rgb8();
    let mut buf = Vec::new();
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, quality);
    enc.encode_image(&rgb)?;
    Ok(buf)
}

fn render_with_ffmpeg(data: &[u8], size: u32, file: &Path) -> Option<Vec<u8>> {
    let mut tmp_in = file.as_os_str().to_owned();
    tmp_in.push(".in");
    let tmp_in = PathBuf::from(tmp_in);
    std::fs::write(&tmp_in, data).ok()?;
    let vf = format!("scale={size}:{size}:force_original_aspect_ratio=increase,crop={size}:{size}");
    let args = ["-y", "-i", &tmp_in.to_string_lossy(), "-vf", &vf, "-frames:v", "1", "-f", "mjpeg", "-"].map(str::to_string);
    let r = crate::media::ffmpeg::run_ffmpeg(&args, &crate::media::ffmpeg::FfmpegOptions { capture_stdout: true, ..Default::default() });
    let _ = std::fs::remove_file(&tmp_in);
    match r {
        Ok(r) if r.code == 0 && !r.stdout.is_empty() => Some(r.stdout),
        _ => None,
    }
}

/// Port of `pickVibrant`: 24 hue bins weighted by saturation², favouring values near 0.7.
pub fn pick_vibrant(px: &[u8], channels: usize) -> ArtColor {
    #[derive(Clone, Copy, Default)]
    struct Bin {
        w: f64,
        r: f64,
        g: f64,
        b: f64,
    }
    let mut bins = [Bin::default(); 24];
    let mut lum = 0.0;
    let mut n = 0.0;
    let (mut gr, mut gg, mut gb) = (0.0, 0.0, 0.0);
    let mut i = 0;
    while i + 2 < px.len() {
        let (r, g, b) = (f64::from(px[i]), f64::from(px[i + 1]), f64::from(px[i + 2]));
        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let v = max / 255.0;
        let sat = if max == 0.0 { 0.0 } else { (max - min) / max };
        lum += (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255.0;
        gr += r;
        gg += g;
        gb += b;
        n += 1.0;
        i += channels;
        if sat < 0.18 || v < 0.18 {
            continue;
        }
        let d = max - min;
        // JS `%` keeps the dividend's sign, like Rust's.
        let mut h = if max == r {
            ((g - b) / d) % 6.0
        } else if max == g {
            (b - r) / d + 2.0
        } else {
            (r - g) / d + 4.0
        };
        h = (h * 60.0 + 360.0) % 360.0;
        let w = sat * sat * (1.0 - (v - 0.7).abs());
        let bin = &mut bins[((h / 15.0).floor() as usize) % 24];
        bin.w += w;
        bin.r += r * w;
        bin.g += g * w;
        bin.b += b * w;
    }
    let luminance = if n > 0.0 { lum / n } else { 0.5 };
    let best = bins.iter().copied().fold(bins[0], |a, b| if b.w > a.w { b } else { a });
    if best.w < n * 0.01 {
        // Monochrome art: a neutral tint derived from the average.
        let k = if n > 0.0 { n } else { 1.0 };
        let avg = (gr + gg + gb) / (3.0 * k);
        let v = crate::js::round(avg.clamp(110.0, 160.0));
        return ArtColor { r: v as u8, g: v as u8, b: (v + 6.0) as u8, luminance };
    }
    ArtColor {
        r: crate::js::round(best.r / best.w) as u8,
        g: crate::js::round(best.g / best.w) as u8,
        b: crate::js::round(best.b / best.w) as u8,
        luminance,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_roots() {
        assert_eq!(snap_size(1), 64);
        assert_eq!(snap_size(300), 300);
        assert_eq!(snap_size(301), 600);
        assert_eq!(snap_size(5000), 1200);
        let root = Path::new("/archive");
        assert_eq!(inside_root(root, "A/B"), Some(root.join("A").join("B")));
        assert_eq!(inside_root(root, "../x"), None);
        assert_eq!(inside_root(root, ""), None);
        assert_eq!(inside_root(root, "A/../../x"), None);
    }

    #[test]
    fn vibrant_and_monochrome() {
        let red: Vec<u8> = std::iter::repeat_n([220u8, 30, 40], 16).flatten().collect();
        let c = pick_vibrant(&red, 3);
        assert!(c.r > 200 && c.g < 60);
        let gray: Vec<u8> = vec![128; 48];
        let g = pick_vibrant(&gray, 3);
        assert_eq!((g.r, g.g, g.b), (128, 128, 134));
    }
}
