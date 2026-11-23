//! Cover art helpers (port of the non-network half of `src/main/media/artwork.ts`): sniffing,
//! sizing, choosing the best candidate and producing the embedded version (JPEG, fit within
//! max x max, never upscaled). Fetching images is the metadata crate's job.

use std::path::Path;

use image::{GenericImageView, Rgb, RgbImage, imageops::FilterType};

use crate::error::Result;
use crate::model::Artwork;

pub fn ext_for_mime(mime: &str) -> &'static str {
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

/// The image type from its first bytes.
pub fn sniff_mime(data: &[u8]) -> Option<&'static str> {
    match data {
        [0xff, 0xd8, ..] => Some("image/jpeg"),
        [0x89, 0x50, 0x4e, 0x47, ..] => Some("image/png"),
        [0x52, 0x49, 0x46, 0x46, _, _, _, _, 0x57, ..] => Some("image/webp"),
        [0x47, 0x49, 0x46, ..] => Some("image/gif"),
        _ => None,
    }
}

pub fn load_image(file: &Path) -> Option<Artwork> {
    let data = std::fs::read(file).ok()?;
    let mime = sniff_mime(&data)?;
    Some(Artwork { data, mime: mime.to_string() })
}

pub fn image_size(img: &Artwork) -> Option<(u32, u32)> {
    let reader = image::ImageReader::new(std::io::Cursor::new(&img.data)).with_guessed_format().ok()?;
    reader.into_dimensions().ok().filter(|(w, h)| *w > 0 && *h > 0)
}

/// The version embedded in library files. JPEGs already within bounds are kept byte for byte;
/// anything else is flattened on white, fit inside `max_size` and re-encoded as JPEG.
pub fn embeddable(img: &Artwork, max_size: u32, quality: u8) -> Result<Artwork> {
    let size = image_size(img);
    if img.mime == "image/jpeg" && size.is_some_and(|(w, h)| w <= max_size && h <= max_size) {
        return Ok(img.clone());
    }
    let decoded = image::load_from_memory(&img.data)?;
    let (w, h) = decoded.dimensions();
    let fitted = if w > max_size || h > max_size { decoded.resize(max_size, max_size, FilterType::Lanczos3) } else { decoded };
    // Flatten transparency onto white.
    let rgba = fitted.to_rgba8();
    let mut flat = RgbImage::new(rgba.width(), rgba.height());
    for (x, y, p) in rgba.enumerate_pixels() {
        let a = f32::from(p[3]) / 255.0;
        let mix = |c: u8| (f32::from(c) * a + 255.0 * (1.0 - a)).round() as u8;
        flat.put_pixel(x, y, Rgb([mix(p[0]), mix(p[1]), mix(p[2])]));
    }
    let data = crate::library::art::encode_jpeg(&image::DynamicImage::ImageRgb8(flat), quality)?;
    Ok(Artwork { data, mime: "image/jpeg".into() })
}

/// Picks the best of several candidate images (largest pixel area, square-ish preferred).
pub fn pick_best(images: &[Option<Artwork>]) -> Option<Artwork> {
    let mut best: Option<(&Artwork, f64)> = None;
    for img in images.iter().flatten() {
        let Some((w, h)) = image_size(img) else { continue };
        let aspect = f64::from(w.min(h)) / f64::from(w.max(h));
        let score = f64::from(w) * f64::from(h) * if aspect > 0.9 { 1.0 } else { 0.5 };
        if best.is_none_or(|(_, s)| score > s) {
            best = Some((img, score));
        }
    }
    best.map(|(i, _)| i.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniffs_and_embeds() {
        let img = image::DynamicImage::ImageRgb8(RgbImage::from_pixel(3000, 1500, Rgb([10, 200, 30])));
        let mut png = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).expect("png");
        assert_eq!(sniff_mime(&png), Some("image/png"));
        let art = Artwork { data: png, mime: "image/png".into() };
        let e = embeddable(&art, 2000, 90).expect("embed");
        assert_eq!(e.mime, "image/jpeg");
        assert_eq!(image_size(&e), Some((2000, 1000)));
        assert!(pick_best(&[None, Some(e.clone())]).is_some());
    }
}
