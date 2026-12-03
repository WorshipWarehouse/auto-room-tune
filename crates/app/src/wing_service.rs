//! WING worker. All console I/O happens here so a slow or silent console can
//! never freeze the UI. Every mutating command is explicit; the controller's
//! write gate is enabled only after the user confirms an action.

use std::sync::mpsc::{channel, Receiver, Sender};
use std::thread;
use std::time::Duration;

use geq::GeqState;
use wing_controller::{
    ConsoleIdentity, Destination, DiscoveredConsole, GeqSlot, GeqWriteReceipt, InsertInfo,
    InsertPoint, LibwingTransport, OscillatorState, StripInfo, WingController, WingError,
};

#[derive(Clone, Debug)]
pub struct OscillatorConfig {
    pub index: u8,
    pub mode: String,
    pub frequency_hz: f64,
    pub level_db: f64,
}

pub enum WingCommand {
    Scan,
    Connect(String),
    Disconnect,
    CheckConnection,
    RefreshInventory,
    ListGeqSlots,
    ReadGeq(u8),
    VerifyDestination {
        destination: Destination,
        point: InsertPoint,
        slot: u8,
    },
    ReadOscillator(u8),
    ReadOscillatorRouting,
    ConfigureOscillator(OscillatorConfig),
    StartOscillator(u8),
    StopOscillator(u8),
    PrepareMeasurement {
        slot: u8,
        expected: GeqState,
        destination: Destination,
        point: InsertPoint,
        oscillator: OscillatorConfig,
    },
    ApplyGeq {
        slot: u8,
        expected: GeqState,
        proposed: GeqState,
        destination: Destination,
        point: InsertPoint,
    },
    RestoreGeq {
        slot: u8,
        expected: GeqState,
        state: GeqState,
        destination: Destination,
        point: InsertPoint,
    },
    EnableWrites(bool),
    Shutdown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GeqWriteKind {
    Apply,
    Restore,
}

impl GeqWriteKind {
    /// Only a real AutoEQ apply marks the proposal history as applied. A
    /// snapshot restore changes the console too, but it must not claim that a
    /// pending proposal was written.
    pub(crate) fn marks_proposal_applied(self) -> bool {
        matches!(self, GeqWriteKind::Apply)
    }

    pub(crate) fn success_message(self) -> &'static str {
        match self {
            GeqWriteKind::Apply => "GEQ written and verified on the console.",
            GeqWriteKind::Restore => "GEQ restored and verified on the console.",
        }
    }
}

pub enum WingEvent {
    Scanned(Vec<DiscoveredConsole>),
    Connected(ConsoleIdentity),
    Disconnected,
    Inventory(Vec<StripInfo>),
    GeqSlots(Vec<GeqSlot>),
    GeqRead {
        slot: u8,
        result: Result<GeqState, String>,
    },
    DestinationVerified(Result<InsertInfo, String>),
    Oscillator(Result<OscillatorState, String>),
    OscillatorRouting(Result<Vec<u8>, String>),
    MeasurementPrepared {
        slot: u8,
        geq: GeqState,
        oscillator: OscillatorState,
        routed_channels: Vec<u8>,
    },
    GeqApplied {
        kind: GeqWriteKind,
        receipt: Box<Result<GeqWriteReceipt, String>>,
    },
    ShutdownComplete,
    Error(String),
}

pub struct WingService {
    pub tx: Sender<WingCommand>,
    pub rx: Receiver<WingEvent>,
}

impl WingService {
    pub fn spawn() -> Self {
        let (tx, commands) = channel();
        let (events, rx) = channel();
        thread::Builder::new()
            .name("wing-autoeq-wing".into())
            .spawn(move || run(commands, events))
            .expect("could not start the WING worker thread");
        Self { tx, rx }
    }

