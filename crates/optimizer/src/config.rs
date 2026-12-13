use serde::{Deserialize, Serialize};

/// Safety limits and solver settings. The UI exposes them, and every value is
/// validated before use. The defaults allow a pass to reach the correction the
/// target curve asks for, but never more than these hard limits.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OptimizerConfig {
    /// Absolute band gain limits on the console.
    pub max_boost_db: f64,
    pub max_cut_db: f64,
    /// How far a band may move in one pass, regardless of headroom.
    pub max_change_per_pass_db: f64,
    /// Hard ceiling on the difference between neighbouring band gains. This
    /// prevents a comb-like correction that would ring.
    pub max_adjacent_delta_db: f64,
    /// Smoothing applied to the desired correction, in octaves.
    pub smoothing_octaves: f64,
    /// Penalty on total EQ gain: prefer the smallest correction that works.
    pub regularization: f64,
    /// Penalty on adjacent-band gain differences.
    pub smoothness_penalty: f64,
    pub freq_min: f64,
    pub freq_max: f64,
    /// Absolute level is meaningless between a mic and a console, so both
    /// curves are aligned over this band before comparison.
    pub normalization_lo_hz: f64,
    pub normalization_hi_hz: f64,
    /// A dip this far below its local neighbourhood is treated as a null.
    pub null_threshold_db: f64,
    /// Maximum absolute boost allowed on a band inside a detected null.
    pub null_boost_limit_db: f64,
    pub grid_points: usize,
    pub iterations: usize,
    /// Full-weight region. The extremes taper to avoid over-correcting where
    /// the room and microphone are least trustworthy.
    pub weight_lo_hz: f64,
    pub weight_hi_hz: f64,
}

impl Default for OptimizerConfig {
    fn default() -> Self {
        Self {
            // The console's own band range: a 31-band GEQ is −15…+15 dB in
            // 0.25 dB steps, and the PIA 560 is −12…+12, which the GEQ state
            // clamps on its own. The solver is allowed to use all of it so a
            // target curve can actually be matched.
            max_boost_db: 15.0,
            max_cut_db: -15.0,
            max_change_per_pass_db: 15.0,
            max_adjacent_delta_db: 3.0,
            smoothing_octaves: 1.0 / 6.0,
            regularization: 0.02,
            smoothness_penalty: 0.15,
            freq_min: 40.0,
            freq_max: 16_000.0,
            normalization_lo_hz: 200.0,
            normalization_hi_hz: 2000.0,
            null_threshold_db: 12.0,
            null_boost_limit_db: 0.0,
            grid_points: 240,
            iterations: 320,
            weight_lo_hz: 100.0,
            weight_hi_hz: 10_000.0,
        }
    }
}

impl OptimizerConfig {
    /// The limit sets the app shipped before it was allowed to use the whole
    /// console range. A saved settings file still carrying one of them was
    /// never customised, so loading it moves to the current defaults instead of
    /// pinning an old ceiling forever.
    pub fn carries_legacy_defaults(&self) -> bool {
        const EPSILON: f64 = 1e-9;
        let shipped = |boost: f64, cut: f64, per_pass: f64| {
            (self.max_boost_db - boost).abs() < EPSILON
                && (self.max_cut_db - cut).abs() < EPSILON
                && (self.max_change_per_pass_db - per_pass).abs() < EPSILON
        };
        shipped(3.0, -6.0, 2.0) || shipped(6.0, -12.0, 6.0)
    }

    pub fn validate(&self) -> Result<(), String> {
        if !(self.freq_min > 20.0 && self.freq_max > self.freq_min && self.freq_max <= 20_000.0) {
            return Err("optimisation range must be inside 20 Hz – 20 kHz".into());
        }
        if !(self.max_boost_db > 0.0 && self.max_boost_db <= 15.0) {
            return Err("maximum boost must be between 0 and +15 dB".into());
        }
        if !(self.max_cut_db < 0.0 && self.max_cut_db >= -15.0) {
            return Err("maximum cut must be between 0 and -15 dB".into());
        }
        if !(self.max_change_per_pass_db > 0.0 && self.max_change_per_pass_db <= 15.0) {
            return Err("per-pass change must be between 0 and 15 dB".into());
        }
        if !(self.max_adjacent_delta_db > 0.0 && self.max_adjacent_delta_db <= 15.0) {
            return Err("adjacent-band limit must be between 0 and 15 dB".into());
        }
        if !(self.smoothing_octaves > 0.0 && self.smoothing_octaves <= 1.0) {
            return Err("smoothing must be between 0 and 1 octave".into());
        }
        if !(self.grid_points >= 32 && self.grid_points <= 2048) {
            return Err("grid must have 32–2048 points".into());
        }
        if !(self.iterations >= 10 && self.iterations <= 10_000) {
            return Err("iteration count must be 10–10000".into());
        }
        if !(self.normalization_lo_hz > 0.0 && self.normalization_hi_hz > self.normalization_lo_hz)
        {
            return Err("normalisation band is invalid".into());
        }
        if self.null_boost_limit_db > self.max_boost_db {
            return Err("null boost limit cannot exceed maximum boost".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_cover_the_whole_console_band_range() {
        let c = OptimizerConfig::default();
        assert_eq!(c.max_boost_db, 15.0);
        assert_eq!(c.max_cut_db, -15.0);
        assert_eq!(c.max_change_per_pass_db, 15.0);
        assert!(!c.carries_legacy_defaults());
        assert!((c.smoothing_octaves - 1.0 / 6.0).abs() < 1e-12);
        assert!(c.validate().is_ok());
    }

    #[test]
    fn both_previously_shipped_limit_sets_are_recognised() {
        let first = OptimizerConfig {
            max_boost_db: 3.0,
            max_cut_db: -6.0,
            max_change_per_pass_db: 2.0,
            ..OptimizerConfig::default()
        };
        assert!(first.carries_legacy_defaults());
        let second = OptimizerConfig {
            max_boost_db: 6.0,
            max_cut_db: -12.0,
            max_change_per_pass_db: 6.0,
            ..OptimizerConfig::default()
        };
        assert!(second.carries_legacy_defaults());
        let custom = OptimizerConfig {
            max_boost_db: 6.0,
            max_cut_db: -12.0,
            max_change_per_pass_db: 4.0,
            ..OptimizerConfig::default()
        };
        assert!(!custom.carries_legacy_defaults());
    }

    #[test]
    fn rejects_unsafe_ranges() {
        let c = OptimizerConfig {
            max_boost_db: 20.0,
            ..OptimizerConfig::default()
        };
        assert!(c.validate().is_err());
        let c = OptimizerConfig {
            max_cut_db: 2.0,
            ..OptimizerConfig::default()
        };
        assert!(c.validate().is_err());
        let c = OptimizerConfig {
            freq_min: 10.0,
            ..OptimizerConfig::default()
        };
        assert!(c.validate().is_err());
    }
}
