//! Model of the Behringer WING's 31-band graphic EQ.
//!
//! Protocol facts (verified against the WING Remote Protocols document and
//! libwing's property map, both firmware 3.0.x):
//!
//! * 31 bands, 20 Hz … 20 kHz, one third of an octave apart.
//! * Each band is `linf [-15, 15, 121]` dB, i.e. 0.25 dB steps.
//! * `type` is `STD` or `TRU` (the console's TRUE CURVE mode).
//! * The effect lives in one of the FX slots. Its band node ids are not in
//!   libwing's static property map (that map was captured without a GEQ
//!   loaded), so they are discovered read-only from the loaded model's node
//!   definitions at `/fx/{1..16}/mdl` and never guessed.
//!
//! The exact digital filter coefficients are not published. The standard model
//! here is a cascade of constant-Q peaking biquads with Q = 4.318 (the Q whose
//! -3 dB bandwidth is exactly one third of an octave), which is the textbook
//! design for a 1/3-octave graphic EQ. TRUE CURVE is documented as compensating
//! the interaction between adjacent bands so the resulting curve follows the
//! sliders; it is modelled as interpolation through the band values in
//! log-frequency. Both assumptions are recorded in docs/geq-model.md together
//! with the procedure for validating them on a real console.

use serde::{Deserialize, Serialize};

pub const BAND_COUNT: usize = 31;
/// The PIA 560 emulates an API 560: ten fixed octave bands from 31 Hz to
/// 16 kHz. WING exposes it only on bus, matrix and main strips.
pub const PIA_BAND_COUNT: usize = 10;
/// The WING's own GEQ/digital domain sample rate.
pub const GEQ_SAMPLE_RATE: f64 = 48_000.0;
pub const MIN_GAIN_DB: f64 = -15.0;
pub const MAX_GAIN_DB: f64 = 15.0;
/// 121 discrete values across -15…+15 dB.
pub const GAIN_STEP_DB: f64 = 0.25;

pub const BAND_CENTERS_HZ: [f64; BAND_COUNT] = [
    20.0, 25.0, 31.5, 40.0, 50.0, 63.0, 80.0, 100.0, 125.0, 160.0, 200.0, 250.0, 315.0, 400.0,
    500.0, 630.0, 800.0, 1000.0, 1250.0, 1600.0, 2000.0, 2500.0, 3150.0, 4000.0, 5000.0, 6300.0,
    8000.0, 10000.0, 12500.0, 16000.0, 20000.0,
];

/// Parameter names as they appear under `/fx/{slot}/GEQ/`.
pub const BAND_PARAMS: [&str; BAND_COUNT] = [
    "20", "25", "31", "40", "50", "63", "80", "100", "125", "160", "200", "250", "315", "400",
    "500", "630", "800", "1k", "1k25", "1k6", "2k", "2k5", "3k15", "4k", "5k", "6k3", "8k", "10k",
    "12k5", "16k", "20k",
];

pub const BAND_LABELS: [&str; BAND_COUNT] = [
    "20", "25", "31", "40", "50", "63", "80", "100", "125", "160", "200", "250", "315", "400",
    "500", "630", "800", "1k", "1.25k", "1.6k", "2k", "2.5k", "3.15k", "4k", "5k", "6.3k", "8k",
    "10k", "12.5k", "16k", "20k",
];

