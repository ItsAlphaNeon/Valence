//! Decodes TIDAL playback manifests (BTS JSON or MPEG-DASH) into a flat list of URLs to fetch.
//! Any sign of encryption is refused with `SourceErrorKind::Drm`; protected streams are never
//! handled.

use std::collections::HashMap;
use std::sync::LazyLock;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use regex::Regex;
use roxmltree::Node;
use serde_json::Value;
use valence_import::source::{SourceError, SourceErrorKind};

pub const BTS_MIME: &str = "application/vnd.tidal.bts";
pub const DASH_MIME: &str = "application/dash+xml";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManifestKind {
    Bts,
    Dash,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StreamManifest {
    pub kind: ManifestKind,
    /// Container mime type, e.g. audio/flac or audio/mp4.
    pub mime_type: String,
    /// e.g. "flac", "mp4a.40.2"
    pub codecs: String,
    /// Every URL in download order (DASH: init then media segments).
    pub urls: Vec<String>,
    /// DASH only
    pub init: Option<String>,
    pub segments: Option<Vec<String>>,
    pub sample_rate: Option<u32>,
}

fn err(kind: SourceErrorKind, m: impl Into<String>) -> SourceError {
    SourceError::new(kind, m)
}

fn decode_base64(b64: &str) -> Result<String, SourceError> {
    if b64.is_empty() {
        return Err(err(SourceErrorKind::Parse, "Empty TIDAL manifest"));
    }
    // Node's Buffer.from(…, 'base64') is lenient; strip whitespace and tolerate missing padding.
    let clean: String = b64.chars().filter(|c| !c.is_whitespace()).collect();
    let bytes = B64
        .decode(clean.as_bytes())
        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(clean.trim_end_matches('=').as_bytes()))
        .map_err(|e| err(SourceErrorKind::Parse, format!("Invalid TIDAL manifest: {e}")))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Decodes the base64 `manifest` of a playbackinfo response.
pub fn decode_manifest(manifest_mime_type: &str, manifest_b64: &str) -> Result<StreamManifest, SourceError> {
    let mime = manifest_mime_type.to_lowercase();
    let text = decode_base64(manifest_b64)?;
    if mime.contains(BTS_MIME) {
        return parse_bts(&text);
    }
    if mime.contains(DASH_MIME) {
        return parse_dash(&text);
    }
    // Some responses mislabel; sniff before giving up.
    let t = text.trim_start();
    if t.starts_with('{') {
        return parse_bts(&text);
    }
    if t.starts_with('<') {
        return parse_dash(&text);
    }
    Err(err(
        SourceErrorKind::Unavailable,
        format!("Unsupported TIDAL manifest type: {}", if manifest_mime_type.is_empty() { "unknown" } else { manifest_mime_type }),
    ))
}

fn js_str(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

pub fn parse_bts(text: &str) -> Result<StreamManifest, SourceError> {
    let j: Value = serde_json::from_str(text).map_err(|e| err(SourceErrorKind::Parse, format!("Invalid BTS manifest: {e}")))?;
    let enc = match j.get("encryptionType") {
        None | Some(Value::Null) => "NONE".to_string(),
        v => js_str(v).to_uppercase(),
    };
    let key_id = j.get("keyId").filter(|v| !v.is_null() && v.as_str() != Some(""));
    if enc != "NONE" || key_id.is_some() {
        return Err(err(SourceErrorKind::Drm, format!("Protected stream (encryption {enc}) refused")));
    }
    let urls: Vec<String> = j
        .get("urls")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|u| u.as_str().filter(|s| !s.is_empty()).map(str::to_string)).collect())
        .unwrap_or_default();
    if urls.is_empty() {
        return Err(err(SourceErrorKind::Parse, "BTS manifest has no URLs"));
    }
    Ok(StreamManifest {
        kind: ManifestKind::Bts,
        mime_type: js_str(j.get("mimeType")),
        codecs: js_str(j.get("codecs")).to_lowercase(),
        urls,
        init: None,
        segments: None,
        sample_rate: None,
    })
}

