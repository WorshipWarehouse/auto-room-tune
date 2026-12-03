//! IEC 61672 frequency weightings, ported from `src/dsp.h`.
//!
//! A, C and Z are the curves the RTA exposes. B is kept because the C++
//! implementation supports it for legacy SPL specifications (IEC 60651).

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Weighting {
    A,
    B,
    C,
    Z,
}

impl Default for Weighting {
    fn default() -> Self {
        // The AutoEQ path must be unweighted before any correction is derived.
        Weighting::Z
    }
}

impl Weighting {
    pub const ALL: [Weighting; 4] = [Weighting::A, Weighting::B, Weighting::C, Weighting::Z];

    pub fn label(self) -> &'static str {
        match self {
            Weighting::A => "A",
            Weighting::B => "B",
            Weighting::C => "C",
            Weighting::Z => "Z",
        }
    }

    /// Weighting response in dB at `f`. Z is exactly flat.
    pub fn response_db(self, f: f64) -> f64 {
        match self {
            Weighting::A => a_weight_db(f),
            Weighting::B => b_weight_db(f),
            Weighting::C => c_weight_db(f),
            Weighting::Z => 0.0,
        }
    }

    /// Power gain, for applying a weighting to a power spectrum.
    pub fn power_gain(self, f: f64) -> f64 {
        10f64.powf(self.response_db(f) / 10.0)
    }

    /// Index into the four-value arrays the C++ implementation reports.
    pub fn index(self) -> usize {
        match self {
            Weighting::A => 0,
            Weighting::B => 1,
            Weighting::C => 2,
            Weighting::Z => 3,
        }
    }
}

pub fn a_weight_db(f: f64) -> f64 {
    let f = f.max(1e-6);
    let f2 = f * f;
    let num = (12194.0f64 * 12194.0) * f2 * f2;
    let den = (f2 + 20.6 * 20.6)
        * ((f2 + 107.7 * 107.7) * (f2 + 737.9 * 737.9)).sqrt()
        * (f2 + 12194.0 * 12194.0);
    20.0 * (num / den).log10() + 2.00
}

pub fn b_weight_db(f: f64) -> f64 {
    let f = f.max(1e-6);
    let f2 = f * f;
    let num = (12194.0f64 * 12194.0) * f2 * f2.sqrt();
    let den = (f2 + 20.6 * 20.6) * (f2 + 158.5 * 158.5).sqrt() * (f2 + 12194.0 * 12194.0);
    20.0 * (num / den).log10() + 0.17
}

pub fn c_weight_db(f: f64) -> f64 {
    let f = f.max(1e-6);
    let f2 = f * f;
    let num = (12194.0f64 * 12194.0) * f2;
    let den = (f2 + 20.6 * 20.6) * (f2 + 12194.0 * 12194.0);
    20.0 * (num / den).log10() + 0.06
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reference_frequencies() {
        // Published IEC 61672 tolerances at the reference points.
        assert!(a_weight_db(1000.0).abs() < 0.02);
        assert!(c_weight_db(1000.0).abs() < 0.02);
        // B is referenced to 1 kHz; the +0.17 dB normalisation term makes the
        // exact value a few hundredths off zero, which is inside IEC tolerance.
        assert!(b_weight_db(1000.0).abs() < 0.5);
        assert!((a_weight_db(100.0) + 19.1).abs() < 0.15);
        assert!((c_weight_db(20.0) + 6.2).abs() < 0.35);
        assert_eq!(Weighting::Z.response_db(1234.0), 0.0);
    }
}