/// Indices into the 31-band grid for the ten PIA 560 centres. The grid already
/// contains every PIA centre, so the app keeps one state type and optimizer.
pub const PIA_BAND_INDICES: [usize; PIA_BAND_COUNT] = [2, 5, 8, 11, 14, 17, 20, 23, 26, 29];
pub const PIA_BAND_PARAMS: [&str; PIA_BAND_COUNT] = [
    "31", "63", "125", "250", "500", "1k", "2k", "4k", "8k", "16k",
];
pub const PIA_BAND_LABELS: [&str; PIA_BAND_COUNT] = [
    "31", "63", "125", "250", "500", "1k", "2k", "4k", "8k", "16k",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GeqType {
    #[serde(rename = "STD")]
    Standard,
    #[serde(rename = "TRU")]
    TrueCurve,
    #[serde(rename = "PIA")]
    Pia560,
}

impl Default for GeqType {
    fn default() -> Self {
        GeqType::Standard
    }
}

impl GeqType {
    pub fn token(self) -> &'static str {
        match self {
            GeqType::Standard => "STD",
            GeqType::TrueCurve => "TRU",
            GeqType::Pia560 => "PIA",
        }
    }

    pub fn from_token(token: &str) -> Option<Self> {
        match token.trim().to_ascii_uppercase().as_str() {
            "STD" | "STANDARD" => Some(GeqType::Standard),
            "TRU" | "TRUE" | "TRUE CURVE" => Some(GeqType::TrueCurve),
            "PIA" | "PIA 560" | "PIA560" => Some(GeqType::Pia560),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            GeqType::Standard => "Standard GEQ",
            GeqType::TrueCurve => "True Curve",
            GeqType::Pia560 => "PIA 560",
        }
    }

    pub fn band_indices(self) -> &'static [usize] {
        match self {
            GeqType::Pia560 => &PIA_BAND_INDICES,
            _ => &ALL_BAND_INDICES,
        }
    }

    pub fn min_gain_db(self) -> f64 {
        match self {
            GeqType::Pia560 => -12.0,
            _ => MIN_GAIN_DB,
        }
    }

    pub fn max_gain_db(self) -> f64 {
        match self {
            GeqType::Pia560 => 12.0,
            _ => MAX_GAIN_DB,
        }
    }

    pub fn gain_step_db(self) -> f64 {
        match self {
            GeqType::Pia560 => 0.1,
            _ => GAIN_STEP_DB,
        }
    }
}

const ALL_BAND_INDICES: [usize; BAND_COUNT] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25,
    26, 27, 28, 29, 30,
];

/// A complete snapshot of one GEQ effect.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GeqState {
    pub gains_db: [f64; BAND_COUNT],
    #[serde(default)]
    pub kind: GeqType,
    /// Overall output trim of the effect. Read and restored with snapshots. Room
    /// correction preserves it; only the explicitly confirmed stereo center-
    /// match step changes one side's trim, because it changes loudness rather
    /// than response shape.
    #[serde(default)]
    pub trim_db: f64,
}

impl Default for GeqState {
    fn default() -> Self {
        Self {
            gains_db: [0.0; BAND_COUNT],
            kind: GeqType::Standard,
            trim_db: 0.0,
        }
    }
}

impl GeqState {
    pub fn flat(kind: GeqType) -> Self {
        Self {
            kind,
            ..Self::default()
        }
    }

    pub fn from_gains(gains_db: [f64; BAND_COUNT], kind: GeqType) -> Self {
        let mut state = Self {
            gains_db,
            kind,
            trim_db: 0.0,
        };
        state.clamp();
        state
    }

    pub fn clamp(&mut self) {
        let active = self.kind.band_indices();
        for (i, g) in self.gains_db.iter_mut().enumerate() {
            if !g.is_finite() {
                *g = 0.0;
            } else if !active.contains(&i) {
                *g = 0.0;
            } else {
                *g = g.clamp(self.kind.min_gain_db(), self.kind.max_gain_db());
            }
        }
        if !self.trim_db.is_finite() {
            self.trim_db = 0.0;
        } else if self.kind == GeqType::Pia560 {
            self.trim_db = self.trim_db.clamp(-12.0, 12.0);
        }
    }

    pub fn quantized(&self) -> Self {
        let mut out = self.clone();
        for (i, g) in out.gains_db.iter_mut().enumerate() {
            if self.kind.band_indices().contains(&i) {
                *g = quantize_gain_for(*g, self.kind);
            }
        }
        out
    }

    pub fn is_flat(&self) -> bool {
        self.gains_db.iter().all(|g| g.abs() < 1e-9)
    }

