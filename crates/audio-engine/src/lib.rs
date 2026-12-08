//! Audio capture and spectrum analysis.
//!
//! The FFT scaling, Hann window, band-edge mapping, smoothing and peak-hold
//! behaviour are ports of the production ProdMesh C++ RTA (`src/dsp.h`), so
//! measurements taken here are comparable with that application.

pub mod analyzer;
pub mod bands;
pub mod devices;
pub mod engine;
pub mod weighting;

pub use analyzer::{
    band_centers, hires_frequencies, selftest, Analyzer, AnalyzerConfig, BinCorrection,
    SpectrumFrame, BAND_COUNT, DEFAULT_FFT_SIZE, DEFAULT_SAMPLE_RATE,
};
pub use bands::{hires_freq, BandLayout, HIRES_POINTS, THIRD_OCTAVE_CENTERS, THIRD_OCTAVE_LABELS};
pub use devices::{default_input_id, input_devices, InputDeviceInfo};
pub use engine::{AudioEngine, EngineConfig, EngineStatus};
pub use weighting::{a_weight_db, b_weight_db, c_weight_db, weighted_band_offset_db, Weighting};

#[derive(Debug, thiserror::Error)]
pub enum AudioError {
    #[error("audio host error: {0}")]
    Host(String),
    #[error("input device not found: {0}")]
    DeviceNotFound(String),
    #[error("the device exposes no usable input format")]
    NoUsableFormat,
    #[error("unsupported sample format: {0}")]
    UnsupportedSampleFormat(String),
    #[error("could not open or start the input stream: {0}")]
    Stream(String),
    #[error("analysis block must be {expected} samples, got {got}")]
    WrongBlockSize { expected: usize, got: usize },
    #[error("invalid microphone calibration: {0}")]
    InvalidCalibration(String),
    #[error("the audio device was disconnected")]
    Disconnected,
}
