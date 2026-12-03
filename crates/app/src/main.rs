//! WING AutoEQ — native macOS measurement and automatic 31-band GEQ alignment.
//!
//! The app is deliberately split into three contexts:
//! * the UI thread owns state and never performs console or capture I/O;
//! * the audio worker owns CPAL and the FFT;
//! * the WING worker owns the console connection.
//! All console writes are reached through explicit confirmation dialogs.

mod audio_service;
mod measurement_binding;
mod plot;
mod ui;
mod wing_service;

use std::path::Path;
use std::sync::mpsc::TryRecvError;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use audio_engine::{
    hires_frequencies, EngineConfig, EngineStatus, InputDeviceInfo, SpectrumFrame, Weighting,
    DEFAULT_FFT_SIZE, THIRD_OCTAVE_CENTERS, THIRD_OCTAVE_LABELS,
};
use eframe::egui;
use egui::Color32;
use geq::{band_label, GeqModel, GeqState, BAND_COUNT};
use measurement::{
    MeasurementConfig, MeasurementResult, MeasurementSession, MicCalibration, QualityIssue,
    QualityReport,
};
use optimizer::{optimize, EqProposal, OptimizerConfig};
use storage::{AppSettings, GeqSnapshot, SavedCurve, SavedMeasurement, SavedResult, Storage};
use target_curves::{TargetCurve, TargetPoint};
use wing_controller::{
    ConsoleIdentity, Destination, DiscoveredConsole, GeqSlot, GeqWriteReceipt, InsertInfo,
    InsertPoint, OscillatorState, StripInfo,
};

use audio_service::{AudioCommand, AudioEvent, AudioService};
use measurement_binding::MeasurementBinding;
use wing_service::{OscillatorConfig, WingCommand, WingEvent, WingService};

const BG: Color32 = Color32::from_rgb(10, 12, 16);
const PANEL: Color32 = Color32::from_rgb(20, 24, 30);
const PANEL_ALT: Color32 = Color32::from_rgb(25, 30, 38);
const BORDER: Color32 = Color32::from_rgb(42, 49, 60);
const TEXT: Color32 = Color32::from_rgb(206, 213, 224);
const MUTED: Color32 = Color32::from_rgb(132, 143, 158);
const ACCENT: Color32 = Color32::from_rgb(45, 212, 191);
const ACCENT_DARK: Color32 = Color32::from_rgb(21, 94, 88);
const TARGET_COLOR: Color32 = Color32::from_rgb(96, 165, 250);
const PREDICTED_COLOR: Color32 = Color32::from_rgb(74, 222, 128);
const MEASURED_COLOR: Color32 = Color32::from_rgb(203, 213, 225);
const WARN: Color32 = Color32::from_rgb(251, 191, 36);
const DANGER: Color32 = Color32::from_rgb(248, 113, 113);
const OK: Color32 = Color32::from_rgb(74, 222, 128);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Connection,
    Setup,
    Rta,
    Target,
    AutoEq,
    Results,
}

impl Tab {
    fn all() -> [(Tab, &'static str); 6] {
        [
            (Tab::Connection, "Connection"),
            (Tab::Setup, "Setup"),
            (Tab::Rta, "RTA"),
            (Tab::Target, "Target Curve"),
            (Tab::AutoEq, "AutoEQ"),
            (Tab::Results, "Results"),
        ]
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RtaView {
    ThirdOctave,
    HighResolution,
}

enum MeasureState {
    Idle,
    Starting,
    AwaitingSignal {
        started: Instant,
        routed: Vec<u8>,
    },
    Capturing {
        session: Box<MeasurementSession>,
        started: Instant,
    },
}

impl MeasureState {
    fn active(&self) -> bool {
        !matches!(self, MeasureState::Idle)
    }
}

#[derive(Clone)]
enum Confirm {
    StartMeasurement,
    StartOscillator,
    ApplyEq,
    Restore {
        slot: u8,
        state: GeqState,
        destination: Destination,
        point: InsertPoint,
        note: String,
    },
    DeleteSnapshot(String),
}

struct AutoEqApp {
    tab: Tab,
    storage: Option<Storage>,
    settings: AppSettings,
    toast: Option<(String, bool)>,

    audio: AudioService,
    wing: WingService,
    devices: Vec<InputDeviceInfo>,
    audio_status: EngineStatus,
    frame: Option<SpectrumFrame>,
    last_level_db: f64,
    last_peak: f64,
    rta_view: RtaView,
    peak_hold: bool,
    averaging_tau_s: f64,
    calibration: Option<MicCalibration>,
    cal_path: String,

    identity: Option<ConsoleIdentity>,
    discovered: Vec<DiscoveredConsole>,
    scanning: bool,
    last_connection_check: Instant,
    inventory: Vec<StripInfo>,
    geq_slots: Vec<GeqSlot>,
    destination: Option<Destination>,
    insert_point: InsertPoint,
    geq_slot: Option<u8>,
    geq_current: Option<GeqState>,
    destination_verified: Option<InsertInfo>,
    oscillator: Option<OscillatorState>,
    routed_channels: Vec<u8>,
    osc_started: bool,

    measure_state: MeasureState,
    measurement: Option<MeasurementResult>,
    measurement_usable: bool,
    measurement_geq: Option<GeqState>,
    measurement_binding: MeasurementBinding,
    measurement_id: Option<String>,
    allow_loopback: bool,

    target: TargetCurve,
    saved_curves: Vec<SavedCurve>,
    selected_curve_id: Option<String>,
    curve_draft: TargetCurve,
    curve_name: String,
    curve_error: Option<String>,
    target_drag: Option<usize>,
    import_path: String,
    export_path: String,

    proposal: Option<EqProposal>,
    proposal_expected: Option<GeqState>,
    pending_result: Option<SavedResult>,
    last_receipt: Option<GeqWriteReceipt>,
    awaiting_apply: bool,
    snapshots: Vec<GeqSnapshot>,
    measurements: Vec<SavedMeasurement>,
    results: Vec<SavedResult>,

    confirm: Option<Confirm>,
}

fn main() -> eframe::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "wing_autoeq=info,audio_engine=info,libwing=warn".into()),
        )
        .init();