static PROTECTION: LazyLock<[Regex; 3]> = LazyLock::new(|| {
    [
        Regex::new(r"(?i)<(?:\w+:)?ContentProtection\b").expect("static regex"),
        Regex::new(r"(?i)\b(?:\w+:)?default_KID\s*=").expect("static regex"),
        Regex::new(r"(?i)<(?:\w+:)?pssh\b").expect("static regex"),
    ]
});
static ISO_DURATION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^P(?:(\d+(?:\.\d+)?)D)?(?:T(?:(\d+(?:\.\d+)?)H)?(?:(\d+(?:\.\d+)?)M)?(?:(\d+(?:\.\d+)?)S)?)?$").expect("static regex")
});
static TEMPLATE_VAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\$(\w*)(?:%0(\d+)d)?\$").expect("static regex"));
static SCHEME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[a-z][a-z0-9+.-]*:").expect("static regex"));

/// ISO-8601 duration (PT1M2.5S) → seconds.
pub fn iso_duration_seconds(d: Option<&str>) -> f64 {
    let Some(m) = ISO_DURATION.captures(d.unwrap_or("")) else { return 0.0 };
    let g = |i: usize| m.get(i).and_then(|x| x.as_str().parse::<f64>().ok()).unwrap_or(0.0);
    g(1) * 86400.0 + g(2) * 3600.0 + g(3) * 60.0 + g(4)
}

/// Expands $RepresentationID$, $Bandwidth$, $Number$, $Time$ (with optional %0Nd widths).
fn fill_template(tpl: &str, vars: &HashMap<&str, String>) -> String {
    TEMPLATE_VAR
        .replace_all(tpl, |c: &regex::Captures| {
            let name = &c[1];
            if name.is_empty() {
                return "$".to_string();
            }
            let Some(v) = vars.get(name) else { return c[0].to_string() };
            match c.get(2).and_then(|w| w.as_str().parse::<usize>().ok()) {
                Some(w) => format!("{v:0>w$}"),
                None => v.clone(),
            }
        })
        .into_owned()
}

fn resolve_url(u: &str, bases: &[String]) -> String {
    let mut out = u.to_string();
    for base in bases.iter().rev() {
        if SCHEME.is_match(&out) {
            break;
        }
        if let Ok(b) = url::Url::parse(base)
            && let Ok(j) = b.join(&out)
        {
            out = j.to_string();
        }
    }
    out
}

