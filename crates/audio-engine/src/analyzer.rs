//! FFT analyser with the same scaling, windows and band mapping as the
//! production ProdMesh C++ RTA. The golden-file test in `tests/parity.rs`
//! compares this implementation against `src/dsp.h` output.

use std::sync::Arc;

use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};
use serde::{Deserialize, Serialize};

use crate::bands::{hires_freq, BandLayout, HIRES_POINTS, THIRD_OCTAVE_CENTERS};
use crate::weighting::Weighting;
use crate::AudioError;

pub const DEFAULT_FFT_SIZE: usize = 16_384;
pub const DEFAULT_SAMPLE_RATE: u32 = 48_000;
pub const BAND_COUNT: usize = 31;

/// Microphone calibration stored as the mic's deviation from flat: the
/// response is subtracted from the measured spectrum, the standard convention
/// for measurement-mic files. Kept in the audio engine so the correction can be
/// applied per FFT bin (subtracting at band level would mis-weight band edges).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BinCorrection {
    points: Vec<(f64, f64)>,
}

impl BinCorrection {
    pub fn from_points(mut points: Vec<(f64, f64)>) -> Result<Self, AudioError> {
        points.retain(|(f, r)| f.is_finite() && r.is_finite());
        points.sort_by(|a, b| a.0.total_cmp(&b.0));
        if points.is_empty() {
            return Err(AudioError::InvalidCalibration(
                "calibration contains no finite points".into(),
            ));
        }
        if points[0].0 <= 0.0 {
            return Err(AudioError::InvalidCalibration(
                "calibration frequencies must be positive".into(),
            ));
        }
        Ok(Self { points })
    }

    pub fn points(&self) -> &[(f64, f64)] {
        &self.points
    }

    pub fn is_empty(&self) -> bool {
        self.points.is_empty()
    }

