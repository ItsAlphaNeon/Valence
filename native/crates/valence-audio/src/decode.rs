//! Decoding: files -> interleaved stereo f32 at the device rate, streamed into a voice's ring
//! (port of `src/main/audio/decoder.ts`, which ran ffmpeg for everything).
//!
//! Symphonia decodes MP3 (with LAME gapless trimming), FLAC, ALAC, Vorbis, WAV/AIFF/CAF PCM.
//! ffmpeg — the same binary the rest of the app uses — handles what symphonia can't: Opus
//! (YouTube rips), WMA, and AAC, whose MP4 edit lists (encoder priming/padding) symphonia
//! ignores, which would add ~50 ms of silence around every AAC track. Resampling to the device
//! rate uses rubato's FFT resampler with its delay trimmed, so a run yields exactly
//! `round(frames * out_rate / in_rate)` frames and seeks land on the requested sample.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use rtrb::Producer;
use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Indexing, Resampler};
use symphonia::core::audio::{Channels, Position};
use symphonia::core::codecs::audio::well_known::CODEC_ID_AAC;
use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::{Time, TimeBase};

use crate::core::StreamShared;

#[derive(Debug, thiserror::Error)]
pub enum DecodeError {
    #[error("{0}")]
    Open(String),
    #[error("unsupported format")]
    Unsupported,
    #[error("{0}")]
    Decode(String),
    #[error("ffmpeg: {0}")]
    Ffmpeg(String),
}

/// What a decoder thread tells its owner.
#[derive(Debug, Clone, PartialEq)]
pub enum DecodeMsg {
    /// Stream length in device frames, when the container knows it.
    Format { duration_frames: Option<u64> },
    /// The run finished after writing `frames` (device rate, from its start frame).
    Eof { frames: u64 },
    /// The file could not be decoded (the run is finished: the voice ends here).
    Error { message: String },
}

/// One decoder run.
#[derive(Debug, Clone)]
pub struct DecodeSpec {
    pub path: PathBuf,
    /// Where to start, in device frames.
    pub start_frame: u64,
    /// Device rate.
    pub out_rate: u32,
    pub ffmpeg: Option<PathBuf>,
    /// The item this one follows gaplessly: its last frames warm up the resampler, so the
    /// junction is computed with real history instead of silence.
    pub prev: Option<PathBuf>,
    /// The item that will follow gaplessly, as known when this run reaches its end: its first
    /// frames flush the resampler instead of silence.
    pub next: Option<NextSlot>,
}

/// Where the engine keeps "what plays after this" up to date for a running decoder.
pub type NextSlot = Arc<parking_lot::Mutex<Option<PathBuf>>>;

/// Frames of a neighbouring track used as resampler context (well past the filter length).
const NEIGHBOUR_FRAMES: u64 = 4096;

/// A source of interleaved stereo f32 at its own rate.
trait PcmSource: Send {
    fn rate(&self) -> u32;
    /// Total frames at `rate()`, when known.
    fn duration_frames(&self) -> Option<u64>;
    /// Appends the next decoded block to `out`; false at the end.
    fn next_chunk(&mut self, out: &mut Vec<f32>) -> Result<bool, DecodeError>;
}

// ---- channel mixing --------------------------------------------------------------------------

