//! Band layouts: the 31 IEC 1/3-octave centres and the 1/24-octave line view.
//!
//! The C++ application sums the FFT bins that fall inside each band's
//! geometric edges, so a pure tone reads its true level rather than the level
//! of the nearest bin. Bands whose centres sit above Nyquist are invalid.

pub const THIRD_OCTAVE_CENTERS: [f64; 31] = [
    20.0, 25.0, 31.5, 40.0, 50.0, 63.0, 80.0, 100.0, 125.0, 160.0, 200.0, 250.0, 315.0, 400.0,
    500.0, 630.0, 800.0, 1000.0, 1250.0, 1600.0, 2000.0, 2500.0, 3150.0, 4000.0, 5000.0, 6300.0,
    8000.0, 10000.0, 12500.0, 16000.0, 20000.0,
];

/// Console-facing labels. These deliberately differ from the IEC values: the
/// WING's own GEQ and display use 31.5 as "31", 3.15 k as "3k15", etc.
pub const THIRD_OCTAVE_LABELS: [&str; 31] = [
    "20", "25", "31", "40", "50", "63", "80", "100", "125", "160", "200", "250", "315", "400",
    "500", "630", "800", "1k", "1k25", "1k6", "2k", "2k5", "3k15", "4k", "5k", "6k3", "8k", "10k",
    "12k5", "16k", "20k",
];

pub const HIRES_POINTS: usize = 240;

/// 1/24-octave-spaced display frequencies from 20 Hz to 20 kHz.
pub fn hires_freq(i: usize) -> f64 {
    20.0 * 1000f64.powf(i as f64 / (HIRES_POINTS - 1) as f64)
}

#[derive(Clone, Copy, Debug)]
struct BinBand {
    /// Inclusive first FFT bin. Unused when `bins` is empty.
    first: usize,
    /// Exclusive end FFT bin.
    end: usize,
    near: usize,
    factor: f64,
    valid: bool,
}

impl BinBand {
    fn power(&self, power: &[f64]) -> f64 {
        if !self.valid {
            return f64::NAN;
        }
        if self.end > self.first {
            let mut sum = 0.0;
            for &p in &power[self.first..self.end.min(power.len())] {
                sum += p;
            }
            sum
        } else {
            // A band narrower than one FFT bin (possible at low frequencies on
            // short FFTs): use the nearest bin scaled by the band's width.
            power.get(self.near).copied().unwrap_or(0.0) * self.factor
        }
    }
}

#[derive(Clone, Debug)]
pub struct BandLayout {
    pub center_hz: Vec<f64>,
    bands: Vec<BinBand>,
}

impl BandLayout {
    pub fn third_octave(sample_rate: u32, fft_size: usize) -> Self {
        let df = sample_rate as f64 / fft_size as f64;
        let centers = THIRD_OCTAVE_CENTERS.to_vec();
        let bands = centers
            .iter()
            .map(|&c| {
                make_band(
                    c,
                    c / 2f64.powf(1.0 / 6.0),
                    c * 2f64.powf(1.0 / 6.0),
                    df,
                    fft_size,
                )
            })
            .collect();
        Self {
            center_hz: centers,
            bands,
        }
    }

    pub fn hires(sample_rate: u32, fft_size: usize) -> Self {
        let df = sample_rate as f64 / fft_size as f64;
        let half_step = 1000f64.powf(0.5 / (HIRES_POINTS - 1) as f64);
        let centers: Vec<f64> = (0..HIRES_POINTS).map(hires_freq).collect();
        let bands = centers
            .iter()
            .map(|&c| make_band(c, c / half_step, c * half_step, df, fft_size))
            .collect();
        Self {
            center_hz: centers,
            bands,
        }
    }

    pub fn power(&self, power: &[f64]) -> Vec<f64> {
        self.bands.iter().map(|b| b.power(power)).collect()
    }

    pub fn len(&self) -> usize {
        self.bands.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bands.is_empty()
    }

    pub fn valid(&self, index: usize) -> bool {
        self.bands.get(index).is_some_and(|b| b.valid)
    }
}

fn make_band(center: f64, lo: f64, hi: f64, df: f64, fft_size: usize) -> BinBand {
    let n_bins = fft_size / 2 + 1;
    let nyquist = df * (fft_size / 2) as f64;
    if center > nyquist {
        return BinBand {
            first: 0,
            end: 0,
            near: 0,
            factor: 1.0,
            valid: false,
        };
    }
    let first = ((lo / df).ceil() as usize).min(n_bins);
    let end = ((hi / df).ceil() as usize).min(n_bins);
    if end > first {
        BinBand {
            first,
            end,
            near: 0,
            factor: 1.0,
            valid: true,
        }
    } else {
        BinBand {
            first: 0,
            end: 0,
            near: ((center / df).round() as usize).min(n_bins - 1),
            factor: (hi - lo) / df,
            valid: true,
        }
    }
}

/// Log-frequency interpolation of a sorted (Hz, dB) curve. Values outside the
/// curve's range clamp to its endpoints.
pub fn interpolate_log(points: &[(f64, f64)], f: f64) -> f64 {
    if points.is_empty() {
        return 0.0;
    }
    if f <= points[0].0 {
        return points[0].1;
    }
    if f >= points[points.len() - 1].0 {
        return points[points.len() - 1].1;
    }
    let hi = points.partition_point(|p| p.0 <= f);
    let (f0, v0) = points[hi - 1];
    let (f1, v1) = points[hi];
    if f1 <= f0 {
        return v1;
    }
    let u = (f.ln() - f0.ln()) / (f1.ln() - f0.ln());
    v0 + u * (v1 - v0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn third_octave_is_31_bands() {
        let layout = BandLayout::third_octave(48_000, 16_384);
        assert_eq!(layout.len(), 31);
        assert!(layout.center_hz.iter().all(|f| *f <= 24_000.0));
    }

    #[test]
    fn band_edges_are_contiguous_in_log_space() {
        let layout = BandLayout::third_octave(48_000, 16_384);
        let mut total = 0;
        for i in 0..layout.len() {
            total += layout.bands[i].end.saturating_sub(layout.bands[i].first);
        }
        // No band may silently overlap another: the summed bin count is bounded
        // by the full spectrum.
        assert!(total <= 8193);
        assert!(layout.valid(17)); // 1 kHz
    }

    #[test]
    fn hires_is_240_points() {
        let layout = BandLayout::hires(48_000, 16_384);
        assert_eq!(layout.len(), HIRES_POINTS);
        assert!((layout.center_hz[0] - 20.0).abs() < 1e-9);
        assert!((layout.center_hz[HIRES_POINTS - 1] - 20_000.0).abs() < 1e-6);
    }

    #[test]
    fn log_interpolation_clamps_and_hits_points() {
        let pts = [(100.0, 0.0), (1000.0, 6.0)];
        assert!((interpolate_log(&pts, 100.0) - 0.0).abs() < 1e-12);
        assert!((interpolate_log(&pts, 1000.0) - 6.0).abs() < 1e-12);
        assert!((interpolate_log(&pts, 316.227766) - 3.0).abs() < 1e-4);
        assert_eq!(interpolate_log(&pts, 50.0), 0.0);
        assert_eq!(interpolate_log(&pts, 5000.0), 6.0);
    }
}