    /// Power multiplier for a measured bin at `f`.
    pub fn power_gain(&self, f: f64) -> f64 {
        if self.points.is_empty() {
            return 1.0;
        }
        10f64.powf(-crate::bands::interpolate_log(&self.points, f) / 10.0)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AnalyzerConfig {
    pub sample_rate: u32,
    pub fft_size: usize,
    pub weighting: Weighting,
    /// Spectrum display averaging time constant. 0 disables smoothing.
    pub averaging_tau_s: f64,
    pub peak_hold: bool,
}

impl Default for AnalyzerConfig {
    fn default() -> Self {
        Self {
            sample_rate: DEFAULT_SAMPLE_RATE,
            fft_size: DEFAULT_FFT_SIZE,
            weighting: Weighting::Z,
            averaging_tau_s: 0.5,
            peak_hold: false,
        }
    }
}

#[derive(Clone, Debug)]
pub struct SpectrumFrame {
    pub sample_rate: u32,
    pub fft_size: usize,
    pub weighting: Weighting,
    /// Smoothed 1/3-octave levels in dBFS (NaN where the band is above Nyquist).
    pub bands_db: [f64; BAND_COUNT],
    /// This block's unsmoothed band levels, used by measurement sessions.
    pub bands_instant_db: [f64; BAND_COUNT],
    pub peaks_db: Option<[f64; BAND_COUNT]>,
    pub hires_db: Vec<f64>,
    pub hires_instant_db: Vec<f64>,
    /// Broadband fast levels under A, B, C and Z, in dBFS.
    pub broadband: [f64; 4],
    pub peak: f64,
    pub rms: f64,
    pub clipped: bool,
    /// Per-bin display spectrum, dBFS. Empty when `capture_bins` is disabled.
    pub bin_hz: Vec<f64>,
    pub bin_power_db: Vec<f64>,
    pub seq: u64,
    /// True when the capture ring has produced no new samples since the last
    /// snapshot (device stalled or disconnected).
    pub stalled: bool,
}

impl SpectrumFrame {
    pub fn silent(&self) -> Self {
        Self {
            sample_rate: DEFAULT_SAMPLE_RATE,
            fft_size: DEFAULT_FFT_SIZE,
            weighting: Weighting::Z,
            bands_db: [f64::NAN; BAND_COUNT],
            bands_instant_db: [f64::NAN; BAND_COUNT],
            peaks_db: None,
            hires_db: vec![f64::NAN; HIRES_POINTS],
            hires_instant_db: vec![f64::NAN; HIRES_POINTS],
            broadband: [f64::NAN; 4],
            peak: 0.0,
            rms: 0.0,
            clipped: false,
            bin_hz: Vec::new(),
            bin_power_db: Vec::new(),
            seq: 0,
            stalled: true,
        }
    }
}

pub struct Analyzer {
    config: AnalyzerConfig,
    fft: Arc<dyn Fft<f64>>,
    window: Vec<f64>,
    win_norm: f64,
    scratch: Vec<Complex<f64>>,
    n_bins: usize,
    df: f64,
    weight_power: [Vec<f64>; 4],
    mic_lin: Vec<f64>,
    correction: BinCorrection,
    third: BandLayout,
    hires: BandLayout,
    power_z: Vec<f64>,
    power_display: Vec<f64>,
    fast_power: [f64; 4],
    has_fast: bool,
    band_power: [f64; BAND_COUNT],
    hires_power: Vec<f64>,
    has_bands: bool,
    peak_db: Option<[f64; BAND_COUNT]>,
    spl_lo: usize,
    spl_hi: usize,
    seq: u64,
    capture_bins: bool,
}

impl Analyzer {
    pub fn new(sample_rate: u32, fft_size: usize) -> Self {
        assert!(
            fft_size.is_power_of_two(),
            "FFT size must be a power of two"
        );
        let mut planner = FftPlanner::<f64>::new();
        let fft = planner.plan_fft_forward(fft_size);
        let window: Vec<f64> = (0..fft_size)
            .map(|i| 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / (fft_size - 1) as f64).cos())
            .collect();
        let win_sum: f64 = window.iter().map(|w| w * w).sum();
        let win_norm = fft_size as f64 * win_sum;
        Self {
            config: AnalyzerConfig {
                sample_rate,
                fft_size,
                ..AnalyzerConfig::default()
            },
            fft,
            scratch: vec![Complex::new(0.0, 0.0); fft_size],
            n_bins: fft_size / 2 + 1,
            df: sample_rate as f64 / fft_size as f64,
            weight_power: std::array::from_fn(|_| Vec::new()),
            mic_lin: Vec::new(),
            correction: BinCorrection::default(),
            window,
            win_norm,
            third: BandLayout::third_octave(sample_rate, fft_size),
            hires: BandLayout::hires(sample_rate, fft_size),
            power_z: vec![0.0; fft_size / 2 + 1],
            power_display: vec![0.0; fft_size / 2 + 1],
            fast_power: [0.0; 4],
            has_fast: false,
            band_power: [0.0; BAND_COUNT],
            hires_power: vec![0.0; HIRES_POINTS],
            has_bands: false,
            peak_db: None,
            spl_lo: (20.0 / (sample_rate as f64 / fft_size as f64)).ceil() as usize,
            spl_hi: ((20_000.0 / (sample_rate as f64 / fft_size as f64)).floor() as usize)
                .min(fft_size / 2),
            seq: 0,
            capture_bins: false,
        }
        .with_weight_tables()
    }

    fn with_weight_tables(mut self) -> Self {
        self.rebuild_weights();
        self
    }

    pub fn config(&self) -> &AnalyzerConfig {
        &self.config
    }

    pub fn set_config(&mut self, config: AnalyzerConfig) {
        let structure_changed = config.sample_rate != self.config.sample_rate
            || config.fft_size != self.config.fft_size;
        let integration_changed = config.averaging_tau_s != self.config.averaging_tau_s;
        self.config = config;
        if structure_changed {
            let fft_size = self.config.fft_size;
            let mut planner = FftPlanner::<f64>::new();
            self.fft = planner.plan_fft_forward(fft_size);
            self.window = (0..fft_size)
                .map(|i| {
                    0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / (fft_size - 1) as f64).cos()
                })
                .collect();
            self.win_norm = fft_size as f64 * self.window.iter().map(|w| w * w).sum::<f64>();
            self.scratch = vec![Complex::new(0.0, 0.0); fft_size];
            self.n_bins = fft_size / 2 + 1;
            self.df = self.config.sample_rate as f64 / fft_size as f64;
            self.third = BandLayout::third_octave(self.config.sample_rate, fft_size);
            self.hires = BandLayout::hires(self.config.sample_rate, fft_size);
            self.power_z.resize(self.n_bins, 0.0);
            self.power_display.resize(self.n_bins, 0.0);
            self.hires_power = vec![0.0; HIRES_POINTS];
            self.spl_lo = (20.0 / self.df).ceil() as usize;
            self.spl_hi = ((20_000.0 / self.df).floor() as usize).min(fft_size / 2);
            self.rebuild_weights();
            self.reset();
        } else if integration_changed {
            self.reset();
        }
    }

