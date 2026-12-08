//! IEC 61672 frequency weightings, ported from `src/dsp.h`.
//!
//! A, C and Z are the curves the RTA exposes. B is kept because the C++
//! implementation supports it for legacy SPL specifications (IEC 60651).

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Weighting {
    A,
    B,
    C,
    /// The AutoEQ path must be unweighted before any correction is derived.
    #[default]
    Z,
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

/// First centre frequency of the WING RTA's 120 one-twelfth-octave bands.
pub const RTA_FIRST_BAND_HZ: f64 = 20.0;
/// Band spacing of the WING RTA: twelve bands per octave.
pub const RTA_BANDS_PER_OCTAVE: f64 = 12.0;

/// Weighting offset, in dB, that a set of one-twelfth-octave band levels
/// receives from `weighting`. Bands start at 20 Hz (`20 Hz · 2^(n/12)`).
///
/// The result is relative to the unweighted sum of the same bands, so adding it
/// to the console's own broadband level gives that level A- or C-weighted on
/// the console's scale instead of the band-sum scale (+20 dB for 120 equal
/// bands). The band centre carries the weighting for the whole band, which is
/// accurate enough for comparing two sides or two captures through the same
/// microphone and preamp; it is not a calibrated SPL measurement.
///
/// Returns `None` when no band is finite, so a missing capture is never
/// reported as a level.
pub fn weighted_band_offset_db(bands_db: &[f64], weighting: Weighting) -> Option<f64> {
    let mut total = 0.0;
    let mut weighted = 0.0;
    let mut used = false;
    for (index, &db) in bands_db.iter().enumerate() {
        if !db.is_finite() {
            continue;
        }
        let frequency_hz =
            RTA_FIRST_BAND_HZ * 2f64.powf(index as f64 * RTA_BANDS_PER_OCTAVE.recip());
        let power = 10f64.powf(db / 10.0);
        total += power;
        weighted += power * weighting.power_gain(frequency_hz);
        used = true;
    }
    (used && total > 0.0).then(|| 10.0 * (weighted / total).max(1e-20).log10())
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

    #[test]
    fn a_single_band_is_weighted_at_its_centre_frequency() {
        // Band 68 is 20 Hz · 2^(68/12) ≈ 1016 Hz, where A and C are ~0 dB.
        let mut bands = vec![f64::NAN; 120];
        bands[68] = -40.0;
        let a = weighted_band_offset_db(&bands, Weighting::A).unwrap();
        let c = weighted_band_offset_db(&bands, Weighting::C).unwrap();
        assert!(a.abs() < 0.1, "A offset reads {a} dB");
        assert!(c.abs() < 0.01, "C offset reads {c} dB");
    }

    #[test]
    fn a_flat_band_set_weights_low_frequencies_down() {
        let bands = vec![-60.0; 120];
        let a = weighted_band_offset_db(&bands, Weighting::A).unwrap();
        let c = weighted_band_offset_db(&bands, Weighting::C).unwrap();
        assert!(a < -2.0, "A offset {a} dB should be clearly negative");
        assert!(c > a, "C offset {c} dB should sit above A {a} dB");
        assert!(c < 0.5, "C offset {c} dB should stay near flat");
        assert_eq!(
            weighted_band_offset_db(&[f64::NAN; 120], Weighting::A),
            None
        );
    }
}
