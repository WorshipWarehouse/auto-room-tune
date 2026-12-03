//! Target frequency-response curves.
//!
//! A target is a list of (frequency, gain) points interpolated linearly in
//! log-frequency. It is deliberately *not* stored on GEQ band centres: the RTA,
//! the console's 31-band GEQ and a target curve are three separate frequency
//! domains, and conflating them makes imported targets lossy.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TargetPoint {
    pub frequency_hz: f64,
    pub gain_db: f64,
}

impl TargetPoint {
    pub fn new(frequency_hz: f64, gain_db: f64) -> Self {
        Self {
            frequency_hz,
            gain_db,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TargetCurve {
    pub name: String,
    /// Sorted by frequency. Every curve has at least two points.
    pub points: Vec<TargetPoint>,
}

impl Default for TargetCurve {
    fn default() -> Self {
        Self::flat()
    }
}

impl TargetCurve {
    pub fn flat() -> Self {
        Self {
            name: "Flat".to_string(),
            points: vec![TargetPoint::new(20.0, 0.0), TargetPoint::new(20_000.0, 0.0)],
        }
    }

    pub fn new(name: impl Into<String>, mut points: Vec<TargetPoint>) -> Result<Self, CurveError> {
        points.sort_by(|a, b| a.frequency_hz.total_cmp(&b.frequency_hz));
        let curve = Self {
            name: name.into(),
            points,
        };
        curve.validate()?;
        Ok(curve)
    }

    pub fn validate(&self) -> Result<(), CurveError> {
        if self.name.trim().is_empty() {
            return Err(CurveError::EmptyName);
        }
        if self.points.len() < 2 {
            return Err(CurveError::TooFewPoints(self.points.len()));
        }
        let mut previous = f64::NEG_INFINITY;
        for (i, p) in self.points.iter().enumerate() {
            if !p.frequency_hz.is_finite() || !p.gain_db.is_finite() {
                return Err(CurveError::NonFinite(i));
            }
            if p.frequency_hz <= 0.0 {
                return Err(CurveError::NonPositiveFrequency(p.frequency_hz));
            }
            if p.frequency_hz <= previous {
                return Err(CurveError::UnsortedOrDuplicate(i));
            }
            previous = p.frequency_hz;
        }
        Ok(())
    }

    /// Linear interpolation in log-frequency. Outside the point range the
    /// endpoint value is held, so a target never invents a slope beyond its
    /// data.
    pub fn gain_at(&self, f: f64) -> f64 {
        if self.points.is_empty() {
            return 0.0;
        }
        if f <= self.points[0].frequency_hz {
            return self.points[0].gain_db;
        }
        let last = self.points[self.points.len() - 1];
        if f >= last.frequency_hz {
            return last.gain_db;
        }
        let hi = self.points.partition_point(|p| p.frequency_hz <= f);
        let lo = &self.points[hi - 1];
        let up = &self.points[hi];
        if up.frequency_hz <= lo.frequency_hz {
            return up.gain_db;
        }
        let u = (f.ln() - lo.frequency_hz.ln()) / (up.frequency_hz.ln() - lo.frequency_hz.ln());
        lo.gain_db + u * (up.gain_db - lo.gain_db)
    }

    pub fn sample(&self, frequencies: &[f64]) -> Vec<f64> {
        frequencies.iter().map(|&f| self.gain_at(f)).collect()
    }

    pub fn to_csv(&self) -> String {
        let mut out = String::from(
            "# Wing AutoEQ target curve\n# frequency_hz,gain_db\nfrequency_hz,gain_db\n",
        );
        for p in &self.points {
            out.push_str(&format!("{:.6},{:.6}\n", p.frequency_hz, p.gain_db));
        }
        out
    }

    pub fn from_csv(name: impl Into<String>, text: &str) -> Result<Self, CurveError> {
        let name = name.into();
        let mut points = Vec::new();
        for (line_no, raw) in text.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
                continue;
            }
            let fields: Vec<&str> = line
                .split(|c: char| c == ',' || c == ';' || c.is_whitespace())
                .filter(|s| !s.is_empty())
                .collect();
            if fields.len() < 2 {
                return Err(CurveError::Csv {
                    line: line_no + 1,
                    message: "expected frequency_hz,gain_db".into(),
                });
            }
            // Headers may follow comment lines, so identify them by name rather
            // than by line number. Without this, our own exported header fails
            // to import.
            if fields[0].eq_ignore_ascii_case("frequency_hz")
                || fields[0].eq_ignore_ascii_case("frequency")
                || fields[0].eq_ignore_ascii_case("hz")
            {
                continue;
            }
            let f: f64 = fields[0].parse().map_err(|_| CurveError::Csv {
                line: line_no + 1,
                message: format!("'{}' is not a frequency in Hz", fields[0]),
            })?;
            let g: f64 = fields[1].parse().map_err(|_| CurveError::Csv {
                line: line_no + 1,
                message: format!("'{}' is not a gain in dB", fields[1]),
            })?;
            if !f.is_finite() || !g.is_finite() {
                return Err(CurveError::Csv {
                    line: line_no + 1,
                    message: "frequency and gain must be finite".into(),
                });
            }
            points.push(TargetPoint::new(f, g));
        }
        // Header rows can appear after comments; drop points that are exactly
        // duplicated at the same frequency (common in exported files).
        points.dedup_by(|a, b| (a.frequency_hz - b.frequency_hz).abs() < 1e-9);
        Self::new(name, points)
    }

    pub fn with_point(&self, frequency_hz: f64, gain_db: f64) -> Result<Self, CurveError> {
        let mut points = self.points.clone();
        points.push(TargetPoint::new(frequency_hz, gain_db));
        Self::new(self.name.clone(), points)
    }

    pub fn with_updated_point(
        &self,
        index: usize,
        frequency_hz: f64,
        gain_db: f64,
    ) -> Result<Self, CurveError> {
        if index >= self.points.len() {
            return Err(CurveError::PointIndex(index));
        }
        let mut points = self.points.clone();
        points[index] = TargetPoint::new(frequency_hz, gain_db);
        Self::new(self.name.clone(), points)
    }

    pub fn without_point(&self, index: usize) -> Result<Self, CurveError> {
        if self.points.len() <= 2 {
            return Err(CurveError::TooFewPoints(2));
        }
        if index >= self.points.len() {
            return Err(CurveError::PointIndex(index));
        }
        let mut points = self.points.clone();
        points.remove(index);
        Self::new(self.name.clone(), points)
    }

    pub fn renamed(&self, name: impl Into<String>) -> Result<Self, CurveError> {
        Self::new(name, self.points.clone())
    }

    pub fn duplicate(&self, new_name: impl Into<String>) -> Result<Self, CurveError> {
        Self::new(new_name, self.points.clone())
    }

    /// Mean gain over a log-spaced range. Used to align a target's arbitrary
    /// absolute offset with a measured response before comparison.
    pub fn mean_db(&self, f_lo: f64, f_hi: f64, points: usize) -> f64 {
        if f_hi <= f_lo || points == 0 {
            return 0.0;
        }
        let (lo, hi) = (f_lo.ln(), f_hi.ln());
        let mut sum = 0.0;
        for i in 0..points {
            let u = i as f64 / (points.max(2) - 1) as f64;
            sum += self.gain_at((lo + u * (hi - lo)).exp());
        }
        sum / points as f64
    }

    /// The curve shifted so its mean over `f_lo..f_hi` is zero.
    pub fn normalized(&self, f_lo: f64, f_hi: f64) -> Self {
        let mean = self.mean_db(f_lo, f_hi, 120);
        let mut out = self.clone();
        for p in &mut out.points {
            p.gain_db -= mean;
        }
        out
    }
}

#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum CurveError {
    #[error("a target curve needs at least two points (has {0})")]
    TooFewPoints(usize),
    #[error("target curve name must not be empty")]
    EmptyName,
    #[error("point {0} is not finite")]
    NonFinite(usize),
    #[error("frequency must be positive, got {0}")]
    NonPositiveFrequency(f64),
    #[error("point {0} is out of order or duplicates a frequency")]
    UnsortedOrDuplicate(usize),
    #[error("no point at index {0}")]
    PointIndex(usize),
    #[error("line {line}: {message}")]
    Csv { line: usize, message: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_is_flat_everywhere() {
        let c = TargetCurve::flat();
        for f in [20.0, 100.0, 1000.0, 20_000.0] {
            assert_eq!(c.gain_at(f), 0.0);
        }
    }

    #[test]
    fn interpolates_in_log_frequency() {
        let c = TargetCurve::new(
            "House",
            vec![TargetPoint::new(100.0, 0.0), TargetPoint::new(400.0, 6.0)],
        )
        .unwrap();
        // 200 Hz is exactly halfway in log2 space.
        assert!((c.gain_at(200.0) - 3.0).abs() < 1e-9);
        assert_eq!(c.gain_at(50.0), 0.0);
        assert_eq!(c.gain_at(800.0), 6.0);
    }

    #[test]
    fn csv_round_trip() {
        let c = TargetCurve::new(
            "Custom",
            vec![
                TargetPoint::new(20.0, 2.0),
                TargetPoint::new(1000.0, 0.0),
                TargetPoint::new(20000.0, -3.0),
            ],
        )
        .unwrap();
        let csv = c.to_csv();
        let back = TargetCurve::from_csv("Custom", &csv).unwrap();
        assert_eq!(c, back);
    }

    #[test]
    fn csv_rejects_bad_values_with_line_number() {
        let err = TargetCurve::from_csv("x", "20,0\nabc,1\n").unwrap_err();
        assert!(matches!(err, CurveError::Csv { line: 2, .. }));
    }

    #[test]
    fn csv_accepts_whitespace_and_comments() {
        let c = TargetCurve::from_csv("x", "# comment\n20 0\n1000\t-2\n20000 0\n").unwrap();
        assert_eq!(c.points.len(), 3);
        assert!((c.gain_at(1000.0) + 2.0).abs() < 1e-12);
    }

    #[test]
    fn validation_rejects_duplicates_and_nonpositive() {
        assert!(TargetCurve::new(
            "x",
            vec![TargetPoint::new(100.0, 0.0), TargetPoint::new(100.0, 1.0)]
        )
        .is_err());
        assert!(TargetCurve::new(
            "x",
            vec![TargetPoint::new(0.0, 0.0), TargetPoint::new(100.0, 1.0)]
        )
        .is_err());
    }

    #[test]
    fn normalization_centres_the_midband() {
        let c = TargetCurve::new(
            "Tilted",
            vec![
                TargetPoint::new(20.0, 6.0),
                TargetPoint::new(200.0, 6.0),
                TargetPoint::new(20000.0, 6.0),
            ],
        )
        .unwrap()
        .normalized(200.0, 2000.0);
        assert!(c.gain_at(1000.0).abs() < 1e-9);
    }

    #[test]
    fn editing_keeps_points_sorted() {
        let c = TargetCurve::flat()
            .with_point(1000.0, 3.0)
            .unwrap()
            .with_point(100.0, -1.0)
            .unwrap();
        let freqs: Vec<f64> = c.points.iter().map(|p| p.frequency_hz).collect();
        let mut sorted = freqs.clone();
        sorted.sort_by(f64::total_cmp);
        assert_eq!(freqs, sorted);
    }
}