    pub fn set_weighting(&mut self, weighting: Weighting) {
        if self.config.weighting != weighting {
            self.config.weighting = weighting;
            self.has_bands = false;
            self.peak_db = None;
        }
    }

    pub fn set_averaging_tau(&mut self, tau_s: f64) {
        let tau = tau_s.max(0.0);
        if (self.config.averaging_tau_s - tau).abs() > f64::EPSILON {
            self.config.averaging_tau_s = tau;
            self.has_bands = false;
        }
    }

    pub fn set_peak_hold(&mut self, on: bool) {
        self.config.peak_hold = on;
        if !on {
            self.peak_db = None;
        }
    }

    pub fn set_calibration(&mut self, correction: BinCorrection) {
        self.correction = correction;
        self.rebuild_weights();
        self.reset();
    }

    pub fn calibration(&self) -> &BinCorrection {
        &self.correction
    }

    /// Enable per-bin spectrum capture. Off by default because a 16k FFT frame
    /// is 64 KB of `f64` and the UI only needs it for the detail view.
    pub fn set_capture_bins(&mut self, on: bool) {
        self.capture_bins = on;
    }

    pub fn reset(&mut self) {
        self.has_fast = false;
        self.fast_power = [0.0; 4];
        self.has_bands = false;
        self.band_power = [0.0; BAND_COUNT];
        self.hires_power = vec![0.0; HIRES_POINTS];
        self.peak_db = None;
        self.seq = 0;
    }

    fn rebuild_weights(&mut self) {
        let df = self.df;
        self.mic_lin = (0..self.n_bins)
            .map(|k| self.correction.power_gain(k as f64 * df))
            .collect();
        for w in Weighting::ALL {
            self.weight_power[w.index()] = (0..self.n_bins)
                .map(|k| w.power_gain(k as f64 * df))
                .collect();
        }
    }