/// Per input channel, its weight into (left, right): mono duplicates, stereo passes through,
/// surround folds center and surrounds in at -3 dB (LFE dropped), normalized so nothing clips
/// (ffmpeg's `-ac 2` default).
fn stereo_matrix(ch: &Channels, n: usize) -> Vec<[f32; 2]> {
    match n {
        0 => return Vec::new(),
        1 => return vec![[1.0, 1.0]],
        2 => return vec![[1.0, 0.0], [0.0, 1.0]],
        _ => {}
    }
    let mut m = vec![[0f32; 2]; n];
    const H: f32 = std::f32::consts::FRAC_1_SQRT_2;
    let weights: [(Position, [f32; 2]); 10] = [
        (Position::FRONT_LEFT, [1.0, 0.0]),
        (Position::FRONT_RIGHT, [0.0, 1.0]),
        (Position::FRONT_CENTER, [H, H]),
        (Position::REAR_LEFT, [H, 0.0]),
        (Position::REAR_RIGHT, [0.0, H]),
        (Position::SIDE_LEFT, [H, 0.0]),
        (Position::SIDE_RIGHT, [0.0, H]),
        (Position::FRONT_LEFT_CENTER, [1.0, 0.0]),
        (Position::FRONT_RIGHT_CENTER, [0.0, 1.0]),
        (Position::LFE1, [0.0, 0.0]),
    ];
    let mut placed = false;
    if matches!(ch, Channels::Positioned(_)) {
        for (pos, w) in weights {
            if let Some(i) = ch.get_canonical_index_for_positioned_channel(pos).filter(|&i| i < n) {
                m[i] = w;
                placed = true;
            }
        }
    }
    if !placed {
        m[0] = [1.0, 0.0];
        m[1] = [0.0, 1.0];
    }
    let sum_l: f32 = m.iter().map(|w| w[0]).sum();
    let sum_r: f32 = m.iter().map(|w| w[1]).sum();
    let s = sum_l.max(sum_r);
    if s > 1.0 {
        for w in &mut m {
            w[0] /= s;
            w[1] /= s;
        }
    }
    m
}

fn mix_to_stereo(planes: &[Vec<f32>], matrix: &[[f32; 2]], from: usize, to: usize, out: &mut Vec<f32>) {
    out.reserve((to - from) * 2);
    match planes.len() {
        1 => {
            for &x in &planes[0][from..to] {
                out.push(x);
                out.push(x);
            }
        }
        2 => {
            for (l, r) in planes[0][from..to].iter().zip(&planes[1][from..to]) {
                out.push(*l);
                out.push(*r);
            }
        }
        _ => {
            for k in from..to {
                let (mut l, mut r) = (0f32, 0f32);
                for (p, w) in planes.iter().zip(matrix) {
                    l += p[k] * w[0];
                    r += p[k] * w[1];
                }
                out.push(l);
                out.push(r);
            }
        }
    }
}

// ---- symphonia -------------------------------------------------------------------------------

struct SymphoniaSource {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    rate: u32,
    time_base: Option<TimeBase>,
    duration: Option<u64>,
    /// Accurate seek: drop decoded frames before this timestamp (track time base).
    skip_until: Option<i64>,
    planes: Vec<Vec<f32>>,
    matrix: Vec<[f32; 2]>,
    matrix_for: usize,
    bad_packets: u32,
}

/// Opens `path` with symphonia. `Err(Unsupported)` means "try ffmpeg".
fn open_symphonia(path: &Path, start_sec: f64, prefer_ffmpeg_for_aac: bool) -> Result<SymphoniaSource, DecodeError> {
    let file = std::fs::File::open(path).map_err(|e| DecodeError::Open(e.to_string()))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(&ext.to_ascii_lowercase());
    }
    let format = symphonia::default::get_probe()
        .probe(&hint, mss, FormatOptions::default(), MetadataOptions::default())
        .map_err(|_| DecodeError::Unsupported)?;
    let track = format.default_track(TrackType::Audio).ok_or(DecodeError::Unsupported)?;
    let params = track.codec_params.as_ref().and_then(|p| p.audio()).ok_or(DecodeError::Unsupported)?.clone();
    if prefer_ffmpeg_for_aac && params.codec == CODEC_ID_AAC {
        return Err(DecodeError::Unsupported);
    }
    let rate = params.sample_rate.ok_or(DecodeError::Unsupported)?;
    let track_id = track.id;
    let time_base = track.time_base;
    let duration = track.num_frames.or_else(|| {
        let tb = track.time_base?;
        let d = track.duration?;
        tb.calc_duration(d).map(|t| (t.as_secs_f64() * rate as f64).round() as u64)
    });
    let decoder = symphonia::default::get_codecs()
        .make_audio_decoder(&params, &AudioDecoderOptions::default())
        .map_err(|_| DecodeError::Unsupported)?;
    let mut src = SymphoniaSource {
        format,
        decoder,
        track_id,
        rate,
        time_base,
        duration,
        skip_until: None,
        planes: Vec::new(),
        matrix: Vec::new(),
        matrix_for: 0,
        bad_packets: 0,
    };
    if start_sec > 0.0 {
        src.seek(start_sec)?;
    }
    Ok(src)
}

