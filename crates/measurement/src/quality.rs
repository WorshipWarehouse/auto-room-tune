//! Measurement reliability checks.
//!
//! The rules here are deliberately conservative: AutoEQ must refuse to write an
//! EQ based on a clipped, unstable, or absurdly short capture. The loopback
//! detector is a *heuristic*, not proof — a perfectly flat electrical loopback
//! and an unusually perfect acoustic measurement look similar. It only raises a
//! warning that requires an explicit override.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum QualityIssue {
    NoSignal,
    TooQuiet {
        level_dbfs: f64,
        minimum: f64,
    },
    Clipping,
    Unstable {
        stability_db: f64,
        maximum: f64,
    },
    TooShort {
        seconds: f64,
        minimum: f64,
    },
    /// Spectrum is flatter and more repeatable than a room normally is.
    PossibleElectricalLoopback,
    /// More than 20 % of analysis blocks repeated, i.e. the capture stalled.
    CaptureStalled,
    NonFlatCalibration,
    /// A multi-position set varies a lot between seats. This is a warning, not
    /// a refusal: a wide room may legitimately have a large spread, but the
    /// operator should see it before applying a single correction.
    LargeSpatialSpread {
        spread_db: f64,
        maximum: f64,
    },
    /// The worst per-band signal-to-noise ratio is low. Between `minimum_db`
    /// and `warn_db` this is a warning; below `minimum_db` it blocks a
    /// correction because the room noise is too close to the test signal.
    SignalToNoise {
        worst_db: f64,
        worst_frequency_hz: f64,
        warn_db: f64,
        minimum_db: f64,
    },
}

impl QualityIssue {
    pub fn message(&self) -> String {
        match self {
            QualityIssue::NoSignal => "No usable signal reached the microphone.".into(),
            QualityIssue::TooQuiet {
                level_dbfs,
                minimum,
            } => format!(
                "Signal is too quiet ({level_dbfs:.1} dBFS, need at least {minimum:.1} dBFS)."
            ),
            QualityIssue::Clipping => {
                "The input clipped. Lower the preamp gain and measure again.".into()
            }
            QualityIssue::Unstable {
                stability_db,
                maximum,
            } => format!(
                "The response is unstable ({stability_db:.1} dB variation, limit {maximum:.1} dB)."
            ),
            QualityIssue::TooShort { seconds, minimum } => {
                format!("Measurement is too short ({seconds:.1} s, need {minimum:.1} s).")
            }
            QualityIssue::PossibleElectricalLoopback => {
                "The spectrum is suspiciously flat and repeatable. Is the microphone really \
                 capturing the room, rather than a direct electrical feed?"
                    .into()
            }
            QualityIssue::CaptureStalled => {
                "The audio device stopped delivering samples during the measurement.".into()
            }
            QualityIssue::NonFlatCalibration => {
                "A microphone calibration is loaded; verify it belongs to this microphone.".into()
            }
            QualityIssue::LargeSpatialSpread {
                spread_db,
                maximum,
            } => format!(
                "Seat-to-seat spread is high ({spread_db:.1} dB RMS, warning above {maximum:.1} dB). Review the positions before applying one correction to the whole zone."
            ),
            QualityIssue::SignalToNoise {
                worst_db,
                worst_frequency_hz,
                warn_db,
                minimum_db,
            } => {
                let mut message = format!(
                    "Signal-to-noise is low (worst band {worst_db:.1} dB at {}; warning below \
                     {warn_db:.0} dB).",
                    format_frequency(*worst_frequency_hz)
                );
                if *worst_db < *minimum_db {
                    message.push_str(&format!(
                        " The room noise is too close to the test signal to support a correction \
                         (blocked below {minimum_db:.0} dB)."
                    ));
                }
                message
            }
        }
    }

    /// Whether this issue prevents an automatic correction. A loopback warning
    /// blocks by default but can be overridden explicitly; a loaded
    /// calibration is informational only.
    pub fn blocking(&self) -> bool {
        match self {
            QualityIssue::NonFlatCalibration | QualityIssue::LargeSpatialSpread { .. } => false,
            QualityIssue::SignalToNoise {
                worst_db,
                minimum_db,
                ..
            } => *worst_db < *minimum_db,
            _ => true,
        }
    }
}

fn format_frequency(frequency_hz: f64) -> String {
    if frequency_hz >= 1_000.0 {
        format!("{:.2} kHz", frequency_hz / 1_000.0)
    } else {
        format!("{frequency_hz:.0} Hz")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct QualityReport {
    /// Broadband Z-weighted (unweighted) level, in dBFS.
    pub level_dbfs: f64,
    /// A-weighted broadband level of the same capture, in dBFS. A-weighted
    /// level tracks perceived loudness, which makes it the right reading for
    /// comparing two speakers or seats. Relative, not calibrated SPL: there is
    /// no absolute reference behind the microphone's dBFS scale.
    #[serde(default)]
    pub level_dba_dbfs: Option<f64>,
    /// C-weighted broadband level of the same capture, in dBFS. Flat through
    /// the low end, so it shows a bass difference that A-weighting hides.
    #[serde(default)]
    pub level_dbc_dbfs: Option<f64>,
    pub peak: f64,
    pub clipped: bool,
    pub stability_db: f64,
    /// Median level minus the quietest band, across the measurement range.
    pub spectral_range_db: f64,
    /// Standard deviation of band levels after normalisation, a flatness proxy.
    pub flatness_db: f64,
    pub duration_s: f64,
    pub blocks: usize,
    pub stalled_blocks: usize,
    pub issues: Vec<QualityIssue>,
    pub calibration: Option<String>,
    /// Number of microphone positions combined into this result. `1` for a
    /// normal capture; `0` in older records that predate spatial averaging.
    #[serde(default)]
    pub position_count: u32,
    /// RMS per-band standard deviation across positions, in dB. Zero for a
    /// single-position capture. This is a spread indicator, not a confidence
    /// score and not a substitute for independent acoustic validation.
    #[serde(default)]
    pub spatial_spread_db: f64,
    /// Broadband signal-off level of the matching noise-floor snapshot, if one
    /// was captured. `None` means “not measured”, never a guessed value.
    #[serde(default)]
    pub noise_floor_dbfs: Option<f64>,
    /// Worst and median per-band SNR from the noise-floor comparison.
    #[serde(default)]
    pub snr_worst_db: Option<f64>,
    #[serde(default)]
    pub snr_median_db: Option<f64>,
    #[serde(default)]
    pub snr_worst_frequency_hz: Option<f64>,
    /// Set when the SNR comparison used a floor that was not captured at the
    /// gain this measurement used, e.g. rescaled across a preamp change, so a
    /// reviewer can see the floor's provenance. `None` for a floor captured on
    /// exactly this path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub noise_floor_note: Option<String>,
}

impl QualityReport {
    pub fn usable(&self, allow_loopback: bool) -> bool {
        self.issues.iter().all(|i| {
            !i.blocking()
                || (allow_loopback && matches!(i, QualityIssue::PossibleElectricalLoopback))
        })
    }

    pub fn blocking_issues(&self) -> impl Iterator<Item = &QualityIssue> {
        self.issues.iter().filter(|i| i.blocking())
    }
}