    if std::env::args().any(|a| a == "--selftest") {
        return match selftest() {
            Ok(()) => {
                println!("PASS");
                Ok(())
            }
            Err(e) => {
                eprintln!("FAIL: {e}");
                std::process::exit(1);
            }
        };
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1460.0, 960.0])
            .with_min_inner_size([1120.0, 720.0])
            .with_title("WING AutoEQ"),
        ..Default::default()
    };
    eframe::run_native(
        "WING AutoEQ",
        options,
        Box::new(|cc| Ok(Box::new(AutoEqApp::new(cc)))),
    )
}

fn selftest() -> Result<(), String> {
    audio_engine::selftest()?;
    let freqs = geq::log_grid(20.0, 20_000.0, 240);
    let points = freqs
        .iter()
        .map(|&f| measurement::ResponsePoint {
            frequency_hz: f,
            gain_db: 5.0 * (-0.5 * ((f / 120.0).log2() / 0.55).powi(2)).exp(),
        })
        .collect();
    let response = measurement::FrequencyResponse::new(points).map_err(|e| e.to_string())?;
    let cfg = OptimizerConfig {
        max_change_per_pass_db: 8.0,
        ..OptimizerConfig::default()
    };
    let model = GeqModel::default();
    let proposal = optimize(
        &response,
        &TargetCurve::flat(),
        &GeqState::default(),
        &model,
        &cfg,
    )
    .map_err(|e| e.to_string())?;
    if proposal.improvement_db() <= 0.5 {
        return Err(format!(
            "optimizer improvement is only {:.2} dB",
            proposal.improvement_db()
        ));
    }
    if proposal
        .proposed
        .gains_db
        .iter()
        .any(|g| *g < cfg.max_cut_db - 1e-9 || *g > cfg.max_boost_db + 1e-9)
    {
        return Err("optimizer exceeded absolute GEQ limits".into());
    }
    let flat = model.response_db(&GeqState::default(), &[1000.0])[0];
    if flat.abs() > 1e-9 {
        return Err("flat GEQ is not flat".into());
    }
    println!(
        "audio DSP: OK; optimizer: {:.2} dB improvement",
        proposal.improvement_db()
    );
    Ok(())
}

