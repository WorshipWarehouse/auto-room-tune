//! Signal-off noise floor and per-band signal-to-noise ratio.
//!
//! The floor snapshot is captured with the test signal muted, through the same
//! input, preamp and calibration as the measurement it will be compared with.
//! The difference between a measurement's absolute band levels and that floor
//! is an SNR estimate for each band. It is a confidence indicator, not a
//! calibrated SPL measurement, and it says nothing about phase or decay.
//!
//! A floor is only comparable when the signal path and measurement
//! configuration are unchanged. [`signal_to_noise`] refuses mismatched
//! configurations instead of producing an optimistic number.

use audio_engine::{hires_frequencies, SpectrumFrame, Weighting, HIRES_POINTS};
use serde::{Deserialize, Serialize};

use crate::session::{MeasurementConfig, MeasurementProgress, MeasurementResult};
use crate::{
    smooth_power, to_db_from_power, FrequencyResponse, MeasurementError, QualityIssue,
    ResponsePoint,
};

/// A shorter snapshot under-represents low-frequency room noise. The app
/// captures this length before the first spatial position.
pub const MIN_NOISE_FLOOR_SECONDS: f64 = 2.0;

/// Worst-band SNR below this is shown as a warning. Provisional threshold: it
/// still needs to be checked against a real rig and listening tests.
pub const SNR_WARN_DB: f64 = 15.0;

/// Worst-band SNR below this blocks a correction. A measurement this close to
/// the room noise cannot support a tonal-balance curve.
pub const SNR_BLOCK_DB: f64 = 6.0;

/// One signal-off capture, reduced to smoothed absolute band levels.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NoiseFloor {
    /// Absolute band levels in dBFS over the measurement range. The same
    /// Gaussian smoothing as the measurement is applied so per-band differences
    /// are comparable.
    pub bands: FrequencyResponse,
    /// Broadband Z-weighted level during the snapshot.
    pub level_dbfs: f64,
    pub peak: f64,
    pub clipped: bool,
    pub duration_s: f64,
    pub blocks: usize,
    pub sample_rate: u32,
    pub fft_size: usize,
    /// The measurement configuration this floor is comparable with.
    pub config: MeasurementConfig,
    pub captured_epoch_s: u64,
    pub calibration: Option<String>,
}

/// A shifted floor must stay below this level: at or above it the console RTA
/// would be clipping, so the floor no longer describes anything the next
/// capture could measure.
pub const FLOOR_CLIP_CEILING_DB: f64 = -0.1;

impl NoiseFloor {
    /// Re-reference this floor to a different preamp gain. The preamp sits
    /// ahead of the console RTA, so a gain change moves every band and the
    /// broadband level by exactly the same number of decibels; the measurement
    /// signal moves identically, so SNR is unchanged and the tone does not have
    /// to be cut to capture a new floor.
    ///
    /// Returns `None` when the higher gain would push the floor - or its loudest
    /// band - into full scale. A rescaled floor must never claim levels the
    /// console could not have measured without clipping; the caller has to
    /// capture a fresh one instead.
    pub fn shifted_db(&self, delta_db: f64) -> Option<Self> {
        if !delta_db.is_finite() {
            return None;
        }
        let band_clips = self
            .bands
            .points
            .iter()
            .any(|point| point.gain_db + delta_db > FLOOR_CLIP_CEILING_DB);
        if band_clips || self.level_dbfs + delta_db > FLOOR_CLIP_CEILING_DB {
            return None;
        }
        let mut shifted = self.clone();
        for point in &mut shifted.bands.points {
            point.gain_db += delta_db;
        }
        shifted.level_dbfs += delta_db;
        Some(shifted)
    }
}

