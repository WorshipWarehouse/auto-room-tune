//! Audio capture worker. The engine's stream callback only copies samples;
//! this thread does the FFT and publishes frames to the UI.

use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use audio_engine::{
    input_devices, AudioEngine, BinCorrection, EngineConfig, EngineStatus, InputDeviceInfo,
    SpectrumFrame,
};

pub enum AudioCommand {
    Start(EngineConfig),
    Diagnose(EngineConfig),
    Stop,
    SetDisplay {
        averaging_tau_s: f64,
        peak_hold: bool,
    },
    SetCalibration(Option<BinCorrection>),
    Shutdown,
}

pub struct AudioFrameEvent {
    pub frame: SpectrumFrame,
    pub dt_s: f64,
}

// The frame variant is intentionally inline: this is the 20 Hz audio hot path,
// and boxing every analysis frame would add an allocation for no safety gain.
#[allow(clippy::large_enum_variant)]
pub enum AudioEvent {
    Status(EngineStatus),
    Frame(AudioFrameEvent),
    Diagnostic(Box<AudioDiagnostic>),
    Error(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapturePermission {
    Granted,
    Denied,
    Unknown,
}

impl CapturePermission {
    pub fn label(self) -> &'static str {
        match self {
            Self::Granted => "Capture test passed",
            Self::Denied => "Permission denied or unavailable",
            Self::Unknown => "Capture test inconclusive",
        }
    }
}

#[derive(Clone, Debug)]
pub struct AudioDiagnostic {
    pub permission: CapturePermission,
    pub device_name: String,
    pub frames: usize,
    pub devices: Vec<InputDeviceInfo>,
    pub errors: Vec<String>,
    pub status: EngineStatus,
    /// The result describes an already-running capture rather than the short
    /// isolated probe used when capture is stopped.
    pub active_stream: bool,
}

pub struct AudioService {
    pub tx: Sender<AudioCommand>,
    pub rx: Receiver<AudioEvent>,
}

impl AudioService {
    /// A handle with no audio worker, for app-level tests that feed frames
    /// directly into the UI state machine.
    #[cfg(test)]
    pub(crate) fn disconnected() -> Self {
        let (tx, _commands) = channel();
        let (_events, rx) = channel();
        Self { tx, rx }
    }

