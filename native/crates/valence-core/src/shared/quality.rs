//! Source-quality ranking used for duplicate/upgrade decisions (port of `src/shared/quality.ts`).

#[derive(Debug, Clone, Default, PartialEq)]
pub struct QualityInfo {
    pub lossless: bool,
    pub codec: Option<String>,
    /// Bits per second.
    pub bitrate: Option<u32>,
    pub sample_rate: Option<u32>,
    pub bit_depth: Option<u32>,
}

fn nz(v: Option<u32>, fallback: u32) -> u32 {
    v.filter(|v| *v != 0).unwrap_or(fallback)
}

/// Encodes quality as "lossless:<bits>:<rate>" or "lossy:<codec>:<kbps>".
pub fn encode_source_quality(q: &QualityInfo) -> String {
    if q.lossless {
        return format!("lossless:{}:{}", nz(q.bit_depth, 16), nz(q.sample_rate, 44100));
    }
    let codec = q.codec.as_deref().filter(|c| !c.is_empty()).unwrap_or("unknown").to_lowercase();
    format!("lossy:{codec}:{}", crate::js::round_i64(f64::from(q.bitrate.unwrap_or(0)) / 1000.0))
}

pub fn decode_source_quality(s: Option<&str>) -> Option<QualityInfo> {
    let s = s.filter(|s| !s.is_empty())?;
    let mut it = s.split(':');
    let kind = it.next()?;
    let a = it.next().unwrap_or("");
    let b = it.next().unwrap_or("");
    let num = |x: &str| {
        let n = crate::js::to_number(x);
        if n.is_finite() && n != 0.0 { Some(n) } else { None }
    };
    match kind {
        "lossless" => Some(QualityInfo {
            lossless: true,
            bit_depth: Some(num(a).unwrap_or(16.0) as u32),
            sample_rate: Some(num(b).unwrap_or(44100.0) as u32),
            ..Default::default()
        }),
        "lossy" => Some(QualityInfo {
            lossless: false,
            codec: Some(a.to_string()),
            bitrate: Some((num(b).unwrap_or(0.0) * 1000.0) as u32),
            ..Default::default()
        }),
        _ => None,
    }
}

/// Rough perceptual equivalence of lossy codecs relative to MP3 at the same bitrate.
fn codec_factor(codec: &str) -> f64 {
    match codec {
        "opus" => 1.6,
        "aac" | "mpeg-4 aac" => 1.3,
        "vorbis" => 1.25,
        "mp3" | "mpeg 1 layer 3" => 1.0,
        "wma" => 0.9,
        _ => 1.0,
    }
}

/// Higher is better. Lossless always outranks lossy.
pub fn quality_rank(q: &QualityInfo) -> f64 {
    if q.lossless {
        return 100_000.0 + f64::from(nz(q.bit_depth, 16)) * 1000.0 + f64::from(nz(q.sample_rate, 44100)) / 100.0;
    }
    let factor = codec_factor(&q.codec.as_deref().unwrap_or("").to_lowercase());
    crate::js::round(f64::from(q.bitrate.unwrap_or(0)) / 1000.0 * factor)
}

/// True if `incoming` is meaningfully better than `existing` (10% margin avoids churn on VBR noise).
pub fn is_upgrade(incoming: &QualityInfo, existing: &QualityInfo) -> bool {
    if incoming.lossless != existing.lossless {
        return incoming.lossless;
    }
    if incoming.lossless {
        return quality_rank(incoming) > quality_rank(existing);
    }
    quality_rank(incoming) > quality_rank(existing) * 1.1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranks() {
        let flac = QualityInfo { lossless: true, bit_depth: Some(24), sample_rate: Some(96000), ..Default::default() };
        let mp3 = QualityInfo { codec: Some("mp3".into()), bitrate: Some(320_000), ..Default::default() };
        let opus = QualityInfo { codec: Some("opus".into()), bitrate: Some(160_000), ..Default::default() };
        assert!(is_upgrade(&flac, &mp3));
        assert!(!is_upgrade(&mp3, &flac));
        assert!(!is_upgrade(&opus, &mp3));
        assert_eq!(encode_source_quality(&flac), "lossless:24:96000");
        assert_eq!(encode_source_quality(&mp3), "lossy:mp3:320");
        assert_eq!(decode_source_quality(Some("lossy:mp3:320")).and_then(|q| q.bitrate), Some(320_000));
    }
}