impl SymphoniaSource {
    fn seek(&mut self, sec: f64) -> Result<(), DecodeError> {
        // Our own rounding to the nearest timestamp: symphonia floors the seconds, which lands a
        // sample early whenever the float time is a hair under the exact frame.
        let to = match self.time_base {
            Some(tb) => {
                let ts = (sec * tb.denom.get() as f64 / tb.numer.get() as f64).round() as i64;
                SeekTo::Timestamp { ts: ts.into(), track_id: self.track_id }
            }
            None => {
                let time = Time::try_from_secs_f64(sec).ok_or_else(|| DecodeError::Decode("bad seek time".into()))?;
                SeekTo::Time { time, track_id: Some(self.track_id) }
            }
        };
        match self.format.seek(SeekMode::Accurate, to) {
            Ok(to) => {
                self.decoder.reset();
                self.skip_until = Some(to.required_ts.get());
                Ok(())
            }
            // Past the end (a seek into a file shorter than its tags claimed): nothing to play.
            Err(SymError::SeekError(_)) => {
                self.skip_until = Some(i64::MAX);
                Ok(())
            }
            Err(e) => Err(DecodeError::Decode(e.to_string())),
        }
    }

    /// Track timestamp -> frames at the track's sample rate.
    fn ts_frames(&self, ts: i64) -> i64 {
        match self.time_base {
            Some(tb) if !(tb.numer.get() == 1 && tb.denom.get() == self.rate) => {
                (ts as i128 * tb.numer.get() as i128 * self.rate as i128 / tb.denom.get() as i128) as i64
            }
            _ => ts,
        }
    }
}

impl PcmSource for SymphoniaSource {
    fn rate(&self) -> u32 {
        self.rate
    }

    fn duration_frames(&self) -> Option<u64> {
        self.duration
    }

    fn next_chunk(&mut self, out: &mut Vec<f32>) -> Result<bool, DecodeError> {
        loop {
            let packet = match self.format.next_packet() {
                Ok(Some(p)) => p,
                Ok(None) => return Ok(false),
                // A chained Ogg stream changes its track list: treat it as the end.
                Err(SymError::ResetRequired) => return Ok(false),
                Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(false),
                Err(e) => return Err(DecodeError::Decode(e.to_string())),
            };
            if packet.track_id != self.track_id {
                continue;
            }
            // Decoders apply the packet's gapless trims, so the first decoded frame sits at
            // pts + trim_start.
            let first_ts = packet.pts.get() + packet.trim_start.get() as i64;
            let buf = match self.decoder.decode(&packet) {
                Ok(b) => b,
                Err(SymError::DecodeError(_)) | Err(SymError::IoError(_)) => {
                    // A corrupt packet: skip it like every player does, but not forever.
                    self.bad_packets += 1;
                    if self.bad_packets > 64 {
                        return Err(DecodeError::Decode("too many corrupt packets".into()));
                    }
                    continue;
                }
                Err(e) => return Err(DecodeError::Decode(e.to_string())),
            };
            self.bad_packets = 0;
            let n = buf.frames();
            if n == 0 {
                continue;
            }
            let nch = buf.spec().channels().count();
            if self.matrix_for != nch || self.matrix.len() != nch {
                self.matrix = stereo_matrix(buf.spec().channels(), nch);
                self.matrix_for = nch;
            }
            buf.copy_to_vecs_planar::<f32>(&mut self.planes);
            let mut from = 0usize;
            if let Some(req) = self.skip_until {
                let first = self.ts_frames(first_ts);
                let req = if req == i64::MAX { i64::MAX } else { self.ts_frames(req) };
                if first + n as i64 <= req {
                    continue;
                }
                from = (req - first).clamp(0, n as i64) as usize;
                self.skip_until = None;
            }
            if from >= n {
                continue;
            }
            mix_to_stereo(&self.planes[..nch.min(self.planes.len())], &self.matrix, from, n, out);
            return Ok(true);
        }
    }
}

