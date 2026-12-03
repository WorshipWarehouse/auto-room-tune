//! WING worker. All console I/O happens here so a slow or silent console can
//! never freeze the UI. Every mutating command is explicit; the controller's
//! write gate is enabled only after the user confirms an action.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use geq::GeqState;
use wing_controller::{
    ConsoleIdentity, Destination, DiscoveredConsole, GeqSlot, GeqWriteReceipt, InsertInfo,
    InsertPoint, LibwingTransport, OscillatorState, RtaConfig, RtaFrame, StripInfo, WingController,
    WingError,
};

#[derive(Clone, Debug)]
pub struct OscillatorConfig {
    pub index: u8,
    pub mode: String,
    pub frequency_hz: f64,
    pub level_db: f64,
}

#[derive(Clone, Debug)]
pub struct BalanceResult {
    pub left_db: f64,
    pub right_db: f64,
    pub channels: Vec<u8>,
    pub main_balance_db: f64,
}

impl BalanceResult {
    pub fn difference_db(&self) -> f64 {
        self.right_db - self.left_db
    }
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
    SetRtaChannel(u8),
    ReadRta,
    ReadRtaConfig,
    RestoreRta(RtaConfig),
    ReadInputGain(u8),
    SetInputGain {
        channel: u8,
        gain_db: f64,
    },
    PrepareAuto {
        run_id: u64,
        rta_channel: u8,
        oscillator: OscillatorConfig,
    },
    RunBalance {
        channels: Vec<u8>,
        oscillator: OscillatorConfig,
        seconds: f64,
    },
    SetMainBalance(f64),
    ConfigureOscillator(OscillatorConfig),
    StartOscillator(u8),
    StopOscillator(u8),
    PrepareMeasurement {
        slot: u8,
        expected: GeqState,
        destination: Destination,
        point: InsertPoint,
        oscillator: OscillatorConfig,
        rta_channel: Option<u8>,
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
    RtaFrame(RtaFrame),
    RtaError(String),
    RtaConfig(Result<RtaConfig, String>),
    RtaRestored(Result<(), String>),
    InputGain(Result<f64, String>),
    AutoPrepared {
        run_id: u64,
        result: Result<(RtaConfig, f64), String>,
    },
    BalanceMeasured(Result<BalanceResult, String>),
    MainBalance(Result<f64, String>),
    MeasurementPrepared {
        slot: u8,
        geq: GeqState,
        oscillator: OscillatorState,
        routed_channels: Vec<u8>,
        rta_previous: Option<RtaConfig>,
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
    cancel: Arc<AtomicBool>,
}

impl WingService {
    pub fn spawn() -> Self {
        let (tx, commands) = channel();
        let (events, rx) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_worker = cancel.clone();
        thread::Builder::new()
            .name("wing-autoeq-wing".into())
            .spawn(move || run(commands, events, cancel_worker))
            .expect("could not start the WING worker thread");
        Self { tx, rx, cancel }
    }

    pub fn send(&self, command: WingCommand) {
        let _ = self.tx.send(command);
    }

    /// Ask a blocking balance sweep to stop and restore the channel pans. The
    /// worker checks this between level samples, so shutdown does not have to
    /// wait for a full sweep before it can mute and exit.
    pub fn cancel_blocking(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn reset_blocking(&self) {
        self.cancel.store(false, Ordering::Relaxed);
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

fn run(commands: Receiver<WingCommand>, events: Sender<WingEvent>, cancel: Arc<AtomicBool>) {
    let mut controller = WingController::new(LibwingTransport::new());
    let mut rta_error_reported = false;
    let mut prepared_rta_previous: Option<RtaConfig> = None;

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
                if let Some(config) = prepared_rta_previous.take() {
                    // A close while PrepareAuto was still in flight has no
                    // snapshot in the UI yet; the worker owns the last known
                    // previous RTA configuration and restores it here.
                    controller.set_writes_enabled(true);
                    let _ = controller.restore_rta_config(&config);
                }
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
            WingCommand::SetRtaChannel(channel) => {
                if let Err(e) = controller.set_rta_channel(channel) {
                    let _ = events.send(WingEvent::Error(err(e)));
                }
            }
            WingCommand::ReadRta => match controller.read_rta() {
                Ok(frame) => {
                    rta_error_reported = false;
                    let _ = events.send(WingEvent::RtaFrame(frame));
                }
                Err(WingError::Timeout) => {}
                Err(error) if !rta_error_reported => {
                    rta_error_reported = true;
                    let _ = events.send(WingEvent::RtaError(error.to_string()));
                }
                Err(_) => {}
            },
            WingCommand::ReadRtaConfig => {
                let result = controller.read_rta_config().map_err(err);
                let _ = events.send(WingEvent::RtaConfig(result));
            }
            WingCommand::RestoreRta(config) => {
                let result = controller.restore_rta_config(&config).map_err(err);
                if result.is_ok() {
                    prepared_rta_previous = None;
                }
                let _ = events.send(WingEvent::RtaRestored(result));
            }
            WingCommand::ReadInputGain(channel) => {
                let result = controller.read_input_gain(channel).map_err(err);
                let _ = events.send(WingEvent::InputGain(result));
            }
            WingCommand::SetInputGain { channel, gain_db } => {
                let result = controller.set_input_gain(channel, gain_db).map_err(err);
                let _ = events.send(WingEvent::InputGain(result));
            }
            WingCommand::PrepareAuto {
                run_id,
                rta_channel,
                oscillator,
            } => {
                let mut previous: Option<RtaConfig> = None;
                let result = (|| {
                    previous = Some(
                        controller
                            .configure_rta_measurement(rta_channel)
                            .map_err(err)?,
                    );
                    let gain = controller.read_input_gain(rta_channel).map_err(err)?;
                    controller
                        .configure_oscillator(
                            oscillator.index,
                            &oscillator.mode,
                            oscillator.frequency_hz,
                            oscillator.level_db,
                        )
                        .map_err(err)?;
                    controller.start_oscillator(oscillator.index).map_err(err)?;
                    Ok((previous.clone().unwrap(), gain))
                })();
                if result.is_err() {
                    let _ = controller.stop_oscillator(oscillator.index);
                    if let Some(config) = previous {
                        let _ = controller.restore_rta_config(&config);
                    }
                }
                if let Ok((previous, _)) = &result {
                    prepared_rta_previous = Some(previous.clone());
                }
                let _ = events.send(WingEvent::AutoPrepared { run_id, result });
            }
            WingCommand::RunBalance {
                channels,
                oscillator,
                seconds,
            } => {
                let result = run_balance(&mut controller, &channels, &oscillator, seconds, &cancel);
                let _ = events.send(WingEvent::BalanceMeasured(result));
            }
            WingCommand::SetMainBalance(balance) => {
                let result = controller.set_main_balance(balance).map_err(err);
                let _ = events.send(WingEvent::MainBalance(result));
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
                rta_channel,
            } => {
                let result = prepare_measurement(
                    &mut controller,
                    slot,
                    &expected,
                    destination,
                    point,
                    &oscillator,
                    rta_channel,
                );
                match result {
                    Ok((geq, state, routed, rta_previous)) => {
                        if let Some(previous) = &rta_previous {
                            prepared_rta_previous = Some(previous.clone());
                        }
                        let _ = events.send(WingEvent::MeasurementPrepared {
                            slot,
                            geq,
                            oscillator: state,
                            routed_channels: routed,
                            rta_previous,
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
    rta_channel: Option<u8>,
) -> Result<(GeqState, OscillatorState, Vec<u8>, Option<RtaConfig>), String> {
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
            "no console channel is fed by the oscillator. Route OSC to a channel feeding the \
             PA on the WING, then try again."
                .into(),
        );
    }
    let rta_previous = match rta_channel {
        Some(channel) => Some(controller.configure_rta_measurement(channel).map_err(err)?),
        None => None,
    };
    let prepared = (|| -> Result<OscillatorState, String> {
        controller
            .configure_oscillator(
                oscillator.index,
                &oscillator.mode,
                oscillator.frequency_hz,
                oscillator.level_db,
            )
            .map_err(err)?;
        controller.start_oscillator(oscillator.index).map_err(err)
    })();
    match prepared {
        Ok(state) => Ok((current, state, routed, rta_previous)),
        Err(e) => {
            let _ = controller.stop_oscillator(oscillator.index);
            // The RTA was already repointed at the measurement input. Put it
            // back before reporting the failure so a later attempt or an
            // unrelated measurement is not left with the wrong source.
            if let Some(previous) = rta_previous {
                let _ = controller.restore_rta_config(&previous);
            }
            Err(e)
        }
    }
}

fn run_balance(
    controller: &mut WingController<LibwingTransport>,
    channels: &[u8],
    oscillator: &OscillatorConfig,
    seconds: f64,
    cancel: &AtomicBool,
) -> Result<BalanceResult, String> {
    if !controller.writes_enabled() {
        return Err("writes were not enabled for the balance check".into());
    }
    if channels.is_empty() {
        return Err(
            "the WING oscillator is not routed to any channel. Check oscillator routing in Setup"
                .into(),
        );
    }
    let original = channels
        .iter()
        .map(|ch| {
            controller
                .read_channel_pan(*ch)
                .map(|pan| (*ch, pan))
                .map_err(err)
        })
        .collect::<Result<Vec<_>, String>>()?;
    let seconds = seconds.clamp(1.0, 4.0);

    let result = (|| -> Result<BalanceResult, String> {
        if cancel.load(Ordering::Relaxed) {
            return Err("the balance check was cancelled".into());
        }
        controller
            .configure_oscillator(
                oscillator.index,
                &oscillator.mode,
                oscillator.frequency_hz,
                oscillator.level_db,
            )
            .map_err(err)?;
        controller.start_oscillator(oscillator.index).map_err(err)?;

        let mut levels = Vec::new();
        for pan in [-100.0, 100.0] {
            if cancel.load(Ordering::Relaxed) {
                return Err("the balance check was cancelled".into());
            }
            for channel in channels {
                controller.set_channel_pan(*channel, pan).map_err(err)?;
            }
            // Let the new pan and the WING meter detector settle before
            // averaging. The RTA subscription itself is already running.
            std::thread::sleep(Duration::from_millis(800));
            levels.push(average_wing_input(controller, seconds, cancel)?);
        }
        let main_balance_db = controller.read_main_balance().map_err(err)?;
        Ok(BalanceResult {
            left_db: levels[0],
            right_db: levels[1],
            channels: channels.to_vec(),
            main_balance_db,
        })
    })();

    let _ = controller.stop_oscillator(oscillator.index);
    let mut restore_error = None;
    for (channel, pan) in &original {
        if let Err(e) = controller.set_channel_pan(*channel, *pan) {
            restore_error = Some(err(e));
        }
    }
    match (result, restore_error) {
        (Ok(mut balance), None) => {
            balance.main_balance_db = controller
                .read_main_balance()
                .unwrap_or(balance.main_balance_db);
            Ok(balance)
        }
        (Ok(_), Some(e)) => Err(format!(
            "the balance was measured but the original channel pans could not be restored: {e}"
        )),
        (Err(e), None) => Err(e),
        (Err(e), Some(restore)) => {
            Err(format!("{e}; restoring the channel pans failed: {restore}"))
        }
    }
}

fn average_wing_input(
    controller: &mut WingController<LibwingTransport>,
    seconds: f64,
    cancel: &AtomicBool,
) -> Result<f64, String> {
    let deadline = Instant::now() + Duration::from_secs_f64(seconds);
    let mut last_seq = 0u64;
    let mut power = 0.0;
    let mut count = 0usize;
    while Instant::now() < deadline {
        if cancel.load(Ordering::Relaxed) {
            return Err("the balance check was cancelled".into());
        }
        match controller.read_rta() {
            Ok(frame) if frame.seq != last_seq && frame.input_db.is_finite() => {
                last_seq = frame.seq;
                power += 10f64.powf(frame.input_db / 10.0);
                count += 1;
            }
            Ok(_) => {}
            Err(_) => {}
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if count < 5 {
        return Err(
            "the WING RTA did not deliver enough level frames for the balance check".into(),
        );
    }
    Ok(10.0 * (power / count as f64).max(1e-12).log10())
}
