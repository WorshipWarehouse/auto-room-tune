//! Measurement sessions, calibration, and response validation.
//!
//! Everything here is microphone-facing: it turns a stream of RTA frames into a
//! time-averaged, smoothed, normalised frequency response and decides whether
//! that response is trustworthy enough to hand to the optimiser.

pub mod calibration;
pub mod noise;
pub mod quality;
pub mod response;
pub mod session;
pub mod spatial;

pub use calibration::MicCalibration;
pub use noise::{
    apply_signal_to_noise, signal_to_noise, NoiseFloor, NoiseFloorSession, SnrReport,
    MIN_NOISE_FLOOR_SECONDS, SNR_BLOCK_DB, SNR_WARN_DB,
};
pub use quality::{QualityIssue, QualityReport};
pub use response::{FrequencyResponse, ResponsePoint};
pub use session::{
    smooth_power, MeasurementConfig, MeasurementProgress, MeasurementResult, MeasurementSession,
};
pub use spatial::{average_positions, SpatialCapture};

pub use audio_engine::bands::interpolate_log;

pub fn to_db_from_power(power: f64) -> f64 {
    if power.is_finite() && power > 0.0 {
        10.0 * power.log10()
    } else {
        -200.0
    }
}

#[derive(Debug, thiserror::Error)]
pub enum MeasurementError {
    #[error("measurements must be taken with Z (flat) weighting")]
    WrongWeighting,
    #[error("audio sample rate changed mid-measurement: expected {expected}, got {got}")]
    SampleRateChanged { expected: u32, got: u32 },
    #[error("measurement is too short ({seconds:.2} s, minimum {minimum:.2} s)")]
    TooShort { seconds: f64, minimum: f64 },
    #[error("no usable signal-off level reached the input")]
    NoSignal,
    #[error("invalid measurement configuration: {0}")]
    Config(String),
    #[error("invalid frequency response: {0}")]
    InvalidResponse(String),
    #[error("invalid microphone calibration: {0}")]
    Calibration(String),
}
