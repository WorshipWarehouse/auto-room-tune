//! Multi-position spatial averaging.
//!
//! The measurement is magnitude-only, so positions are combined in the power
//! domain. Averaging dB values would let a deep null at one seat dominate the
//! result more than it should; averaging squared pressure is the conservative
//! choice for incoherent room positions. The result is still a tonal-balance
//! measurement, not a phase-coherent spatial average.

use crate::{
    to_db_from_power, FrequencyResponse, MeasurementError, MeasurementResult, QualityIssue,
    ResponsePoint, SNR_BLOCK_DB, SNR_WARN_DB,
};

/// Above this RMS spread the set is still usable, but Review warns that one
/// correction may not fit every seat in the zone.
pub const SPATIAL_SPREAD_WARN_DB: f64 = 6.0;

/// A group of measurements taken at different microphone positions in the same
/// coverage zone. The app keeps this in memory while the operator moves the
/// microphone; only the combined result is used to build a correction.
#[derive(Clone, Debug)]
pub struct SpatialCapture {
    pub positions: Vec<MeasurementResult>,
}

impl SpatialCapture {
    pub fn new() -> Self {
        Self {
            positions: Vec::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.positions.is_empty()
    }

    pub fn len(&self) -> usize {
        self.positions.len()
    }

    pub fn push(&mut self, result: MeasurementResult) {
        self.positions.push(result);
    }

    pub fn remove_last(&mut self) -> Option<MeasurementResult> {
        self.positions.pop()
    }
}

impl Default for SpatialCapture {
    fn default() -> Self {
        Self::new()
    }
}

/// Combine at least two usable positions into one response.
///
/// Every position must have passed the normal quality gate. Mixing a clipped or
/// unstable position into a spatial average would hide the very problem the
/// quality gate exists to catch.
pub fn average_positions(
    positions: &[MeasurementResult],
    allow_loopback: bool,
) -> Result<MeasurementResult, MeasurementError> {
    if positions.len() < 2 {
        return Err(MeasurementError::Config(
            "a spatial average needs at least two positions".into(),
        ));
    }
    let first = &positions[0];
    for (index, position) in positions.iter().enumerate() {
        if !position.usable(allow_loopback) {
            return Err(MeasurementError::InvalidResponse(format!(
                "position {} failed the measurement quality checks: {}",
                index + 1,
                position
                    .quality
                    .blocking_issues()
                    .map(|issue| issue.message())
                    .collect::<Vec<_>>()
                    .join(" ")
            )));
        }
        if position.sample_rate != first.sample_rate || position.fft_size != first.fft_size {
            return Err(MeasurementError::InvalidResponse(
                "positions were captured with different audio formats".into(),
            ));
        }
        if position.calibration != first.calibration {
            return Err(MeasurementError::InvalidResponse(
                "positions were captured with different microphone calibrations".into(),
            ));
        }
    }

    let frequencies: Vec<f64> = first
        .absolute
        .points
        .iter()
        .map(|point| point.frequency_hz)
        .collect();
    if frequencies.len() < 4 {
        return Err(MeasurementError::InvalidResponse(
            "the first position has too few frequency points".into(),
        ));
    }

    let count = positions.len() as f64;
    let mut power_sum = vec![0.0; frequencies.len()];
    let mut per_band_db: Vec<Vec<f64>> =
        vec![Vec::with_capacity(positions.len()); frequencies.len()];
    for position in positions {
        for (i, frequency) in frequencies.iter().enumerate() {
            let db = position.absolute.gain_at(*frequency);
            if !db.is_finite() {
                return Err(MeasurementError::InvalidResponse(
                    "a position contains a non-finite response point".into(),
                ));
            }
            power_sum[i] += 10f64.powf(db / 10.0);
            per_band_db[i].push(db);
        }
    }

    let absolute_points: Vec<ResponsePoint> = frequencies
        .iter()
        .enumerate()
        .map(|(i, frequency)| ResponsePoint {
            frequency_hz: *frequency,
            gain_db: to_db_from_power(power_sum[i] / count),
        })
        .collect();
    let absolute = FrequencyResponse::new(absolute_points)?;
    let response = absolute.normalized(
        first.config.normalization_lo_hz,
        first.config.normalization_hi_hz,
    );

    let mut spatial_stds = Vec::with_capacity(frequencies.len());
    for values in &per_band_db {
        let mean = values.iter().sum::<f64>() / count;
        let variance = values
            .iter()
            .map(|value| (value - mean) * (value - mean))
            .sum::<f64>()
            / count;
        spatial_stds.push(variance.sqrt());
    }
    // RMS across bands, not a median: a single seat-dependent null is exactly
    // what a spatial average must expose, and a median can hide it.
    let spatial_spread_db = (spatial_stds.iter().map(|value| value * value).sum::<f64>()
        / spatial_stds.len() as f64)
        .sqrt();

    let mut quality = first.quality.clone();
    // Per-position SNR warnings are replaced below with one warning computed
    // from the aggregate worst band, so Review cannot show a warning that
    // contradicts the SNR values shown for the averaged result.
    quality
        .issues
        .retain(|issue| !matches!(issue, QualityIssue::SignalToNoise { .. }));
    quality.position_count = positions.len() as u32;
    quality.spatial_spread_db = spatial_spread_db;
    if spatial_spread_db > SPATIAL_SPREAD_WARN_DB {
        quality.issues.push(QualityIssue::LargeSpatialSpread {
            spread_db: spatial_spread_db,
            maximum: SPATIAL_SPREAD_WARN_DB,
        });
    }
    quality.duration_s = positions.iter().map(|position| position.duration_s).sum();
    quality.blocks = positions
        .iter()
        .map(|position| position.quality.blocks)
        .sum();
    quality.stalled_blocks = positions
        .iter()
        .map(|position| position.quality.stalled_blocks)
        .sum();
    quality.level_dbfs = positions
        .iter()
        .map(|position| position.quality.level_dbfs)
        .sum::<f64>()
        / count;
    quality.level_dba_dbfs = mean_measured(
        positions
            .iter()
            .filter_map(|position| position.quality.level_dba_dbfs),
    );
    quality.level_dbc_dbfs = mean_measured(
        positions
            .iter()
            .filter_map(|position| position.quality.level_dbc_dbfs),
    );
    quality.peak = positions
        .iter()
        .map(|position| position.quality.peak)
        .fold(0.0, f64::max);
    quality.clipped = positions.iter().any(|position| position.quality.clipped);
    quality.stability_db = positions
        .iter()
        .map(|position| position.quality.stability_db)
        .fold(0.0, f64::max);
    quality.spectral_range_db = positions
        .iter()
        .map(|position| position.quality.spectral_range_db)
        .fold(0.0, f64::max);
    quality.flatness_db = positions
        .iter()
        .map(|position| position.quality.flatness_db)
        .sum::<f64>()
        / count;
    // The floor is shared across positions when the set is comparable, but a
    // position may have been captured without one. Keep “not measured” when no
    // position has an SNR value, and use the worst band across the set.
    let floors: Vec<f64> = positions
        .iter()
        .filter_map(|position| position.quality.noise_floor_dbfs)
        .collect();
    quality.noise_floor_dbfs =
        (!floors.is_empty()).then(|| floors.iter().sum::<f64>() / floors.len() as f64);
    quality.snr_worst_db = positions
        .iter()
        .filter_map(|position| position.quality.snr_worst_db)
        .reduce(f64::min);
    let snr_medians: Vec<f64> = positions
        .iter()
        .filter_map(|position| position.quality.snr_median_db)
        .collect();
    quality.snr_median_db = (!snr_medians.is_empty())
        .then(|| snr_medians.iter().sum::<f64>() / snr_medians.len() as f64);
    quality.snr_worst_frequency_hz = positions
        .iter()
        .filter_map(|position| {
            Some((
                position.quality.snr_worst_db?,
                position.quality.snr_worst_frequency_hz?,
            ))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, frequency_hz)| frequency_hz);
    for position in positions {
        for issue in &position.quality.issues {
            if matches!(issue, QualityIssue::SignalToNoise { .. }) {
                continue;
            }
            if !quality.issues.contains(issue) {
                quality.issues.push(issue.clone());
            }
        }
    }
    if let (Some(worst_db), Some(worst_frequency_hz)) =
        (quality.snr_worst_db, quality.snr_worst_frequency_hz)
    {
        if worst_db < SNR_WARN_DB {
            quality.issues.push(QualityIssue::SignalToNoise {
                worst_db,
                worst_frequency_hz,
                warn_db: SNR_WARN_DB,
                minimum_db: SNR_BLOCK_DB,
            });
        }
    }

    Ok(MeasurementResult {
        response,
        absolute,
        quality,
        duration_s: positions.iter().map(|position| position.duration_s).sum(),
        sample_rate: first.sample_rate,
        fft_size: first.fft_size,
        config: first.config.clone(),
        captured_epoch_s: positions
            .last()
            .map(|position| position.captured_epoch_s)
            .unwrap_or(first.captured_epoch_s),
        calibration: first.calibration.clone(),
    })
}

/// Average the positions that actually hold a reading. A set where no position
/// carries one stays “not measured” instead of becoming zero.
fn mean_measured(values: impl Iterator<Item = f64>) -> Option<f64> {
    let values: Vec<f64> = values.filter(|value| value.is_finite()).collect();
    (!values.is_empty()).then(|| values.iter().sum::<f64>() / values.len() as f64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MeasurementConfig, QualityReport};

    fn flat(db: f64) -> FrequencyResponse {
        FrequencyResponse::new(vec![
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
        .unwrap()
    }

    fn result(db: f64) -> MeasurementResult {
        MeasurementResult {
            response: flat(db),
            absolute: flat(db),
            quality: QualityReport {
                level_dbfs: -25.0,
                duration_s: 8.0,
                blocks: 160,
                ..QualityReport::default()
            },
            duration_s: 8.0,
            sample_rate: 48_000,
            fft_size: 16_384,
            config: MeasurementConfig::default(),
            captured_epoch_s: 1,
            calibration: None,
        }
    }

    #[test]
    fn power_average_is_used_instead_of_db_average() {
        let mut low = result(-20.0);
        let mut high = result(-10.0);
        low.absolute = flat(-20.0);
        high.absolute = flat(-10.0);
        let combined = average_positions(&[low, high], false).unwrap();
        // 10*log10((10^-2 + 10^-1)/2) = -12.6 dB, not -15 dB.
        assert!((combined.absolute.points[0].gain_db + 12.6).abs() < 0.1);
        assert_eq!(combined.quality.position_count, 2);
    }

    #[test]
    fn spatial_average_keeps_the_worst_snr_band_across_positions() {
        let mut first = result(-20.0);
        first.quality.snr_worst_db = Some(20.0);
        first.quality.snr_median_db = Some(30.0);
        first.quality.snr_worst_frequency_hz = Some(100.0);
        first.quality.noise_floor_dbfs = Some(-70.0);
        first.quality.issues.push(QualityIssue::SignalToNoise {
            worst_db: 18.0,
            worst_frequency_hz: 100.0,
            warn_db: SNR_WARN_DB,
            minimum_db: SNR_BLOCK_DB,
        });
        let mut second = result(-21.0);
        second.quality.snr_worst_db = Some(9.0);
        second.quality.snr_median_db = Some(21.0);
        second.quality.snr_worst_frequency_hz = Some(63.0);
        second.quality.noise_floor_dbfs = Some(-68.0);
        second.quality.issues.push(QualityIssue::SignalToNoise {
            worst_db: 7.0,
            worst_frequency_hz: 63.0,
            warn_db: SNR_WARN_DB,
            minimum_db: SNR_BLOCK_DB,
        });
        let combined = average_positions(&[first, second], false).unwrap();
        assert_eq!(combined.quality.snr_worst_db, Some(9.0));
        assert_eq!(combined.quality.snr_worst_frequency_hz, Some(63.0));
        assert!((combined.quality.snr_median_db.unwrap() - 25.5).abs() < 1e-9);
        assert!((combined.quality.noise_floor_dbfs.unwrap() + 69.0).abs() < 1e-9);
        let issues: Vec<_> = combined
            .quality
            .issues
            .iter()
            .filter(|issue| matches!(issue, QualityIssue::SignalToNoise { .. }))
            .collect();
        assert_eq!(
            issues.len(),
            1,
            "one aggregate SNR warning, not per-position copies"
        );
        let QualityIssue::SignalToNoise {
            worst_db,
            worst_frequency_hz,
            ..
        } = issues[0]
        else {
            unreachable!();
        };
        assert_eq!(*worst_db, 9.0);
        assert_eq!(*worst_frequency_hz, 63.0);
        assert!(!issues[0].blocking());
    }

    #[test]
    fn a_spatial_average_with_a_very_low_worst_snr_is_blocked() {
        let mut first = result(-20.0);
        first.quality.snr_worst_db = Some(12.0);
        first.quality.snr_worst_frequency_hz = Some(100.0);
        first.quality.noise_floor_dbfs = Some(-70.0);
        let mut second = result(-21.0);
        second.quality.snr_worst_db = Some(5.0);
        second.quality.snr_worst_frequency_hz = Some(63.0);
        second.quality.noise_floor_dbfs = Some(-70.0);
        let combined = average_positions(&[first, second], false).unwrap();
        let issue = combined
            .quality
            .issues
            .iter()
            .find(|issue| matches!(issue, QualityIssue::SignalToNoise { .. }))
            .expect("the aggregate SNR warning is present");
        assert!(issue.blocking());
        assert!(!combined.quality.usable(false));
    }

    #[test]
    fn a_spatial_average_without_a_floor_stays_not_measured() {
        let combined = average_positions(&[result(-20.0), result(-21.0)], false).unwrap();
        assert_eq!(combined.quality.noise_floor_dbfs, None);
        assert_eq!(combined.quality.snr_worst_db, None);
        assert_eq!(combined.quality.snr_median_db, None);
        assert_eq!(combined.quality.snr_worst_frequency_hz, None);
    }

    #[test]
    fn a_spatial_average_needs_two_positions() {
        assert!(average_positions(&[result(-20.0)], false).is_err());
    }

    #[test]
    fn an_unusable_position_is_refused() {
        let mut bad = result(-20.0);
        bad.quality.clipped = true;
        bad.quality.issues.push(crate::QualityIssue::Clipping);
        assert!(average_positions(&[result(-20.0), bad], false).is_err());
    }

    #[test]
    fn a_large_spread_warns_without_blocking_the_average() {
        let low = result(-20.0);
        let high = result(-5.0);
        let combined = average_positions(&[low, high], false).unwrap();
        assert!(combined.quality.spatial_spread_db > SPATIAL_SPREAD_WARN_DB);
        assert!(combined.quality.usable(false));
        assert!(combined
            .quality
            .issues
            .iter()
            .any(|issue| matches!(issue, QualityIssue::LargeSpatialSpread { .. })));
    }

    #[test]
    fn mixed_microphone_calibrations_are_refused() {
        let mut a = result(-20.0);
        let mut b = result(-20.0);
        a.calibration = Some("mic-a.csv".into());
        b.calibration = Some("mic-b.csv".into());
        assert!(average_positions(&[a, b], false).is_err());
    }

    #[test]
    fn spread_is_reported() {
        let mut a = result(-20.0);
        let mut b = result(-20.0);
        a.absolute = flat(-20.0);
        b.absolute = FrequencyResponse::new(vec![
            ResponsePoint {
                frequency_hz: 20.0,
                gain_db: -20.0,
            },
            ResponsePoint {
                frequency_hz: 100.0,
                gain_db: -18.0,
            },
            ResponsePoint {
                frequency_hz: 1_000.0,
                gain_db: -14.0,
            },
            ResponsePoint {
                frequency_hz: 20_000.0,
                gain_db: -20.0,
            },
        ])
        .unwrap();
        let combined = average_positions(&[a, b], false).unwrap();
        assert!(combined.quality.spatial_spread_db > 1.0);
        assert_eq!(combined.quality.position_count, 2);
    }
}