// ---- ffmpeg ----------------------------------------------------------------------------------

/// The TS decoder's arguments: float stereo at the device rate on stdout.
pub fn ffmpeg_pcm_args(path: &Path, start_sec: f64, rate: u32) -> Vec<String> {
    let mut a: Vec<String> = vec!["-nostdin".into(), "-loglevel".into(), "error".into()];
    if start_sec > 0.0 {
        a.push("-ss".into());
        a.push(format!("{start_sec:.6}"));
    }
    a.push("-i".into());
    a.push(path.to_string_lossy().into_owned());
    for s in ["-map", "0:a:0", "-vn", "-f", "f32le", "-ac", "2", "-ar"] {
        a.push(s.into());
    }
    a.push(rate.to_string());
    a.push("-".into());
    a
}

struct FfmpegSource {
    child: std::process::Child,
    stdout: std::process::ChildStdout,
    stderr: Option<JoinHandle<String>>,
    rate: u32,
    bytes: Vec<u8>,
    rest: Vec<u8>,
    produced: u64,
}

pub(crate) fn hidden_command(program: &Path) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: no console flashing up for each track.
        c.creation_flags(0x0800_0000);
    }
    c
}

fn open_ffmpeg(ffmpeg: &Path, path: &Path, start_sec: f64, rate: u32) -> Result<FfmpegSource, DecodeError> {
    let mut child = hidden_command(ffmpeg)
        .args(ffmpeg_pcm_args(path, start_sec, rate))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| DecodeError::Ffmpeg(e.to_string()))?;
    let stdout = child.stdout.take().ok_or_else(|| DecodeError::Ffmpeg("no stdout".into()))?;
    // Drained on its own thread so a chatty ffmpeg can never block on a full stderr pipe.
    let stderr = child.stderr.take().map(|mut e| {
        std::thread::spawn(move || {
            let mut s = String::new();
            let mut buf = [0u8; 1024];
            while let Ok(n) = e.read(&mut buf) {
                if n == 0 {
                    break;
                }
                if s.len() < 8192 {
                    s.push_str(&String::from_utf8_lossy(&buf[..n]));
                }
            }
            s
        })
    });
    Ok(FfmpegSource { child, stdout, stderr, rate, bytes: vec![0u8; 32 * 1024], rest: Vec::new(), produced: 0 })
}

impl FfmpegSource {
    fn error_text(&mut self) -> String {
        let text = self.stderr.take().and_then(|h| h.join().ok()).unwrap_or_default();
        let lines: Vec<&str> = text.trim().lines().collect();
        lines[lines.len().saturating_sub(3)..].join("\n")
    }
}

impl Drop for FfmpegSource {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl PcmSource for FfmpegSource {
    fn rate(&self) -> u32 {
        self.rate
    }

    fn duration_frames(&self) -> Option<u64> {
        None
    }

