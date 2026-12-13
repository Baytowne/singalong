use crate::dsp::VocalChain;
use crate::params::{AtomicParams, VocalParams};
use crate::resample::ClockBridge;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, Device, SampleFormat, Stream, StreamConfig, SupportedStreamConfig};
use rtrb::RingBuffer;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum EngineError {
    #[error("no audio input device found")]
    NoInputDevice,
    #[error("no audio output device found")]
    NoOutputDevice,
    #[error("device not found: {0}")]
    DeviceNotFound(String),
    #[error("audio device configuration error: {0}")]
    Config(String),
    #[error("audio stream error: {0}")]
    Stream(String),
    #[error("audio engine thread unavailable")]
    ControlDisconnected,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioDeviceInfo {
    pub name: String,
    pub is_default: bool,
    pub sample_rate: u32,
    pub channels: u16,
    pub likely_bluetooth: bool,
    pub likely_speakers: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceInventory {
    pub inputs: Vec<AudioDeviceInfo>,
    pub outputs: Vec<AudioDeviceInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineStatus {
    pub running: bool,
    pub input_device: Option<String>,
    pub output_device: Option<String>,
    pub input_sample_rate: u32,
    pub output_sample_rate: u32,
    pub likely_bluetooth: bool,
    pub likely_speakers: bool,
    pub last_error: Option<String>,
}

impl Default for EngineStatus {
    fn default() -> Self {
        Self {
            running: false,
            input_device: None,
            output_device: None,
            input_sample_rate: 48_000,
            output_sample_rate: 48_000,
            likely_bluetooth: false,
            likely_speakers: false,
            last_error: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeterSnapshot {
    pub running: bool,
    /// Input peak level in linear 0.0..=1.0
    pub input_peak: f32,
    /// Output peak level in linear 0.0..=1.0
    pub output_peak: f32,
    /// Input RMS level in dBFS (-60.0..=0.0)
    pub input_db: f32,
    /// Output RMS level in dBFS (-60.0..=0.0)
    pub output_db: f32,
    /// True if safety limiter engaged since last snapshot
    pub clipped: bool,
    /// Measured software buffer + callback round-trip latency in ms
    pub latency_ms: f32,
    /// Compressor gain reduction in dB
    pub gain_reduction_db: f32,
    pub underruns: u64,
    pub overruns: u64,
}

struct AtomicTelemetry {
    running: AtomicBool,
    input_peak: AtomicU32,
    output_peak: AtomicU32,
    input_rms: AtomicU32,
    output_rms: AtomicU32,
    clipped: AtomicBool,
    gain_reduction_db: AtomicU32,
    in_callback_frames: AtomicU32,
    out_callback_frames: AtomicU32,
    buffer_fill_samples: AtomicU32,
    in_sample_rate: AtomicU32,
    out_sample_rate: AtomicU32,
    underruns: AtomicU64,
    overruns: AtomicU64,
}

impl AtomicTelemetry {
    fn new() -> Self {
        Self {
            running: AtomicBool::new(false),
            input_peak: AtomicU32::new(0.0_f32.to_bits()),
            output_peak: AtomicU32::new(0.0_f32.to_bits()),
            input_rms: AtomicU32::new(0.0_f32.to_bits()),
            output_rms: AtomicU32::new(0.0_f32.to_bits()),
            clipped: AtomicBool::new(false),
            gain_reduction_db: AtomicU32::new(0.0_f32.to_bits()),
            in_callback_frames: AtomicU32::new(0),
            out_callback_frames: AtomicU32::new(0),
            buffer_fill_samples: AtomicU32::new(0),
            in_sample_rate: AtomicU32::new(48_000),
            out_sample_rate: AtomicU32::new(48_000),
            underruns: AtomicU64::new(0),
            overruns: AtomicU64::new(0),
        }
    }

    fn reset_live(&self) {
        self.input_peak.store(0.0_f32.to_bits(), Ordering::Relaxed);
        self.output_peak.store(0.0_f32.to_bits(), Ordering::Relaxed);
        self.input_rms.store(0.0_f32.to_bits(), Ordering::Relaxed);
        self.output_rms.store(0.0_f32.to_bits(), Ordering::Relaxed);
        self.clipped.store(false, Ordering::Relaxed);
        self.gain_reduction_db
            .store(0.0_f32.to_bits(), Ordering::Relaxed);
        self.in_callback_frames.store(0, Ordering::Relaxed);
        self.out_callback_frames.store(0, Ordering::Relaxed);
        self.buffer_fill_samples.store(0, Ordering::Relaxed);
        self.underruns.store(0, Ordering::Relaxed);
        self.overruns.store(0, Ordering::Relaxed);
    }

    fn take_snapshot(&self) -> MeterSnapshot {
        let running = self.running.load(Ordering::Relaxed);
        if !running {
            return MeterSnapshot {
                running: false,
                input_peak: 0.0,
                output_peak: 0.0,
                input_db: -60.0,
                output_db: -60.0,
                clipped: false,
                latency_ms: 0.0,
                gain_reduction_db: 0.0,
                underruns: 0,
                overruns: 0,
            };
        }

        let in_peak = f32::from_bits(self.input_peak.swap(0.0_f32.to_bits(), Ordering::Relaxed));
        let out_peak = f32::from_bits(self.output_peak.swap(0.0_f32.to_bits(), Ordering::Relaxed));
        let in_rms = f32::from_bits(self.input_rms.load(Ordering::Relaxed));
        let out_rms = f32::from_bits(self.output_rms.load(Ordering::Relaxed));
        let clipped = self.clipped.swap(false, Ordering::Relaxed);
        let gr = f32::from_bits(self.gain_reduction_db.load(Ordering::Relaxed));

        let in_sr = self.in_sample_rate.load(Ordering::Relaxed).max(8000) as f32;
        let out_sr = self.out_sample_rate.load(Ordering::Relaxed).max(8000) as f32;
        let in_frames = self.in_callback_frames.load(Ordering::Relaxed) as f32;
        let out_frames = self.out_callback_frames.load(Ordering::Relaxed) as f32;
        let fill = self.buffer_fill_samples.load(Ordering::Relaxed) as f32;

        let latency_ms = ((in_frames + fill) / in_sr + out_frames / out_sr) * 1000.0;

        MeterSnapshot {
            running: true,
            input_peak: in_peak.clamp(0.0, 1.0),
            output_peak: out_peak.clamp(0.0, 1.0),
            input_db: linear_to_db(in_rms.max(in_peak * 0.5)),
            output_db: linear_to_db(out_rms.max(out_peak * 0.5)),
            clipped,
            latency_ms,
            gain_reduction_db: gr,
            underruns: self.underruns.load(Ordering::Relaxed),
            overruns: self.overruns.load(Ordering::Relaxed),
        }
    }
}

enum ControlMsg {
    ListDevices(mpsc::Sender<Result<DeviceInventory, EngineError>>),
    Start {
        input_name: Option<String>,
        output_name: Option<String>,
        reply: mpsc::Sender<Result<EngineStatus, EngineError>>,
    },
    Stop(mpsc::Sender<EngineStatus>),
    Shutdown,
}

struct ActiveStreams {
    _input: Stream,
    _output: Stream,
}

/// Thread-safe controller for the real-time Rust vocal monitoring engine.
pub struct AudioEngine {
    tx: Mutex<mpsc::Sender<ControlMsg>>,
    params: Arc<AtomicParams>,
    telemetry: Arc<AtomicTelemetry>,
    status: Arc<Mutex<EngineStatus>>,
    worker: Option<JoinHandle<()>>,
}

impl AudioEngine {
    pub fn new() -> Self {
        let params = Arc::new(AtomicParams::new(VocalParams::default()));
        let telemetry = Arc::new(AtomicTelemetry::new());
        let status = Arc::new(Mutex::new(EngineStatus::default()));
        let (tx, rx) = mpsc::channel::<ControlMsg>();

        let t_params = Arc::clone(&params);
        let t_tel = Arc::clone(&telemetry);
        let t_status = Arc::clone(&status);

        let worker = thread::Builder::new()
            .name("singalong-audio-ctl".to_string())
            .spawn(move || {
                supervisor_loop(rx, t_params, t_tel, t_status);
            })
            .expect("failed to spawn audio supervisor thread");

        Self {
            tx: Mutex::new(tx),
            params,
            telemetry,
            status,
            worker: Some(worker),
        }
    }

    pub fn list_devices(&self) -> Result<DeviceInventory, EngineError> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx
            .lock()
            .unwrap()
            .send(ControlMsg::ListDevices(reply_tx))
            .map_err(|_| EngineError::ControlDisconnected)?;
        reply_rx
            .recv()
            .map_err(|_| EngineError::ControlDisconnected)?
    }

    pub fn start(
        &self,
        input_name: Option<String>,
        output_name: Option<String>,
    ) -> Result<EngineStatus, EngineError> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx
            .lock()
            .unwrap()
            .send(ControlMsg::Start {
                input_name,
                output_name,
                reply: reply_tx,
            })
            .map_err(|_| EngineError::ControlDisconnected)?;
        reply_rx
            .recv()
            .map_err(|_| EngineError::ControlDisconnected)?
    }

    pub fn stop(&self) -> EngineStatus {
        let (reply_tx, reply_rx) = mpsc::channel();
        if self
            .tx
            .lock()
            .unwrap()
            .send(ControlMsg::Stop(reply_tx))
            .is_ok()
        {
            if let Ok(st) = reply_rx.recv() {
                return st;
            }
        }
        self.status()
    }

    pub fn set_params(&self, params: VocalParams) -> VocalParams {
        let clamped = params.clamped();
        self.params.store(clamped);
        clamped
    }

    pub fn get_params(&self) -> VocalParams {
        self.params.load()
    }

    pub fn status(&self) -> EngineStatus {
        self.status.lock().unwrap().clone()
    }

    pub fn meter_snapshot(&self) -> MeterSnapshot {
        self.telemetry.take_snapshot()
    }
}

impl Default for AudioEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        if let Ok(tx) = self.tx.lock() {
            let _ = tx.send(ControlMsg::Shutdown);
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn supervisor_loop(
    rx: mpsc::Receiver<ControlMsg>,
    params: Arc<AtomicParams>,
    telemetry: Arc<AtomicTelemetry>,
    status: Arc<Mutex<EngineStatus>>,
) {
    let mut active: Option<ActiveStreams> = None;

    while let Ok(msg) = rx.recv() {
        match msg {
            ControlMsg::ListDevices(reply) => {
                let _ = reply.send(enumerate_devices());
            }
            ControlMsg::Start {
                input_name,
                output_name,
                reply,
            } => {
                // Drop any previous streams before opening new ones.
                drop(active.take());
                telemetry.running.store(false, Ordering::Relaxed);
                telemetry.reset_live();

                match build_streams(
                    input_name.as_deref(),
                    output_name.as_deref(),
                    Arc::clone(&params),
                    Arc::clone(&telemetry),
                    Arc::clone(&status),
                ) {
                    Ok((streams, new_status)) => {
                        *status.lock().unwrap() = new_status.clone();
                        telemetry.running.store(true, Ordering::Relaxed);
                        active = Some(streams);
                        let _ = reply.send(Ok(new_status));
                    }
                    Err(err) => {
                        let mut st = status.lock().unwrap();
                        st.running = false;
                        st.last_error = Some(err.to_string());
                        let _ = reply.send(Err(err));
                    }
                }
            }
            ControlMsg::Stop(reply) => {
                drop(active.take());
                telemetry.running.store(false, Ordering::Relaxed);
                telemetry.reset_live();
                let mut st = status.lock().unwrap();
                st.running = false;
                st.last_error = None;
                let _ = reply.send(st.clone());
            }
            ControlMsg::Shutdown => {
                drop(active.take());
                telemetry.running.store(false, Ordering::Relaxed);
                break;
            }
        }
    }
}

pub fn enumerate_devices() -> Result<DeviceInventory, EngineError> {
    let host = cpal::default_host();
    let default_in_name = host
        .default_input_device()
        .and_then(|d| d.name().ok());
    let default_out_name = host
        .default_output_device()
        .and_then(|d| d.name().ok());

    let mut inputs = Vec::new();
    if let Ok(devs) = host.input_devices() {
        for dev in devs {
            if let Ok(name) = dev.name() {
                if let Ok(cfg) = dev.default_input_config() {
                    let is_default = default_in_name.as_deref() == Some(name.as_str());
                    inputs.push(AudioDeviceInfo {
                        likely_bluetooth: looks_like_bluetooth(&name),
                        likely_speakers: false,
                        name,
                        is_default,
                        sample_rate: cfg.sample_rate().0,
                        channels: cfg.channels(),
                    });
                }
            }
        }
    }

    let mut outputs = Vec::new();
    if let Ok(devs) = host.output_devices() {
        for dev in devs {
            if let Ok(name) = dev.name() {
                if let Ok(cfg) = dev.default_output_config() {
                    let is_default = default_out_name.as_deref() == Some(name.as_str());
                    outputs.push(AudioDeviceInfo {
                        likely_bluetooth: looks_like_bluetooth(&name),
                        likely_speakers: looks_like_speakers(&name),
                        name,
                        is_default,
                        sample_rate: cfg.sample_rate().0,
                        channels: cfg.channels(),
                    });
                }
            }
        }
    }

    // Put default device first so UI feels immediate.
    inputs.sort_by(|a, b| b.is_default.cmp(&a.is_default).then(a.name.cmp(&b.name)));
    outputs.sort_by(|a, b| b.is_default.cmp(&a.is_default).then(a.name.cmp(&b.name)));

    Ok(DeviceInventory { inputs, outputs })
}

fn find_input_device(host: &cpal::Host, name: Option<&str>) -> Result<Device, EngineError> {
    if let Some(wanted) = name.filter(|s| !s.trim().is_empty()) {
        if let Ok(devs) = host.input_devices() {
            for dev in devs {
                if dev.name().ok().as_deref() == Some(wanted) {
                    return Ok(dev);
                }
            }
        }
        return Err(EngineError::DeviceNotFound(wanted.to_string()));
    }
    host.default_input_device()
        .ok_or(EngineError::NoInputDevice)
}

fn find_output_device(host: &cpal::Host, name: Option<&str>) -> Result<Device, EngineError> {
    if let Some(wanted) = name.filter(|s| !s.trim().is_empty()) {
        if let Ok(devs) = host.output_devices() {
            for dev in devs {
                if dev.name().ok().as_deref() == Some(wanted) {
                    return Ok(dev);
                }
            }
        }
        return Err(EngineError::DeviceNotFound(wanted.to_string()));
    }
    host.default_output_device()
        .ok_or(EngineError::NoOutputDevice)
}

fn pick_low_latency_config(supported: &SupportedStreamConfig) -> StreamConfig {
    let mut cfg: StreamConfig = supported.clone().into();
    // Aim for ~5.3ms at 48kHz (256 frames) if the driver advertises fixed buffer support.
    let desired = ((cfg.sample_rate.0 as f32) * 0.0053).round() as u32;
    if let cpal::SupportedBufferSize::Range { min, max } = supported.buffer_size() {
        let clamped = desired.clamp(*min, *max);
        if clamped > 0 {
            cfg.buffer_size = BufferSize::Fixed(clamped);
        }
    }
    cfg
}

fn build_streams(
    input_name: Option<&str>,
    output_name: Option<&str>,
    params: Arc<AtomicParams>,
    telemetry: Arc<AtomicTelemetry>,
    status: Arc<Mutex<EngineStatus>>,
) -> Result<(ActiveStreams, EngineStatus), EngineError> {
    let host = cpal::default_host();
    let in_dev = find_input_device(&host, input_name)?;
    let out_dev = find_output_device(&host, output_name)?;

    let in_resolved_name = in_dev.name().unwrap_or_else(|_| "Microphone".to_string());
    let out_resolved_name = out_dev.name().unwrap_or_else(|_| "Headphones".to_string());

    let in_supported = in_dev
        .default_input_config()
        .map_err(|e| EngineError::Config(e.to_string()))?;
    let out_supported = out_dev
        .default_output_config()
        .map_err(|e| EngineError::Config(e.to_string()))?;

    let in_rate = in_supported.sample_rate().0;
    let out_rate = out_supported.sample_rate().0;
    let in_channels = in_supported.channels() as usize;
    let out_channels = out_supported.channels() as usize;

    telemetry.in_sample_rate.store(in_rate, Ordering::Relaxed);
    telemetry.out_sample_rate.store(out_rate, Ordering::Relaxed);

    // Lock-free SPSC ring buffer (~170ms capacity at 48kHz, target fill ~6ms).
    let ring_capacity = ((in_rate as usize) / 6).max(4096);
    let target_fill = ((in_rate as usize) / 160).clamp(128, 384);
    let (mut producer, mut consumer) = RingBuffer::<f32>::new(ring_capacity);

    let in_cfg_low = pick_low_latency_config(&in_supported);
    let in_cfg_default: StreamConfig = in_supported.clone().into();
    let out_cfg_low = pick_low_latency_config(&out_supported);
    let out_cfg_default: StreamConfig = out_supported.clone().into();

    // Build input stream (try fixed low-latency buffer first, fall back to driver default).
    let in_tel = Arc::clone(&telemetry);
    let in_status_err = Arc::clone(&status);
    let err_in = move |err: cpal::StreamError| {
        if let Ok(mut st) = in_status_err.lock() {
            st.last_error = Some(format!("input stream error: {err}"));
        }
    };

    let build_in = |cfg: &StreamConfig,
                    fmt: SampleFormat,
                    prod: rtrb::Producer<f32>|
     -> Result<Stream, cpal::BuildStreamError> {
        let mut prod = prod;
        let tel = Arc::clone(&in_tel);
        let err_cb = err_in.clone();
        match fmt {
            SampleFormat::F32 => in_dev.build_input_stream(
                cfg,
                move |data: &[f32], _| {
                    push_input_block(data, in_channels, |s| s, &mut prod, &tel);
                },
                err_cb,
                None,
            ),
            SampleFormat::I16 => in_dev.build_input_stream(
                cfg,
                move |data: &[i16], _| {
                    push_input_block(
                        data,
                        in_channels,
                        |s| (s as f32) / (i16::MAX as f32),
                        &mut prod,
                        &tel,
                    );
                },
                err_cb,
                None,
            ),
            SampleFormat::U16 => in_dev.build_input_stream(
                cfg,
                move |data: &[u16], _| {
                    push_input_block(
                        data,
                        in_channels,
                        |s| ((s as f32) / (u16::MAX as f32)) * 2.0 - 1.0,
                        &mut prod,
                        &tel,
                    );
                },
                err_cb,
                None,
            ),
            _ => in_dev.build_input_stream(
                cfg,
                move |data: &[f32], _| {
                    push_input_block(data, in_channels, |s| s, &mut prod, &tel);
                },
                err_cb,
                None,
            ),
        }
    };

    // Since `producer` moves into the closure, attempt low-latency only when supported;
    // on Windows WASAPI Shared Mode, `Default` is typically already 10ms and guaranteed supported,
    // while `Fixed` works if the driver range accepts it. Rebuild ring if low-latency fails.
    let in_stream = match build_in(&in_cfg_low, in_supported.sample_format(), producer) {
        Ok(s) => s,
        Err(_) => {
            let (p2, c2) = RingBuffer::<f32>::new(ring_capacity);
            producer = p2;
            consumer = c2;
            build_in(&in_cfg_default, in_supported.sample_format(), producer)
                .map_err(|e| EngineError::Stream(format!("input: {e}")))?
        }
    };

    let out_tel = Arc::clone(&telemetry);
    let out_params = Arc::clone(&params);
    let out_status_err = Arc::clone(&status);
    let err_out = move |err: cpal::StreamError| {
        if let Ok(mut st) = out_status_err.lock() {
            st.last_error = Some(format!("output stream error: {err}"));
        }
    };

    let initial_params = out_params.load();
    let chain = VocalChain::new(out_rate as f32, initial_params);
    let bridge = ClockBridge::new(in_rate, out_rate, target_fill);

    // Wrap mutable DSP state in Option inside a small holder so fallback can recover it cleanly
    // if `Fixed` buffer size is rejected by the output device.
    struct OutState {
        consumer: rtrb::Consumer<f32>,
        chain: VocalChain,
        bridge: ClockBridge,
    }

    let state_slot = Arc::new(Mutex::new(Some(OutState {
        consumer,
        chain,
        bridge,
    })));

    let build_out = |cfg: &StreamConfig, fmt: SampleFormat| -> Result<Stream, cpal::BuildStreamError> {
        let mut st = state_slot.lock().unwrap().take().expect("out state present");
        let tel = Arc::clone(&out_tel);
        let p = Arc::clone(&out_params);
        let err_cb = err_out.clone();
        let slot_restore = Arc::clone(&state_slot);

        let res = match fmt {
            SampleFormat::F32 => out_dev.build_output_stream(
                cfg,
                move |data: &mut [f32], _| {
                    render_output_block(
                        data,
                        out_channels,
                        |s| s,
                        &mut st.consumer,
                        &mut st.bridge,
                        &mut st.chain,
                        &p,
                        &tel,
                    );
                },
                err_cb,
                None,
            ),
            SampleFormat::I16 => out_dev.build_output_stream(
                cfg,
                move |data: &mut [i16], _| {
                    render_output_block(
                        data,
                        out_channels,
                        |s| (s.clamp(-1.0, 1.0) * (i16::MAX as f32)) as i16,
                        &mut st.consumer,
                        &mut st.bridge,
                        &mut st.chain,
                        &p,
                        &tel,
                    );
                },
                err_cb,
                None,
            ),
            SampleFormat::U16 => out_dev.build_output_stream(
                cfg,
                move |data: &mut [u16], _| {
                    render_output_block(
                        data,
                        out_channels,
                        |s| (((s.clamp(-1.0, 1.0) + 1.0) * 0.5) * (u16::MAX as f32)) as u16,
                        &mut st.consumer,
                        &mut st.bridge,
                        &mut st.chain,
                        &p,
                        &tel,
                    );
                },
                err_cb,
                None,
            ),
            _ => out_dev.build_output_stream(
                cfg,
                move |data: &mut [f32], _| {
                    render_output_block(
                        data,
                        out_channels,
                        |s| s,
                        &mut st.consumer,
                        &mut st.bridge,
                        &mut st.chain,
                        &p,
                        &tel,
                    );
                },
                err_cb,
                None,
            ),
        };

        if res.is_err() {
            // Re-build clean consumer won't be needed if we only try default when fixed fails;
            // restore a fresh VocalChain if needed on fallback below.
            drop(slot_restore);
        }
        res
    };

    // Prefer driver default on WASAPI shared mode if fixed fails; try low-latency config first
    // only when the supported range explicitly differs from default.
    let out_stream = if matches!(out_cfg_low.buffer_size, BufferSize::Fixed(_)) {
        match build_out(&out_cfg_low, out_supported.sample_format()) {
            Ok(s) => s,
            Err(_) => {
                // Rebuild streams cleanly with driver-default buffer sizes.
                return build_streams_default_buffers(
                    in_dev,
                    out_dev,
                    in_resolved_name,
                    out_resolved_name,
                    in_supported,
                    out_supported,
                    params,
                    telemetry,
                    status,
                );
            }
        }
    } else {
        build_out(&out_cfg_default, out_supported.sample_format())
            .map_err(|e| EngineError::Stream(format!("output: {e}")))?
    };

    in_stream
        .play()
        .map_err(|e| EngineError::Stream(format!("failed to start mic stream: {e}")))?;
    out_stream
        .play()
        .map_err(|e| EngineError::Stream(format!("failed to start output stream: {e}")))?;

    let new_status = EngineStatus {
        running: true,
        likely_bluetooth: looks_like_bluetooth(&out_resolved_name)
            || looks_like_bluetooth(&in_resolved_name),
        likely_speakers: looks_like_speakers(&out_resolved_name),
        input_device: Some(in_resolved_name),
        output_device: Some(out_resolved_name),
        input_sample_rate: in_rate,
        output_sample_rate: out_rate,
        last_error: None,
    };

    Ok((
        ActiveStreams {
            _input: in_stream,
            _output: out_stream,
        },
        new_status,
    ))
}

#[allow(clippy::too_many_arguments)]
fn build_streams_default_buffers(
    in_dev: Device,
    out_dev: Device,
    in_resolved_name: String,
    out_resolved_name: String,
    in_supported: SupportedStreamConfig,
    out_supported: SupportedStreamConfig,
    params: Arc<AtomicParams>,
    telemetry: Arc<AtomicTelemetry>,
    status: Arc<Mutex<EngineStatus>>,
) -> Result<(ActiveStreams, EngineStatus), EngineError> {
    let in_rate = in_supported.sample_rate().0;
    let out_rate = out_supported.sample_rate().0;
    let in_channels = in_supported.channels() as usize;
    let out_channels = out_supported.channels() as usize;

    let ring_capacity = ((in_rate as usize) / 6).max(4096);
    let target_fill = ((in_rate as usize) / 160).clamp(128, 384);
    let (mut producer, mut consumer) = RingBuffer::<f32>::new(ring_capacity);

    let in_cfg: StreamConfig = in_supported.clone().into();
    let out_cfg: StreamConfig = out_supported.clone().into();

    let in_tel = Arc::clone(&telemetry);
    let in_err_st = Arc::clone(&status);
    let err_in = move |err: cpal::StreamError| {
        if let Ok(mut st) = in_err_st.lock() {
            st.last_error = Some(format!("input stream error: {err}"));
        }
    };

    let in_stream = match in_supported.sample_format() {
        SampleFormat::I16 => in_dev.build_input_stream(
            &in_cfg,
            move |data: &[i16], _| {
                push_input_block(
                    data,
                    in_channels,
                    |s| (s as f32) / (i16::MAX as f32),
                    &mut producer,
                    &in_tel,
                );
            },
            err_in,
            None,
        ),
        SampleFormat::U16 => in_dev.build_input_stream(
            &in_cfg,
            move |data: &[u16], _| {
                push_input_block(
                    data,
                    in_channels,
                    |s| ((s as f32) / (u16::MAX as f32)) * 2.0 - 1.0,
                    &mut producer,
                    &in_tel,
                );
            },
            err_in,
            None,
        ),
        _ => in_dev.build_input_stream(
            &in_cfg,
            move |data: &[f32], _| {
                push_input_block(data, in_channels, |s| s, &mut producer, &in_tel);
            },
            err_in,
            None,
        ),
    }
    .map_err(|e| EngineError::Stream(format!("input: {e}")))?;

    let out_tel = Arc::clone(&telemetry);
    let out_params = Arc::clone(&params);
    let out_err_st = Arc::clone(&status);
    let err_out = move |err: cpal::StreamError| {
        if let Ok(mut st) = out_err_st.lock() {
            st.last_error = Some(format!("output stream error: {err}"));
        }
    };

    let mut chain = VocalChain::new(out_rate as f32, out_params.load());
    let mut bridge = ClockBridge::new(in_rate, out_rate, target_fill);

    let out_stream = match out_supported.sample_format() {
        SampleFormat::I16 => out_dev.build_output_stream(
            &out_cfg,
            move |data: &mut [i16], _| {
                render_output_block(
                    data,
                    out_channels,
                    |s| (s.clamp(-1.0, 1.0) * (i16::MAX as f32)) as i16,
                    &mut consumer,
                    &mut bridge,
                    &mut chain,
                    &out_params,
                    &out_tel,
                );
            },
            err_out,
            None,
        ),
        SampleFormat::U16 => out_dev.build_output_stream(
            &out_cfg,
            move |data: &mut [u16], _| {
                render_output_block(
                    data,
                    out_channels,
                    |s| (((s.clamp(-1.0, 1.0) + 1.0) * 0.5) * (u16::MAX as f32)) as u16,
                    &mut consumer,
                    &mut bridge,
                    &mut chain,
                    &out_params,
                    &out_tel,
                );
            },
            err_out,
            None,
        ),
        _ => out_dev.build_output_stream(
            &out_cfg,
            move |data: &mut [f32], _| {
                render_output_block(
                    data,
                    out_channels,
                    |s| s,
                    &mut consumer,
                    &mut bridge,
                    &mut chain,
                    &out_params,
                    &out_tel,
                );
            },
            err_out,
            None,
        ),
    }
    .map_err(|e| EngineError::Stream(format!("output: {e}")))?;

    in_stream
        .play()
        .map_err(|e| EngineError::Stream(format!("failed to start mic stream: {e}")))?;
    out_stream
        .play()
        .map_err(|e| EngineError::Stream(format!("failed to start output stream: {e}")))?;

    let new_status = EngineStatus {
        running: true,
        likely_bluetooth: looks_like_bluetooth(&out_resolved_name)
            || looks_like_bluetooth(&in_resolved_name),
        likely_speakers: looks_like_speakers(&out_resolved_name),
        input_device: Some(in_resolved_name),
        output_device: Some(out_resolved_name),
        input_sample_rate: in_rate,
        output_sample_rate: out_rate,
        last_error: None,
    };

    Ok((
        ActiveStreams {
            _input: in_stream,
            _output: out_stream,
        },
        new_status,
    ))
}

#[inline]
fn push_input_block<T: Copy, F: Fn(T) -> f32>(
    data: &[T],
    channels: usize,
    to_f32: F,
    producer: &mut rtrb::Producer<f32>,
    telemetry: &AtomicTelemetry,
) {
    let ch = channels.max(1);
    let frames = data.len() / ch;
    telemetry
        .in_callback_frames
        .store(frames as u32, Ordering::Relaxed);

    let mut peak = 0.0_f32;
    let mut sum_sq = 0.0_f32;
    let mut overruns = 0u64;

    for frame in data.chunks_exact(ch) {
        let mono = if ch == 1 {
            to_f32(frame[0])
        } else {
            // Sum L+R cleanly (handles dual-mono USB mics and single-channel audio interfaces).
            let l = to_f32(frame[0]);
            let r = to_f32(frame[1]);
            if r.abs() < 1e-6 && l.abs() > 1e-5 {
                l
            } else if l.abs() < 1e-6 && r.abs() > 1e-5 {
                r
            } else {
                0.5 * (l + r)
            }
        };

        peak = peak.max(mono.abs());
        sum_sq += mono * mono;
        if producer.push(mono).is_err() {
            overruns += 1;
        }
    }

    if overruns > 0 {
        telemetry.overruns.fetch_add(overruns, Ordering::Relaxed);
    }

    let rms = if frames > 0 {
        (sum_sq / frames as f32).sqrt()
    } else {
        0.0
    };
    update_atomic_max(&telemetry.input_peak, peak);
    telemetry.input_rms.store(rms.to_bits(), Ordering::Relaxed);
}

#[allow(clippy::too_many_arguments)]
#[inline]
fn render_output_block<T: Copy, F: Fn(f32) -> T>(
    data: &mut [T],
    channels: usize,
    from_f32: F,
    consumer: &mut rtrb::Consumer<f32>,
    bridge: &mut ClockBridge,
    chain: &mut VocalChain,
    params_store: &AtomicParams,
    telemetry: &AtomicTelemetry,
) {
    let ch = channels.max(1);
    let frames = data.len() / ch;
    telemetry
        .out_callback_frames
        .store(frames as u32, Ordering::Relaxed);
    telemetry
        .buffer_fill_samples
        .store(consumer.slots() as u32, Ordering::Relaxed);

    // Load parameters once per audio block (~5-10ms) to keep inner loop branch-light.
    let params = params_store.load();

    let mut peak = 0.0_f32;
    let mut sum_sq = 0.0_f32;
    let mut any_clip = false;
    let mut underruns = 0u64;
    let mut overruns = 0u64;

    for frame in data.chunks_exact_mut(ch) {
        let (mono, underrun, dropped) = bridge.next_sample(consumer);
        if underrun {
            underruns += 1;
        }
        if dropped > 0 {
            overruns += dropped as u64;
        }

        let (l, r, clipped) = chain.process_sample(mono, &params);
        if clipped {
            any_clip = true;
        }
        peak = peak.max(l.abs()).max(r.abs());
        sum_sq += 0.5 * (l * l + r * r);

        if ch == 1 {
            frame[0] = from_f32(0.5 * (l + r));
        } else {
            frame[0] = from_f32(l);
            frame[1] = from_f32(r);
            for extra in &mut frame[2..] {
                *extra = from_f32(0.0);
            }
        }
    }

    if any_clip {
        telemetry.clipped.store(true, Ordering::Relaxed);
    }
    if underruns > 0 {
        telemetry.underruns.fetch_add(underruns, Ordering::Relaxed);
    }
    if overruns > 0 {
        telemetry.overruns.fetch_add(overruns, Ordering::Relaxed);
    }

    let rms = if frames > 0 {
        (sum_sq / frames as f32).sqrt()
    } else {
        0.0
    };
    update_atomic_max(&telemetry.output_peak, peak);
    telemetry.output_rms.store(rms.to_bits(), Ordering::Relaxed);
    telemetry
        .gain_reduction_db
        .store(chain.gain_reduction_db().to_bits(), Ordering::Relaxed);
}

#[inline]
fn update_atomic_max(slot: &AtomicU32, val: f32) {
    let mut cur = slot.load(Ordering::Relaxed);
    loop {
        let cur_f = f32::from_bits(cur);
        if val <= cur_f {
            break;
        }
        match slot.compare_exchange_weak(cur, val.to_bits(), Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => break,
            Err(next) => cur = next,
        }
    }
}

#[inline]
fn linear_to_db(v: f32) -> f32 {
    if v <= 1e-3 {
        -60.0
    } else {
        (20.0 * v.log10()).clamp(-60.0, 0.0)
    }
}

pub fn looks_like_bluetooth(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        "bluetooth",
        "hands-free",
        "ag audio",
        "airpods",
        "wh-1000",
        "wf-1000",
        "galaxy buds",
        "bose qc",
        "beats ",
        "sony wh",
        "bth",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

pub fn looks_like_speakers(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let is_headphone = ["headphone", "headset", "earphone", "lightspeed", "airpods", "buds"]
        .iter()
        .any(|needle| lower.contains(needle));
    if is_headphone {
        return false;
    }
    ["speaker", "hdmi", "display", "monitor", "nvidia high definition", "realtek digital"]
        .iter()
        .any(|needle| lower.contains(needle))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heuristic_device_checks() {
        assert!(looks_like_bluetooth("AirPods Pro Hands-Free AG Audio"));
        assert!(!looks_like_bluetooth("Wireless Headset (2.4 GHz LIGHTSPEED)"));
        assert!(!looks_like_speakers("Wireless Headset (2.4 GHz LIGHTSPEED)"));
        assert!(looks_like_speakers("Speakers (Realtek High Definition Audio)"));
    }
}
