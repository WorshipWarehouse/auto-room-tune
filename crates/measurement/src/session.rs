//! A time-averaged measurement session.
//!
//! The session consumes the *unsmoothed* 1/24-octave levels from the audio
//! engine and averages them in the power domain. Frequency smoothing is applied
//! once, at finalisation, so changing the smoothing setting never requires
//! re-measuring.

use audio_engine::{hires_frequencies, SpectrumFrame, Weighting, HIRES_POINTS};
use serde::{Deserialize, Serialize};

use crate::quality::{QualityIssue, QualityReport};
use crate::response::{FrequencyResponse, ResponsePoint};
use crate::{to_db_from_power, MeasurementError};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MeasurementConfig {
    /// Requested averaging time. Finalisation also enforces a minimum.
    pub averaging_seconds: f64,
    pub f_lo: f64,
    pub f_hi: f64,
    /// Fractional-octave Gaussian smoothing applied at finalisation.
    pub smoothing_octaves: f64,
    pub normalization_lo_hz: f64,
    pub normalization_hi_hz: f64,
    pub min_level_dbfs: f64,
    pub max_stability_db: f64,
}

impl Default for MeasurementConfig {
    fn default() -> Self {
        Self {
            averaging_seconds: 8.0,
            f_lo: 40.0,
            f_hi: 16_000.0,
            smoothing_octaves: 1.0 / 6.0,
            normalization_lo_hz: 200.0,
            normalization_hi_hz: 2000.0,
            min_level_dbfs: -50.0,
            max_stability_db: 3.0,
        }
    }
}