    fn next_chunk(&mut self, out: &mut Vec<f32>) -> Result<bool, DecodeError> {
        loop {
            let n = self.stdout.read(&mut self.bytes).map_err(|e| DecodeError::Ffmpeg(e.to_string()))?;
            if n == 0 {
                let status = self.child.wait().map_err(|e| DecodeError::Ffmpeg(e.to_string()))?;
                if !status.success() {
                    let msg = self.error_text();
                    if self.produced == 0 {
                        return Err(DecodeError::Ffmpeg(if msg.is_empty() { format!("ffmpeg exited {status}") } else { msg }));
                    }
                    tracing::warn!("decoder exited {status} after {} frames: {msg}", self.produced);
                }
                return Ok(false);
            }
            self.rest.extend_from_slice(&self.bytes[..n]);
            // whole stereo frames only (8 bytes)
            let whole = self.rest.len() / 8 * 8;
            if whole == 0 {
                continue;
            }
            out.reserve(whole / 4);
            for c in self.rest[..whole].as_chunks::<4>().0 {
                out.push(f32::from_le_bytes([c[0], c[1], c[2], c[3]]));
            }
            self.rest.drain(..whole);
            self.produced += (whole / 8) as u64;
            return Ok(true);
        }
    }
}

// ---- resampling ------------------------------------------------------------------------------

/// Streaming stereo resampler with its startup delay trimmed and its tail flushed, so the
/// output is exactly `round(input * out / in)` frames, time-aligned with the input.
pub struct StreamResampler {
    rs: Fft<f32>,
    in_rate: u64,
    out_rate: u64,
    pending: Vec<f32>,
    scratch: Vec<f32>,
    delay_left: usize,
    in_total: u64,
    out_total: u64,
}

impl StreamResampler {
    pub fn new(in_rate: u32, out_rate: u32) -> Result<Self, DecodeError> {
        let rs = Fft::<f32>::new(in_rate as usize, out_rate as usize, 1024, 2, FixedSync::Input)
            .map_err(|e| DecodeError::Decode(format!("resampler: {e}")))?;
        let delay = rs.output_delay();
        let scratch = vec![0f32; rs.output_frames_max() * 2];
        Ok(Self {
            rs,
            in_rate: in_rate as u64,
            out_rate: out_rate as u64,
            pending: Vec::new(),
            scratch,
            delay_left: delay,
            in_total: 0,
            out_total: 0,
        })
    }

    fn emit(&mut self, produced: usize, out: &mut Vec<f32>, cap: Option<u64>) {
        let skip = self.delay_left.min(produced);
        self.delay_left -= skip;
        let mut frames = produced - skip;
        if let Some(cap) = cap {
            frames = frames.min(cap.saturating_sub(self.out_total) as usize);
        }
        out.extend_from_slice(&self.scratch[skip * 2..(skip + frames) * 2]);
        self.out_total += frames as u64;
    }

    /// Resamples `frames` pending frames (a full chunk, or with `partial` a short final one;
    /// 0 pumps silence to flush the tail).
    fn run_chunk(&mut self, frames: usize, partial: bool) -> Result<usize, DecodeError> {
        let cap = self.scratch.len() / 2;
        let (consumed, produced) = {
            let input: &[f32] = &self.pending[..frames * 2];
            let in_frames = frames;
            let ia = InterleavedSlice::new(input, 2, in_frames).map_err(|e| DecodeError::Decode(e.to_string()))?;
            let mut oa = InterleavedSlice::new_mut(&mut self.scratch, 2, cap).map_err(|e| DecodeError::Decode(e.to_string()))?;
            let idx = if partial { Some(Indexing::new().partial_len(frames)) } else { None };
            self.rs.process_into_buffer(&ia, &mut oa, idx.as_ref()).map_err(|e| DecodeError::Decode(e.to_string()))?
        };
        let used = consumed.min(frames);
        self.pending.drain(..used * 2);
        Ok(produced)
    }

    /// Feeds interleaved stereo; appends whatever is ready.
    pub fn push(&mut self, input: &[f32], out: &mut Vec<f32>) -> Result<(), DecodeError> {
        self.pending.extend_from_slice(input);
        self.in_total += (input.len() / 2) as u64;
        while self.pending.len() / 2 >= self.rs.input_frames_next() {
            let need = self.rs.input_frames_next();
            let produced = self.run_chunk(need, false)?;
            self.emit(produced, out, None);
        }
        Ok(())
    }

    /// Input frames per whole number of output frames (`in / gcd(in, out)`).
    pub fn block_frames(&self) -> u64 {
        self.in_rate / gcd(self.in_rate, self.out_rate)
    }