    /// Compare two console states within a read-back tolerance.
    pub fn approx_eq(&self, other: &Self, tolerance_db: f64) -> bool {
        self.kind == other.kind
            && (self.trim_db - other.trim_db).abs() <= tolerance_db
            && self
                .gains_db
                .iter()
                .zip(&other.gains_db)
                .all(|(left, right)| (left - right).abs() <= tolerance_db)
    }

    pub fn max_abs_gain(&self) -> f64 {
        self.gains_db.iter().fold(0.0f64, |m, g| m.max(g.abs()))
    }

    pub fn changed_bands(&self, other: &Self) -> usize {
        self.gains_db
            .iter()
            .zip(&other.gains_db)
            .filter(|(a, b)| (*a - *b).abs() > 0.125)
            .count()
    }

    pub fn delta_from(&self, previous: &Self) -> [f64; BAND_COUNT] {
        std::array::from_fn(|i| self.gains_db[i] - previous.gains_db[i])
    }
}

/// Round to the console's 0.25 dB parameter step.
pub fn quantize_gain(gain_db: f64) -> f64 {
    quantize_gain_for(gain_db, GeqType::Standard)
}

pub fn quantize_gain_for(gain_db: f64, kind: GeqType) -> f64 {
    let step = kind.gain_step_db();
    let stepped = (gain_db / step).round() * step;
    let clamped = stepped.clamp(kind.min_gain_db(), kind.max_gain_db());
    // Normalise -0.0 so snapshots and comparisons are stable.
    if clamped == 0.0 {
        0.0
    } else {
        // The 0.1 dB PIA step accumulates binary noise (3 * 0.1 != 0.3).
        (clamped * 1000.0).round() / 1000.0
    }
}

pub fn band_label(index: usize) -> &'static str {
    BAND_LABELS.get(index).copied().unwrap_or("?")
}

#[derive(Clone, Debug)]
pub struct GeqModel {
    /// Q of one 1/3-octave band. 4.318 is the constant-Q value whose -3 dB
    /// bandwidth is 1/3 octave; see docs/geq-model.md.
    pub q: f64,
    pub sample_rate: f64,
}

impl Default for GeqModel {
    fn default() -> Self {
        Self {
            q: 4.318,
            sample_rate: GEQ_SAMPLE_RATE,
        }
    }
}

impl GeqModel {
    pub fn new(q: f64) -> Self {
        Self {
            q: q.clamp(0.5, 20.0),
            ..Self::default()
        }
    }

    /// Combined effect response in dB at each requested frequency, excluding
    /// the effect's output trim.
    pub fn response_db(&self, state: &GeqState, frequencies: &[f64]) -> Vec<f64> {
        match state.kind {
            GeqType::Standard => frequencies
                .iter()
                .map(|&f| {
                    let mut h = Complex::ONE;
                    for (i, &gain) in state.gains_db.iter().enumerate() {
                        h = h * self.band_complex(i, gain, f);
                    }
                    20.0 * h.norm().max(1e-12).log10()
                })
                .collect(),
            GeqType::TrueCurve => frequencies
                .iter()
                .map(|&f| self.true_curve_response(state, f))
                .collect(),
            GeqType::Pia560 => frequencies
                .iter()
                .map(|&f| {
                    let mut h = Complex::ONE;
                    for &i in &PIA_BAND_INDICES {
                        h = h * self.band_complex_at(
                            BAND_CENTERS_HZ[i],
                            1.414,
                            state.gains_db[i],
                            f,
                        );
                    }
                    20.0 * h.norm().max(1e-12).log10()
                })
                .collect(),
        }
    }

    /// Response of one band at one frequency for a given gain.
    pub fn band_response_db(&self, band: usize, gain_db: f64, f: f64) -> f64 {
        if gain_db.abs() < 1e-12 {
            return 0.0;
        }
        20.0 * self
            .band_complex(band, gain_db, f)
            .norm()
            .max(1e-12)
            .log10()
    }