impl MeasurementConfig {
    pub fn validate(&self) -> Result<(), MeasurementError> {
        if !(self.f_lo > 0.0 && self.f_hi > self.f_lo && self.f_hi.is_finite()) {
            return Err(MeasurementError::Config(
                "measurement frequency range is invalid".into(),
            ));
        }
        if !(self.smoothing_octaves > 0.0 && self.smoothing_octaves < 2.0) {
            return Err(MeasurementError::Config(
                "smoothing must be between 0 and 2 octaves".into(),
            ));
        }
        if !(self.normalization_lo_hz > 0.0 && self.normalization_hi_hz > self.normalization_lo_hz)
        {
            return Err(MeasurementError::Config(
                "normalisation band is invalid".into(),
            ));
        }
        if !(self.averaging_seconds >= 1.0 && self.averaging_seconds <= 600.0) {
            return Err(MeasurementError::Config(
                "averaging time must be between 1 and 600 seconds".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default)]
pub struct MeasurementProgress {
    pub elapsed_s: f64,
    pub required_s: f64,
    pub blocks: usize,
    pub ready: bool,
    pub level_dbfs: f64,
    pub clipped: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MeasurementResult {
    /// Smoothed, normalised response used by AutoEQ (0 dB in the midband).
    pub response: FrequencyResponse,
    /// Smoothed absolute band levels in dBFS, before normalisation.
    pub absolute: FrequencyResponse,
    pub quality: QualityReport,
    pub duration_s: f64,
    pub sample_rate: u32,
    pub fft_size: usize,
    pub config: MeasurementConfig,
    pub captured_epoch_s: u64,
    pub calibration: Option<String>,
}

impl MeasurementResult {
    pub fn usable(&self, allow_loopback: bool) -> bool {
        self.quality.usable(allow_loopback)
    }
}

pub struct MeasurementSession {
    config: MeasurementConfig,
    freqs: Vec<f64>,
    sum_power: Vec<f64>,
    sum_power_sq: Vec<f64>,
    count: Vec<u32>,
    weight_s: f64,
    level_power: f64,
    level_weight: f64,
    level_a_power: f64,
    level_a_weight: f64,
    level_c_power: f64,
    level_c_weight: f64,
    blocks: usize,
    stalled_blocks: usize,
    peak: f64,
    clipped: bool,
    sample_rate: u32,
    fft_size: usize,
    last_seq: Option<u64>,
    calibration: Option<String>,
    started_epoch_s: u64,
}

impl MeasurementSession {
    pub fn new(
        config: MeasurementConfig,
        calibration: Option<String>,
        started_epoch_s: u64,
    ) -> Result<Self, MeasurementError> {
        config.validate()?;
        Ok(Self {
            freqs: hires_frequencies(),
            sum_power: vec![0.0; HIRES_POINTS],
            sum_power_sq: vec![0.0; HIRES_POINTS],
            count: vec![0; HIRES_POINTS],
            weight_s: 0.0,
            level_power: 0.0,
            level_weight: 0.0,
            level_a_power: 0.0,
            level_a_weight: 0.0,
            level_c_power: 0.0,
            level_c_weight: 0.0,
            blocks: 0,
            stalled_blocks: 0,
            peak: 0.0,
            clipped: false,
            sample_rate: 0,
            fft_size: 0,
            last_seq: None,
            calibration,
            started_epoch_s,
            config,
        })
    }

    pub fn config(&self) -> &MeasurementConfig {
        &self.config
    }

    pub fn progress(&self) -> MeasurementProgress {
        MeasurementProgress {
            elapsed_s: self.weight_s,
            required_s: self.config.averaging_seconds,
            blocks: self.blocks,
            ready: self.weight_s >= self.config.averaging_seconds && self.blocks >= 10,
            level_dbfs: to_db_from_power(self.level_power / self.level_weight.max(1e-12)),
            clipped: self.clipped,
        }
    }

    /// Add one analysed block. Repeated snapshots (same sequence number) are
    /// ignored so a UI repaint cannot double-count audio time.
    pub fn push(&mut self, frame: &SpectrumFrame, dt_s: f64) -> Result<(), MeasurementError> {
        if frame.weighting != Weighting::Z {
            return Err(MeasurementError::WrongWeighting);
        }
        if let Some(seq) = self.last_seq {
            if frame.seq != 0 && frame.seq == seq {
                return Ok(());
            }
        }
        self.last_seq = Some(frame.seq);

        let dt = dt_s.clamp(0.001, 1.0);
        if self.sample_rate == 0 {
            self.sample_rate = frame.sample_rate;
            self.fft_size = frame.fft_size;
        } else if frame.sample_rate != self.sample_rate {
            return Err(MeasurementError::SampleRateChanged {
                expected: self.sample_rate,
                got: frame.sample_rate,
            });
        }

        self.blocks += 1;
        if frame.stalled {
            self.stalled_blocks += 1;
        }
        self.peak = self.peak.max(frame.peak);
        self.clipped |= frame.clipped;

        // `broadband[3]` is the unweighted fast level, which has already been
        // time-smoothed over 125 ms in the analyzer. It is a level indicator,
        // not the measurement itself.
        let level = 10f64.powf(frame.broadband[3] / 10.0);
        if level.is_finite() {
            self.level_power += level * dt;
            self.level_weight += dt;
        }
        // The analyzer already reports the same block under every weighting, so
        // A and C cost no extra transform. They are averaged in power exactly
        // like Z, which keeps them comparable with the unweighted level.
        let level_a = 10f64.powf(frame.broadband[0] / 10.0);
        if level_a.is_finite() {
            self.level_a_power += level_a * dt;
            self.level_a_weight += dt;
        }
        let level_c = 10f64.powf(frame.broadband[2] / 10.0);
        if level_c.is_finite() {
            self.level_c_power += level_c * dt;
            self.level_c_weight += dt;
        }

        if frame.hires_instant_db.len() != HIRES_POINTS {
            return Err(MeasurementError::InvalidResponse(
                "audio frame has the wrong line-spectrum size".into(),
            ));
        }
        self.weight_s += dt;
        for i in 0..HIRES_POINTS {
            let db = frame.hires_instant_db[i];
            if !db.is_finite() {
                continue;
            }
            let p = 10f64.powf(db / 10.0);
            self.sum_power[i] += p * dt;
            self.sum_power_sq[i] += p * p * dt;
            self.count[i] += 1;
        }
        Ok(())
    }

    pub fn finalize(self) -> Result<MeasurementResult, MeasurementError> {
        if self.weight_s < 0.5 || self.blocks < 2 {
            return Err(MeasurementError::TooShort {
                seconds: self.weight_s,
                minimum: 0.5,
            });
        }
        let mut mean_power = vec![f64::NAN; HIRES_POINTS];
        let mut stability = vec![f64::NAN; HIRES_POINTS];
        for i in 0..HIRES_POINTS {
            let n = self.count[i];
            if n < 2 {
                continue;
            }
            let mean = self.sum_power[i] / self.weight_s;
            if !mean.is_finite() || mean <= 0.0 {
                continue;
            }
            mean_power[i] = mean;
            let second = self.sum_power_sq[i] / self.weight_s;
            let var = (second - mean * mean).max(0.0);
            let upper = (mean + var.sqrt()) / mean;
            stability[i] = 10.0 * upper.max(1e-12).log10();
        }

        let smoothed = smooth_power(&self.freqs, &mean_power, self.config.smoothing_octaves);

        let mut absolute_points = Vec::new();
        let mut stability_in_band = Vec::new();
        let mut levels_in_band = Vec::new();
        for i in 0..HIRES_POINTS {
            let f = self.freqs[i];
            if f < self.config.f_lo || f > self.config.f_hi || !smoothed[i].is_finite() {
                continue;
            }
            let db = to_db_from_power(smoothed[i]);
            absolute_points.push(ResponsePoint {
                frequency_hz: f,
                gain_db: db,
            });
            levels_in_band.push(db);
            if stability[i].is_finite() {
                stability_in_band.push(stability[i]);
            }
        }
        if absolute_points.len() < 4 {
            return Err(MeasurementError::InvalidResponse(
                "not enough valid bands inside the measurement range".into(),
            ));
        }

        let absolute = FrequencyResponse::new(absolute_points)?;
        let response = absolute.normalized(
            self.config.normalization_lo_hz,
            self.config.normalization_hi_hz,
        );
        let level_dbfs = to_db_from_power(self.level_power / self.level_weight.max(1e-12));
        let level_dba_dbfs = averaged_level(self.level_a_power, self.level_a_weight);
        let level_dbc_dbfs = averaged_level(self.level_c_power, self.level_c_weight);
        let stability_db = median(&mut stability_in_band);
        let flatness_db = std_dev(&levels_in_band);
        let spectral_range_db = {
            let max = levels_in_band
                .iter()
                .cloned()
                .fold(f64::NEG_INFINITY, f64::max);
            let min = levels_in_band.iter().cloned().fold(f64::INFINITY, f64::min);
            max - min
        };

        let mut issues = Vec::new();
        if self.level_weight == 0.0 || level_dbfs < -100.0 {
            issues.push(QualityIssue::NoSignal);
        } else if level_dbfs < self.config.min_level_dbfs {
            issues.push(QualityIssue::TooQuiet {
                level_dbfs,
                minimum: self.config.min_level_dbfs,
            });
        }
        if self.clipped {
            issues.push(QualityIssue::Clipping);
        }
        if stability_db > self.config.max_stability_db {
            issues.push(QualityIssue::Unstable {
                stability_db,
                maximum: self.config.max_stability_db,
            });
        }
        if self.weight_s < self.config.averaging_seconds * 0.5 {
            issues.push(QualityIssue::TooShort {
                seconds: self.weight_s,
                minimum: self.config.averaging_seconds * 0.5,
            });
        }
        if self.stalled_blocks * 5 > self.blocks {
            issues.push(QualityIssue::CaptureStalled);
        }

        // A direct electrical feed of the console's pink noise is flat from
        // 20 Hz upwards, does not vary, and lacks the low-frequency roll-off
        // and comb filtering that even a good room produces. All four must hold
        // before we call it suspicious.
        let low_band_mean = mean_between(&absolute, 20.0, self.config.f_lo * 2.0);
        let mid_band_mean = mean_between(
            &absolute,
            self.config.normalization_lo_hz,
            self.config.normalization_hi_hz,
        );
        let low_extension = (low_band_mean - mid_band_mean).abs();
        if flatness_db < 0.9
            && stability_db < 0.25
            && spectral_range_db < 8.0
            && low_extension < 4.0
        {
            issues.push(QualityIssue::PossibleElectricalLoopback);
        }
        if self.calibration.is_some() {
            issues.push(QualityIssue::NonFlatCalibration);
        }

        let quality = QualityReport {
            level_dbfs,
            level_dba_dbfs,
            level_dbc_dbfs,
            peak: self.peak,
            clipped: self.clipped,
            stability_db,
            spectral_range_db,
            flatness_db,
            duration_s: self.weight_s,
            blocks: self.blocks,
            stalled_blocks: self.stalled_blocks,
            issues,
            calibration: self.calibration.clone(),
            position_count: 1,
            spatial_spread_db: 0.0,
            noise_floor_dbfs: None,
            snr_worst_db: None,
            snr_median_db: None,
            snr_worst_frequency_hz: None,
            noise_floor_note: None,
        };

        // The result is returned even when unusable: the UI must be able to
        // explain why it refuses to optimise. Callers must check `usable`.
        Ok(MeasurementResult {
            response,
            absolute,
            quality,
            duration_s: self.weight_s,
            sample_rate: self.sample_rate,
            fft_size: self.fft_size,
            config: self.config,
            captured_epoch_s: self.started_epoch_s,
            calibration: self.calibration,
        })
    }
}

fn averaged_level(power: f64, weight: f64) -> Option<f64> {
    (weight > 0.0 && power.is_finite() && power > 0.0).then(|| to_db_from_power(power / weight))
}

fn mean_between(r: &FrequencyResponse, lo: f64, hi: f64) -> f64 {
    let (start, end) = r.min_max_frequency();
    let lo = lo.max(start);
    let hi = hi.min(end);
    if hi <= lo {
        // A range narrower than the measured grid (e.g. 20–40 Hz when the
        // measurement starts at 40 Hz) is represented by its edge value.
        return r.gain_at(lo);
    }
    r.mean_db(lo, hi)
}

fn median(values: &mut [f64]) -> f64 {
    if values.is_empty() {
        return f64::NAN;
    }
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

fn std_dev(values: &[f64]) -> f64 {
    if values.len() < 2 {
        return 0.0;
    }
    let mean = values.iter().sum::<f64>() / values.len() as f64;
    (values.iter().map(|v| (v - mean) * (v - mean)).sum::<f64>() / values.len() as f64).sqrt()
}

/// Gaussian smoothing in log-frequency, applied to power. Band spacing is
/// roughly constant in log space, so a fixed kernel width is appropriate.
pub fn smooth_power(freqs: &[f64], power: &[f64], octaves: f64) -> Vec<f64> {
    let n = power.len().min(freqs.len());
    if octaves <= 0.0 || n == 0 {
        return power[..n].to_vec();
    }
    let sigma = octaves / 2.354_820_045;
    let reach = 3.0 * sigma;
    let log2: Vec<f64> = freqs[..n].iter().map(|f| f.log2()).collect();
    let mut out = vec![f64::NAN; n];
    for i in 0..n {
        let mut sum = 0.0;
        let mut weights = 0.0;
        for (j, &p) in power[..n].iter().enumerate() {
            if !p.is_finite() {
                continue;
            }
            let d = log2[j] - log2[i];
            if d.abs() > reach {
                continue;
            }
            let w = (-0.5 * (d / sigma) * (d / sigma)).exp();
            sum += p * w;
            weights += w;
        }
        if weights > 0.0 {
            out[i] = sum / weights;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use audio_engine::BAND_COUNT;

    fn frame_with<F: Fn(f64) -> f64>(shape: F, level_db: f64, seq: u64) -> SpectrumFrame {
        let freqs = hires_frequencies();
        let db: Vec<f64> = freqs.iter().map(|&f| shape(f)).collect();
        SpectrumFrame {
            sample_rate: 48_000,
            fft_size: 16_384,
            weighting: Weighting::Z,
            bands_db: [level_db; BAND_COUNT],
            bands_instant_db: [level_db; BAND_COUNT],
            peaks_db: None,
            hires_db: db.clone(),
            hires_instant_db: db,
            broadband: [level_db; 4],
            peak: 0.1,
            rms: 0.05,
            clipped: false,
            bin_hz: Vec::new(),
            bin_power_db: Vec::new(),
            seq,
            stalled: false,
        }
    }

    fn run<F: Fn(f64) -> f64>(shape: F, level_db: f64, seconds: f64) -> MeasurementResult {
        let cfg = MeasurementConfig {
            averaging_seconds: seconds,
            ..MeasurementConfig::default()
        };
        let mut s = MeasurementSession::new(cfg, None, 0).unwrap();
        let blocks = (seconds / 0.05) as usize + 2;
        for i in 0..blocks {
            s.push(&frame_with(&shape, level_db, i as u64 + 1), 0.05)
                .unwrap();
        }
        s.finalize().unwrap()
    }

    #[test]
    fn flat_capture_is_normalised_and_flagged_as_suspicious() {
        let r = run(|_| -30.0, -20.0, 8.0);
        assert!((r.response.gain_at(1000.0)).abs() < 1e-6);
        assert!(r
            .quality
            .issues
            .contains(&QualityIssue::PossibleElectricalLoopback));
        assert!(!r.usable(false), "quality: {:?}", r.quality);
        assert!(r.usable(true));
        assert_eq!(r.quality.blocks, 162);
    }

    #[test]
    fn a_room_shaped_response_is_not_flagged_as_loopback() {
        let r = run(
            |f| {
                if f < 100.0 {
                    -12.0
                } else if f < 1000.0 {
                    -3.0
                } else {
                    0.0
                }
            },
            -20.0,
            8.0,
        );
        assert!(!r
            .quality
            .issues
            .contains(&QualityIssue::PossibleElectricalLoopback));
        assert!(r.usable(false));
        // Normalisation aligns the *mean* of 200 Hz–2 kHz, not 1 kHz alone.
        assert!(r.response.mean_db(200.0, 2000.0).abs() < 1e-6);
        assert!(r.response.gain_at(50.0) < -5.0);
    }

    #[test]
    fn clipping_blocks_a_correction() {
        let mut frame = frame_with(|_| -30.0, -20.0, 1);
        frame.clipped = true;
        frame.peak = 1.0;
        let cfg = MeasurementConfig {
            averaging_seconds: 1.0,
            ..MeasurementConfig::default()
        };
        let mut s = MeasurementSession::new(cfg, None, 0).unwrap();
        for i in 0..30 {
            frame.seq = i as u64 + 1;
            s.push(&frame, 0.05).unwrap();
        }
        let r = s.finalize().unwrap();
        assert!(r.quality.clipped);
        assert!(r.quality.issues.contains(&QualityIssue::Clipping));
        assert!(!r.usable(false));
    }

    #[test]
    fn quiet_signal_is_rejected() {
        let r = run(|_| -100.0, -90.0, 3.0);
        assert!(r
            .quality
            .issues
            .iter()
            .any(|i| matches!(i, QualityIssue::TooQuiet { .. })));
        assert!(!r.usable(false));
    }

    #[test]
    fn unstable_capture_is_rejected() {
        let cfg = MeasurementConfig {
            averaging_seconds: 2.0,
            max_stability_db: 1.0,
            ..MeasurementConfig::default()
        };
        let mut s = MeasurementSession::new(cfg, None, 0).unwrap();
        for i in 0..80 {
            let level = if i % 2 == 0 { -30.0 } else { -50.0 };
            s.push(&frame_with(|_| level, -20.0, i as u64 + 1), 0.05)
                .unwrap();
        }
        let r = s.finalize().unwrap();
        assert!(r
            .quality
            .issues
            .iter()
            .any(|i| matches!(i, QualityIssue::Unstable { .. })));
        assert!(!r.usable(false));
    }

    #[test]
    fn wrong_weighting_is_refused() {
        let cfg = MeasurementConfig::default();
        let mut s = MeasurementSession::new(cfg, None, 0).unwrap();
        let mut frame = frame_with(|_| -30.0, -20.0, 1);
        frame.weighting = Weighting::A;
        assert!(matches!(
            s.push(&frame, 0.05),
            Err(MeasurementError::WrongWeighting)
        ));
    }

    #[test]
    fn too_short_session_cannot_finalise() {
        let cfg = MeasurementConfig {
            averaging_seconds: 8.0,
            ..MeasurementConfig::default()
        };
        let mut s = MeasurementSession::new(cfg, None, 0).unwrap();
        s.push(&frame_with(|_| -30.0, -20.0, 1), 0.05).unwrap();
        assert!(matches!(
            s.finalize(),
            Err(MeasurementError::TooShort { .. })
        ));
    }

    #[test]
    fn a_capture_records_the_a_and_c_weighted_levels() {
        let cfg = MeasurementConfig {
            averaging_seconds: 2.0,
            ..MeasurementConfig::default()
        };
        let mut s = MeasurementSession::new(cfg, None, 0).unwrap();
        for i in 0..40 {
            let mut frame = frame_with(|_| -30.0, -20.0, i as u64 + 1);
            frame.broadband = [-38.0, -30.0, -24.0, -20.0];
            s.push(&frame, 0.05).unwrap();
        }
        let r = s.finalize().unwrap();
        assert!((r.quality.level_dbfs + 20.0).abs() < 1e-6);
        assert!((r.quality.level_dba_dbfs.unwrap() + 38.0).abs() < 1e-6);
        assert!((r.quality.level_dbc_dbfs.unwrap() + 24.0).abs() < 1e-6);
    }

    #[test]
    fn duplicate_frames_are_not_double_counted() {
        let cfg = MeasurementConfig {
            averaging_seconds: 8.0,
            ..MeasurementConfig::default()
        };
        let mut s = MeasurementSession::new(cfg, None, 0).unwrap();
        let frame = frame_with(|_| -30.0, -20.0, 7);
        for _ in 0..10 {
            s.push(&frame, 0.05).unwrap();
        }
        assert_eq!(s.progress().blocks, 1);
    }

    #[test]
    fn smoothing_keeps_flat_flat_and_preserves_average() {
        let freqs = hires_frequencies();
        let flat = vec![1e-6; freqs.len()];
        let out = smooth_power(&freqs, &flat, 1.0 / 6.0);
        assert!(out.iter().all(|p| (p - 1e-6).abs() < 1e-18));

        let mut spike = vec![1e-9; freqs.len()];
        spike[120] = 1e-3;
        let smoothed = smooth_power(&freqs, &spike, 1.0 / 6.0);
        assert!(smoothed[120] < spike[120]);
        assert!(smoothed[120] > smoothed[110]);
    }
}