    pub fn send(&self, command: WingCommand) {
        let _ = self.tx.send(command);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_marks_the_pending_proposal_applied() {
        assert!(GeqWriteKind::Apply.marks_proposal_applied());
    }

    #[test]
    fn restore_does_not_mark_the_pending_proposal_applied() {
        assert!(!GeqWriteKind::Restore.marks_proposal_applied());
    }

    #[test]
    fn apply_and_restore_have_distinct_success_messages() {
        assert_eq!(
            GeqWriteKind::Apply.success_message(),
            "GEQ written and verified on the console."
        );
        assert_eq!(
            GeqWriteKind::Restore.success_message(),
            "GEQ restored and verified on the console."
        );
    }
}

impl Drop for WingService {
    fn drop(&mut self) {
        let _ = self.tx.send(WingCommand::Shutdown);
    }
}

fn err(e: WingError) -> String {
    e.to_string()
}

fn run(commands: Receiver<WingCommand>, events: Sender<WingEvent>) {
    let mut controller = WingController::new(LibwingTransport::new());

    loop {
        let command = commands.recv_timeout(Duration::from_millis(500));
        let command = match command {
            Ok(c) => c,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        };
        match command {
            WingCommand::Shutdown => {
                // Always attempt both mutes: a flag cannot prove which
                // oscillator is audible after a partial start or reconnect.
                let _ = controller.stop_oscillator(1);
                let _ = controller.stop_oscillator(2);
                controller.set_writes_enabled(false);
                controller.disconnect();
                let _ = events.send(WingEvent::ShutdownComplete);
                break;
            }
            WingCommand::Scan => match controller.scan_consoles() {
                Ok(list) => {
                    let _ = events.send(WingEvent::Scanned(list));
                }
                Err(e) => {
                    let _ = events.send(WingEvent::Error(err(e)));
                }
            },
            WingCommand::Connect(host) => match controller.connect(&host) {
                Ok(identity) => {
                    let _ = events.send(WingEvent::Connected(identity));
                }
                Err(e) => {
                    let _ = events.send(WingEvent::Error(err(e)));
                }
            },
            WingCommand::Disconnect => {
                let _ = controller.stop_oscillator(1);
                let _ = controller.stop_oscillator(2);
                controller.set_writes_enabled(false);
                controller.disconnect();
                let _ = events.send(WingEvent::Disconnected);
            }
            WingCommand::CheckConnection => {
                if let Err(e) = controller.ping() {
                    let _ = controller.stop_oscillator(1);
                    let _ = controller.stop_oscillator(2);
                    controller.set_writes_enabled(false);
                    controller.disconnect();
                    let _ = events.send(WingEvent::Disconnected);
                    let _ = events.send(WingEvent::Error(format!("WING connection lost: {e}")));
                }
            }
            WingCommand::RefreshInventory => match controller.refresh_inventory() {
                Ok(list) => {
                    let _ = events.send(WingEvent::Inventory(list));
                }
                Err(e) => {
                    let _ = events.send(WingEvent::Error(err(e)));
                }
            },
            WingCommand::ListGeqSlots => match controller.list_geq_slots() {
                Ok(slots) => {
                    let _ = events.send(WingEvent::GeqSlots(slots));
                }
                Err(e) => {
                    let _ = events.send(WingEvent::Error(err(e)));
                }
            },
            WingCommand::ReadGeq(slot) => {
                let result = controller.read_geq(slot).map_err(err);
                let _ = events.send(WingEvent::GeqRead { slot, result });
            }
            WingCommand::VerifyDestination {
                destination,
                point,
                slot,
            } => {
                let result = controller
                    .verify_destination(destination, point, slot)
                    .map_err(err);
                let _ = events.send(WingEvent::DestinationVerified(result));
            }
            WingCommand::ReadOscillator(index) => {
                let result = controller.read_oscillator(index).map_err(err);
                let _ = events.send(WingEvent::Oscillator(result));
            }
            WingCommand::ReadOscillatorRouting => {
                let result = controller.oscillator_routed_channels().map_err(err);
                let _ = events.send(WingEvent::OscillatorRouting(result));
            }
            WingCommand::ConfigureOscillator(config) => {
                match controller.configure_oscillator(
                    config.index,
                    &config.mode,
                    config.frequency_hz,
                    config.level_db,
                ) {
                    Ok(state) => {
                        let _ = events.send(WingEvent::Oscillator(Ok(state)));
                    }
                    Err(e) => {
                        // A failed configuration must not leave a previously
                        // running oscillator audible.
                        let _ = controller.stop_oscillator(config.index);
                        let _ = events.send(WingEvent::Oscillator(Err(err(e))));
                    }
                }
            }
            WingCommand::StartOscillator(index) => match controller.start_oscillator(index) {
                Ok(state) => {
                    let _ = events.send(WingEvent::Oscillator(Ok(state)));
                }
                Err(e) => {
                    // Unmute may have partly succeeded before verification
                    // failed; mute again before reporting the error.
                    let _ = controller.stop_oscillator(index);
                    let _ = events.send(WingEvent::Oscillator(Err(err(e))));
                }
            },
            WingCommand::StopOscillator(index) => match controller.stop_oscillator(index) {
                Ok(state) => {
                    let _ = events.send(WingEvent::Oscillator(Ok(state)));
                }
                Err(e) => {
                    let _ = events.send(WingEvent::Oscillator(Err(err(e))));
                }
            },
            WingCommand::PrepareMeasurement {
                slot,
                expected,
                destination,
                point,
                oscillator,
            } => {
                let result = prepare_measurement(
                    &mut controller,
                    slot,
                    &expected,
                    destination,
                    point,
                    &oscillator,
                );
                match result {
                    Ok((geq, state, routed)) => {
                        let _ = events.send(WingEvent::MeasurementPrepared {
                            slot,
                            geq,
                            oscillator: state,
                            routed_channels: routed,
                        });
                    }
                    Err(e) => {
                        let _ = controller.stop_oscillator(oscillator.index);
                        let _ = events.send(WingEvent::Error(e));
                    }
                }
            }
            WingCommand::ApplyGeq {
                slot,
                expected,
                proposed,
                destination,
                point,
            } => {
                let result = controller
                    .apply_geq_verified(slot, &expected, &proposed, destination, point)
                    .map_err(err);
                let _ = events.send(WingEvent::GeqApplied {
                    kind: GeqWriteKind::Apply,
                    receipt: Box::new(result),
                });
            }
            WingCommand::RestoreGeq {
                slot,
                expected,
                state,
                destination,
                point,
            } => {
                let result = controller
                    .restore_geq_verified(slot, &expected, &state, destination, point)
                    .map_err(err);
                let _ = events.send(WingEvent::GeqApplied {
                    kind: GeqWriteKind::Restore,
                    receipt: Box::new(result),
                });
            }
            WingCommand::EnableWrites(enabled) => {
                controller.set_writes_enabled(enabled);
            }
        }
    }
}

fn prepare_measurement(
    controller: &mut WingController<LibwingTransport>,
    slot: u8,
    expected: &GeqState,
    destination: Destination,
    point: InsertPoint,
    oscillator: &OscillatorConfig,
) -> Result<(GeqState, OscillatorState, Vec<u8>), String> {
    if !controller.writes_enabled() {
        return Err("writes were not enabled for this action".into());
    }
    controller
        .verify_destination(destination, point, slot)
        .map_err(err)?;
    let current = controller.read_geq(slot).map_err(err)?;
    if !current.approx_eq(expected, 0.13) {
        return Err(
            "the GEQ changed on the console after it was read; return to Setup and read \
                    it again"
                .into(),
        );
    }
    let routed = controller.oscillator_routed_channels().map_err(err)?;
    if routed.is_empty() {
        return Err(
            "no WING input channel is routed from the oscillator. Route OSC to the system's \
             input on the console, then try again."
                .into(),
        );
    }
    controller
        .configure_oscillator(
            oscillator.index,
            &oscillator.mode,
            oscillator.frequency_hz,
            oscillator.level_db,
        )
        .map_err(err)?;
    match controller.start_oscillator(oscillator.index) {
        Ok(state) => Ok((current, state, routed)),
        Err(e) => {
            let _ = controller.stop_oscillator(oscillator.index);
            Err(err(e))
        }
    }
}
