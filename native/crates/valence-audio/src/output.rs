//! Audio output: the real-time [`Renderer`] (core + DSP graph) and the thread that runs it,
//! either a cpal stream (WASAPI shared mode on Windows) or a null sink paced by the clock.
//!
//! The renderer talks to the control thread only through lock-free `rtrb` queues: commands in,
//! core events out, and released voices/rings out for freeing ("garbage"), so the audio
//! callback never locks, blocks or frees memory.

use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, bounded};
use rtrb::{Consumer, Producer, RingBuffer};

use crate::core::{CoreCmd, CoreEvent, CoreOptions, CoreSink, Garbage, PlayerCore};
use crate::dsp::{DspCmd, Graph};
use crate::types::OutputDevice;

const CMD_QUEUE: usize = 1024;
const EVENT_QUEUE: usize = 4096;
const GARBAGE_QUEUE: usize = 256;

// Inline payloads on purpose: nothing crossing to the audio thread may need freeing there.
#[allow(clippy::large_enum_variant)]
pub enum RenderCmd {
    Core(CoreCmd),
    Dsp(DspCmd),
}

/// Where the current voice is, published by the audio thread every block so the UI can read a
/// sample-accurate position without a round trip. Packed as stream (16 bits) | seq (8) |
/// frame (40) in one atomic so the three never tear.
#[derive(Debug, Default)]
pub struct PositionClock {
    packed: AtomicU64,
}

impl PositionClock {
    fn store(&self, stream: u32, seq: u32, frame: u64) {
        let v = ((stream as u64 & 0xFFFF) << 48) | ((seq as u64 & 0xFF) << 40) | (frame & 0xFF_FFFF_FFFF);
        self.packed.store(v, Ordering::Relaxed);
    }

    /// (stream & 0xFFFF, seq & 0xFF, frame).
    pub fn load(&self) -> (u32, u32, u64) {
        let v = self.packed.load(Ordering::Relaxed);
        ((v >> 48) as u32, ((v >> 40) & 0xFF) as u32, v & 0xFF_FFFF_FFFF)
    }

    /// Whether the clock refers to this stream/seek run.
    pub fn matches(stream: u32, seq: u32, got: (u32, u32, u64)) -> bool {
        got.0 == stream & 0xFFFF && got.1 == seq & 0xFF
    }
}

struct RtSink {
    events: Producer<CoreEvent>,
    garbage: Producer<Garbage>,
}

impl CoreSink for RtSink {
    fn event(&mut self, ev: CoreEvent) {
        // A full queue means the control thread stalled; dropping a position report is harmless.
        let _ = self.events.push(ev);
    }

    fn recycle(&mut self, g: Garbage) {
        if let Err(rtrb::PushError::Full(g)) = self.garbage.push(g) {
            // Never free on the audio thread: leak instead (only if the control thread is gone).
            std::mem::forget(g);
        }
    }
}

/// The control thread's ends of the renderer's queues.
pub struct RendererLink {
    pub cmds: Producer<RenderCmd>,
    pub events: Consumer<CoreEvent>,
    pub garbage: Consumer<Garbage>,
    pub clock: Arc<PositionClock>,
    pub rate: u32,
}

/// Core + DSP graph; owned by the audio callback.
pub struct Renderer {
    core: PlayerCore<RtSink>,
    graph: Graph,
    cmds: Consumer<RenderCmd>,
    clock: Arc<PositionClock>,
    l: Vec<f32>,
    r: Vec<f32>,
}

impl Renderer {
    pub fn new(rate: u32, force_mute: bool) -> (Renderer, RendererLink) {
        let (cmd_tx, cmd_rx) = RingBuffer::new(CMD_QUEUE);
        let (ev_tx, ev_rx) = RingBuffer::new(EVENT_QUEUE);
        let (g_tx, g_rx) = RingBuffer::new(GARBAGE_QUEUE);
        let clock = Arc::new(PositionClock::default());
        let opts = CoreOptions::new(rate);
        let core = PlayerCore::new(opts, RtSink { events: ev_tx, garbage: g_tx });
        let block = core.max_block();
        let r = Renderer {
            core,
            graph: Graph::new(rate, force_mute),
            cmds: cmd_rx,
            clock: clock.clone(),
            l: vec![0.0; block],
            r: vec![0.0; block],
        };
        (r, RendererLink { cmds: cmd_tx, events: ev_rx, garbage: g_rx, clock, rate })
    }