    /// Analyze one block of exactly `fft_size` samples.
    pub fn process(&mut self, samples: &[f32], dt: f64) -> Result<SpectrumFrame, AudioError> {
        if samples.len() != self.config.fft_size {
            return Err(AudioError::WrongBlockSize {
                expected: self.config.fft_size,
                got: samples.len(),
            });
        }

        let mut peak = 0.0f64;
        let mut sum_sq = 0.0f64;
        for (dst, &src) in self.scratch.iter_mut().zip(samples) {
            let x = src as f64;
            peak = peak.max(x.abs());
            sum_sq += x * x;
            *dst = Complex::new(x, 0.0);
        }
        // Windowing has to happen before the transform, and the scratch buffer
        // already holds the samples.
        for (dst, &w) in self.scratch.iter_mut().zip(&self.window) {
            *dst = Complex::new(dst.re * w, 0.0);
        }
        self.fft.process(&mut self.scratch);

        let weight_idx = self.config.weighting.index();
        let display_weight = &self.weight_power[weight_idx];
        for (k, &weight) in display_weight.iter().enumerate().take(self.n_bins) {
            // Power, not magnitude: `norm()` would square-root the spectrum and
            // halve every level in dB.
            let mut p = self.scratch[k].norm_sqr();
            if k != 0 && k != self.config.fft_size / 2 {
                p *= 2.0;
            }
            let pz = p / self.win_norm * self.mic_lin[k];
            self.power_z[k] = pz;
            self.power_display[k] = pz * weight;
        }

        // Broadband powers under every weighting, from the same block.
        let mut broadband_power = [0.0f64; 4];
        for k in self.spl_lo..=self.spl_hi {
            for w in Weighting::ALL {
                broadband_power[w.index()] += self.power_z[k] * self.weight_power[w.index()][k];
            }
        }
        if self.has_fast {
            let a = (-dt.max(0.0) / 0.125).exp();
            for (prev, now) in self.fast_power.iter_mut().zip(broadband_power) {
                *prev = a * *prev + (1.0 - a) * now;
            }
        } else {
            self.fast_power = broadband_power;
            self.has_fast = true;
        }

        let band_power = self.third.power(&self.power_display);
        let hires_power = self.hires.power(&self.power_display);
        let tau = self.config.averaging_tau_s;
        if tau > 0.0 && self.has_bands {
            let a = (-dt / tau).exp();
            for (prev, &now) in self.band_power.iter_mut().zip(&band_power) {
                *prev = if now.is_finite() && prev.is_finite() {
                    a * *prev + (1.0 - a) * now
                } else {
                    now
                };
            }
            for (prev, &now) in self.hires_power.iter_mut().zip(&hires_power) {
                *prev = if now.is_finite() && prev.is_finite() {
                    a * *prev + (1.0 - a) * now
                } else {
                    now
                };
            }
        } else {
            self.band_power.copy_from_slice(&band_power);
            self.hires_power.copy_from_slice(&hires_power);
        }
        self.has_bands = true;

        let instant_bands = band_arrays(&band_power);
        let bands = band_arrays(&self.band_power);
        let instant_hires: Vec<f64> = hires_power.iter().map(|&p| to_db(p)).collect();
        let hires_db: Vec<f64> = self.hires_power.iter().map(|&p| to_db(p)).collect();

        if self.config.peak_hold {
            let decay = 6.0 * dt.max(0.0);
            let peak_db = self.peak_db.get_or_insert(instant_bands);
            for i in 0..BAND_COUNT {
                let held = peak_db[i] - decay;
                peak_db[i] = held.max(instant_bands[i]);
            }
        } else {
            self.peak_db = None;
        }

        self.seq += 1;
        let (bin_hz, bin_power_db) = if self.capture_bins {
            (
                (0..self.n_bins).map(|k| k as f64 * self.df).collect(),
                self.power_display.iter().map(|&p| to_db(p)).collect(),
            )
        } else {
            (Vec::new(), Vec::new())
        };

        Ok(SpectrumFrame {
            sample_rate: self.config.sample_rate,
            fft_size: self.config.fft_size,
            weighting: self.config.weighting,
            bands_db: bands,
            bands_instant_db: instant_bands,
            peaks_db: self.peak_db,
            hires_db,
            hires_instant_db: instant_hires,
            broadband: [
                to_db(self.fast_power[0]),
                to_db(self.fast_power[1]),
                to_db(self.fast_power[2]),
                to_db(self.fast_power[3]),
            ],
            peak,
            rms: (sum_sq / samples.len() as f64).sqrt(),
            clipped: peak >= 0.988_553_18, // within 0.1 dB of full scale
            bin_hz,
            bin_power_db,
            seq: self.seq,
            stalled: false,
        })
    }
}

fn band_arrays(power: &[f64]) -> [f64; BAND_COUNT] {
    let mut out = [f64::NAN; BAND_COUNT];
    for (dst, &p) in out.iter_mut().zip(power) {
        *dst = to_db(p);
    }
    out
}

pub fn to_db(power: f64) -> f64 {
    if power.is_finite() {
        10.0 * power.max(1e-20).log10()
    } else {
        f64::NAN
    }
}

/// Convenience display labels for the 31 bands.
pub fn band_centers() -> [f64; BAND_COUNT] {
    THIRD_OCTAVE_CENTERS
}

/// Frequencies of the line-view spectrum.
pub fn hires_frequencies() -> Vec<f64> {
    (0..HIRES_POINTS).map(hires_freq).collect()
}

/// Headless DSP check used by `wing-autoeq --selftest` and CI.
pub fn selftest() -> Result<(), String> {
    let n = DEFAULT_FFT_SIZE;
    let sr = DEFAULT_SAMPLE_RATE;
    let mut analyzer = Analyzer::new(sr, n);
    analyzer.set_averaging_tau(0.0);
    let tone: Vec<f32> = (0..n)
        .map(|i| (0.5 * (std::f64::consts::TAU * 1000.0 * i as f64 / sr as f64).sin()) as f32)
        .collect();
    let frame = analyzer.process(&tone, 0.05).map_err(|e| e.to_string())?;
    let one_k = frame.bands_db[17];
    let z = frame.broadband[3];
    if (one_k + 9.0).abs() >= 0.25 {
        return Err(format!(
            "1 kHz band reads {one_k:.2} dB, expected about -9.03"
        ));
    }
    if (z + 9.03).abs() >= 0.25 {
        return Err(format!("broadband Z reads {z:.2} dB, expected about -9.03"));
    }
    let a = frame.broadband[0];
    if (a - z).abs() >= 0.1 {
        return Err(format!(
            "A-weighting at 1 kHz differs from Z by {:.2} dB",
            a - z
        ));
    }
    Ok(())
}