/// Accumulates signal-off frames. Mirrors [`crate::MeasurementSession`] so both
/// sides of the SNR comparison use the same averaging and smoothing.
pub struct NoiseFloorSession {
    config: MeasurementConfig,
    freqs: Vec<f64>,
    sum_power: Vec<f64>,
    count: Vec<u32>,
    weight_s: f64,
    level_power: f64,
    level_weight: f64,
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

impl NoiseFloorSession {
    pub fn new(
        config: MeasurementConfig,
        calibration: Option<String>,
        started_epoch_s: u64,
    ) -> Result<Self, MeasurementError> {
        config.validate()?;
        Ok(Self {
            freqs: hires_frequencies(),
            sum_power: vec![0.0; HIRES_POINTS],
            count: vec![0; HIRES_POINTS],
            weight_s: 0.0,
            level_power: 0.0,
            level_weight: 0.0,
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

    pub fn progress(&self) -> MeasurementProgress {
        MeasurementProgress {
            elapsed_s: self.weight_s,
            required_s: MIN_NOISE_FLOOR_SECONDS,
            blocks: self.blocks,
            ready: self.weight_s >= MIN_NOISE_FLOOR_SECONDS && self.blocks >= 4,
            level_dbfs: to_db_from_power(self.level_power / self.level_weight.max(1e-12)),
            clipped: self.clipped,
        }
    }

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

        let level = 10f64.powf(frame.broadband[3] / 10.0);
        if level.is_finite() {
            self.level_power += level * dt;
            self.level_weight += dt;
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
            self.sum_power[i] += 10f64.powf(db / 10.0) * dt;
            self.count[i] += 1;
        }
        Ok(())
    }

    pub fn finalize(self) -> Result<NoiseFloor, MeasurementError> {
        if self.weight_s < 0.5 || self.blocks < 2 {
            return Err(MeasurementError::TooShort {
                seconds: self.weight_s,
                minimum: 0.5,
            });
        }
        let level_dbfs = to_db_from_power(self.level_power / self.level_weight.max(1e-12));
        // A disconnected or muted input would otherwise produce an extremely
        // low floor and an optimistic SNR for every later measurement.
        if self.level_weight == 0.0 || level_dbfs < -100.0 {
            return Err(MeasurementError::NoSignal);
        }
        if self.stalled_blocks * 5 > self.blocks {
            return Err(MeasurementError::InvalidResponse(
                "the noise-floor capture stalled; check the input stream and capture it again"
                    .into(),
            ));
        }
        let mut mean_power = vec![f64::NAN; HIRES_POINTS];
        for (i, mean) in mean_power.iter_mut().enumerate() {
            if self.count[i] < 2 {
                continue;
            }
            let value = self.sum_power[i] / self.weight_s;
            if value.is_finite() && value > 0.0 {
                *mean = value;
            }
        }
        let smoothed = smooth_power(&self.freqs, &mean_power, self.config.smoothing_octaves);
        let mut points = Vec::new();
        for (frequency, power) in self.freqs.iter().zip(smoothed.iter()) {
            if *frequency < self.config.f_lo || *frequency > self.config.f_hi || !power.is_finite()
            {
                continue;
            }
            points.push(ResponsePoint {
                frequency_hz: *frequency,
                gain_db: to_db_from_power(*power),
            });
        }
        if points.len() < 4 {
            return Err(MeasurementError::InvalidResponse(
                "not enough valid bands inside the measurement range".into(),
            ));
        }
        Ok(NoiseFloor {
            bands: FrequencyResponse::new(points)?,
            level_dbfs,
            peak: self.peak,
            clipped: self.clipped,
            duration_s: self.weight_s,
            blocks: self.blocks,
            sample_rate: self.sample_rate,
            fft_size: self.fft_size,
            config: self.config,
            captured_epoch_s: self.started_epoch_s,
            calibration: self.calibration,
        })
    }
}

/// Per-band SNR summary. The full per-band values stay with the caller; the
/// report keeps the worst band and the median for display and storage.
#[derive(Clone, Debug, PartialEq)]
pub struct SnrReport {
    pub worst_db: f64,
    pub worst_frequency_hz: f64,
    pub median_db: f64,
    pub per_band: Vec<ResponsePoint>,
}

/// Compare a measurement with a signal-off floor captured through the same
/// path. Both must have the same configuration, sample format and calibration;
/// anything else would compare incompatible band levels.
pub fn signal_to_noise(
    measurement: &MeasurementResult,
    floor: &NoiseFloor,
) -> Result<SnrReport, MeasurementError> {
    if measurement.config != floor.config {
        return Err(MeasurementError::Config(
            "the noise floor was captured with a different measurement configuration".into(),
        ));
    }
    if measurement.sample_rate != floor.sample_rate || measurement.fft_size != floor.fft_size {
        return Err(MeasurementError::Config(
            "the noise floor was captured with a different audio format".into(),
        ));
    }
    if measurement.calibration != floor.calibration {
        return Err(MeasurementError::Config(
            "the noise floor was captured with a different microphone calibration".into(),
        ));
    }

    let mut per_band = Vec::with_capacity(measurement.absolute.points.len());
    for point in &measurement.absolute.points {
        let floor_db = floor.bands.gain_at(point.frequency_hz);
        let snr_db = point.gain_db - floor_db;
        if !snr_db.is_finite() {
            return Err(MeasurementError::InvalidResponse(format!(
                "the noise floor is invalid at {} Hz",
                point.frequency_hz
            )));
        }
        per_band.push(ResponsePoint {
            frequency_hz: point.frequency_hz,
            gain_db: snr_db,
        });
    }
    if per_band.is_empty() {
        return Err(MeasurementError::InvalidResponse(
            "the measurement has no bands to compare with the noise floor".into(),
        ));
    }

    let (worst_frequency_hz, worst_db) = per_band
        .iter()
        .min_by(|a, b| a.gain_db.total_cmp(&b.gain_db))
        .map(|point| (point.frequency_hz, point.gain_db))
        .expect("per_band is not empty");
    let mut values: Vec<f64> = per_band.iter().map(|point| point.gain_db).collect();
    values.sort_by(f64::total_cmp);
    let median_db = values[values.len() / 2];

    Ok(SnrReport {
        worst_db,
        worst_frequency_hz,
        median_db,
        per_band,
    })
}

/// Record the SNR report on a measurement and add a warning/blocking issue when
/// the worst band is low. Applying the same floor twice replaces the previous
/// issue instead of stacking duplicates.
pub fn apply_signal_to_noise(
    measurement: &mut MeasurementResult,
    floor: &NoiseFloor,
) -> Result<SnrReport, MeasurementError> {
    let report = signal_to_noise(measurement, floor)?;
    measurement.quality.noise_floor_dbfs = Some(floor.level_dbfs);
    measurement.quality.snr_worst_db = Some(report.worst_db);
    measurement.quality.snr_median_db = Some(report.median_db);
    measurement.quality.snr_worst_frequency_hz = Some(report.worst_frequency_hz);
    measurement
        .quality
        .issues
        .retain(|issue| !matches!(issue, QualityIssue::SignalToNoise { .. }));
    if report.worst_db < SNR_WARN_DB {
        measurement
            .quality
            .issues
            .push(QualityIssue::SignalToNoise {
                worst_db: report.worst_db,
                worst_frequency_hz: report.worst_frequency_hz,
                warn_db: SNR_WARN_DB,
                minimum_db: SNR_BLOCK_DB,
            });
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use audio_engine::BAND_COUNT;

    #[test]
    fn a_floor_that_would_clip_is_not_rescaled() {
        let mut floor = NoiseFloor {
            bands: FrequencyResponse::new(vec![
                ResponsePoint {
                    frequency_hz: 100.0,
                    gain_db: -30.0,
                },
                ResponsePoint {
                    frequency_hz: 200.0,
                    gain_db: -31.0,
                },
            ])
            .unwrap(),
            level_dbfs: -50.0,
            peak: 0.01,
            clipped: false,
            duration_s: 2.0,
            blocks: 10,
            sample_rate: 48_000,
            fft_size: 16_384,
            config: MeasurementConfig::default(),
            captured_epoch_s: 1,
            calibration: None,
        };
        assert!(
            floor.shifted_db(2.0).is_some(),
            "a shift that stays below full scale is usable"
        );

        // Full scale is the ceiling: a floor that would reach it cannot
        // describe a capture the console could actually make.
        floor.level_dbfs = -1.0;
        assert!(floor.shifted_db(3.0).is_none());

        // One loud band is enough to refuse the shift.
        floor.level_dbfs = -50.0;
        floor.bands.points[1].gain_db = -0.5;
        assert!(floor.shifted_db(3.0).is_none());
    }

    #[test]
    fn shifting_a_floor_moves_every_band_with_the_preamp() {
        let floor = NoiseFloor {
            bands: FrequencyResponse::new(vec![
                ResponsePoint {
                    frequency_hz: 100.0,
                    gain_db: -60.0,
                },
                ResponsePoint {
                    frequency_hz: 200.0,
                    gain_db: -62.0,
                },
            ])
            .unwrap(),
            level_dbfs: -50.0,
            peak: 0.01,
            clipped: false,
            duration_s: 2.0,
            blocks: 10,
            sample_rate: 48_000,
            fft_size: 16_384,
            config: MeasurementConfig::default(),
            captured_epoch_s: 1,
            calibration: None,
        };

        let shifted = floor
            .shifted_db(3.0)
            .expect("a quiet floor rescales cleanly");

        assert_eq!(shifted.level_dbfs, -47.0);
        assert_eq!(shifted.bands.points[0].gain_db, -57.0);
        assert_eq!(shifted.bands.points[1].gain_db, -59.0);
        assert_eq!(
            floor.bands.points[0].gain_db, -60.0,
            "the stored floor is not mutated"
        );
    }

    fn frame(db: f64, seq: u64) -> SpectrumFrame {
        let freqs = hires_frequencies();
        let hires: Vec<f64> = freqs
            .iter()
            .map(|f| {
                if *f < 100.0 {
                    db - 12.0
                } else if *f < 1000.0 {
                    db - 3.0
                } else {
                    db
                }
            })
            .collect();
        SpectrumFrame {
            sample_rate: 48_000,
            fft_size: 16_384,
            weighting: Weighting::Z,
            bands_db: [db; BAND_COUNT],
            bands_instant_db: [db; BAND_COUNT],
            peaks_db: None,
            hires_db: hires.clone(),
            hires_instant_db: hires,
            broadband: [db; 4],
            peak: 0.1,
            rms: 0.05,
            clipped: false,
            bin_hz: Vec::new(),
            bin_power_db: Vec::new(),
            seq,
            stalled: false,
        }
    }

    fn flat_frame(db: f64, seq: u64) -> SpectrumFrame {
        let mut frame = frame(db, seq);
        frame.hires_db = vec![db; hires_frequencies().len()];
        frame.hires_instant_db = frame.hires_db.clone();
        frame
    }

    fn floor_at(db: f64) -> NoiseFloor {
        let cfg = MeasurementConfig::default();
        let mut session = NoiseFloorSession::new(cfg, None, 1).unwrap();
        for i in 0..60 {
            session.push(&flat_frame(db, i as u64 + 1), 0.05).unwrap();
        }
        session.finalize().unwrap()
    }

    fn measurement_at(db: f64) -> MeasurementResult {
        let cfg = MeasurementConfig::default();
        let response = FrequencyResponse::new(vec![
            ResponsePoint {
                frequency_hz: 20.0,
                gain_db: db,
            },
            ResponsePoint {
                frequency_hz: 100.0,
                gain_db: db,
            },
            ResponsePoint {
                frequency_hz: 1_000.0,
                gain_db: db,
            },
            ResponsePoint {
                frequency_hz: 20_000.0,
                gain_db: db,
            },
        ])
        .unwrap();
        MeasurementResult {
            response: response.clone(),
            absolute: response,
            quality: crate::QualityReport {
                level_dbfs: db,
                ..crate::QualityReport::default()
            },
            duration_s: 8.0,
            sample_rate: 48_000,
            fft_size: 16_384,
            config: cfg,
            captured_epoch_s: 2,
            calibration: None,
        }
    }

    #[test]
    fn floor_capture_requires_the_documented_minimum_duration() {
        let cfg = MeasurementConfig::default();
        let mut session = NoiseFloorSession::new(cfg, None, 1).unwrap();
        for i in 0..10 {
            session.push(&frame(-80.0, i as u64 + 1), 0.05).unwrap();
        }
        assert!(!session.progress().ready);
        for i in 10..45 {
            session.push(&frame(-80.0, i as u64 + 1), 0.05).unwrap();
        }
        let progress = session.progress();
        assert!(progress.ready);
        assert!((progress.required_s - MIN_NOISE_FLOOR_SECONDS).abs() < 1e-9);
        let floor = session.finalize().unwrap();
        assert!((floor.duration_s - 2.25).abs() < 1e-6);
        assert!((floor.level_dbfs + 80.0).abs() < 0.1);
        assert!(floor.bands.points.iter().all(|p| p.gain_db.is_finite()));
    }

    #[test]
    fn snr_is_the_per_band_difference_and_reports_the_median() {
        let floor = floor_at(-80.0);
        let mut measurement = measurement_at(-20.0);
        let report = apply_signal_to_noise(&mut measurement, &floor).unwrap();
        assert!((report.worst_db - 60.0).abs() < 0.1, "{report:?}");
        assert!((report.median_db - 60.0).abs() < 0.1, "{report:?}");
        assert!(!measurement
            .quality
            .issues
            .iter()
            .any(|issue| matches!(issue, QualityIssue::SignalToNoise { .. })));
        assert!((measurement.quality.snr_worst_db.unwrap() - report.worst_db).abs() < 1e-9);
        assert!(measurement.quality.usable(false));
    }

    #[test]
    fn low_snr_warns_without_blocking_correction() {
        let floor = floor_at(-30.0);
        let mut measurement = measurement_at(-20.0);
        let report = apply_signal_to_noise(&mut measurement, &floor).unwrap();
        assert!((report.worst_db - 10.0).abs() < 0.5, "{report:?}");
        let issue = measurement
            .quality
            .issues
            .iter()
            .find(|issue| matches!(issue, QualityIssue::SignalToNoise { .. }))
            .expect("low SNR should be reported");
        assert!(!issue.blocking());
        assert!(measurement.quality.usable(false));
    }

    #[test]
    fn very_low_snr_blocks_correction() {
        let floor = floor_at(-21.0);
        let mut measurement = measurement_at(-20.0);
        let report = apply_signal_to_noise(&mut measurement, &floor).unwrap();
        assert!(report.worst_db < SNR_BLOCK_DB, "{report:?}");
        let issue = measurement
            .quality
            .issues
            .iter()
            .find(|issue| matches!(issue, QualityIssue::SignalToNoise { .. }))
            .expect("very low SNR should be reported");
        assert!(issue.blocking());
        assert!(!measurement.quality.usable(false));
    }

    #[test]
    fn a_floor_from_a_different_configuration_is_refused() {
        let floor = floor_at(-80.0);
        let mut measurement = measurement_at(-20.0);
        measurement.config.smoothing_octaves = 0.5;
        assert!(matches!(
            apply_signal_to_noise(&mut measurement, &floor),
            Err(MeasurementError::Config(_))
        ));
        assert!(measurement.quality.snr_worst_db.is_none());
    }

    #[test]
    fn applying_a_floor_twice_does_not_duplicate_the_issue() {
        let floor = floor_at(-30.0);
        let mut measurement = measurement_at(-20.0);
        apply_signal_to_noise(&mut measurement, &floor).unwrap();
        apply_signal_to_noise(&mut measurement, &floor).unwrap();
        let count = measurement
            .quality
            .issues
            .iter()
            .filter(|issue| matches!(issue, QualityIssue::SignalToNoise { .. }))
            .count();
        assert_eq!(count, 1);
    }

    #[test]
    fn a_silent_floor_is_rejected_instead_of_inventing_a_high_snr() {
        let cfg = MeasurementConfig::default();
        let mut session = NoiseFloorSession::new(cfg, None, 1).unwrap();
        for i in 0..50 {
            session
                .push(&flat_frame(-120.0, i as u64 + 1), 0.05)
                .unwrap();
        }
        assert!(matches!(
            session.finalize(),
            Err(MeasurementError::NoSignal)
        ));
    }

    #[test]
    fn a_stalled_floor_is_rejected() {
        let cfg = MeasurementConfig::default();
        let mut session = NoiseFloorSession::new(cfg, None, 1).unwrap();
        for i in 0..50 {
            let mut frame = flat_frame(-80.0, i as u64 + 1);
            frame.stalled = i % 2 == 0;
            session.push(&frame, 0.05).unwrap();
        }
        assert!(matches!(
            session.finalize(),
            Err(MeasurementError::InvalidResponse(_))
        ));
    }

    #[test]
    fn a_clipped_floor_is_preserved_so_the_app_can_refuse_it() {
        let cfg = MeasurementConfig::default();
        let mut session = NoiseFloorSession::new(cfg, None, 1).unwrap();
        for i in 0..50 {
            let mut f = frame(-10.0, i as u64 + 1);
            f.clipped = true;
            f.peak = 1.0;
            session.push(&f, 0.05).unwrap();
        }
        assert!(session.finalize().unwrap().clipped);
    }
}