    fn drain_commands(&mut self) {
        while let Ok(c) = self.cmds.pop() {
            match c {
                RenderCmd::Core(c) => self.core.command(c),
                RenderCmd::Dsp(d) => self.graph.apply(d),
            }
        }
    }

    /// Renders stereo into `l`/`r` (tests and the null sink).
    pub fn render_stereo(&mut self, l: &mut [f32], r: &mut [f32]) {
        self.drain_commands();
        let n = l.len().min(r.len());
        let mut i = 0;
        while i < n {
            let k = (n - i).min(self.l.len());
            self.core.render(&mut l[i..i + k], &mut r[i..i + k]);
            self.graph.process(&mut l[i..i + k], &mut r[i..i + k]);
            i += k;
        }
        self.publish();
    }

    /// Renders into an interleaved device buffer with `channels` channels.
    pub fn render_interleaved<T: SizedSample + FromSample<f32>>(&mut self, out: &mut [T], channels: usize) {
        self.drain_commands();
        let channels = channels.max(1);
        let frames = out.len() / channels;
        let mut i = 0;
        while i < frames {
            let k = (frames - i).min(self.l.len());
            let (l, r) = (&mut self.l[..k], &mut self.r[..k]);
            self.core.render(l, r);
            self.graph.process(l, r);
            let dst = &mut out[i * channels..(i + k) * channels];
            match channels {
                1 => {
                    for (j, s) in dst.iter_mut().enumerate() {
                        *s = T::from_sample((l[j] + r[j]) * 0.5);
                    }
                }
                _ => {
                    for (j, frame) in dst.chunks_exact_mut(channels).enumerate() {
                        frame[0] = T::from_sample(l[j]);
                        frame[1] = T::from_sample(r[j]);
                        for s in &mut frame[2..] {
                            *s = T::from_sample(0.0f32);
                        }
                    }
                }
            }
            i += k;
        }
        self.publish();
    }

    fn publish(&self) {
        match &self.core.cur {
            Some(c) => self.clock.store(c.id, c.seq, c.pos),
            None => self.clock.store(0, 0, 0),
        }
    }

    /// Test pump support: whether `n` frames can render without an underrun.
    pub fn ready_for(&mut self, n: usize) -> bool {
        self.drain_commands();
        self.core.ready_for(n)
    }
}

/// Which output to open.
#[derive(Debug, Clone, PartialEq)]
pub enum OutputTarget {
    /// The system default device (follows default-device changes).
    Default,
    /// A specific cpal device id (as listed by [`list_output_devices`]).
    Device(String),
    /// No device: render at real-time pace (times `speed`) into nothing.
    Null { rate: u32, speed: f64 },
}

impl OutputTarget {
    pub fn from_device_id(id: &str) -> Self {
        if id.is_empty() || id == "default" { OutputTarget::Default } else { OutputTarget::Device(id.to_string()) }
    }
}

/// Why the output needs rebuilding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutputFault {
    /// The device went away or the default device changed.
    Lost(String),
}

enum Ctl {
    Suspend(bool),
    Shutdown,
}

/// A running output thread.
pub struct OutputHandle {
    pub rate: u32,
    pub label: String,
    /// The device actually opened ("default" when following the system default).
    pub device_id: String,
    ctl: Sender<Ctl>,
    thread: Option<JoinHandle<()>>,
    suspended: bool,
}

impl OutputHandle {
    /// Pauses/resumes the device stream (saves power and lets the system sleep while paused).
    pub fn suspend(&mut self, on: bool) {
        if self.suspended != on {
            self.suspended = on;
            let _ = self.ctl.send(Ctl::Suspend(on));
        }
    }
}

