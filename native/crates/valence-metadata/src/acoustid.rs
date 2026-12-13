//! Chromaprint fingerprinting (fpcalc) and AcoustID lookup (port of `acoustid.ts`).

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::http::{Cancel, DAY, GetOptions, HttpDeps, Method, Result, fetch_json};
use crate::limiter::RateLimiter;
use crate::musicbrainz::{MbRelease, MbReleaseGroup};
use crate::util::{form_encode, sha1_hex};

pub const ACOUSTID_URL: &str = "https://api.acoustid.org/v2/lookup";
pub const ACOUSTID_MIN_SCORE: f64 = 0.8;
pub const ACOUSTID_MAX_DELTA_S: f64 = 7.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Fingerprint {
    pub fingerprint: String,
    pub duration: f64,
}

/// Runs `fpcalc -json -length 120 <file>`; None on any failure (missing binary, bad file,
/// timeout).
pub fn run_fpcalc(bin: &Path, file: &Path, timeout: Duration) -> Option<Fingerprint> {
    #[allow(unused_mut)]
    let mut cmd = Command::new(bin);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child =
        cmd.args(["-json", "-length", "120"]).arg(file).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stdout.read_to_string(&mut s);
        let _ = tx.send(s);
    });
    let out = match rx.recv_timeout(timeout) {
        Ok(s) => s,
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
    };
    if !child.wait().ok()?.success() {
        return None;
    }
    #[derive(Deserialize)]
    struct Out {
        fingerprint: Option<String>,
        duration: Option<f64>,
    }
    let j: Out = serde_json::from_str(&out).ok()?;
    Some(Fingerprint { fingerprint: j.fingerprint.filter(|f| !f.is_empty())?, duration: j.duration? })
}

#[derive(Debug, Clone, Default, Deserialize)]
struct AcDate {
    year: Option<i32>,
    month: Option<u32>,
    day: Option<u32>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct AcRelease {
    id: String,
    title: Option<String>,
    country: Option<String>,
    track_count: Option<u32>,
    date: Option<AcDate>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct AcArtist {
    name: String,
    joinphrase: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct AcReleaseGroup {
    id: String,
    #[serde(rename = "type")]
    kind: Option<String>,
    secondarytypes: Option<Vec<String>>,
    releases: Option<Vec<AcRelease>>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct AcRecording {
    id: String,
    title: Option<String>,
    duration: Option<f64>,
    artists: Option<Vec<AcArtist>>,
    releases: Option<Vec<AcRelease>>,
    releasegroups: Option<Vec<AcReleaseGroup>>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct AcResult {
    id: String,
    score: f64,
    recordings: Option<Vec<AcRecording>>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct AcResponse {
    status: String,
    results: Option<Vec<AcResult>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AcoustidMatch {
    pub acoustid: String,
    pub score: f64,
    pub recording_id: String,
    pub title: Option<String>,
    pub duration_sec: Option<f64>,
    pub artist: Option<String>,
    /// Release summaries in MB shape (only the fields AcoustID returns).
    pub releases: Vec<MbRelease>,
}

fn to_mb_release(r: &AcRelease, rg: Option<&AcReleaseGroup>) -> MbRelease {
    let date = r.date.as_ref().and_then(|d| {
        let y = d.year?;
        let mut s = y.to_string();
        for x in [d.month, d.day].into_iter().flatten().filter(|x| *x != 0) {
            s.push_str(&format!("-{x:02}"));
        }
        Some(s)
    });
    MbRelease {
        id: r.id.clone(),
        title: r.title.clone().unwrap_or_default(),
        country: r.country.clone(),
        date,
        track_count: r.track_count,
        release_group: rg.map(|g| MbReleaseGroup {
            id: g.id.clone(),
            primary_type: g.kind.clone(),
            secondary_types: g.secondarytypes.clone(),
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// Matches with score ≥ 0.80 whose recording duration is within ±7 s of the file, best first.
pub fn lookup_acoustid(
    http: &HttpDeps,
    limiter: &RateLimiter,
    key: &str,
    fp: &Fingerprint,
    cancel: Option<&Cancel>,
) -> Result<Vec<AcoustidMatch>> {
    let dur = valence_core::js::round(fp.duration) as i64;
    let body = form_encode(&[
        ("client", key),
        ("format", "json"),
        ("meta", "recordings releasegroups releases"),
        ("duration", &dur.to_string()),
        ("fingerprint", &fp.fingerprint),
    ]);
    let mut o = GetOptions::new(limiter);
    o.method = Method::Post;
    o.body = Some(body);
    o.headers = vec![("Content-Type".into(), "application/x-www-form-urlencoded".into()), ("Accept".into(), "application/json".into())];
    o.cache_key = Some(format!("acoustid:{}", sha1_hex(&format!("{dur}:{}", fp.fingerprint))));
    o.ttl_sec = 30 * DAY;
    o.cancel = cancel;
    let json: Option<AcResponse> = fetch_json(http, ACOUSTID_URL, &o)?;
    let mut out = Vec::new();
    let Some(json) = json.filter(|j| j.status == "ok") else { return Ok(out) };
    for res in json.results.unwrap_or_default() {
        if res.score < ACOUSTID_MIN_SCORE {
            continue;
        }
        for rec in res.recordings.unwrap_or_default() {
            if rec.duration.is_some_and(|d| (d - fp.duration).abs() > ACOUSTID_MAX_DELTA_S) {
                continue;
            }
            let mut releases: Vec<MbRelease> = rec.releases.iter().flatten().map(|r| to_mb_release(r, None)).collect();
            for g in rec.releasegroups.iter().flatten() {
                releases.extend(g.releases.iter().flatten().map(|r| to_mb_release(r, Some(g))));
            }
            out.push(AcoustidMatch {
                acoustid: res.id.clone(),
                score: res.score,
                recording_id: rec.id.clone(),
                title: rec.title.clone(),
                duration_sec: rec.duration,
                artist: rec
                    .artists
                    .as_ref()
                    .map(|a| a.iter().map(|x| format!("{}{}", x.name, x.joinphrase.as_deref().unwrap_or(""))).collect()),
                releases,
            });
        }
    }
    out.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
    Ok(out)
}
