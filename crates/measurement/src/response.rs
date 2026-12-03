//! A measured frequency response on its own frequency grid.

use serde::{Deserialize, Serialize};

use crate::{interpolate_log, MeasurementError};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ResponsePoint {
    pub frequency_hz: f64,
    pub gain_db: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FrequencyResponse {
    pub points: Vec<ResponsePoint>,
}

impl FrequencyResponse {
    pub fn new(mut points: Vec<ResponsePoint>) -> Result<Self, MeasurementError> {
        points.sort_by(|a, b| a.frequency_hz.total_cmp(&b.frequency_hz));
        if points.len() < 2 {
            return Err(MeasurementError::InvalidResponse(
                "a response needs at least two points".into(),
            ));
        }
        let mut previous = f64::NEG_INFINITY;
        for p in &points {
            if !p.frequency_hz.is_finite() || p.frequency_hz <= 0.0 || !p.gain_db.is_finite() {
                return Err(MeasurementError::InvalidResponse(
                    "response contains a non-finite point".into(),
                ));
            }
            if p.frequency_hz <= previous {
                return Err(MeasurementError::InvalidResponse(
                    "response frequencies must be unique".into(),
                ));
            }
            previous = p.frequency_hz;
        }
        Ok(Self { points })
    }

    pub fn gain_at(&self, f: f64) -> f64 {
        interpolate_log(
            &self
                .points
                .iter()
                .map(|p| (p.frequency_hz, p.gain_db))
                .collect::<Vec<_>>(),
            f,
        )
    }

    pub fn mean_db(&self, f_lo: f64, f_hi: f64) -> f64 {
        if f_hi <= f_lo {
            return 0.0;
        }
        let n = 160;
        let (a, b) = (f_lo.ln(), f_hi.ln());
        let mut sum = 0.0;
        for i in 0..n {
            let u = i as f64 / (n - 1) as f64;
            sum += self.gain_at((a + u * (b - a)).exp());
        }
        sum / n as f64
    }

    pub fn normalized(&self, f_lo: f64, f_hi: f64) -> Self {
        let mean = self.mean_db(f_lo, f_hi);
        Self {
            points: self
                .points
                .iter()
                .map(|p| ResponsePoint {
                    frequency_hz: p.frequency_hz,
                    gain_db: p.gain_db - mean,
                })
                .collect(),
        }
    }

    pub fn shifted(&self, db: f64) -> Self {
        Self {
            points: self
                .points
                .iter()
                .map(|p| ResponsePoint {
                    frequency_hz: p.frequency_hz,
                    gain_db: p.gain_db + db,
                })
                .collect(),
        }
    }

    pub fn min_max_frequency(&self) -> (f64, f64) {
        (
            self.points[0].frequency_hz,
            self.points[self.points.len() - 1].frequency_hz,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn curve() -> FrequencyResponse {
        FrequencyResponse::new(vec![
            ResponsePoint {
                frequency_hz: 20.0,
                gain_db: 0.0,
            },
            ResponsePoint {
                frequency_hz: 1000.0,
                gain_db: 0.0,
            },
            ResponsePoint {
                frequency_hz: 20000.0,
                gain_db: 0.0,
            },
        ])
        .unwrap()
    }

    #[test]
    fn flat_has_zero_mean_and_normal() {
        let c = curve();
        assert!(c.mean_db(200.0, 2000.0).abs() < 1e-12);
        assert!(c
            .normalized(200.0, 2000.0)
            .points
            .iter()
            .all(|p| p.gain_db.abs() < 1e-12));
    }

    #[test]
    fn normalizing_a_tilt_sets_midband_to_zero() {
        let tilted = FrequencyResponse::new(vec![
            ResponsePoint {
                frequency_hz: 20.0,
                gain_db: 6.0,
            },
            ResponsePoint {
                frequency_hz: 200.0,
                gain_db: 6.0,
            },
            ResponsePoint {
                frequency_hz: 2000.0,
                gain_db: 6.0,
            },
            ResponsePoint {
                frequency_hz: 20000.0,
                gain_db: 6.0,
            },
        ])
        .unwrap()
        .normalized(200.0, 2000.0);
        assert!(tilted.gain_at(1000.0).abs() < 1e-9);
    }
}