    /// Feeds audio that precedes the input (the previous track's tail) so the first output
    /// frames are computed with real history instead of silence; its own output is dropped.
    /// `tail` must be a whole number of [`block_frames`](Self::block_frames) so that what's
    /// dropped is a whole number of output frames and the input stays on its own grid.
    pub fn prime(&mut self, tail: &[f32]) -> Result<(), DecodeError> {
        let frames = (tail.len() / 2) as u64;
        debug_assert_eq!(frames % self.block_frames(), 0);
        self.delay_left += (frames * self.out_rate / self.in_rate) as usize;
        self.pending.extend_from_slice(tail);
        let mut sink = Vec::new();
        while self.pending.len() / 2 >= self.rs.input_frames_next() {
            let need = self.rs.input_frames_next();
            let produced = self.run_chunk(need, false)?;
            self.emit(produced, &mut sink, None);
        }
        debug_assert!(sink.is_empty());
        Ok(())
    }

    /// Flushes the tail at the end of the input, using `future` (the next track's first
    /// frames) as what follows instead of silence. Output stops at the exact expected length.
    pub fn finish_with(&mut self, future: Option<&[f32]>, out: &mut Vec<f32>) -> Result<(), DecodeError> {
        let expected = (self.in_total * self.out_rate + self.in_rate / 2) / self.in_rate;
        if let Some(f) = future {
            self.pending.extend_from_slice(f);
            while self.out_total < expected && self.pending.len() / 2 >= self.rs.input_frames_next() {
                let need = self.rs.input_frames_next();
                let produced = self.run_chunk(need, false)?;
                self.emit(produced, out, Some(expected));
            }
        }
        self.finish_to(expected, out)
    }

    /// Flushes the tail at the end of the input.
    pub fn finish(&mut self, out: &mut Vec<f32>) -> Result<(), DecodeError> {
        let expected = (self.in_total * self.out_rate + self.in_rate / 2) / self.in_rate;
        self.finish_to(expected, out)
    }