    pub fn spawn() -> Self {
        let (tx, commands) = channel();
        let (events, rx) = channel();
        thread::Builder::new()
            .name("wing-autoeq-audio".into())
            .spawn(move || run(commands, events))
            .expect("could not start the audio worker thread");
        Self { tx, rx }
    }
}

impl Drop for AudioService {
    fn drop(&mut self) {
        let _ = self.tx.send(AudioCommand::Shutdown);
    }
}

fn run(commands: Receiver<AudioCommand>, events: Sender<AudioEvent>) {
    let mut engine = AudioEngine::new();
    let mut last_status = Instant::now() - Duration::from_secs(5);
    let mut last_frame = Instant::now();

    loop {
        let mut shutdown = false;
        loop {
            match commands.try_recv() {
                Ok(AudioCommand::Start(config)) => match engine.start(config) {
                    Ok(()) => {
                        let _ = events.send(AudioEvent::Status(engine.status()));
                    }
                    Err(e) => {
                        let _ = events.send(AudioEvent::Error(e.to_string()));
                    }
                },
                Ok(AudioCommand::Diagnose(config)) => {
                    let current = engine.status();
                    if current.running {
                        let _ = events.send(AudioEvent::Diagnostic(Box::new(AudioDiagnostic {
                            permission: if current.error.is_some() {
                                CapturePermission::Unknown
                            } else {
                                CapturePermission::Granted
                            },
                            device_name: current.device_name.clone(),
                            frames: 0,
                            devices: input_devices().unwrap_or_default(),
                            errors: current.error.iter().cloned().collect(),
                            status: current,
                            active_stream: true,
                        })));
                    } else {
                        // Probe in a separate stream so a diagnostic cannot
                        // disturb an already running capture or block the
                        // worker's normal command loop while macOS prompts.
                        let events = events.clone();
                        thread::spawn(move || {
                            let diagnostic = probe_capture(config);
                            let _ = events.send(AudioEvent::Diagnostic(Box::new(diagnostic)));
                        });
                    }
                }
                Ok(AudioCommand::Stop) => {
                    engine.stop();
                    let _ = events.send(AudioEvent::Status(engine.status()));
                }
                Ok(AudioCommand::SetDisplay {
                    averaging_tau_s,
                    peak_hold,
                }) => {
                    let mut config = engine.analyzer().config().clone();
                    config.averaging_tau_s = averaging_tau_s.clamp(0.0, 3.0);
                    config.peak_hold = peak_hold;
                    engine.analyzer_mut().set_config(config);
                }
                Ok(AudioCommand::SetCalibration(correction)) => {
                    engine.set_calibration(correction.unwrap_or_default());
                }
                Ok(AudioCommand::Shutdown) => {
                    shutdown = true;
                    break;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    shutdown = true;
                    break;
                }
            }
        }
        if shutdown {
            break;
        }

        if engine.status().running {
            if let Some(frame) = engine.snapshot() {
                let now = Instant::now();
                let dt = now
                    .duration_since(last_frame)
                    .as_secs_f64()
                    .clamp(0.005, 0.5);
                last_frame = now;
                if events
                    .send(AudioEvent::Frame(AudioFrameEvent { frame, dt_s: dt }))
                    .is_err()
                {
                    break;
                }
            }
            if engine.stream_failed() {
                let message = engine
                    .status()
                    .error
                    .unwrap_or_else(|| "the audio device stopped delivering samples".into());
                engine.stop();
                let _ = events.send(AudioEvent::Error(message));
                let _ = events.send(AudioEvent::Status(engine.status()));
            }
        }

        if last_status.elapsed() >= Duration::from_secs(1) {
            let _ = events.send(AudioEvent::Status(engine.status()));
            last_status = Instant::now();
        }
        thread::sleep(Duration::from_millis(15));
    }
    engine.stop();
}

pub(crate) fn probe_capture(config: EngineConfig) -> AudioDiagnostic {
    let mut errors = Vec::new();
    let devices = match input_devices() {
        Ok(devices) => devices,
        Err(error) => {
            errors.push(format!("Could not enumerate input devices: {error}"));
            Vec::new()
        }
    };

    let requested_device = config.device_id.clone();
    let fallback_name = requested_device
        .as_deref()
        .and_then(|id| {
            devices
                .iter()
                .find(|device| device.id == id)
                .map(|device| device.name.clone())
        })
        .or_else(|| {
            devices
                .iter()
                .find(|device| device.is_default)
                .map(|device| device.name.clone())
        })
        .unwrap_or_else(|| {
            requested_device
                .clone()
                .unwrap_or_else(|| "system default input".into())
        });
    let mut engine = AudioEngine::new();
    let permission;
    let mut frames = 0;
    let mut status = EngineStatus::default();

    match engine.start(config) {
        Ok(()) => {
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                if engine.snapshot().is_some() {
                    frames += 1;
                    if frames >= 2 {
                        break;
                    }
                }
                thread::sleep(Duration::from_millis(25));
            }
            status = engine.status();
            if frames > 0 {
                permission = CapturePermission::Granted;
            } else {
                permission = CapturePermission::Unknown;
                errors.push(
                    "The input stream opened but no audio frames arrived within two seconds. \
                     Check the selected channel, device mute and microphone permission."
                        .into(),
                );
            }
            engine.stop();
        }
        Err(error) => {
            let message = error.to_string();
            permission = classify_capture_error(&message);
            errors.push(message);
        }
    }

    let device_name = if status.device_name.trim().is_empty() {
        fallback_name
    } else {
        status.device_name.clone()
    };
    AudioDiagnostic {
        permission,
        device_name,
        frames,
        devices,
        errors,
        status,
        active_stream: false,
    }
}

fn classify_capture_error(message: &str) -> CapturePermission {
    let lower = message.to_ascii_lowercase();
    if ["permission", "not authorized", "denied", "access is denied"]
        .iter()
        .any(|needle| lower.contains(needle))
    {
        CapturePermission::Denied
    } else {
        CapturePermission::Unknown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_permission_errors_without_mislabeling_device_errors() {
        assert_eq!(
            classify_capture_error("microphone permission was denied"),
            CapturePermission::Denied
        );
        assert_eq!(
            classify_capture_error("The device is not authorized"),
            CapturePermission::Denied
        );
        assert_eq!(
            classify_capture_error("input device not found: USB mic"),
            CapturePermission::Unknown
        );
    }
}
