//! Real-time capture. The audio callback only copies interleaved samples into a
//! ring buffer; FFT work happens on the UI/analysis thread in `snapshot()` so a
//! slow paint can never cause an audio dropout.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Sample, SampleFormat, Stream};
use serde::{Deserialize, Serialize};
use tracing::{info, warn};

use crate::analyzer::{Analyzer, BinCorrection, SpectrumFrame, DEFAULT_FFT_SIZE};
use crate::weighting::Weighting;
use crate::AudioError;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EngineConfig {
    pub device_id: Option<String>,
    /// 0-based capture channel on the selected device.
    pub channel: usize,
    pub fft_size: usize,
    pub weighting: Weighting,
    pub averaging_tau_s: f64,
    pub peak_hold: bool,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            device_id: None,
            channel: 0,
            fft_size: DEFAULT_FFT_SIZE,
            weighting: Weighting::Z,
            averaging_tau_s: 0.5,
            peak_hold: false,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct EngineStatus {
    pub running: bool,
    pub device_name: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub channel: usize,
    /// Latest stream error, if any. A non-empty value while running means the
    /// device disconnected or the host rejected the stream.
    pub error: Option<String>,
}

struct CaptureRing {
    buf: Vec<f32>,
    write: usize,
    filled: usize,
    total: u64,
}

impl CaptureRing {
    fn new(capacity: usize) -> Self {
        Self {
            buf: vec![0.0; capacity.max(1)],
            write: 0,
            filled: 0,
            total: 0,
        }
    }

    fn push(&mut self, v: f32) {
        let len = self.buf.len();
        self.buf[self.write] = v;
        self.write = (self.write + 1) % len;
        self.filled = (self.filled + 1).min(len);
        self.total += 1;
    }

    fn latest(&self, n: usize) -> Option<Vec<f32>> {
        if self.filled < n || n > self.buf.len() {
            return None;
        }
        let start = (self.write + self.buf.len() - n) % self.buf.len();
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            out.push(self.buf[(start + i) % self.buf.len()]);
        }
        Some(out)
    }
}

pub struct AudioEngine {
    ring: Arc<Mutex<CaptureRing>>,
    stream: Option<Stream>,
    stream_error: Arc<AtomicBool>,
    error_text: Arc<Mutex<Option<String>>>,
    analyzer: Analyzer,
    config: EngineConfig,
    device_name: String,
    sample_rate: u32,
    channels: u16,
    channel: usize,
    correction: BinCorrection,
    last_total: u64,
    last_tick: Instant,
}

impl AudioEngine {
    pub fn new() -> Self {
        let config = EngineConfig::default();
        Self {
            ring: Arc::new(Mutex::new(CaptureRing::new(DEFAULT_FFT_SIZE * 4))),
            stream: None,
            stream_error: Arc::new(AtomicBool::new(false)),
            error_text: Arc::new(Mutex::new(None)),
            analyzer: Analyzer::new(48_000, config.fft_size),
            config,
            device_name: String::new(),
            sample_rate: 0,
            channels: 0,
            channel: 0,
            correction: BinCorrection::default(),
            last_total: 0,
            last_tick: Instant::now(),
        }
    }

    pub fn config(&self) -> &EngineConfig {
        &self.config
    }

    pub fn analyzer(&self) -> &Analyzer {
        &self.analyzer
    }

    pub fn analyzer_mut(&mut self) -> &mut Analyzer {
        &mut self.analyzer
    }

    pub fn set_calibration(&mut self, correction: BinCorrection) {
        self.correction = correction.clone();
        self.analyzer.set_calibration(correction);
    }

    pub fn calibration(&self) -> &BinCorrection {
        &self.correction
    }

    pub fn status(&self) -> EngineStatus {
        EngineStatus {
            running: self.stream.is_some(),
            device_name: self.device_name.clone(),
            sample_rate: self.sample_rate,
            channels: self.channels,
            channel: self.channel,
            error: self.error_text.lock().ok().and_then(|e| e.clone()),
        }
    }

    pub fn stream_failed(&self) -> bool {
        self.stream_error.load(Ordering::SeqCst)
    }

