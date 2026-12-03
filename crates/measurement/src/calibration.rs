//! Measurement-microphone calibration.
//!
//! A mic file describes the microphone's deviation from flat, so it is
//! **subtracted** from the measured spectrum. That is the opposite sign to a
//! target curve, which is why the two formats are separate types rather than
//! one shared "curve" with a flag.

use audio_engine::BinCorrection;
use serde::{Deserialize, Serialize};

use crate::MeasurementError;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MicCalibration {
    pub name: String,
    /// Sorted (Hz, response dB) points.
    pub points: Vec<(f64, f64)>,
}

impl MicCalibration {
    pub fn from_text(name: impl Into<String>, text: &str) -> Result<Self, MeasurementError> {
        let mut points = Vec::new();
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
                continue;
            }
            let fields: Vec<&str> = line
                .split(|c: char| c == ',' || c == ';' || c.is_whitespace())
                .filter(|s| !s.is_empty())
                .collect();
            if fields.len() < 2 {
                continue;
            }
            let (Ok(f), Ok(db)) = (fields[0].parse::<f64>(), fields[1].parse::<f64>()) else {
                // Calibration files commonly start with a quoted model/serial
                // header. Skip non-numeric rows instead of failing the import.
                continue;
            };
            if f > 0.0 && f.is_finite() && db.is_finite() {
                points.push((f, db));
            }
        }
        if points.len() < 2 {
            return Err(MeasurementError::Calibration(
                "no frequency/response pairs found".into(),
            ));
        }
        points.sort_by(|a, b| a.0.total_cmp(&b.0));
        points.dedup_by(|a, b| (a.0 - b.0).abs() < 1e-9);
        let name = name.into();
        Ok(Self { name, points })
    }

    pub fn to_text(&self) -> String {
        let mut out = String::from("# Wing AutoEQ microphone calibration\n");
        out.push_str("# frequency_hz,response_db\n");
        for (f, db) in &self.points {
            out.push_str(&format!("{f:.6},{db:.6}\n"));
        }
        out
    }

    pub fn to_bin_correction(&self) -> BinCorrection {
        // `from_points` sorts and validates again; the data here is already
        // valid, so the default correction is a safe fallback.
        BinCorrection::from_points(self.points.clone()).unwrap_or_default()
    }

    /// The correction applied to the spectrum at `f` (positive means the mic
    /// reads high, so the level is reduced).
    pub fn response_at(&self, f: f64) -> f64 {
        if self.points.is_empty() {
            return 0.0;
        }
        if f <= self.points[0].0 {
            return self.points[0].1;
        }
        if f >= self.points[self.points.len() - 1].0 {
            return self.points[self.points.len() - 1].1;
        }
        let hi = self.points.partition_point(|p| p.0 <= f);
        let (f0, v0) = self.points[hi - 1];
        let (f1, v1) = self.points[hi];
        let u = (f.ln() - f0.ln()) / (f1.ln() - f0.ln());
        v0 + u * (v1 - v0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rew_style_files() {
        let text = "\"miniDSP UMIK-1\"\n\
                    * Serial 12345\n\
                    # Hz dB\n\
                    20 -1.2\n\
                    1000,0.0\n\
                    20000\t0.8\n";
        let cal = MicCalibration::from_text("UMIK", text).unwrap();
        assert_eq!(cal.points.len(), 3);
        assert!((cal.response_at(1000.0)).abs() < 1e-12);
    }

    #[test]
    fn correction_is_subtracted_from_the_spectrum() {
        let cal = MicCalibration::from_text("x", "20,2\n1000,2\n20000,2\n").unwrap();
        let corr = cal.to_bin_correction();
        // +2 dB mic response means measured power must drop by 2 dB.
        let gain = corr.power_gain(1000.0);
        assert!((10.0 * gain.log10() + 2.0).abs() < 1e-9);
    }

    #[test]
    fn rejects_files_without_data() {
        assert!(MicCalibration::from_text("x", "serial 1234\nmodel foo\n").is_err());
    }

    #[test]
    fn round_trips_through_text() {
        let cal = MicCalibration::from_text("x", "20,-1\n1000,0\n20000,1\n").unwrap();
        let back = MicCalibration::from_text("x", &cal.to_text()).unwrap();
        assert_eq!(cal, back);
    }

    #[test]
    fn interpolates_in_log_frequency() {
        let cal = MicCalibration::from_text("x", "100,0\n400,4\n").unwrap();
        assert!((cal.response_at(200.0) - 2.0).abs() < 1e-9);
        assert_eq!(cal.response_at(50.0), 0.0);
    }
}
