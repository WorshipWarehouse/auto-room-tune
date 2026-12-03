//! Audio capture worker. The engine's stream callback only copies samples;
//! this thread does the FFT and publishes frames to the UI.

use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use audio_engine::{AudioEngine, BinCorrection, EngineConfig, EngineStatus, SpectrumFrame};

pub enum AudioCommand {
    Start(EngineConfig),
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

pub enum AudioEvent {
    Status(EngineStatus),
    Frame(AudioFrameEvent),
    Error(String),
}

pub struct AudioService {
    pub tx: Sender<AudioCommand>,
    pub rx: Receiver<AudioEvent>,
}

impl AudioService {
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
