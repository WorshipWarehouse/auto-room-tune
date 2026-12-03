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
        }
    }

    /// Whether this issue prevents an automatic correction. A loopback warning
    /// blocks by default but can be overridden explicitly; a loaded
    /// calibration is informational only.
    pub fn blocking(&self) -> bool {
        !matches!(self, QualityIssue::NonFlatCalibration)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct QualityReport {
    pub level_dbfs: f64,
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