    /// Open and start a capture stream. Any existing stream is stopped first.
    pub fn start(&mut self, config: EngineConfig) -> Result<(), AudioError> {
        self.stop();
        if !config.fft_size.is_power_of_two() {
            return Err(AudioError::WrongBlockSize {
                expected: DEFAULT_FFT_SIZE,
                got: config.fft_size,
            });
        }

        let host = cpal::default_host();
        let device = match &config.device_id {
            Some(id) => host
                .input_devices()
                .map_err(|e| AudioError::Host(e.to_string()))?
                .find(|d| d.id().ok().map(|v| v.to_string()).as_deref() == Some(id.as_str()))
                .ok_or_else(|| AudioError::DeviceNotFound(id.clone()))?,
            None => host
                .default_input_device()
                .ok_or_else(|| AudioError::DeviceNotFound("system default".into()))?,
        };

        let supported = choose_config(&device)?;
        let sample_format = supported.sample_format();
        let stream_config = supported.config();
        let rate = supported.sample_rate();
        let channels = supported.channels();
        let channel = config.channel.min(channels.saturating_sub(1) as usize);
        if channel != config.channel {
            warn!(
                requested = config.channel,
                available = channels,
                "requested capture channel is out of range; using channel 0"
            );
        }

        let ring = Arc::new(Mutex::new(CaptureRing::new(
            (config.fft_size * 4).max(rate as usize / 2),
        )));
        let stream_error = self.stream_error.clone();
        let error_text = self.error_text.clone();
        stream_error.store(false, Ordering::SeqCst);
        *error_text.lock().unwrap() = None;

        let err_flag = stream_error.clone();
        let err_slot = error_text.clone();
        let on_error = move |err: cpal::Error| {
            err_flag.store(true, Ordering::SeqCst);
            if let Ok(mut slot) = err_slot.lock() {
                *slot = Some(err.to_string());
            }
            warn!(error = %err, "audio input stream error");
        };

        macro_rules! open {
            ($sample:ty) => {{
                let ring = ring.clone();
                let nch = channels as usize;
                device
                    .build_input_stream::<$sample, _, _>(
                        stream_config.clone(),
                        move |data: &[$sample], _| {
                            if nch == 0 {
                                return;
                            }
                            let mut cap = ring.lock().unwrap_or_else(|e| e.into_inner());
                            for frame in data.chunks_exact(nch) {
                                let v: f32 = frame[channel].to_sample::<f32>();
                                cap.push(v);
                            }
                        },
                        on_error.clone(),
                        None,
                    )
                    .map_err(|e| AudioError::Stream(e.to_string()))?
            }};
        }

        let stream = match sample_format {
            SampleFormat::F32 => open!(f32),
            SampleFormat::I16 => open!(i16),
            SampleFormat::U16 => open!(u16),
            SampleFormat::I32 => open!(i32),
            other => {
                return Err(AudioError::UnsupportedSampleFormat(format!("{other:?}")));
            }
        };
        stream
            .play()
            .map_err(|e| AudioError::Stream(e.to_string()))?;

        let name = device
            .description()
            .map(|d| d.name().to_string())
            .unwrap_or_else(|_| device.to_string());
        info!(
            device = %name,
            rate,
            channels,
            channel,
            format = ?sample_format,
            "audio capture started"
        );

        self.stream = Some(stream);
        self.ring = ring;
        self.config = EngineConfig {
            device_id: config.device_id,
            channel,
            ..config
        };
        self.device_name = name;
        self.sample_rate = rate;
        self.channels = channels;
        self.channel = channel;
        self.last_total = 0;
        self.last_tick = Instant::now();

        let mut analyzer_config = self.analyzer.config().clone();
        analyzer_config.sample_rate = rate;
        analyzer_config.fft_size = self.config.fft_size;
        analyzer_config.weighting = self.config.weighting;
        analyzer_config.averaging_tau_s = self.config.averaging_tau_s;
        analyzer_config.peak_hold = self.config.peak_hold;
        self.analyzer.set_config(analyzer_config);
        self.analyzer.set_calibration(self.correction.clone());
        Ok(())
    }

    pub fn stop(&mut self) {
        if let Some(stream) = self.stream.take() {
            let _ = stream.pause();
            drop(stream);
            info!("audio capture stopped");
        }
    }

    /// Latest analysis, or `None` until enough samples have arrived.
    pub fn snapshot(&mut self) -> Option<SpectrumFrame> {
        let (samples, total) = {
            let ring = self.ring.lock().unwrap_or_else(|e| e.into_inner());
            (ring.latest(self.config.fft_size)?, ring.total)
        };
        let now = Instant::now();
        let dt = now
            .duration_since(self.last_tick)
            .as_secs_f64()
            .clamp(0.005, 0.5);
        self.last_tick = now;
        let stalled = total == self.last_total && self.last_total != 0;
        self.last_total = total;

        let mut frame = self.analyzer.process(&samples, dt).ok()?;
        frame.stalled = stalled;
        Some(frame)
    }
}

impl Default for AudioEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.stop();
    }
}

fn choose_config(device: &cpal::Device) -> Result<cpal::SupportedStreamConfig, AudioError> {
    let default = device.default_input_config().ok();
    if let Some(cfg) = &default {
        if supported_format(cfg.sample_format()) {
            return Ok(cfg.clone());
        }
    }

    let mut fallback: Option<cpal::SupportedStreamConfig> = None;
    if let Ok(ranges) = device.supported_input_configs() {
        for range in ranges {
            if !supported_format(range.sample_format()) {
                continue;
            }
            if let Some(cfg) = range.try_with_sample_rate(48_000) {
                return Ok(cfg);
            }
            if fallback.is_none() {
                fallback = Some(range.with_sample_rate(range.max_sample_rate()));
            }
        }
    }
    fallback.or(default).ok_or(AudioError::NoUsableFormat)
}

fn supported_format(f: SampleFormat) -> bool {
    matches!(
        f,
        SampleFormat::F32 | SampleFormat::I16 | SampleFormat::U16 | SampleFormat::I32
    )
}