    fn true_curve_response(&self, state: &GeqState, f: f64) -> f64 {
        let w = self.interpolation_weights(f);
        state
            .gains_db
            .iter()
            .zip(w)
            .map(|(g, weight)| g * weight)
            .sum()
    }

    /// Nodal linear-interpolation weights in log-frequency. A band centre maps
    /// to exactly its own slider; TRUE CURVE is documented as delivering the
    /// shape the sliders show, so this is the smallest model consistent with
    /// that behaviour.
    pub fn interpolation_weights(&self, f: f64) -> [f64; BAND_COUNT] {
        let mut w = [0.0; BAND_COUNT];
        if f <= BAND_CENTERS_HZ[0] {
            w[0] = 1.0;
            return w;
        }
        if f >= BAND_CENTERS_HZ[BAND_COUNT - 1] {
            w[BAND_COUNT - 1] = 1.0;
            return w;
        }
        let log_f = f.ln();
        let hi = BAND_CENTERS_HZ.partition_point(|c| *c <= f);
        let lo = hi - 1;
        let a = BAND_CENTERS_HZ[lo].ln();
        let b = BAND_CENTERS_HZ[hi].ln();
        let u = ((log_f - a) / (b - a)).clamp(0.0, 1.0);
        w[lo] = 1.0 - u;
        w[hi] = u;
        w
    }

    /// dB of response per dB of slider gain, one row per frequency.
    pub fn influence_matrix(&self, kind: GeqType, frequencies: &[f64]) -> Vec<[f64; BAND_COUNT]> {
        match kind {
            GeqType::Standard => frequencies
                .iter()
                .map(|&f| std::array::from_fn(|i| self.band_response_db(i, 1.0, f)))
                .collect(),
            GeqType::TrueCurve => frequencies
                .iter()
                .map(|&f| self.interpolation_weights(f))
                .collect(),
            GeqType::Pia560 => frequencies
                .iter()
                .map(|&f| {
                    std::array::from_fn(|i| {
                        if PIA_BAND_INDICES.contains(&i) {
                            self.band_response_at(BAND_CENTERS_HZ[i], 1.414, 1.0, f)
                        } else {
                            0.0
                        }
                    })
                })
                .collect(),
        }
    }

    fn band_complex(&self, band: usize, gain_db: f64, f: f64) -> Complex {
        self.band_complex_at(BAND_CENTERS_HZ[band], self.q, gain_db, f)
    }

    fn band_response_at(&self, f0: f64, q: f64, gain_db: f64, f: f64) -> f64 {
        if gain_db.abs() < 1e-12 {
            return 0.0;
        }
        20.0 * self
            .band_complex_at(f0, q, gain_db, f)
            .norm()
            .max(1e-12)
            .log10()
    }