impl AutoEqApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        ui::common::configure_style(&cc.egui_ctx);

        let mut toast = None;
        let storage = match Storage::open_default() {
            Ok(s) => Some(s),
            Err(e) => {
                toast = Some((format!("Persistence unavailable: {e}"), true));
                None
            }
        };
        let settings = match &storage {
            Some(s) => s.load_settings().unwrap_or_default(),
            None => AppSettings::default(),
        };
        let mut app = Self {
            tab: Tab::Connection,
            storage,
            settings,
            toast,
            audio: AudioService::spawn(),
            wing: WingService::spawn(),
            devices: Vec::new(),
            audio_status: EngineStatus::default(),
            frame: None,
            last_level_db: -200.0,
            last_peak: 0.0,
            rta_view: RtaView::ThirdOctave,
            peak_hold: false,
            averaging_tau_s: 0.5,
            calibration: None,
            cal_path: String::new(),
            identity: None,
            discovered: Vec::new(),
            scanning: false,
            last_connection_check: Instant::now(),
            inventory: Vec::new(),
            geq_slots: Vec::new(),
            destination: None,
            insert_point: InsertPoint::Post,
            geq_slot: None,
            geq_current: None,
            destination_verified: None,
            oscillator: None,
            routed_channels: Vec::new(),
            osc_started: false,
            measure_state: MeasureState::Idle,
            measurement: None,
            measurement_usable: false,
            measurement_geq: None,
            measurement_binding: MeasurementBinding::default(),
            measurement_id: None,
            allow_loopback: false,
            target: TargetCurve::flat(),
            saved_curves: Vec::new(),
            selected_curve_id: None,
            curve_draft: TargetCurve::flat(),
            curve_name: "Flat".into(),
            curve_error: None,
            target_drag: None,
            import_path: String::new(),
            export_path: String::new(),
            proposal: None,
            proposal_expected: None,
            pending_result: None,
            last_receipt: None,
            awaiting_apply: false,
            snapshots: Vec::new(),
            measurements: Vec::new(),
            results: Vec::new(),
            confirm: None,
        };
        app.insert_point = app.settings.insert_point;
        app.destination = app.settings.destination;
        app.geq_slot = app.settings.fx_slot;
        app.cal_path = app.settings.calibration_file.clone().unwrap_or_default();
        app.reload_devices();
        app.reload_library();
        app.sync_target_from_settings();
        app.load_calibration_from_settings();
        if let Some((msg, err)) = app.toast.take() {
            app.set_toast(msg, err);
        }
        app
    }

    fn reload_devices(&mut self) {
        match audio_engine::input_devices() {
            Ok(devices) => {
                if self.settings.audio_device.is_none() {
                    self.settings.audio_device = devices
                        .iter()
                        .find(|d| d.is_default)
                        .or_else(|| devices.first())
                        .map(|d| d.id.clone());
                }
                self.devices = devices;
            }
            Err(e) => self.error(format!("Could not enumerate audio inputs: {e}")),
        }
    }

    fn reload_library(&mut self) {
        let Some(storage) = &self.storage else {
            return;
        };
        let curves = storage.list_curves();
        let measurements = storage.list_measurements();
        let snapshots = storage.list_snapshots();
        let results = storage.list_results();
        match curves {
            Ok(v) => self.saved_curves = v,
            Err(e) => self.error(format!("Could not read curves: {e}")),
        }
        match measurements {
            Ok(v) => self.measurements = v,
            Err(e) => self.error(format!("Could not read measurements: {e}")),
        }
        match snapshots {
            Ok(v) => self.snapshots = v,
            Err(e) => self.error(format!("Could not read snapshots: {e}")),
        }
        match results {
            Ok(v) => self.results = v,
            Err(e) => self.error(format!("Could not read results: {e}")),
        }
    }

    fn sync_target_from_settings(&mut self) {
        if let Some(saved) = self.saved_curves.iter().find(|c| {
            c.curve
                .name
                .eq_ignore_ascii_case(&self.settings.target_name)
        }) {
            self.target = saved.curve.clone();
            self.selected_curve_id = Some(saved.id.clone());
        } else {
            self.target = TargetCurve::flat();
            self.selected_curve_id = None;
        }
        self.curve_draft = self.target.clone();
        self.curve_name = self.target.name.clone();
    }

    fn load_calibration_from_settings(&mut self) {
        let Some(path) = self.settings.calibration_file.clone() else {
            return;
        };
        if path.trim().is_empty() {
            return;
        }
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let name = Path::new(&path)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("Microphone");
                match MicCalibration::from_text(name, &text) {
                    Ok(cal) => {
                        self.calibration = Some(cal);
                        self.cal_path = path;
                    }
                    Err(e) => self.error(format!("Calibration file is invalid: {e}")),
                }
            }
            Err(e) => self.error(format!("Could not read calibration: {e}")),
        }
    }

    fn set_toast(&mut self, text: impl Into<String>, error: bool) {
        self.toast = Some((text.into(), error));
    }

    fn error(&mut self, text: impl Into<String>) {
        self.set_toast(text, true);
    }

    fn ok(&mut self, text: impl Into<String>) {
        self.set_toast(text, false);
    }

    fn persist_settings(&mut self) {
        if let Some(storage) = &self.storage {
            if let Err(e) = storage.save_settings(&self.settings) {
                self.error(format!("Could not save settings: {e}"));
            }
        }
    }

    fn measurement_config(&self) -> MeasurementConfig {
        MeasurementConfig {
            averaging_seconds: self.settings.averaging_seconds,
            smoothing_octaves: self.settings.smoothing_octaves,
            ..MeasurementConfig::default()
        }
    }

    fn oscillator_config(&self) -> OscillatorConfig {
        OscillatorConfig {
            index: self.settings.oscillator_index,
            mode: self.settings.oscillator_mode.clone(),
            frequency_hz: 1000.0,
            level_db: self.settings.oscillator_level_db,
        }
    }

    fn drain_audio(&mut self) {
        loop {
            match self.audio.rx.try_recv() {
                Ok(AudioEvent::Status(status)) => {
                    if self.audio_status.running && !status.running && self.measure_state.active() {
                        self.abort_measurement(
                            "Audio capture stopped; the measurement was discarded.".into(),
                        );
                    }
                    self.audio_status = status;
                }
                Ok(AudioEvent::Frame(event)) => {
                    self.last_level_db = event.frame.broadband[3];
                    self.last_peak = event.frame.peak;
                    let frame = event.frame;
                    self.frame = Some(frame.clone());
                    self.on_audio_frame(frame, event.dt_s);
                }
                Ok(AudioEvent::Error(message)) => {
                    if self.measure_state.active() {
                        self.abort_measurement(format!(
                            "Audio device error: {message}. The measurement was discarded."
                        ));
                    } else {
                        self.error(format!("Audio device error: {message}"));
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break,
            }
        }
    }

    fn on_audio_frame(&mut self, frame: SpectrumFrame, dt_s: f64) {
        let state = std::mem::replace(&mut self.measure_state, MeasureState::Idle);
        let mut finished: Option<MeasurementSession> = None;
        let mut stop_oscillator = false;
        let mut message: Option<(String, bool)> = None;

        let next = match state {
            MeasureState::AwaitingSignal { started, routed } => {
                if frame.clipped {
                    if started.elapsed() > Duration::from_secs(8) {
                        stop_oscillator = true;
                        message = Some((
                            "The input clipped while waiting for a clean signal. Lower the preamp \
                             gain and try again."
                                .into(),
                            true,
                        ));
                        MeasureState::Idle
                    } else {
                        MeasureState::AwaitingSignal { started, routed }
                    }
                } else if self.last_level_db > -50.0 {
                    match MeasurementSession::new(
                        self.measurement_config(),
                        self.calibration.as_ref().map(|c| c.name.clone()),
                        now_epoch(),
                    ) {
                        Ok(session) => {
                            self.ok("Signal acquired; measurement started.");
                            MeasureState::Capturing {
                                session: Box::new(session),
                                started: Instant::now(),
                            }
                        }
                        Err(e) => {
                            stop_oscillator = true;
                            message = Some((format!("Could not start measurement: {e}"), true));
                            MeasureState::Idle
                        }
                    }
                } else if started.elapsed() > Duration::from_secs(8) {
                    stop_oscillator = true;
                    message = Some((
                        "No signal reached the microphone. Check the input device, channel and \
                         console routing."
                            .into(),
                        true,
                    ));
                    MeasureState::Idle
                } else {
                    MeasureState::AwaitingSignal { started, routed }
                }
            }
            MeasureState::Capturing {
                mut session,
                started,
            } => match session.push(&frame, dt_s) {
                Ok(()) => {
                    if session.progress().ready {
                        finished = Some(*session);
                        stop_oscillator = true;
                        MeasureState::Idle
                    } else {
                        MeasureState::Capturing { session, started }
                    }
                }
                Err(e) => {
                    stop_oscillator = true;
                    message = Some((format!("Measurement failed: {e}"), true));
                    MeasureState::Idle
                }
            },
            other => other,
        };
        self.measure_state = next;
        if stop_oscillator {
            let index = self.settings.oscillator_index;
            self.wing.send(WingCommand::StopOscillator(index));
            self.wing.send(WingCommand::EnableWrites(false));
        }
        if let Some((msg, err)) = message {
            self.set_toast(msg, err);
        }
        if let Some(session) = finished {
            self.finish_session(session);
        }
    }

    fn finish_session(&mut self, session: MeasurementSession) {
        match session.finalize() {
            Ok(result) => {
                self.measurement_usable = result.usable(self.allow_loopback);
                self.measurement = Some(result.clone());
                self.proposal = None;
                self.proposal_expected = None;
                self.save_measurement_record(&result);
                if self.measurement_usable {
                    self.ok("Measurement complete. Review it, then generate a correction.");
                } else {
                    self.error(
                        "Measurement completed but failed the signal-quality checks. It is saved \
                         for review, but no correction will be generated.",
                    );
                }
            }
            Err(e) => self.error(format!("Measurement could not be finalised: {e}")),
        }
        self.measure_state = MeasureState::Idle;
    }

    fn save_measurement_record(&mut self, result: &MeasurementResult) {
        let Some(storage) = &self.storage else {
            return;
        };
        let mut record = SavedMeasurement::new("Measurement", result.clone());
        record.target = Some(self.target.clone());
        record.slot = self.measurement_binding.slot;
        record.destination = self.measurement_binding.destination;
        record.point = self.measurement_binding.point;
        record.geq = self.measurement_geq.clone();
        if !self.measurement_usable {
            record.note = "Rejected by signal-quality checks".into();
        }
        match storage.save_measurement(&record) {
            Ok(_) => {
                self.measurement_id = Some(record.id.clone());
                self.settings.last_measurement_id = Some(record.id.clone());
                self.measurements.insert(0, record);
                self.persist_settings();
            }
            Err(e) => self.error(format!("Could not save measurement: {e}")),
        }
    }

    fn abort_measurement(&mut self, reason: String) {
        self.measure_state = MeasureState::Idle;
        let index = self.settings.oscillator_index;
        self.wing.send(WingCommand::StopOscillator(index));
        self.wing.send(WingCommand::EnableWrites(false));
        self.error(reason);
    }

    fn drain_wing(&mut self) {
        loop {
            match self.wing.rx.try_recv() {
                Ok(event) => self.on_wing_event(event),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break,
            }
        }
    }

    fn on_wing_event(&mut self, event: WingEvent) {
        match event {
            WingEvent::Scanned(list) => {
                self.scanning = false;
                if list.is_empty() {
                    self.ok("No WING responded to discovery. Try the manual IP address.");
                } else {
                    self.ok(format!("{} console(s) found.", list.len()));
                }
                self.discovered = list;
            }
            WingEvent::Connected(identity) => {
                self.scanning = false;
                self.ok(format!(
                    "Connected to {} ({}, firmware {}).",
                    identity.name, identity.host, identity.firmware
                ));
                self.identity = Some(identity);
                self.last_connection_check = Instant::now();
                self.inventory.clear();
                self.geq_slots.clear();
                self.geq_current = None;
                self.wing.send(WingCommand::RefreshInventory);
                self.wing.send(WingCommand::ListGeqSlots);
            }
            WingEvent::Disconnected => {
                let measuring = self.measure_state.active();
                self.identity = None;
                self.inventory.clear();
                self.geq_slots.clear();
                self.geq_current = None;
                self.destination_verified = None;
                self.measure_state = MeasureState::Idle;
                self.osc_started = false;
                self.awaiting_apply = false;
                if measuring {
                    self.error(
                        "WING connection lost. The measurement was discarded and the oscillator \
                         stop was requested.",
                    );
                } else {
                    self.ok("Disconnected from the WING.");
                }
            }
            WingEvent::Inventory(list) => {
                self.inventory = list;
                if self.destination.is_none() {
                    self.destination = self
                        .inventory
                        .iter()
                        .find(|s| s.post.fx.is_some())
                        .or_else(|| self.inventory.first())
                        .map(|s| s.destination);
                }
            }
            WingEvent::GeqSlots(slots) => {
                self.geq_slots = slots;
                if self.geq_slot.is_none() {
                    if let Some(dest) = self.destination {
                        if let Some(info) = self.destination_info(dest) {
                            let insert = if self.insert_point == InsertPoint::Pre {
                                &info.pre
                            } else {
                                &info.post
                            };
                            if let Some(slot) = insert.fx {
                                self.geq_slot = Some(slot);
                            }
                        }
                    }
                    if self.geq_slot.is_none() {
                        self.geq_slot = self.geq_slots.first().map(|s| s.slot);
                    }
                }
                if let Some(slot) = self.geq_slot {
                    self.wing.send(WingCommand::ReadGeq(slot));
                }
            }
            WingEvent::GeqRead { slot, result } => match result {
                Ok(state) => {
                    self.geq_current = Some(state);
                    self.geq_slot = Some(slot);
                    self.settings.fx_slot = Some(slot);
                    self.destination_verified = None;
                }
                Err(e) => self.error(format!("Could not read FX{slot} GEQ: {e}")),
            },
            WingEvent::DestinationVerified(result) => match result {
                Ok(info) => {
                    self.destination_verified = Some(info);
                    self.ok("Insert assignment verified.");
                }
                Err(e) => self.error(format!("Destination check failed: {e}")),
            },
            WingEvent::Oscillator(result) => match result {
                Ok(state) => {
                    let was_started = self.osc_started;
                    self.osc_started = !state.muted;
                    if state.muted {
                        self.routed_channels.clear();
                        self.wing.send(WingCommand::EnableWrites(false));
                    }
                    if was_started && state.muted && self.measure_state.active() {
                        self.abort_measurement(
                            "The oscillator was muted before the measurement completed.".into(),
                        );
                    }
                    self.oscillator = Some(state);
                }
                Err(e) => {
                    self.wing.send(WingCommand::EnableWrites(false));
                    self.error(format!("Oscillator: {e}"));
                }
            },
            WingEvent::OscillatorRouting(result) => match result {
                Ok(channels) => {
                    let empty = channels.is_empty();
                    self.routed_channels = channels;
                    if empty {
                        self.error(
                            "No channel is currently fed by the oscillator. Route OSC to the \
                             system input on the console.",
                        );
                    } else {
                        self.ok(format!(
                            "Oscillator is routed to channel(s) {}.",
                            self.routed_channels
                                .iter()
                                .map(u8::to_string)
                                .collect::<Vec<_>>()
                                .join(", ")
                        ));
                    }
                }
                Err(e) => self.error(format!("Could not read oscillator routing: {e}")),
            },
            WingEvent::MeasurementPrepared {
                slot,
                geq,
                oscillator,
                routed_channels,
            } => {
                if !matches!(self.measure_state, MeasureState::Starting) {
                    self.wing
                        .send(WingCommand::StopOscillator(oscillator.index));
                    return;
                }
                self.geq_current = Some(geq.clone());
                self.measurement_geq = Some(geq);
                self.geq_slot = Some(slot);
                self.routed_channels = routed_channels;
                self.osc_started = true;
                self.oscillator = Some(oscillator);
                self.measure_state = MeasureState::AwaitingSignal {
                    started: Instant::now(),
                    routed: self.routed_channels.clone(),
                };
                self.ok("Oscillator running. Waiting for a stable signal…");
                // The measurement itself is read-only; close the write window
                // again until an apply is separately confirmed.
                self.wing.send(WingCommand::EnableWrites(false));
            }
            WingEvent::GeqApplied { kind, receipt } => {
                self.awaiting_apply = false;
                self.wing.send(WingCommand::EnableWrites(false));
                match *receipt {
                    Ok(receipt) => {
                        self.geq_current = Some(receipt.after.clone());
                        self.geq_slot = Some(receipt.slot);
                        self.last_receipt = Some(receipt);
                        if kind.marks_proposal_applied() {
                            self.mark_result_applied();
                        } else {
                            // The restored state supersedes any pending
                            // proposal; do not leave a stale apply button.
                            self.proposal = None;
                            self.proposal_expected = None;
                            self.pending_result = None;
                        }
                        self.reload_library();
                        self.ok(kind.success_message());
                    }
                    Err(e) => {
                        self.error(format!("GEQ write failed: {e}"));
                        if let Some(slot) = self.geq_slot {
                            self.wing.send(WingCommand::ReadGeq(slot));
                        }
                    }
                }
            }
            WingEvent::ShutdownComplete => {}
            WingEvent::Error(message) => {
                self.scanning = false;
                if matches!(self.measure_state, MeasureState::Starting) {
                    self.measure_state = MeasureState::Idle;
                }
                self.error(message);
            }
        }
    }

    fn mark_result_applied(&mut self) {
        let Some(storage) = &self.storage else {
            return;
        };
        if let Some(record) = &mut self.pending_result {
            record.applied = true;
            if let Err(e) = storage.save_result(record) {
                self.error(format!("Could not update the result history: {e}"));
            }
        }
    }

    fn destination_info(&self, dest: Destination) -> Option<&StripInfo> {
        self.inventory.iter().find(|s| s.destination == dest)
    }

    fn selected_insert<'a>(&self, info: &'a StripInfo) -> &'a InsertInfo {
        if self.insert_point == InsertPoint::Pre {
            &info.pre
        } else {
            &info.post
        }
    }

    fn set_destination(&mut self, dest: Destination) {
        self.destination = Some(dest);
        self.destination_verified = None;
        self.settings.destination = Some(dest);
        if let Some(info) = self.destination_info(dest) {
            if let Some(slot) = self.selected_insert(info).fx {
                if self.geq_slots.iter().any(|s| s.slot == slot) {
                    self.geq_slot = Some(slot);
                    self.settings.fx_slot = Some(slot);
                    self.wing.send(WingCommand::ReadGeq(slot));
                }
            }
        }
        self.persist_settings();
    }

    fn set_geq_slot(&mut self, slot: u8) {
        self.geq_slot = Some(slot);
        self.settings.fx_slot = Some(slot);
        self.wing.send(WingCommand::ReadGeq(slot));
        self.persist_settings();
    }

    fn ensure_writes(&self) {
        self.wing.send(WingCommand::EnableWrites(true));
    }

    fn begin_measurement(&mut self) {
        // Re-check everything at the moment the confirmation is accepted. The
        // modal may have been open while audio or the console state changed,
        // and starting the oscillator without capture would leave it running.
        if !self.can_measure() {
            self.error(
                "Measurement prerequisites changed (console, audio, GEQ or destination). \
                 Re-check Setup; the oscillator was not started.",
            );
            return;
        }
        if let Err(e) = self.target.validate() {
            self.error(format!(
                "The target curve is invalid ({e}); the oscillator was not started."
            ));
            return;
        }
        let (Some(slot), Some(dest), Some(expected)) =
            (self.geq_slot, self.destination, self.geq_current.clone())
        else {
            self.error("Select a GEQ and destination before measuring.");
            return;
        };
        // Bind the measurement to one slot/destination/insert context. The UI
        // may change selections while audio is being captured, but the result
        // must never be applied to a different signal path.
        self.measurement_binding = MeasurementBinding::new(slot, dest, self.insert_point);
        self.measurement_geq = Some(expected.clone());
        // Loopback protection is always on for a new measurement. The review
        // override is intentionally per-measurement, never persisted.
        self.allow_loopback = false;
        self.ensure_writes();
        self.wing.send(WingCommand::PrepareMeasurement {
            slot,
            expected,
            destination: dest,
            point: self.insert_point,
            oscillator: self.oscillator_config(),
        });
        self.measure_state = MeasureState::Starting;
        self.proposal = None;
        self.measurement_usable = false;
        self.osc_started = false;
        self.ok("Preparing the oscillator and checking the signal path…");
    }

    /// UI-level watchdog for a stalled audio stream. Frame-driven timeouts
    /// cannot fire if the device stops delivering frames at all.
    fn enforce_measurement_timeouts(&mut self) {
        let reason = match &self.measure_state {
            MeasureState::AwaitingSignal { started, .. }
                if started.elapsed() >= Duration::from_secs(12) =>
            {
                Some(
                    "No audio frames arrived while the oscillator was running. The measurement \
                      was aborted and the oscillator was muted.",
                )
            }
            MeasureState::Capturing { started, .. }
                if started.elapsed()
                    >= Duration::from_secs_f64(
                        self.settings.averaging_seconds.clamp(2.0, 120.0) + 15.0,
                    ) =>
            {
                Some(
                    "Audio capture stalled during the measurement. The measurement was \
                      discarded and the oscillator was muted.",
                )
            }
            _ => None,
        };
        if let Some(reason) = reason {
            self.abort_measurement(reason.into());
        }
    }

    fn stop_measurement(&mut self) {
        let index = self.settings.oscillator_index;
        self.wing.send(WingCommand::StopOscillator(index));
        self.wing.send(WingCommand::EnableWrites(false));
        let state = std::mem::replace(&mut self.measure_state, MeasureState::Idle);
        if let MeasureState::Capturing { session, .. } = state {
            if session.progress().elapsed_s >= 1.0 {
                self.finish_session(*session);
            } else {
                self.ok("Measurement stopped before enough audio was captured.");
            }
        } else {
            self.ok("Measurement stopped.");
        }
    }

    fn begin_test_oscillator(&mut self) {
        let config = self.oscillator_config();
        self.ensure_writes();
        self.wing
            .send(WingCommand::ConfigureOscillator(config.clone()));
        self.wing.send(WingCommand::StartOscillator(config.index));
        self.ok("Starting the oscillator…");
    }

    fn stop_test_oscillator(&mut self) {
        let index = self.settings.oscillator_index;
        self.wing.send(WingCommand::StopOscillator(index));
        self.ok("Oscillator stop requested.");
    }

    fn measurement_context_matches(&self) -> bool {
        self.measurement_binding
            .matches(self.geq_slot, self.destination, self.insert_point)
    }

    fn generate_proposal(&mut self) {
        if !self.measurement_usable {
            self.error("This measurement is not reliable enough to correct. Measure again.");
            return;
        }
        if !self.measurement_context_matches() {
            self.error(
                "The GEQ slot, destination or insert point changed since this measurement. \
                 Select the measurement's signal path, or measure again.",
            );
            return;
        }
        let Some(measured) = &self.measurement else {
            self.error("Take a measurement before generating a correction.");
            return;
        };
        // The correction must be based on the console state saved with the
        // measurement, never on a newer read that may belong to another setup.
        let Some(current) = self.measurement_geq.clone() else {
            self.error(
                "This measurement has no saved GEQ snapshot, so its starting state cannot be \
                 verified. Measure again before generating a correction.",
            );
            return;
        };
        let Some(slot) = self.geq_slot else {
            self.error("Select the GEQ effect slot first.");
            return;
        };
        match optimize(
            &measured.response,
            &self.target,
            &current,
            &GeqModel::default(),
            &self.settings.optimization,
        ) {
            Ok(proposal) => {
                self.pending_result = Some(self.result_record(slot, &current, &proposal));
                if let Some(record) = &self.pending_result {
                    if let Some(storage) = &self.storage {
                        if let Err(e) = storage.save_result(record) {
                            self.error(format!("Could not save the proposal: {e}"));
                        }
                    }
                }
                self.proposal_expected = Some(current);
                self.proposal = Some(proposal);
                self.ok("Correction generated. Review every change before applying it.");
            }
            Err(e) => self.error(format!("Could not generate a correction: {e}")),
        }
    }

    fn result_record(&self, slot: u8, before: &GeqState, proposal: &EqProposal) -> SavedResult {
        let mut record = SavedResult::new(slot, &self.target.name);
        record.measurement_id = self.measurement_id.clone();
        record.destination = self.destination;
        record.before = before.clone();
        record.proposed = proposal.proposed.clone();
        record.measured = proposal.measured.clone();
        record.target = proposal.target.clone();
        record.predicted = proposal.prediction.clone();
        record.rms_before_db = proposal.rms_error_before_db;
        record.rms_after_db = proposal.rms_error_after_db;
        record.warnings = proposal.warnings.clone();
        record
    }

    /// Persist a complete GEQ state before any write. Returns false and leaves
    /// the console untouched if persistence is unavailable or fails.
    fn persist_snapshot(
        &mut self,
        slot: u8,
        state: &GeqState,
        destination: Destination,
        point: InsertPoint,
        note: &str,
    ) -> bool {
        let Some(storage) = &self.storage else {
            self.error("Persistence is unavailable; refusing to write without a saved snapshot.");
            return false;
        };
        let mut snapshot =
            GeqSnapshot::new(slot, state.clone(), Some(destination), Some(point), note);
        snapshot.console = self.identity.clone();
        if let Err(e) = storage.save_snapshot(&snapshot) {
            self.error(format!(
                "Could not save the safety snapshot; no write was made: {e}"
            ));
            return false;
        }
        self.snapshots.insert(0, snapshot.clone());
        self.settings.last_snapshot_id = Some(snapshot.id);
        self.persist_settings();
        true
    }

    fn begin_apply(&mut self) {
        if self.identity.is_none() {
            self.error("The WING is not connected; no write was made.");
            return;
        }
        if !self.measurement_context_matches() {
            self.error(
                "The proposal's GEQ slot, destination or insert point no longer matches the \
                 current selection; no write was made.",
            );
            return;
        }
        let (Some(proposal), Some(expected), Some(slot), Some(dest)) = (
            self.proposal.clone(),
            self.proposal_expected.clone(),
            self.geq_slot,
            self.destination,
        ) else {
            self.error("There is no correction to apply.");
            return;
        };
        if !self.persist_snapshot(
            slot,
            &expected,
            dest,
            self.insert_point,
            "Before AutoEQ apply",
        ) {
            return;
        }
        self.ensure_writes();
        self.wing.send(WingCommand::ApplyGeq {
            slot,
            expected,
            proposed: proposal.proposed.clone(),
            destination: dest,
            point: self.insert_point,
        });
        self.awaiting_apply = true;
        self.ok("Applying the correction and verifying every changed band…");
    }

    fn begin_restore(
        &mut self,
        slot: u8,
        state: GeqState,
        destination: Destination,
        point: InsertPoint,
    ) {
        if self.identity.is_none() {
            self.error("The WING is not connected; no write was made.");
            return;
        }
        // A restore overwrites whatever is on the console now. Require a fresh
        // read of this slot, snapshot that state, and verify it immediately
        // before the write so a console edit cannot be silently discarded.
        let Some(current) = self.geq_current.clone() else {
            self.error(format!(
                "Read FX{slot} in Setup before restoring; no write was made."
            ));
            return;
        };
        if self.geq_slot != Some(slot) {
            self.error(format!(
                "The current GEQ view is not FX{slot}. Read that slot before restoring; no \
                 write was made."
            ));
            return;
        }
        if self.destination != Some(destination) || self.insert_point != point {
            self.error(format!(
                "Select {destination} {point} before restoring this snapshot; no write was made."
            ));
            return;
        }
        if !self.persist_snapshot(
            slot,
            &current,
            destination,
            point,
            "Before restoring a GEQ snapshot",
        ) {
            return;
        }
        self.ensure_writes();
        self.wing.send(WingCommand::RestoreGeq {
            slot,
            expected: current,
            state,
            destination,
            point,
        });
        self.awaiting_apply = true;
        self.ok("Restoring the saved GEQ and verifying it…");
    }

    fn can_measure(&self) -> bool {
        self.identity.is_some()
            && self.audio_status.running
            && self.geq_current.is_some()
            && self.geq_slot.is_some()
            && self.destination.is_some()
            && !self.measure_state.active()
    }

    fn start_audio(&mut self) {
        let Some(device_id) = self.settings.audio_device.clone() else {
            self.error("Select an audio input device first.");
            return;
        };
        let config = EngineConfig {
            device_id: Some(device_id),
            channel: self.settings.input_channel,
            fft_size: DEFAULT_FFT_SIZE,
            weighting: Weighting::Z,
            averaging_tau_s: self.averaging_tau_s,
            peak_hold: self.peak_hold,
        };
        if self.audio.tx.send(AudioCommand::Start(config)).is_err() {
            self.error("The audio worker is not running. Restart the application.");
            return;
        }
        self.apply_calibration_to_audio();
        self.ok("Opening the audio input…");
    }

    fn apply_calibration_to_audio(&self) {
        let correction = self
            .calibration
            .as_ref()
            .map(MicCalibration::to_bin_correction)
            .unwrap_or_default();
        // The start path already reported a dead worker; calibration is
        // best-effort because audio cannot run without the worker anyway.
        let _ = self
            .audio
            .tx
            .send(AudioCommand::SetCalibration(Some(correction)));
    }

    fn load_calibration(&mut self) {
        let path = self.cal_path.trim().to_string();
        if path.is_empty() {
            self.error("Enter the path to a microphone calibration CSV.");
            return;
        }
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let name = Path::new(&path)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("Microphone");
                match MicCalibration::from_text(name, &text) {
                    Ok(cal) => {
                        self.settings.calibration_file = Some(path);
                        self.calibration = Some(cal);
                        self.apply_calibration_to_audio();
                        self.persist_settings();
                        self.ok("Microphone calibration loaded.");
                    }
                    Err(e) => self.error(format!("Calibration file is invalid: {e}")),
                }
            }
            Err(e) => self.error(format!("Could not read calibration: {e}")),
        }
    }

    fn clear_calibration(&mut self) {
        self.calibration = None;
        self.settings.calibration_file = None;
        self.cal_path.clear();
        self.apply_calibration_to_audio();
        self.persist_settings();
    }

    fn select_saved_curve(&mut self, id: &str) {
        if let Some(saved) = self.saved_curves.iter().find(|c| c.id == id) {
            self.target = saved.curve.clone();
            self.curve_draft = saved.curve.clone();
            self.curve_name = saved.curve.name.clone();
            self.selected_curve_id = Some(saved.id.clone());
            self.settings.target_name = saved.curve.name.clone();
            self.curve_error = None;
            self.persist_settings();
        }
    }

    fn save_curve_draft(&mut self) {
        self.curve_draft.name = self.curve_name.trim().to_string();
        let curve = match TargetCurve::new(self.curve_name.clone(), self.curve_draft.points.clone())
        {
            Ok(c) => c,
            Err(e) => {
                self.curve_error = Some(e.to_string());
                return;
            }
        };
        self.curve_draft = curve.clone();
        self.curve_error = None;
        let Some(storage) = &self.storage else {
            self.error("Persistence is unavailable.");
            return;
        };
        let saved = if let Some(id) = &self.selected_curve_id {
            match self.saved_curves.iter().find(|c| &c.id == id) {
                Some(existing) => {
                    let mut updated = existing.clone();
                    updated.curve = curve.clone();
                    updated.modified_epoch_s = now_epoch() as i64;
                    updated
                }
                None => SavedCurve::new(curve.clone()),
            }
        } else {
            SavedCurve::new(curve.clone())
        };
        if let Err(e) = storage.save_curve(&saved) {
            self.error(format!("Could not save the curve: {e}"));
            return;
        }
        self.target = curve;
        self.selected_curve_id = Some(saved.id.clone());
        self.settings.target_name = saved.curve.name.clone();
        self.persist_settings();
        self.reload_library();
        self.ok("Target curve saved.");
    }

    fn delete_saved_curve(&mut self, id: &str) {
        let Some(storage) = &self.storage else {
            return;
        };
        match storage.delete_curve(id) {
            Ok(()) => {
                if self.selected_curve_id.as_deref() == Some(id) {
                    self.selected_curve_id = None;
                    self.target = TargetCurve::flat();
                    self.curve_draft = self.target.clone();
                    self.curve_name = self.target.name.clone();
                    self.settings.target_name = self.target.name.clone();
                }
                self.reload_library();
                self.ok("Curve deleted.");
            }
            Err(e) => self.error(format!("Could not delete the curve: {e}")),
        }
    }

    fn import_curve(&mut self) {
        let path = self.import_path.trim();
        if path.is_empty() {
            self.error("Enter a CSV path to import.");
            return;
        }
        match std::fs::read_to_string(path) {
            Ok(text) => {
                let name = Path::new(path)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Imported");
                match TargetCurve::from_csv(name, &text) {
                    Ok(curve) => {
                        self.curve_name = curve.name.clone();
                        self.curve_draft = curve;
                        self.selected_curve_id = None;
                        self.curve_error = None;
                        self.ok("Curve imported. Review it, then save it.");
                    }
                    Err(e) => self.error(format!("Could not parse the curve: {e}")),
                }
            }
            Err(e) => self.error(format!("Could not read the file: {e}")),
        }
    }

    fn export_curve(&mut self) {
        let path = self.export_path.trim();
        if path.is_empty() {
            self.error("Enter a CSV path to export.");
            return;
        }
        match TargetCurve::new(self.curve_name.clone(), self.curve_draft.points.clone()) {
            Ok(curve) => match std::fs::write(path, curve.to_csv()) {
                Ok(()) => self.ok(format!("Exported to {path}.")),
                Err(e) => self.error(format!("Could not write the file: {e}")),
            },
            Err(e) => self.error(format!("Curve is invalid: {e}")),
        }
    }
}