impl Drop for OutputHandle {
    fn drop(&mut self) {
        let _ = self.ctl.send(Ctl::Shutdown);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Lists output devices, the system default first (`device_id = "default"`).
pub fn list_output_devices() -> Vec<OutputDevice> {
    let host = cpal::default_host();
    let mut out = Vec::new();
    let default_name = host.default_output_device().and_then(|d| d.description().ok()).map(|d| d.name().to_string());
    out.push(OutputDevice {
        device_id: "default".into(),
        label: match default_name {
            Some(n) => format!("System default ({n})"),
            None => "System default".into(),
        },
    });
    if let Ok(devs) = host.output_devices() {
        for d in devs {
            let Ok(id) = d.id() else { continue };
            let label = d.description().map(|x| x.name().to_string()).unwrap_or_else(|_| "Output device".into());
            out.push(OutputDevice { device_id: id.to_string(), label });
        }
    }
    out
}

type Opened = Result<(RendererLink, u32, String, String), String>;

/// Opens `target` and starts rendering. Falls back to the default device when a specific one is
/// missing (the error says so), and to a null sink when there is no device at all.
pub fn open_output(
    target: OutputTarget,
    force_mute: bool,
    on_fault: Arc<dyn Fn(OutputFault) + Send + Sync>,
) -> Result<(OutputHandle, RendererLink, Option<String>), String> {
    let mut warning = None;
    let first = start_thread(target.clone(), force_mute, on_fault.clone());
    let (handle, link) = match first {
        Ok(x) => x,
        Err(e) if matches!(target, OutputTarget::Device(_)) => {
            warning = Some(format!("Output device: {e}"));
            match start_thread(OutputTarget::Default, force_mute, on_fault.clone()) {
                Ok(x) => x,
                Err(_) => start_thread(OutputTarget::Null { rate: 48000, speed: 1.0 }, force_mute, on_fault)?,
            }
        }
        Err(e) if target == OutputTarget::Default => {
            tracing::warn!("no audio output ({e}); rendering into a null sink");
            warning = Some(format!("Output device: {e}"));
            start_thread(OutputTarget::Null { rate: 48000, speed: 1.0 }, force_mute, on_fault)?
        }
        Err(e) => return Err(e),
    };
    Ok((handle, link, warning))
}

fn start_thread(
    target: OutputTarget,
    force_mute: bool,
    on_fault: Arc<dyn Fn(OutputFault) + Send + Sync>,
) -> Result<(OutputHandle, RendererLink), String> {
    let (ctl_tx, ctl_rx) = bounded::<Ctl>(16);
    let (ready_tx, ready_rx) = bounded::<Opened>(1);
    let thread = std::thread::Builder::new()
        .name("valence-output".into())
        .spawn(move || match target {
            OutputTarget::Null { rate, speed } => run_null(rate, speed, force_mute, ctl_rx, ready_tx),
            t => run_cpal(t, force_mute, ctl_rx, ready_tx, on_fault),
        })
        .map_err(|e| e.to_string())?;
    match ready_rx.recv_timeout(Duration::from_secs(10)) {
        Ok(Ok((link, rate, label, device_id))) => {
            Ok((OutputHandle { rate, label, device_id, ctl: ctl_tx, thread: Some(thread), suspended: false }, link))
        }
        Ok(Err(e)) => {
            let _ = thread.join();
            Err(e)
        }
        Err(_) => Err("audio device did not respond".into()),
    }
}

fn run_null(rate: u32, speed: f64, force_mute: bool, ctl: Receiver<Ctl>, ready: Sender<Opened>) {
    let (mut renderer, link) = Renderer::new(rate, force_mute);
    if ready.send(Ok((link, rate, "No output".into(), "null".into()))).is_err() {
        return;
    }
    let block = (rate as usize / 100).max(64);
    let mut l = vec![0f32; block];
    let mut r = vec![0f32; block];
    let period = Duration::from_secs_f64(block as f64 / rate as f64 / speed.max(0.01));
    let mut next = Instant::now();
    let mut suspended = false;
    loop {
        let msg = if suspended {
            ctl.recv().map_err(|_| RecvTimeoutError::Disconnected)
        } else {
            ctl.recv_timeout(next.saturating_duration_since(Instant::now()))
        };
        match msg {
            Ok(Ctl::Shutdown) | Err(RecvTimeoutError::Disconnected) => return,
            Ok(Ctl::Suspend(s)) => {
                suspended = s;
                next = Instant::now();
                continue;
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
        if Instant::now() < next {
            continue;
        }
        renderer.render_stereo(&mut l, &mut r);
        next += period;
        // after a long stall don't try to catch up in a burst
        if Instant::now() > next + period * 10 {
            next = Instant::now();
        }
    }
}

fn pick_device(host: &cpal::Host, target: &OutputTarget) -> Result<(cpal::Device, String), String> {
    match target {
        OutputTarget::Device(id) => {
            let parsed = cpal::DeviceId::from_str(id).map_err(|_| "Unavailable device".to_string())?;
            let d = host.device_by_id(&parsed).ok_or_else(|| "Unavailable device".to_string())?;
            Ok((d, id.clone()))
        }
        _ => host.default_output_device().map(|d| (d, "default".to_string())).ok_or_else(|| "no output device".to_string()),
    }
}

fn run_cpal(
    target: OutputTarget,
    force_mute: bool,
    ctl: Receiver<Ctl>,
    ready: Sender<Opened>,
    on_fault: Arc<dyn Fn(OutputFault) + Send + Sync>,
) {
    let host = cpal::default_host();
    let (device, device_id) = match pick_device(&host, &target) {
        Ok(d) => d,
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    let label = device.description().map(|d| d.name().to_string()).unwrap_or_else(|_| "Output device".into());
    let config = match device.default_output_config() {
        Ok(c) => c,
        Err(e) => {
            let _ = ready.send(Err(e.to_string()));
            return;
        }
    };
    let rate = config.sample_rate();
    let channels = config.channels() as usize;
    let format = config.sample_format();
    let stream_config: cpal::StreamConfig = config.into();
    let (renderer, link) = Renderer::new(rate, force_mute);
    // One fault report per stream: cpal may repeat the error while the device is gone.
    let faulted = Arc::new(AtomicBool::new(false));
    let err_fn = {
        let faulted = faulted.clone();
        move |e: cpal::Error| {
            let msg = e.to_string();
            match e.kind() {
                cpal::ErrorKind::Xrun | cpal::ErrorKind::RealtimeDenied => tracing::debug!("audio output: {msg}"),
                _ => {
                    if !faulted.swap(true, Ordering::SeqCst) {
                        tracing::info!("audio output lost: {msg}");
                        on_fault(OutputFault::Lost(msg));
                    }
                }
            }
        }
    };
    let stream = match format {
        SampleFormat::F32 => build::<f32>(&device, stream_config, channels, renderer, err_fn),
        SampleFormat::I16 => build::<i16>(&device, stream_config, channels, renderer, err_fn),
        SampleFormat::I32 => build::<i32>(&device, stream_config, channels, renderer, err_fn),
        SampleFormat::U16 => build::<u16>(&device, stream_config, channels, renderer, err_fn),
        SampleFormat::F64 => build::<f64>(&device, stream_config, channels, renderer, err_fn),
        other => Err(format!("unsupported sample format {other}")),
    };
    let stream = match stream {
        Ok(s) => s,
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    if let Err(e) = stream.play() {
        let _ = ready.send(Err(e.to_string()));
        return;
    }
    if ready.send(Ok((link, rate, label, device_id))).is_err() {
        return;
    }
    while let Ok(c) = ctl.recv() {
        match c {
            Ctl::Suspend(true) => {
                let _ = stream.pause();
            }
            Ctl::Suspend(false) => {
                let _ = stream.play();
            }
            Ctl::Shutdown => break,
        }
    }
    drop(stream);
}

fn build<T: SizedSample + FromSample<f32> + Send + 'static>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    channels: usize,
    mut renderer: Renderer,
    err_fn: impl FnMut(cpal::Error) + Send + 'static,
) -> Result<cpal::Stream, String> {
    device
        .build_output_stream::<T, _, _>(config, move |data: &mut [T], _| renderer.render_interleaved(data, channels), err_fn, None)
        .map_err(|e| e.to_string())
}

/// Whether the system has any output device right now.
pub fn has_output_device() -> bool {
    cpal::default_host().default_output_device().is_some()
}