    fn finish_to(&mut self, expected: u64, out: &mut Vec<f32>) -> Result<(), DecodeError> {
        let left = self.pending.len() / 2;
        if left > 0 {
            let produced = self.run_chunk(left, true)?;
            self.emit(produced, out, Some(expected));
        }
        let mut guard = 0;
        while self.out_total < expected && guard < 64 {
            guard += 1;
            let produced = self.run_chunk(0, true)?;
            self.emit(produced, out, Some(expected));
        }
        Ok(())
    }
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 { a.max(1) } else { gcd(b, a % b) }
}

// ---- neighbouring tracks (resampler context for gapless joins) ------------------------------

/// The first `frames` frames of a file at its own rate.
fn decode_head(path: &Path, frames: u64) -> Option<(u32, Vec<f32>)> {
    let mut src = open_symphonia(path, 0.0, true).ok()?;
    let mut out = Vec::new();
    while ((out.len() / 2) as u64) < frames {
        if !src.next_chunk(&mut out).ok()? {
            break;
        }
    }
    out.truncate(frames as usize * 2);
    Some((src.rate, out))
}

/// The last `frames` frames of a file at its own rate (decoded up to its real end, so the count
/// is exact even when the container's length is only an estimate).
fn decode_tail(path: &Path, frames: u64) -> Option<(u32, Vec<f32>)> {
    let mut src = open_symphonia(path, 0.0, true).ok()?;
    let rate = src.rate;
    if let Some(total) = src.duration {
        let start = total.saturating_sub(frames + 8192);
        if start > 0 {
            src.seek(start as f64 / rate as f64).ok()?;
        }
    }
    let keep = frames as usize * 2;
    let mut buf = Vec::new();
    loop {
        if !src.next_chunk(&mut buf).ok()? {
            break;
        }
        // a file without a length estimate decodes from the start; keep memory bounded
        if buf.len() > keep * 8 {
            buf.drain(..buf.len() - keep);
        }
    }
    if buf.len() > keep {
        buf.drain(..buf.len() - keep);
    }
    Some((rate, buf))
}

/// Warms `rs` with the previous track's tail when it shares this track's rate.
fn prime_from_prev(rs: &mut StreamResampler, prev: &Path, in_rate: u32) {
    let Some((rate, mut tail)) = decode_tail(prev, NEIGHBOUR_FRAMES) else { return };
    if rate != in_rate {
        return;
    }
    // keep a whole number of resampler blocks so this track stays on its own output grid
    let block = rs.block_frames() as usize;
    let frames = tail.len() / 2 / block * block;
    tail.drain(..tail.len() - frames * 2);
    if frames > 0 && rs.prime(&tail).is_err() {
        tracing::debug!("resampler warm-up failed");
    }
}

/// The next track's first frames, when it shares this track's rate.
fn next_head(next: Option<&NextSlot>, in_rate: u32) -> Option<Vec<f32>> {
    let path = next?.lock().clone()?;
    let (rate, head) = decode_head(&path, NEIGHBOUR_FRAMES)?;
    (rate == in_rate).then_some(head)
}

// ---- the decoder thread ----------------------------------------------------------------------

/// Handle to a running decoder thread. Dropping it cancels the run (the thread is detached so
/// the caller never waits on a slow disk or a busy ffmpeg).
pub struct DecoderHandle {
    cancel: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl DecoderHandle {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// Waits for the thread (tests).
    pub fn join(mut self) {
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for DecoderHandle {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Starts decoding `spec` into `tx`; `notify` hears about duration, EOF and errors.
pub fn spawn_decoder(
    spec: DecodeSpec,
    tx: Producer<f32>,
    shared: Arc<StreamShared>,
    notify: Box<dyn Fn(DecodeMsg) + Send>,
) -> DecoderHandle {
    let cancel = Arc::new(AtomicBool::new(false));
    let c = cancel.clone();
    let thread = std::thread::Builder::new().name("valence-decode".into()).spawn(move || run_decoder(spec, tx, shared, c, notify)).ok();
    DecoderHandle { cancel, thread }
}

fn open_source(spec: &DecodeSpec, start_sec: f64) -> Result<Box<dyn PcmSource>, DecodeError> {
    let ffmpeg = spec.ffmpeg.as_deref().filter(|p| p.exists());
    match open_symphonia(&spec.path, start_sec, ffmpeg.is_some()) {
        Ok(s) => Ok(Box::new(s)),
        Err(DecodeError::Unsupported) => match ffmpeg {
            Some(ff) => Ok(Box::new(open_ffmpeg(ff, &spec.path, start_sec, spec.out_rate)?)),
            None => Err(DecodeError::Unsupported),
        },
        Err(e) => Err(e),
    }
}

/// Writes all of `data` into the ring, waiting while it is full. False when cancelled or the
/// voice was dropped.
fn write_all(tx: &mut Producer<f32>, data: &[f32], cancel: &AtomicBool) -> bool {
    let mut off = 0;
    while off < data.len() {
        if cancel.load(Ordering::Relaxed) || tx.is_abandoned() {
            return false;
        }
        // whole frames only, so the reader never sees half a frame
        let n = tx.slots().min(data.len() - off) & !1;
        if n == 0 {
            std::thread::sleep(Duration::from_millis(4));
            continue;
        }
        let (done, _) = tx.push_partial_slice(&data[off..off + n]);
        off += done.len();
    }
    true
}

fn run_decoder(
    spec: DecodeSpec,
    mut tx: Producer<f32>,
    shared: Arc<StreamShared>,
    cancel: Arc<AtomicBool>,
    notify: Box<dyn Fn(DecodeMsg) + Send>,
) {
    let start_sec = spec.start_frame as f64 / spec.out_rate as f64;
    let mut src = match open_source(&spec, start_sec) {
        Ok(s) => s,
        Err(e) => {
            shared.finish(0);
            let message = match e {
                DecodeError::Open(m) => m,
                DecodeError::Unsupported => "Unsupported format".into(),
                other => other.to_string(),
            };
            notify(DecodeMsg::Error { message });
            return;
        }
    };
    let in_rate = src.rate();
    let duration = src.duration_frames().map(|d| (d as u128 * spec.out_rate as u128 / in_rate.max(1) as u128) as u64);
    if let Some(d) = duration {
        shared.set_duration_frames(d);
    }
    notify(DecodeMsg::Format { duration_frames: duration });
    let mut rs = if in_rate != spec.out_rate {
        match StreamResampler::new(in_rate, spec.out_rate) {
            Ok(r) => Some(r),
            Err(e) => {
                shared.finish(0);
                notify(DecodeMsg::Error { message: e.to_string() });
                return;
            }
        }
    } else {
        None
    };
    // At the device rate the join is already bit-exact; resampled, each track would start and
    // end against silence and ring at the junction, so borrow the neighbours' audio as context.
    if let (Some(r), Some(prev), 0) = (rs.as_mut(), spec.prev.as_deref(), spec.start_frame) {
        prime_from_prev(r, prev, in_rate);
    }
    let mut block = Vec::with_capacity(16384);
    let mut resampled = Vec::with_capacity(16384);
    let mut written: u64 = 0;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        block.clear();
        let more = match src.next_chunk(&mut block) {
            Ok(m) => m,
            Err(e) => {
                if written == 0 {
                    shared.finish(0);
                    notify(DecodeMsg::Error { message: e.to_string() });
                    return;
                }
                tracing::warn!("decode of {} stopped after {written} frames: {e}", spec.path.display());
                false
            }
        };
        resampled.clear();
        let out: &[f32] = match rs.as_mut() {
            Some(r) => {
                let res = if more {
                    r.push(&block, &mut resampled)
                } else {
                    let head = next_head(spec.next.as_ref(), in_rate);
                    r.push(&block, &mut resampled).and_then(|_| r.finish_with(head.as_deref(), &mut resampled))
                };
                if let Err(e) = res {
                    tracing::warn!("resampler: {e}");
                }
                &resampled
            }
            None => &block,
        };
        if !write_all(&mut tx, out, &cancel) {
            return;
        }
        written += (out.len() / 2) as u64;
        if !more {
            break;
        }
    }
    shared.finish(written);
    notify(DecodeMsg::Eof { frames: written });
}

/// Decodes a whole file to interleaved stereo at `rate` (tests, analysis).
pub fn decode_to_vec(path: &Path, rate: u32, start_sec: f64, ffmpeg: Option<&Path>) -> Result<Vec<f32>, DecodeError> {
    let spec = DecodeSpec {
        path: path.to_path_buf(),
        start_frame: (start_sec * rate as f64).round() as u64,
        out_rate: rate,
        ffmpeg: ffmpeg.map(Path::to_path_buf),
        prev: None,
        next: None,
    };
    let mut src = open_source(&spec, start_sec)?;
    let mut rs = if src.rate() != rate { Some(StreamResampler::new(src.rate(), rate)?) } else { None };
    let mut out = Vec::new();
    let mut block = Vec::new();
    loop {
        block.clear();
        let more = src.next_chunk(&mut block)?;
        match rs.as_mut() {
            Some(r) => {
                r.push(&block, &mut out)?;
                if !more {
                    r.finish(&mut out)?;
                }
            }
            None => out.extend_from_slice(&block),
        }
        if !more {
            return Ok(out);
        }
    }
}

/// Locates ffmpeg the same way the rest of the app does (valence-core: `VALENCE_FFMPEG`, next to
/// the executable, `node_modules/ffmpeg-static` in a source checkout, PATH), then the packaged
/// `resources/bin` layout.
pub fn find_ffmpeg() -> Option<PathBuf> {
    if let Some(p) = valence_core::platform::binaries::ffmpeg_path() {
        return Some(p);
    }
    let exe = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    if let Some(p) = std::env::var_os("VALENCE_FFMPEG").map(PathBuf::from).filter(|p| p.exists()) {
        return Some(p);
    }
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        for cand in [dir.join(exe), dir.join("bin").join(exe), dir.join("resources").join("bin").join(exe)] {
            if cand.exists() {
                return Some(cand);
            }
        }
    }
    std::env::var_os("PATH").and_then(|paths| std::env::split_paths(&paths).map(|d| d.join(exe)).find(|p| p.exists()))
}