fn children<'a, 'i>(n: Node<'a, 'i>, name: &'a str) -> impl Iterator<Item = Node<'a, 'i>> + 'a {
    n.children().filter(move |c| c.is_element() && c.tag_name().name() == name)
}

fn child<'a, 'i>(n: Option<Node<'a, 'i>>, name: &'a str) -> Option<Node<'a, 'i>> {
    n.and_then(|n| children(n, name).next())
}

fn attr<'a>(n: Option<Node<'a, '_>>, name: &str) -> Option<&'a str> {
    n.and_then(|n| n.attributes().find(|a| a.name() == name).map(|a| a.value()))
}

fn num(v: Option<&str>, fallback: f64) -> f64 {
    v.and_then(|s| s.trim().parse::<f64>().ok()).filter(|n| n.is_finite()).unwrap_or(fallback)
}

fn is_audio(set: Node<'_, '_>) -> bool {
    let reps: Vec<Node> = children(set, "Representation").collect();
    let mt = attr(Some(set), "mimeType").or_else(|| attr(reps.first().copied(), "mimeType")).unwrap_or("");
    attr(Some(set), "contentType") == Some("audio")
        || mt.starts_with("audio")
        || attr(Some(set), "codecs").is_some()
        || reps.iter().any(|r| attr(Some(*r), "codecs").is_some())
}

/// Template attributes, Representation-level ones overriding AdaptationSet-level ones.
fn template_attr<'a>(set_tpl: Option<Node<'a, '_>>, rep_tpl: Option<Node<'a, '_>>, name: &str) -> Option<&'a str> {
    attr(rep_tpl, name).or_else(|| attr(set_tpl, name))
}

pub fn parse_dash(xml: &str) -> Result<StreamManifest, SourceError> {
    // Checked on the raw text so protection at any level (MPD, Period, set, representation) counts.
    if PROTECTION.iter().any(|r| r.is_match(xml)) {
        return Err(err(SourceErrorKind::Drm, "Protected DASH stream (ContentProtection) refused"));
    }
    let doc = roxmltree::Document::parse(xml).map_err(|e| err(SourceErrorKind::Parse, format!("Invalid DASH manifest: {e}")))?;
    let mpd = doc.root_element();
    if mpd.tag_name().name() != "MPD" {
        return Err(err(SourceErrorKind::Parse, "DASH manifest has no MPD element"));
    }
    let period = child(Some(mpd), "Period");
    let sets: Vec<Node> = period.map(|p| children(p, "AdaptationSet").collect()).unwrap_or_default();
    let set = sets
        .iter()
        .find(|s| attr(Some(**s), "group") == Some("main"))
        .or_else(|| sets.iter().find(|s| is_audio(**s)))
        .or(sets.first())
        .copied()
        .ok_or_else(|| err(SourceErrorKind::Parse, "DASH manifest has no AdaptationSet"))?;
    let reps: Vec<Node> = children(set, "Representation").collect();
    let rep = reps.iter().copied().fold(reps.first().copied(), |best, r| {
        if num(attr(Some(r), "bandwidth"), 0.0) > num(attr(best, "bandwidth"), 0.0) { Some(r) } else { best }
    });

    let set_tpl = child(Some(set), "SegmentTemplate");
    let rep_tpl = child(rep, "SegmentTemplate");
    let media = template_attr(set_tpl, rep_tpl, "media")
        .ok_or_else(|| err(SourceErrorKind::Parse, "DASH manifest has no SegmentTemplate@media"))?;
    let initialization = template_attr(set_tpl, rep_tpl, "initialization");

    let base_of = |n: Option<Node>| child(n, "BaseURL").and_then(|b| b.text()).map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
    let bases: Vec<String> = [Some(mpd), period, Some(set), rep].into_iter().filter_map(base_of).collect();
    let rep_id = attr(rep, "id").unwrap_or("").to_string();
    let bandwidth = attr(rep, "bandwidth").unwrap_or("").to_string();
    let start_number = num(template_attr(set_tpl, rep_tpl, "startNumber"), 1.0) as i64;
    let timescale = num(template_attr(set_tpl, rep_tpl, "timescale"), 1.0);
    let timeline: Vec<Node> = child(rep_tpl, "SegmentTimeline")
        .or_else(|| child(set_tpl, "SegmentTimeline"))
        .map(|t| children(t, "S").collect())
        .unwrap_or_default();
    let period_secs = iso_duration_seconds(attr(period, "duration").or_else(|| attr(Some(mpd), "mediaPresentationDuration")));

    // Segment start times; count = Σ(r+1). r=-1 repeats to the end of the period.
    let mut times: Vec<f64> = Vec::new();
    if !timeline.is_empty() {
        let total_ticks = period_secs * timescale;
        let mut t = 0.0;
        for (i, s) in timeline.iter().enumerate() {
            if attr(Some(*s), "t").is_some() {
                t = num(attr(Some(*s), "t"), t);
            }
            let d = num(attr(Some(*s), "d"), 0.0);
            let mut r = num(attr(Some(*s), "r"), 0.0);
            if r < 0.0 {
                let next = timeline.get(i + 1);
                let end = match next {
                    Some(n) if attr(Some(*n), "t").is_some() => num(attr(Some(*n), "t"), total_ticks),
                    _ => total_ticks,
                };
                r = if d > 0.0 { (((end - t) / d).ceil() - 1.0).max(0.0) } else { 0.0 };
            }
            let mut k = 0.0;
            while k <= r {
                times.push(t);
                t += d;
                k += 1.0;
            }
        }
    } else {
        let dur = num(template_attr(set_tpl, rep_tpl, "duration"), 0.0);
        let count = if dur > 0.0 { (period_secs * timescale / dur).ceil() as i64 } else { 0 };
        for k in 0..count {
            times.push(k as f64 * dur);
        }
    }
    if times.is_empty() {
        return Err(err(SourceErrorKind::Parse, "DASH manifest has no segments"));
    }

    let mut vars: HashMap<&str, String> = HashMap::from([("RepresentationID", rep_id), ("Bandwidth", bandwidth)]);
    let init = initialization.map(|i| resolve_url(&fill_template(i, &vars), &bases));
    let segments: Vec<String> = times
        .iter()
        .enumerate()
        .map(|(i, time)| {
            vars.insert("Number", (start_number + i as i64).to_string());
            vars.insert("Time", valence_core::js::number_to_string(*time));
            resolve_url(&fill_template(media, &vars), &bases)
        })
        .collect();
    let mut urls = Vec::with_capacity(segments.len() + 1);
    if let Some(i) = &init {
        urls.push(i.clone());
    }
    urls.extend(segments.iter().cloned());
    let sample_rate = num(attr(rep, "audioSamplingRate").or_else(|| attr(Some(set), "audioSamplingRate")), 0.0) as u32;
    Ok(StreamManifest {
        kind: ManifestKind::Dash,
        mime_type: attr(rep, "mimeType").or_else(|| attr(Some(set), "mimeType")).unwrap_or("audio/mp4").to_string(),
        codecs: attr(rep, "codecs").or_else(|| attr(Some(set), "codecs")).unwrap_or("").to_lowercase(),
        urls,
        init,
        segments: Some(segments),
        sample_rate: (sample_rate != 0).then_some(sample_rate),
    })
}

/// True for codecs that can be kept losslessly as FLAC.
pub fn is_lossless_codec(codecs: &str) -> bool {
    let c = codecs.to_lowercase();
    c.contains("flac") || c.contains("alac")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tidal::testdata::{fixture, fixture_text};

    fn b64(s: &str) -> String {
        B64.encode(s)
    }

    fn kind(r: Result<StreamManifest, SourceError>) -> SourceErrorKind {
        r.unwrap_err().kind
    }

    fn info(name: &str) -> (String, String) {
        let v = fixture(name);
        (v["manifestMimeType"].as_str().unwrap().to_string(), v["manifest"].as_str().unwrap().to_string())
    }

    #[test]
    fn decodes_bts_and_refuses_drm() {
        let (m, b) = info("playbackinfo-bts-flac.json");
        let r = decode_manifest(&m, &b).unwrap();
        assert_eq!(r.kind, ManifestKind::Bts);
        assert_eq!(r.mime_type, "audio/flac");
        assert_eq!(r.codecs, "flac");
        assert_eq!(r.urls, vec!["__SERVER__/media/t1.flac"]);
        let (m, b) = info("playbackinfo-bts-drm.json");
        assert_eq!(kind(decode_manifest(&m, &b)), SourceErrorKind::Drm);
        let (m, b) = info("playbackinfo-bts-keyid.json");
        assert_eq!(kind(decode_manifest(&m, &b)), SourceErrorKind::Drm);
        assert_eq!(kind(parse_bts("{nope")), SourceErrorKind::Parse);
        assert_eq!(kind(parse_bts(r#"{"mimeType":"audio/flac","encryptionType":"NONE","urls":[]}"#)), SourceErrorKind::Parse);
        assert_eq!(kind(decode_manifest("application/vnd.tidal.emu", &b64("xyz"))), SourceErrorKind::Unavailable);
    }

    #[test]
    fn expands_a_tidal_segment_timeline() {
        let (m, b) = info("playbackinfo-dash.json");
        let r = decode_manifest(&m, &b).unwrap();
        assert_eq!(r.kind, ManifestKind::Dash);
        assert_eq!(r.codecs, "flac");
        assert_eq!(r.mime_type, "audio/mp4");
        assert_eq!(r.sample_rate, Some(44100));
        assert_eq!(r.init.as_deref(), Some("https://cdn.example.test/mediatracks/AAAA/0.mp4?token=t"));
        let segs = r.segments.unwrap();
        assert_eq!(segs.len(), 53);
        assert_eq!(segs[0], "https://cdn.example.test/mediatracks/AAAA/1.mp4?token=t");
        assert_eq!(segs[52], "https://cdn.example.test/mediatracks/AAAA/53.mp4?token=t");
        assert_eq!(r.urls.len(), 54);
        assert_eq!(Some(&r.urls[0]), r.init.as_ref());
    }

    #[test]
    fn refuses_protection_but_not_a_cenc_namespace() {
        let tidal = fixture_text("dash-tidal.mpd");
        assert!(tidal.contains("xmlns:cenc"));
        assert!(parse_dash(&tidal).is_ok());
        let protected = fixture_text("dash-protected.mpd");
        assert_eq!(kind(parse_dash(&protected)), SourceErrorKind::Drm);
        assert_eq!(kind(decode_manifest("application/dash+xml", &b64(&protected))), SourceErrorKind::Drm);
        let kid = tidal.replace("codecs=\"flac\"", "codecs=\"flac\" cenc:default_KID=\"0123-4567\"");
        assert_eq!(kind(parse_dash(&kid)), SourceErrorKind::Drm);
    }

    #[test]
    fn prefers_main_group_and_resolves_templates() {
        let xml = r#"<?xml version="1.0"?>
<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" mediaPresentationDuration="PT4S">
  <BaseURL>http://127.0.0.1:9/base/</BaseURL>
  <Period>
    <AdaptationSet id="0" contentType="audio" mimeType="audio/mp4">
      <Representation id="low" codecs="mp4a.40.2" bandwidth="96000">
        <SegmentTemplate timescale="1000" initialization="wrong-$RepresentationID$.mp4" media="wrong-$Number$.mp4">
          <SegmentTimeline><S d="1000" r="3"/></SegmentTimeline>
        </SegmentTemplate>
      </Representation>
    </AdaptationSet>
    <AdaptationSet id="1" group="main" contentType="audio" mimeType="audio/mp4">
      <SegmentTemplate timescale="44100" initialization="init-$RepresentationID$.m4s" media="chunk-$RepresentationID$-$Number%05d$.m4s" startNumber="7">
        <SegmentTimeline><S t="0" d="46080" r="2"/><S d="39456"/></SegmentTimeline>
      </SegmentTemplate>
      <Representation id="a" codecs="flac" bandwidth="800000" audioSamplingRate="44100"/>
      <Representation id="b" codecs="flac" bandwidth="900000" audioSamplingRate="48000"/>
    </AdaptationSet>
  </Period>
</MPD>"#;
        let m = parse_dash(xml).unwrap();
        assert_eq!(m.codecs, "flac");
        assert_eq!(m.sample_rate, Some(48000));
        assert_eq!(m.init.as_deref(), Some("http://127.0.0.1:9/base/init-b.m4s"));
        let want: Vec<String> = [7, 8, 9, 10].iter().map(|n| format!("http://127.0.0.1:9/base/chunk-b-{n:05}.m4s")).collect();
        assert_eq!(m.segments.unwrap(), want);
    }

    #[test]
    fn time_templates_repeat_to_end_and_duration_fallback() {
        let xml = r#"<MPD mediaPresentationDuration="PT10S"><Period><AdaptationSet mimeType="audio/mp4" codecs="flac">
      <SegmentTemplate timescale="10" media="https://x.test/s/$Time$.m4s"><SegmentTimeline><S t="0" d="40" r="-1"/></SegmentTimeline></SegmentTemplate>
      <Representation id="r"/></AdaptationSet></Period></MPD>"#;
        let m = parse_dash(xml).unwrap();
        assert_eq!(m.init, None);
        assert_eq!(m.segments.unwrap(), vec!["https://x.test/s/0.m4s", "https://x.test/s/40.m4s", "https://x.test/s/80.m4s"]);

        let xml = r#"<MPD mediaPresentationDuration="PT0M5.5S"><Period><AdaptationSet contentType="audio">
      <Representation id="r" codecs="flac"><SegmentTemplate timescale="1" duration="2" initialization="https://x.test/i.mp4" media="https://x.test/$Number$.mp4"/></Representation>
    </AdaptationSet></Period></MPD>"#;
        assert_eq!(
            parse_dash(xml).unwrap().segments.unwrap(),
            vec!["https://x.test/1.mp4", "https://x.test/2.mp4", "https://x.test/3.mp4"]
        );
    }

    #[test]
    fn iso_durations_and_bad_manifests() {
        assert_eq!(iso_duration_seconds(Some("PT3M30.000S")), 210.0);
        assert_eq!(iso_duration_seconds(Some("PT1H2M3S")), 3723.0);
        assert_eq!(iso_duration_seconds(Some("garbage")), 0.0);
        assert_eq!(kind(parse_dash("<root/>")), SourceErrorKind::Parse);
        assert_eq!(
            kind(parse_dash(r#"<MPD><Period><AdaptationSet contentType="audio"><Representation id="x"/></AdaptationSet></Period></MPD>"#)),
            SourceErrorKind::Parse
        );
    }
}