impl eframe::App for AutoEqApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.drain_audio();
        self.drain_wing();
        self.enforce_measurement_timeouts();
        if self.identity.is_some() && self.last_connection_check.elapsed() >= Duration::from_secs(5)
        {
            self.last_connection_check = Instant::now();
            self.wing.send(WingCommand::CheckConnection);
        }

        let ctx = ui.ctx().clone();
        egui::Frame::central_panel(ui.style())
            .fill(BG)
            .inner_margin(egui::Margin::same(0))
            .show(ui, |ui| {
                self.top_bar(ui);
                self.nav_bar(ui);
                self.status_bar(ui);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        egui::Frame::new()
                            .inner_margin(egui::Margin::symmetric(16, 12))
                            .show(ui, |ui| match self.tab {
                                Tab::Connection => self.ui_connection(ui),
                                Tab::Setup => self.ui_setup(ui),
                                Tab::Rta => self.ui_rta(ui),
                                Tab::Target => self.ui_target(ui),
                                Tab::AutoEq => self.ui_autoeq(ui),
                                Tab::Results => self.ui_results(ui),
                            });
                    });
            });

        if self.confirm.is_some() {
            self.confirm_modal(&ctx);
        }
        ctx.request_repaint_after(Duration::from_millis(33));
    }
}

impl Drop for AutoEqApp {
    fn drop(&mut self) {
        if let Some(storage) = &self.storage {
            let _ = storage.save_settings(&self.settings);
        }
        let index = self.settings.oscillator_index;
        let _ = self.wing.tx.send(WingCommand::StopOscillator(index));
        let _ = self.wing.tx.send(WingCommand::Shutdown);
        // Give the worker a moment to mute a running oscillator before the
        // process exits. The worker bounds its own console reads.
        let deadline = Instant::now() + Duration::from_millis(1800);
        while Instant::now() < deadline {
            match self.wing.rx.recv_timeout(Duration::from_millis(100)) {
                Ok(WingEvent::ShutdownComplete) => break,
                Ok(_) => {}
                // Keep waiting until the deadline: a timeout is not proof the
                // worker has finished muting the oscillators.
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        let _ = self.audio.tx.send(AudioCommand::Stop);
    }
}

fn now_epoch() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