    fn band_complex_at(&self, f0: f64, q: f64, gain_db: f64, f: f64) -> Complex {
        if gain_db.abs() < 1e-12 {
            return Complex::ONE;
        }
        let a = 10f64.powf(gain_db / 40.0);
        let w0 = std::f64::consts::TAU * f0 / self.sample_rate;
        let alpha = w0.sin() / (2.0 * q);
        let cw = w0.cos();
        let (b0, b1, b2) = (1.0 + alpha * a, -2.0 * cw, 1.0 - alpha * a);
        let (a0, a1, a2) = (1.0 + alpha / a, -2.0 * cw, 1.0 - alpha / a);
        let z = Complex::from_polar(1.0, -std::f64::consts::TAU * f / self.sample_rate);
        let z2 = z * z;
        let num = Complex::new(b0, 0.0) + z * b1 + z2 * b2;
        let den = Complex::new(a0, 0.0) + z * a1 + z2 * a2;
        num / den
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Complex {
    re: f64,
    im: f64,
}

impl Complex {
    const ONE: Self = Self { re: 1.0, im: 0.0 };

    fn new(re: f64, im: f64) -> Self {
        Self { re, im }
    }

    fn from_polar(r: f64, theta: f64) -> Self {
        Self {
            re: r * theta.cos(),
            im: r * theta.sin(),
        }
    }

    fn norm(self) -> f64 {
        (self.re * self.re + self.im * self.im).sqrt()
    }
}

impl std::ops::Add for Complex {
    type Output = Self;
    fn add(self, rhs: Self) -> Self {
        Self::new(self.re + rhs.re, self.im + rhs.im)
    }
}

impl std::ops::Mul for Complex {
    type Output = Self;
    fn mul(self, rhs: Self) -> Self {
        Self::new(
            self.re * rhs.re - self.im * rhs.im,
            self.re * rhs.im + self.im * rhs.re,
        )
    }
}

impl std::ops::Mul<f64> for Complex {
    type Output = Self;
    fn mul(self, rhs: f64) -> Self {
        Self::new(self.re * rhs, self.im * rhs)
    }
}

impl std::ops::Div for Complex {
    type Output = Self;
    fn div(self, rhs: Self) -> Self {
        let d = rhs.re * rhs.re + rhs.im * rhs.im;
        Self::new(
            (self.re * rhs.re + self.im * rhs.im) / d,
            (self.im * rhs.re - self.re * rhs.im) / d,
        )
    }
}

/// A simple log-spaced grid for response display and optimisation.
pub fn log_grid(f_lo: f64, f_hi: f64, points: usize) -> Vec<f64> {
    if points < 2 || f_hi <= f_lo {
        return vec![f_lo.max(1.0)];
    }
    let (a, b) = (f_lo.ln(), f_hi.ln());
    (0..points)
        .map(|i| (a + (b - a) * i as f64 / (points - 1) as f64).exp())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn band_count_is_31_and_ends_are_the_documented_values() {
        assert_eq!(BAND_CENTERS_HZ.len(), 31);
        assert_eq!(BAND_PARAMS.len(), 31);
        assert_eq!(BAND_CENTERS_HZ[0], 20.0);
        assert_eq!(BAND_CENTERS_HZ[30], 20_000.0);
        // Every consecutive pair is nominally one third of an octave. The
        // published centres are rounded (16 k / 12.5 k is 1.28), so allow the
        // rounding rather than demanding exact octave arithmetic.
        for pair in BAND_CENTERS_HZ.windows(2) {
            let ratio = pair[1] / pair[0];
            assert!((ratio - 2f64.powf(1.0 / 3.0)).abs() < 0.03, "{ratio}");
        }
    }

    #[test]
    fn peaking_band_hits_its_own_gain() {
        let model = GeqModel::default();
        for (i, &f) in BAND_CENTERS_HZ.iter().enumerate() {
            let r = model.band_response_db(i, 6.0, f);
            assert!((r - 6.0).abs() < 1e-6, "band {i}: {r}");
        }
    }

    #[test]
    fn flat_state_is_exactly_flat() {
        let model = GeqModel::default();
        let freqs = log_grid(20.0, 20_000.0, 300);
        for kind in [GeqType::Standard, GeqType::TrueCurve] {
            let r = model.response_db(&GeqState::flat(kind), &freqs);
            assert!(r.iter().all(|v| v.abs() < 1e-9));
        }
    }

    #[test]
    fn standard_bands_crowd_where_true_curve_does_not() {
        let model = GeqModel::default();
        let mut gains = [0.0; BAND_COUNT];
        gains[17] = 6.0; // 1 kHz
        gains[18] = 6.0; // 1.25 kHz
                         // At the centre of one band the neighbouring +6 dB band is one third
                         // of an octave away. A constant-Q 1/3-octave filter still contributes
                         // about +1.3 dB there; boost five adjacent bands and the contributions
                         // stack into the visible "crowning" the console's TRUE CURVE mode
                         // compensates for.
        let center = BAND_CENTERS_HZ[17];
        let std = model.response_db(&GeqState::from_gains(gains, GeqType::Standard), &[center])[0];
        let tru = model.response_db(&GeqState::from_gains(gains, GeqType::TrueCurve), &[center])[0];
        assert!(
            std > 7.0,
            "standard GEQ should sum adjacent bands, got {std}"
        );
        assert!(
            (tru - 6.0).abs() < 1e-9,
            "true curve should interpolate, got {tru}"
        );
    }

    #[test]
    fn single_band_true_curve_matches_slider_at_centre() {
        let model = GeqModel::default();
        let mut gains = [0.0; BAND_COUNT];
        gains[10] = -4.0;
        let r = model.response_db(
            &GeqState::from_gains(gains, GeqType::TrueCurve),
            &[BAND_CENTERS_HZ[10]],
        )[0];
        assert!((r + 4.0).abs() < 1e-9);
    }

    #[test]
    fn quantize_matches_console_steps() {
        assert_eq!(quantize_gain(0.1), 0.0);
        assert_eq!(quantize_gain(0.13), 0.25);
        assert_eq!(quantize_gain(2.01), 2.0);
        assert_eq!(quantize_gain(14.9), 15.0);
        assert_eq!(quantize_gain(-15.2), -15.0);
    }

    #[test]
    fn state_clamps_and_serializes() {
        let mut s = GeqState::flat(GeqType::TrueCurve);
        s.gains_db[0] = 40.0;
        s.gains_db[1] = f64::NAN;
        s.gains_db[2] = -40.0;
        s.clamp();
        assert_eq!(s.gains_db[0], 15.0);
        assert_eq!(s.gains_db[1], 0.0);
        assert_eq!(s.gains_db[2], -15.0);
        let json = serde_json::to_string(&s).unwrap();
        let back: GeqState = serde_json::from_str(&json).unwrap();
        assert_eq!(s, back);
    }

    #[test]
    fn influence_matrix_is_linear_and_matches_direct_response() {
        let model = GeqModel::default();
        let freqs = log_grid(20.0, 20_000.0, 64);
        let a = model.influence_matrix(GeqType::Standard, &freqs);
        for (row, &f) in a.iter().zip(&freqs) {
            // Each row must predict the direct 1 dB response.
            for i in [0usize, 17, 30] {
                let direct = model.band_response_db(i, 1.0, f);
                assert!((row[i] - direct).abs() < 1e-9);
            }
        }
    }

    #[test]
    fn interpolation_weights_are_nodal() {
        let m = GeqModel::default();
        for (i, &f) in BAND_CENTERS_HZ.iter().enumerate() {
            let w = m.interpolation_weights(f);
            assert!((w[i] - 1.0).abs() < 1e-9);
            assert!(w.iter().sum::<f64>() - 1.0 < 1e-9);
        }
    }

    #[test]
    fn grid_has_requested_count_and_endpoints() {
        let g = log_grid(40.0, 16_000.0, 200);
        assert_eq!(g.len(), 200);
        assert!((g[0] - 40.0).abs() < 1e-9);
        assert!((g[199] - 16_000.0).abs() < 1e-6);
    }

    #[test]
    fn pia_560_uses_only_its_ten_octave_bands() {
        let model = GeqModel::default();
        for (band, &index) in PIA_BAND_INDICES.iter().enumerate() {
            let mut state = GeqState::flat(GeqType::Pia560);
            state.gains_db[index] = 6.0;
            let f = BAND_CENTERS_HZ[index];
            let response = model.response_db(&state, &[f])[0];
            assert!(
                (response - 6.0).abs() < 0.01,
                "PIA band {band} at {f} Hz: {response}"
            );
        }
        let mut stray = GeqState::flat(GeqType::Pia560);
        stray.gains_db[3] = 6.0;
        stray.clamp();
        assert_eq!(stray.gains_db[3], 0.0);
        assert_eq!(quantize_gain_for(0.26, GeqType::Pia560), 0.3);
        assert_eq!(quantize_gain_for(13.0, GeqType::Pia560), 12.0);
    }
}
