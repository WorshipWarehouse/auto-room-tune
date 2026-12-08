//! WING AutoEQ — native macOS magnitude measurement and automatic GEQ / PIA 560
//! tonal balance.
//!
//! The app is deliberately split into three contexts:
//! * the UI thread owns state and never performs console or capture I/O;
//! * the audio worker owns CPAL and the FFT;
//! * the WING worker owns the console connection.
//!
//! All console writes are reached through explicit confirmation dialogs.

mod audio_service;
mod auto_tune;
mod measurement_binding;
mod mic_permission;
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
use geq::{band_label, GeqModel, GeqState};
use measurement::{
    FrequencyResponse, MeasurementConfig, MeasurementResult, MeasurementSession, MicCalibration,
    QualityIssue, QualityReport, ResponsePoint,
};
use optimizer::{optimize, EqProposal, OptimizerConfig};
use storage::{
    AppSettings, GeqSnapshot, MeasurementSource, PairSide, PendingApply, SavedCurve,
    SavedMeasurement, SavedResult, SpeakerProfile, Storage,
};
use target_curves::{TargetCurve, TargetPoint};
use wing_controller::{
    ConsoleIdentity, Destination, DiscoveredConsole, GeqSlot, GeqWriteReceipt, InsertInfo,
    InsertPoint, OscillatorState, RtaConfig, RtaFrame, StripInfo, StripKind,
};

use audio_service::{AudioCommand, AudioDiagnostic, AudioEvent, AudioService, CapturePermission};
use measurement_binding::MeasurementBinding;
use mic_permission::MicPermission;
use wing_service::{
    match_check, pair_trim_plans, BalanceResult, OscillatorConfig, PairTrimPlan, SideBinding,
    TrimMatchKind, WingCommand, WingEvent, WingService, GAIN_MAX_DB, GAIN_MIN_DB,
    GAIN_WINDOW_HIGH_DB, GAIN_WINDOW_LOW_DB, PAIR_LEVEL_TOLERANCE_DB, RESPONSE_AVG_TOLERANCE_DB,
    RESPONSE_WORST_TOLERANCE_DB,
};

const BG: Color32 = Color32::from_rgb(8, 10, 13);
/// Pseudo FX slot for the destination's built-in PIA 560 EQ. The controller
/// routes slot 0 through the bus/matrix/main EQ instead of `/fx/0`.
pub(crate) const PIA_SLOT: u8 = 0;
const PANEL: Color32 = Color32::from_rgb(15, 19, 24);
const PANEL_ALT: Color32 = Color32::from_rgb(22, 27, 33);
const BORDER: Color32 = Color32::from_rgb(40, 48, 58);
const TEXT: Color32 = Color32::from_rgb(235, 240, 245);
const MUTED: Color32 = Color32::from_rgb(138, 150, 162);
const ACCENT: Color32 = Color32::from_rgb(0, 199, 209);
const ACCENT_DARK: Color32 = Color32::from_rgb(0, 104, 111);
const TARGET_COLOR: Color32 = Color32::from_rgb(87, 166, 255);
const PREDICTED_COLOR: Color32 = Color32::from_rgb(67, 209, 125);
const MEASURED_COLOR: Color32 = Color32::from_rgb(213, 221, 229);
const WARN: Color32 = Color32::from_rgb(255, 176, 32);
const DANGER: Color32 = Color32::from_rgb(255, 93, 98);
const OK: Color32 = Color32::from_rgb(53, 208, 127);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Start,
    Setup,
    Measure,
    Tune,
    History,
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
        gain_steps: u8,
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

fn next_measurement_gain(gain_db: f64) -> Option<f64> {
    (gain_db.is_finite() && gain_db < GAIN_MAX_DB).then(|| (gain_db + 3.0).min(GAIN_MAX_DB))
}

fn next_measurement_gain_down(gain_db: f64) -> Option<f64> {
    (gain_db.is_finite() && gain_db > GAIN_MIN_DB).then(|| (gain_db - 3.0).max(GAIN_MIN_DB))
}

#[derive(Clone)]
enum Confirm {
    StartMeasurement,
    AutoTune,
    Balance,
    RetryConfirmation,
    PairTrim(PairTrimPlan),
    MainBalance(f64),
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

/// One center-match cycle. Keeping the transition methods here makes it hard
/// for a new measurement, trim write or failure to leave a stale plan or a
/// confirmation armed.
#[derive(Default)]
struct CenterMatch {
    baseline: Option<BalanceResult>,
    confirmation: Option<BalanceResult>,
    applied: Option<PairTrimPlan>,
    awaiting_confirmation: bool,
    pending_trim: Option<PairTrimPlan>,
}

impl CenterMatch {
    fn clear(&mut self) {
        *self = Self::default();
    }

    fn record_baseline(&mut self, result: BalanceResult) {
        self.baseline = Some(result);
        self.confirmation = None;
        self.applied = None;
        self.awaiting_confirmation = false;
        self.pending_trim = None;
    }

    fn record_confirmation(&mut self, result: BalanceResult) {
        self.confirmation = Some(result);
        self.awaiting_confirmation = false;
        self.pending_trim = None;
    }

    fn queue_trim(&mut self, baseline: Option<BalanceResult>, plan: PairTrimPlan) {
        // Keep the original pre-trim sweep when iterating; a second trim must
        // still be compared with where the match started, not the intermediate
        // confirmation.
        if self.baseline.is_none() {
            if let Some(baseline) = baseline {
                self.baseline = Some(baseline);
            }
        }
        self.awaiting_confirmation = false;
        self.pending_trim = Some(plan);
    }

    fn trim_applied(&mut self, plan: PairTrimPlan) {
        self.pending_trim = None;
        self.applied = Some(plan);
        self.awaiting_confirmation = true;
        self.confirmation = None;
    }

    fn trim_failed(&mut self) {
        self.pending_trim = None;
        self.awaiting_confirmation = false;
    }

    fn arm_retry(&mut self) -> Option<BalanceResult> {
        self.awaiting_confirmation = true;
        self.confirmation.take()
    }

    fn cancel_retry(&mut self, previous: Option<BalanceResult>) {
        self.awaiting_confirmation = false;
        self.confirmation = previous;
    }
}

struct AutoEqApp {
    tab: Tab,
    setup_step: usize,
    target_editor_open: bool,
    storage: Option<Storage>,
    settings: AppSettings,
    /// False when the settings file could not be read safely (for example a
    /// newer schema). The app may use defaults in memory but must never write
    /// them over the operator's file.
    settings_writable: bool,
    /// Cleanup warning from the worker, shown after `Disconnected` rather than
    /// being overwritten by its success toast.
    pending_disconnect_warning: Option<String>,
    toast: Option<(String, bool)>,

    audio: AudioService,
    wing: WingService,
    devices: Vec<InputDeviceInfo>,
    audio_status: EngineStatus,
    audio_diagnostic: Option<AudioDiagnostic>,
    audio_diagnostic_running: bool,
    mic_permission: MicPermission,
    last_audio_error: Option<String>,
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
    /// Both console oscillators, read on connect so the UI can show a signal
    /// that would contaminate a measurement even when it is not the selected
    /// test source.
    oscillators: [Option<OscillatorState>; 2],
    routed_channels: Vec<u8>,
    osc_started: bool,
    rta_frame: Option<RtaFrame>,
    rta_last_seen: Option<Instant>,
    /// Actual time since the previous accepted WING frame, used instead of the
    /// old fixed 50 ms assumption when averaging.
    rta_frame_dt_s: f64,
    rta_error: Option<String>,
    /// Input channel the live meter subscription is actually using. The
    /// setting may run ahead of this until the user applies the new input.
    rta_channel_applied: u8,
    last_rta_poll: Instant,
    last_rta_restart: Instant,
    last_rta_config_check: Instant,
    rta_config_before: Option<RtaConfig>,
    /// RTA configuration captured by a center sweep. Unlike a normal
    /// measurement, the sweep restores it in the worker; keeping a copy lets a
    /// lost connection or quit queue the restore instead of leaving the console
    /// pointed at the measurement input.
    center_rta_before: Option<RtaConfig>,
    center_gain_before: Option<f64>,
    late_prepare_restore: Option<RtaConfig>,
    input_gain: Option<f64>,
    measurement_gain_before: Option<f64>,
    measurement_gain_pending: bool,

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
    apply_started: Option<Instant>,
    apply_timeout_reported: bool,
    /// A pre-write journal left by a previous process. It is converted to a
    /// History snapshot at startup; it is never applied automatically.
    pending_apply_recovery: Option<PendingApply>,
    snapshots: Vec<GeqSnapshot>,
    measurements: Vec<SavedMeasurement>,
    results: Vec<SavedResult>,

    confirm: Option<Confirm>,
    auto_run: Option<auto_tune::AutoRun>,
    /// Restore commands sent by the automatic run whose acknowledgements have
    /// not arrived. The UI must not say “restored” until this clears.
    auto_restore: Option<auto_tune::AutoRestore>,
    auto_restore_deadline: Option<Instant>,
    next_auto_id: u64,
    balance_result: Option<BalanceResult>,
    balance_running: bool,
    center_match: CenterMatch,
    /// Speaker side whose noise is currently panned hard at the console.
    /// Confirmed by the worker; a pending request leaves this unchanged.
    solo_side: Option<PairSide>,
    solo_pending: bool,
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

    if std::env::args().any(|a| a == "--audio-diagnostic") {
        let authorization = mic_permission::current();
        println!("microphone permission: {}", authorization.label());
        println!("{}", authorization.detail());

        let diagnostic = audio_service::probe_capture(EngineConfig::default());
        println!("capture test: {}", diagnostic.permission.label());
        println!("device: {}", diagnostic.device_name);
        println!(
            "frames: {}; inputs discovered: {}",
            diagnostic.frames,
            diagnostic.devices.len()
        );
        for device in &diagnostic.devices {
            println!(
                "  - {} ({}{})",
                device.name,
                device.id,
                if device.is_default { ", default" } else { "" }
            );
        }
        for error in &diagnostic.errors {
            println!("error: {error}");
        }
        return if diagnostic.permission == CapturePermission::Granted {
            println!("PASS");
            Ok(())
        } else {
            eprintln!("FAIL: audio capture did not produce samples");
            std::process::exit(1);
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
        let (mut settings, settings_writable) = match &storage {
            Some(s) => match s.load_settings() {
                Ok(settings) => (settings, true),
                Err(e) => {
                    toast = Some((
                        format!(
                            "Could not load settings: {e}. The settings file was left untouched; \
                             this session is using safe defaults."
                        ),
                        true,
                    ));
                    (AppSettings::default(), false)
                }
            },
            None => (AppSettings::default(), false),
        };
        // The confirmation is bound to this launch, not to a saved file. A
        // microphone, phantom state or input can change between sessions, so
        // never inherit a previous session's yes.
        settings.mic_preflight_confirmed = false;
        settings.usb_preflight_confirmed = false;
        let initial_mic_channel = settings.mic_channel;
        let mut app = Self {
            tab: Tab::Start,
            setup_step: 0,
            target_editor_open: false,
            storage,
            settings,
            settings_writable,
            pending_disconnect_warning: None,
            toast,
            audio: AudioService::spawn(),
            wing: WingService::spawn(),
            devices: Vec::new(),
            audio_status: EngineStatus::default(),
            audio_diagnostic: None,
            audio_diagnostic_running: false,
            mic_permission: mic_permission::current(),
            last_audio_error: None,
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
            oscillators: [None, None],
            routed_channels: Vec::new(),
            osc_started: false,
            rta_frame: None,
            rta_last_seen: None,
            rta_frame_dt_s: 0.05,
            rta_error: None,
            rta_channel_applied: initial_mic_channel,
            last_rta_poll: Instant::now(),
            last_rta_restart: Instant::now(),
            last_rta_config_check: Instant::now(),
            rta_config_before: None,
            center_rta_before: None,
            center_gain_before: None,
            late_prepare_restore: None,
            input_gain: None,
            measurement_gain_before: None,
            measurement_gain_pending: false,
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
            apply_started: None,
            apply_timeout_reported: false,
            pending_apply_recovery: None,
            snapshots: Vec::new(),
            measurements: Vec::new(),
            results: Vec::new(),
            confirm: None,
            auto_run: None,
            auto_restore: None,
            auto_restore_deadline: None,
            next_auto_id: 1,
            balance_result: None,
            balance_running: false,
            center_match: CenterMatch::default(),
            solo_side: None,
            solo_pending: false,
        };
        app.insert_point = app.settings.insert_point;
        app.destination = app.settings.destination;
        app.geq_slot = app.settings.fx_slot;
        app.cal_path = app.settings.calibration_file.clone().unwrap_or_default();
        app.reload_devices();
        app.reload_library();
        app.recover_pending_apply();
        app.sync_target_from_settings();
        app.load_calibration_from_settings();
        if let Some((msg, err)) = app.toast.take() {
            app.set_toast(msg, err);
        }
        app
    }

    fn reload_devices(&mut self) {
        self.mic_permission = mic_permission::current();
        match audio_engine::input_devices() {
            Ok(mut devices) => {
                // The intended rig feeds the measurement mic through the WING's
                // USB audio interface, so surface that endpoint first and pick
                // it by default when the saved device is unavailable.
                devices.sort_by_key(|d| !is_wing_audio_device(d));
                let missing = self
                    .settings
                    .audio_device
                    .as_ref()
                    .map(|id| !devices.iter().any(|d| &d.id == id))
                    .unwrap_or(true);
                if missing {
                    self.settings.audio_device = devices
                        .iter()
                        .find(|d| is_wing_audio_device(d))
                        .or_else(|| devices.iter().find(|d| d.is_default))
                        .or_else(|| devices.first())
                        .map(|d| d.id.clone());
                    self.settings.usb_preflight_confirmed = false;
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
        if !self.settings_writable {
            return;
        }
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

    /// The correction goal shown in the UI: the built-in flat response or a
    /// saved target curve. Calculations still use `TargetCurve` directly.
    pub(crate) fn goal_label(&self) -> String {
        if self.selected_curve_id.is_none() && self.target.name.eq_ignore_ascii_case("flat") {
            "Flat response".into()
        } else {
            self.target.name.clone()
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

    fn wants_rta(&self) -> bool {
        self.settings.measurement_source == MeasurementSource::WingNetwork
    }

    fn live_other_oscillator(&self) -> Option<&OscillatorState> {
        self.oscillators
            .iter()
            .flatten()
            .find(|state| state.index != self.settings.oscillator_index && !state.muted)
    }

    fn use_wireless_rta(&mut self) {
        if self.run_active() {
            self.error("Stop the current measurement before changing the input source.");
            return;
        }
        self.settings.measurement_source = MeasurementSource::WingNetwork;
        self.settings.mic_preflight_confirmed = false;
        self.settings.usb_preflight_confirmed = false;
        self.persist_settings();
        if self.restart_rta_stream() {
            self.ok("Wireless WING RTA selected.");
        }
    }

    /// Restart the meter subscription without touching console control. Safe
    /// to call on a channel change or after a meter-stream error.
    fn restart_rta_stream(&mut self) -> bool {
        if self.run_active() {
            self.error("Stop the current measurement before changing the WING input.");
            return false;
        }
        let channel = self.settings.mic_channel;
        if self.identity.is_none() {
            self.rta_channel_applied = channel;
            return true;
        }
        // Apply/Retry must not churn connections when the stream is already
        // healthy on this channel. A stalled stream has no live frame, and a
        // failed one has an error, so both still restart here.
        if self.rta_channel_applied == channel && self.rta_error.is_none() && self.rta_live() {
            return true;
        }
        // A retry that fails immediately can otherwise stack meter sessions;
        // the replaced thread may stay alive until its meter read times out.
        if self.rta_channel_applied == channel
            && self.last_rta_restart.elapsed() < Duration::from_secs(2)
        {
            return false;
        }
        self.rta_error = None;
        self.rta_frame = None;
        self.rta_last_seen = None;
        self.rta_channel_applied = channel;
        self.last_rta_restart = Instant::now();
        self.wing.send(WingCommand::SetRtaChannel(channel));
        self.ok("Restarting the WING RTA stream…");
        true
    }

    fn input_ready(&self) -> bool {
        if self.wants_rta() {
            self.identity.is_some()
                && self.rta_live()
                && self.rta_channel_applied == self.settings.mic_channel
        } else {
            let selected = self
                .settings
                .audio_device
                .as_ref()
                .and_then(|id| self.devices.iter().find(|device| &device.id == id));
            self.audio_status.running
                && self.audio_status.channel == self.settings.input_channel
                && selected.is_some_and(|device| device.name == self.audio_status.device_name)
        }
    }

    fn rta_live(&self) -> bool {
        self.rta_frame.is_some()
            && self
                .rta_last_seen
                .map(|seen| seen.elapsed() < Duration::from_secs(1))
                .unwrap_or(false)
    }

    fn restore_rta_after_measurement(&mut self) {
        let Some(config) = self.rta_config_before.take() else {
            return;
        };
        // The RTA configuration is a console write, so briefly reopen the
        // gate that the measurement path closes after unmuting the oscillator.
        self.ensure_writes();
        self.wing.send(WingCommand::RestoreRta(config));
        self.wing.send(WingCommand::EnableWrites(false));
    }

    fn on_rta_frame(&mut self, frame: RtaFrame) {
        if !self.wants_rta() || !self.measure_state.active() {
            return;
        }
        let state = std::mem::replace(&mut self.measure_state, MeasureState::Idle);
        let mut finished: Option<MeasurementSession> = None;
        let mut stop_noise = false;
        let mut message: Option<(String, bool)> = None;

        let next = match state {
            MeasureState::AwaitingSignal {
                started,
                routed,
                mut gain_steps,
            } => {
                // The RTA source change and the console's slow detector need a
                // moment to settle before the first frame is representative.
                if self.measurement_gain_pending {
                    if started.elapsed() > Duration::from_secs(6) {
                        stop_noise = true;
                        message = Some((
                            "The WING did not confirm the reference-mic preamp change. The \
                             measurement was stopped."
                                .into(),
                            true,
                        ));
                        MeasureState::Idle
                    } else {
                        MeasureState::AwaitingSignal {
                            started,
                            routed,
                            gain_steps,
                        }
                    }
                } else if started.elapsed() < Duration::from_millis(900) {
                    MeasureState::AwaitingSignal {
                        started,
                        routed,
                        gain_steps,
                    }
                } else if frame.input_db > GAIN_WINDOW_HIGH_DB {
                    if self.lower_measurement_gain(&mut gain_steps) {
                        MeasureState::AwaitingSignal {
                            started: Instant::now(),
                            routed,
                            gain_steps,
                        }
                    } else {
                        stop_noise = true;
                        message = Some((
                            "The reference mic is still too hot with the preamp at minimum. \
                             Lower the oscillator level or use a pad, then measure again."
                                .into(),
                            true,
                        ));
                        MeasureState::Idle
                    }
                } else if frame.input_db < GAIN_WINDOW_LOW_DB {
                    if self.raise_measurement_gain(&mut gain_steps) {
                        MeasureState::AwaitingSignal {
                            started: Instant::now(),
                            routed,
                            gain_steps,
                        }
                    } else if frame.input_db >= -60.0 {
                        match MeasurementSession::new(
                            self.measurement_config(),
                            self.calibration.as_ref().map(|c| c.name.clone()),
                            now_epoch(),
                        ) {
                            Ok(session) => {
                                self.ok("WING RTA signal acquired; measurement started.");
                                MeasureState::Capturing {
                                    session: Box::new(session),
                                    started: Instant::now(),
                                }
                            }
                            Err(e) => {
                                stop_noise = true;
                                message = Some((format!("Could not start measurement: {e}"), true));
                                MeasureState::Idle
                            }
                        }
                    } else {
                        stop_noise = true;
                        message = Some((
                            "No signal appeared in the WING RTA after raising the reference-mic \
                             preamp. Check the mic input channel, phantom power, RTA source lock \
                             and oscillator routing."
                                .into(),
                            true,
                        ));
                        MeasureState::Idle
                    }
                } else {
                    match MeasurementSession::new(
                        self.measurement_config(),
                        self.calibration.as_ref().map(|c| c.name.clone()),
                        now_epoch(),
                    ) {
                        Ok(session) => {
                            self.ok("WING RTA signal acquired; measurement started.");
                            MeasureState::Capturing {
                                session: Box::new(session),
                                started: Instant::now(),
                            }
                        }
                        Err(e) => {
                            stop_noise = true;
                            message = Some((format!("Could not start measurement: {e}"), true));
                            MeasureState::Idle
                        }
                    }
                }
            }
            MeasureState::Capturing {
                mut session,
                started,
            } => match rta_spectrum_frame(&frame, frame.seq, self.calibration.as_ref()) {
                Some(spectrum) => match session.push(&spectrum, self.rta_frame_dt_s) {
                    Ok(()) => {
                        if session.progress().ready {
                            finished = Some(*session);
                            stop_noise = true;
                            MeasureState::Idle
                        } else {
                            MeasureState::Capturing { session, started }
                        }
                    }
                    Err(e) => {
                        stop_noise = true;
                        message = Some((format!("Measurement failed: {e}"), true));
                        MeasureState::Idle
                    }
                },
                None => MeasureState::Capturing { session, started },
            },
            other => other,
        };
        self.measure_state = next;
        if stop_noise {
            if finished.is_none() && message.is_some() {
                self.restore_measurement_gain();
            }
            let index = self.settings.oscillator_index;
            self.wing.send(WingCommand::StopOscillator(index));
            self.wing.send(WingCommand::EnableWrites(false));
            self.restore_rta_after_measurement();
        }
        if let Some((msg, err)) = message {
            self.set_toast(msg, err);
        }
        if let Some(session) = finished {
            self.finish_session(session);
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
                Ok(AudioEvent::Diagnostic(diagnostic)) => {
                    self.audio_diagnostic_running = false;
                    self.mic_permission = mic_permission::current();
                    let diagnostic = *diagnostic;
                    if diagnostic.permission == CapturePermission::Granted {
                        self.ok(format!(
                            "Capture test passed: {} frame(s) from {}.",
                            diagnostic.frames, diagnostic.device_name
                        ));
                    } else {
                        self.error(format!(
                            "Capture test failed: {}",
                            diagnostic
                                .errors
                                .first()
                                .cloned()
                                .unwrap_or_else(|| diagnostic.permission.label().into())
                        ));
                    }
                    self.audio_diagnostic = Some(diagnostic);
                }
                Ok(AudioEvent::Frame(event)) => {
                    self.last_level_db = event.frame.broadband[3];
                    self.last_peak = event.frame.peak;
                    let frame = event.frame;
                    self.frame = Some(frame.clone());
                    self.on_audio_frame(frame, event.dt_s);
                }
                Ok(AudioEvent::Error(message)) => {
                    self.audio_status.error = Some(message.clone());
                    self.last_audio_error = Some(message.clone());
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
        if self.wants_rta() {
            return;
        }
        let state = std::mem::replace(&mut self.measure_state, MeasureState::Idle);
        let mut finished: Option<MeasurementSession> = None;
        let mut stop_oscillator = false;
        let mut message: Option<(String, bool)> = None;

        let next = match state {
            MeasureState::AwaitingSignal {
                started,
                routed,
                mut gain_steps,
            } => {
                if self.measurement_gain_pending {
                    if started.elapsed() > Duration::from_secs(6) {
                        stop_oscillator = true;
                        message = Some((
                            "The WING did not confirm the reference-mic preamp change. The \
                             measurement was stopped."
                                .into(),
                            true,
                        ));
                        MeasureState::Idle
                    } else {
                        MeasureState::AwaitingSignal {
                            started,
                            routed,
                            gain_steps,
                        }
                    }
                } else if frame.clipped {
                    if self.lower_measurement_gain(&mut gain_steps) {
                        MeasureState::AwaitingSignal {
                            started: Instant::now(),
                            routed,
                            gain_steps,
                        }
                    } else if started.elapsed() > Duration::from_secs(8) {
                        stop_oscillator = true;
                        message = Some((
                            "The input still clips with the reference-mic preamp at minimum. Lower \
                             the oscillator level or use a pad, then measure again."
                                .into(),
                            true,
                        ));
                        MeasureState::Idle
                    } else {
                        MeasureState::AwaitingSignal {
                            started,
                            routed,
                            gain_steps,
                        }
                    }
                } else if self.last_level_db > GAIN_WINDOW_HIGH_DB {
                    if self.lower_measurement_gain(&mut gain_steps) {
                        MeasureState::AwaitingSignal {
                            started: Instant::now(),
                            routed,
                            gain_steps,
                        }
                    } else {
                        stop_oscillator = true;
                        message = Some((
                            "The input is still too hot with the reference-mic preamp at minimum. \
                             Lower the oscillator level or use a pad, then measure again."
                                .into(),
                            true,
                        ));
                        MeasureState::Idle
                    }
                } else if self.last_level_db < GAIN_WINDOW_LOW_DB {
                    if self.raise_measurement_gain(&mut gain_steps) {
                        MeasureState::AwaitingSignal {
                            started: Instant::now(),
                            routed,
                            gain_steps,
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
                            "No signal reached the microphone after raising the reference-mic \
                             preamp. Check the WING USB input, the selected USB channel, the WING \
                             input routing and phantom power."
                                .into(),
                            true,
                        ));
                        MeasureState::Idle
                    } else {
                        MeasureState::AwaitingSignal {
                            started,
                            routed,
                            gain_steps,
                        }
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
                        "No signal reached the microphone. Check the WING USB input, the selected \
                         USB channel, the WING input routing and the preamp gain."
                            .into(),
                        true,
                    ));
                    MeasureState::Idle
                } else {
                    MeasureState::AwaitingSignal {
                        started,
                        routed,
                        gain_steps,
                    }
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
            if finished.is_none() && message.is_some() {
                self.restore_measurement_gain();
            }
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
        // A completed measurement keeps the normalized preamp setting.
        self.measurement_gain_before = None;
        self.measurement_gain_pending = false;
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
        self.auto_measurement_finished();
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
        self.restore_measurement_gain();
        let index = self.settings.oscillator_index;
        self.wing.send(WingCommand::StopOscillator(index));
        self.wing.send(WingCommand::EnableWrites(false));
        self.restore_rta_after_measurement();
        if self
            .auto_run
            .as_ref()
            .map(|r| r.phase.running())
            .unwrap_or(false)
        {
            self.auto_fail(reason);
        } else {
            self.error(reason);
        }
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
                self.pending_disconnect_warning = None;
                // A confirmation belongs to the console that was connected
                // when it was made. Never carry it to a different WING.
                self.settings.mic_preflight_confirmed = false;
                self.settings.usb_preflight_confirmed = false;
                self.persist_settings();
                self.ok(format!(
                    "Connected to {} ({}, firmware {}).",
                    identity.name, identity.host, identity.firmware
                ));
                self.identity = Some(identity);
                self.last_connection_check = Instant::now();
                self.oscillators = [None, None];
                self.inventory.clear();
                self.geq_slots.clear();
                self.geq_current = None;
                self.destination_verified = None;
                self.solo_side = None;
                self.solo_pending = false;
                self.clear_pair_match();
                self.balance_result = None;
                self.rta_frame = None;
                self.rta_last_seen = None;
                self.rta_error = None;
                self.last_rta_poll = Instant::now();
                // Start the meter connection first; the inventory scan can
                // take a while and the RTA should not wait behind it.
                self.wing
                    .send(WingCommand::SetRtaChannel(self.settings.mic_channel));
                self.rta_channel_applied = self.settings.mic_channel;
                self.wing.send(WingCommand::RefreshInventory);
                self.wing.send(WingCommand::ListGeqSlots);
                self.wing.send(WingCommand::ReadOscillatorRouting);
                self.wing.send(WingCommand::ReadOscillator(1));
                self.wing.send(WingCommand::ReadOscillator(2));
                let interrupted_rta = self
                    .rta_config_before
                    .take()
                    .or_else(|| self.center_rta_before.take());
                let interrupted_gain = self
                    .center_gain_before
                    .take()
                    .or_else(|| self.measurement_gain_before.take());
                if interrupted_rta.is_some() || interrupted_gain.is_some() {
                    // A measurement was interrupted by a connection loss. Put
                    // the console back before doing anything else.
                    self.ensure_writes();
                    if let Some(gain) = interrupted_gain {
                        self.wing.send(WingCommand::SetInputGain {
                            channel: self.settings.mic_channel,
                            gain_db: gain,
                        });
                    }
                    if let Some(config) = interrupted_rta {
                        self.wing.send(WingCommand::RestoreRta(config));
                    }
                    self.wing.send(WingCommand::EnableWrites(false));
                }
            }
            WingEvent::DisconnectWarning(warning) => {
                self.pending_disconnect_warning = Some(warning);
            }
            WingEvent::Disconnected => {
                let measuring = self.measure_state.active();
                let balancing = self.balance_running;
                let was_auto = self.auto_active();
                let cleanup_warning = self.pending_disconnect_warning.take();
                self.identity = None;
                self.oscillators = [None, None];
                self.inventory.clear();
                self.geq_slots.clear();
                self.geq_current = None;
                self.destination_verified = None;
                self.solo_side = None;
                self.solo_pending = false;
                self.clear_pair_match();
                self.balance_result = None;
                self.balance_running = false;
                self.auto_restore = None;
                self.auto_restore_deadline = None;
                self.measure_state = MeasureState::Idle;
                self.osc_started = false;
                self.measurement_gain_pending = false;
                self.rta_frame = None;
                self.rta_last_seen = None;
                self.rta_error = None;
                self.awaiting_apply = false;
                if was_auto {
                    let mut message =
                        "The WING disconnected during the automatic tune. The run stopped."
                            .to_string();
                    if let Some(warning) = cleanup_warning {
                        message.push_str(&format!(" Console cleanup needs attention: {warning}"));
                    }
                    self.auto_fail(message);
                } else if measuring || balancing {
                    let mut message = "WING connection lost. The active measurement was discarded \
                                       and the oscillator stop was requested."
                        .to_string();
                    if let Some(warning) = cleanup_warning {
                        message.push_str(&format!(" Console cleanup needs attention: {warning}"));
                    }
                    self.error(message);
                } else if let Some(warning) = cleanup_warning {
                    self.error(format!(
                        "Disconnected, but the console cleanup was incomplete: {warning}"
                    ));
                } else {
                    self.ok("Disconnected from the WING.");
                }
            }
            WingEvent::Inventory(list) => {
                self.inventory = list;
                // A refresh requested before a run started can land mid-run.
                // Never clear the active run's target binding from under it.
                if self.run_active() {
                    return;
                }
                // Never guess a target: the app can write a GEQ, so the strip
                // it will correct must be an explicit choice. If the saved
                // target is not on this console, clear the whole binding.
                if let Some(dest) = self.destination {
                    if !self.inventory.iter().any(|s| s.destination == dest) {
                        self.destination = None;
                        self.geq_slot = None;
                        self.geq_current = None;
                        self.destination_verified = None;
                        self.settings.destination = None;
                        self.settings.fx_slot = None;
                        self.save_active_speaker_profile();
                        self.persist_settings();
                    }
                }
            }
            WingEvent::GeqSlots(slots) => {
                self.geq_slots = slots;
                if self.run_active() {
                    return;
                }
                // Loading the slot list must not read a slot the user has not
                // chosen yet. FX inserts commonly hold compressors or other
                // effects, so a guessed slot produces a misleading read error.
                if let Some(slot) = self.geq_slot {
                    if slot != PIA_SLOT && !self.geq_slots.iter().any(|s| s.slot == slot) {
                        self.geq_slot = None;
                        self.geq_current = None;
                        self.destination_verified = None;
                        self.settings.fx_slot = None;
                        self.save_active_speaker_profile();
                        self.persist_settings();
                    }
                }
            }
            WingEvent::GeqRead {
                slot,
                destination,
                result,
            } => {
                if self.run_active() {
                    return;
                }
                // A slow read must not overwrite a newer target selection.
                if self.geq_slot == Some(slot) && self.destination == Some(destination) {
                    match result {
                        Ok(state) => {
                            self.geq_current = Some(state);
                            self.settings.fx_slot = Some(slot);
                            self.destination_verified = None;
                        }
                        Err(e) => self.error(format!(
                            "Could not read {}: {e}",
                            if slot == PIA_SLOT {
                                "the built-in PIA 560 EQ".to_string()
                            } else {
                                format!("FX{slot} GEQ")
                            }
                        )),
                    }
                }
            }
            WingEvent::DestinationVerified(result) => match result {
                Ok(info) => {
                    self.destination_verified = Some(info);
                    self.ok("Insert assignment verified.");
                }
                Err(e) => self.error(format!("Destination check failed: {e}")),
            },
            WingEvent::Oscillator(result) => match result {
                Ok(state) => {
                    let index = state.index.saturating_sub(1) as usize;
                    if index < self.oscillators.len() {
                        self.oscillators[index] = Some(state.clone());
                    }
                    // Only the oscillator the app drives controls the run
                    // state. Reading the other one is a preflight check and
                    // must not stop a measurement or clear its routing.
                    if state.index == self.settings.oscillator_index {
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
                            "No console channel is currently fed by the oscillator. Route OSC to \
                             a channel feeding the PA on the WING.",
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
            WingEvent::RtaFrame(frame) => {
                // A ReadRta queued before a channel change can arrive after
                // the new channel was applied. Only the subscription's own
                // channel may update the live frame.
                if frame.channel != self.rta_channel_applied {
                    return;
                }
                let now = Instant::now();
                self.rta_frame_dt_s = self
                    .rta_last_seen
                    .map(|previous| now.duration_since(previous).as_secs_f64())
                    .unwrap_or(0.05)
                    .clamp(0.001, 1.0);
                self.rta_last_seen = Some(now);
                self.rta_error = None;
                self.rta_frame = Some(frame.clone());
                self.on_rta_frame(frame);
            }
            WingEvent::RtaError(error) => {
                self.rta_error = Some(error.clone());
                if self.measure_state.active() {
                    self.abort_measurement(format!("The WING RTA stream failed: {error}"));
                } else {
                    self.error(format!("The WING RTA stream failed: {error}"));
                }
            }
            WingEvent::RtaConfig(result) => {
                if let Ok(config) = result {
                    if (self.measure_state.active() || self.auto_active())
                        && self.rta_config_before.is_some()
                        && !rta_measurement_config_matches(
                            &config,
                            self.settings.mic_channel as i32,
                        )
                    {
                        self.abort_measurement(
                            "The WING RTA configuration changed during the measurement \
                             (source, IN tap, AVG detector, auto-gain or decay). The measurement \
                             was discarded rather than trusting a different measurement path."
                                .into(),
                        );
                    }
                }
            }
            WingEvent::RtaRestored(result) => match result {
                Ok(()) => {}
                Err(e) => self.error(format!(
                    "The WING RTA settings could not be restored: {e}. Check the RTA source \
                     in the console before the next measurement."
                )),
            },
            WingEvent::InputGain(result) => match result {
                Ok(gain) => {
                    self.input_gain = Some(gain);
                    self.measurement_gain_pending = false;
                }
                Err(e) => {
                    self.measurement_gain_pending = false;
                    let message = format!("Could not read or set the WING input gain: {e}");
                    if self.measure_state.active() {
                        self.abort_measurement(message);
                    } else {
                        self.error(message);
                    }
                }
            },
            WingEvent::AutoStateRestored { token, errors } => {
                let Some(restore) = self.auto_restore.as_mut() else {
                    return;
                };
                if restore.token != token {
                    // A late acknowledgement from an earlier automatic run.
                    return;
                }
                restore.failures = errors;
                self.finish_auto_restore();
            }
            WingEvent::AutoPrepared { run_id, result } => self.auto_prepared(run_id, result),
            WingEvent::BalancePrepared { previous_rta } => {
                self.center_rta_before = previous_rta;
            }
            WingEvent::BalanceGainPrepared { previous_gain } => {
                self.center_gain_before = previous_gain;
            }
            WingEvent::BalanceRtaRestored(restored) => {
                if restored {
                    self.center_rta_before = None;
                }
            }
            WingEvent::BalanceGainRestored(restored) => {
                if restored {
                    self.center_gain_before = None;
                }
            }
            WingEvent::BalanceMeasured(result) => {
                self.balance_running = false;
                self.wing.send(WingCommand::EnableWrites(false));
                let confirming = self.center_match.awaiting_confirmation;
                match result {
                    Ok(balance) => {
                        // The worker restored the console RTA in its cleanup.
                        self.center_rta_before = None;
                        self.center_gain_before = None;
                        if let Some(gain) = balance.input_gain_db {
                            self.input_gain = Some(gain);
                        }
                        let difference = balance.difference_db();
                        let response = balance.response_match().map(|matched| {
                            format!(
                                " Response differs {:.1} dB on average; largest {:.1} dB at {}.",
                                matched.average_abs_db,
                                matched.worst_abs_db,
                                crate::plot::fmt_hz(matched.worst_frequency_hz)
                            )
                        });
                        let message = if confirming {
                            let check = self.center_match.baseline.as_ref().and_then(|baseline| {
                                match_check(baseline, &balance, self.center_match.applied.as_ref())
                            });
                            let Some(check) = check else {
                                self.balance_result = Some(balance);
                                self.error(
                                    "The confirmation could not prove that both sides ran through \
                                     the same effects with the applied trim still in place. The \
                                     pre-trim baseline and trim are kept; retry the confirmation.",
                                );
                                return;
                            };
                            self.center_match.record_confirmation(balance.clone());
                            if check.passed {
                                format!(
                                    "Center match confirmed: level is {:.1} dB apart and the \
                                     response differs by {:.1} dB on average.",
                                    check.after_difference_db.abs(),
                                    check.after_response.average_abs_db
                                )
                            } else {
                                format!(
                                    "Confirmation: level is {:.1} dB apart; response differs by \
                                     {:.1} dB on average (worst {:.1} dB). Review the remaining \
                                     mismatch below.",
                                    check.after_difference_db.abs(),
                                    check.after_response.average_abs_db,
                                    check.after_response.worst_abs_db
                                )
                            }
                        } else {
                            self.center_match.record_baseline(balance.clone());
                            let tolerance = if self.settings.stereo_pair {
                                PAIR_LEVEL_TOLERANCE_DB
                            } else {
                                1.0
                            };
                            if difference.abs() <= tolerance {
                                format!(
                                    "Both sides are within {:.1} dB (left {:.1}, right {:.1}).{}",
                                    difference.abs(),
                                    balance.left_db,
                                    balance.right_db,
                                    response.clone().unwrap_or_default()
                                )
                            } else {
                                format!(
                                    "{} is {:.1} dB louder.{}",
                                    if difference > 0.0 { "Right" } else { "Left" },
                                    difference.abs(),
                                    response.clone().unwrap_or_default()
                                )
                            }
                        };
                        let gain_note = balance
                            .input_gain_db
                            .map(|gain| format!(" Mic preamp: {gain:+.1} dB."))
                            .unwrap_or_default();
                        self.balance_result = Some(balance);
                        self.ok(format!("{message}{gain_note}"));
                    }
                    Err(e) => {
                        if confirming {
                            self.error(format!(
                                "Confirmation failed: {e}. The pre-trim baseline is kept; retry the \
                                 confirmation when the signal is stable."
                            ));
                        } else {
                            self.clear_pair_match();
                            self.balance_result = None;
                            self.error(format!("Center match failed: {e}"));
                        }
                    }
                }
            }
            WingEvent::GeqTrimApplied { side, result } => {
                let plan = self.center_match.pending_trim.take();
                self.wing.send(WingCommand::EnableWrites(false));
                match result {
                    Ok(state) => {
                        let Some(plan) = plan.filter(|plan| plan.side == side) else {
                            self.clear_pair_match();
                            self.balance_result = None;
                            self.error(
                                "The console reported a trim write that no longer matches the \
                                 center-match plan. Measure both sides again.",
                            );
                            return;
                        };
                        if (state.trim_db - plan.new_trim_db).abs() > 0.13 {
                            self.clear_pair_match();
                            self.balance_result = None;
                            self.error(format!(
                                "The {} trim read back as {:+.2} dB, not the requested {:+.2} dB. \
                                 No confirmation pass will be armed.",
                                side.label(),
                                state.trim_db,
                                plan.new_trim_db
                            ));
                            return;
                        }
                        if self.settings.pair_side == side {
                            self.geq_current = Some(state);
                        }
                        // The trim changed the effect state the old room-EQ
                        // proposal was generated from; do not leave an apply
                        // button that is guaranteed to fail the stale check.
                        self.proposal = None;
                        self.proposal_expected = None;
                        self.pending_result = None;
                        // The last room-EQ receipt no longer describes the newest
                        // console change; the pre-trim snapshot is the undo point.
                        self.last_receipt = None;
                        self.center_match.trim_applied(plan.clone());
                        self.ok(format!(
                            "{} trim written at {:+.2} dB. Run the confirmation sweep to check \
                             level and response.",
                            side.label(),
                            plan.new_trim_db
                        ));
                    }
                    Err(e) => {
                        self.center_match.trim_failed();
                        self.error(format!(
                            "Could not write the {} GEQ trim: {e}",
                            side.label()
                        ));
                    }
                }
            }
            WingEvent::SoloSide(result) => {
                self.solo_pending = false;
                self.wing.send(WingCommand::EnableWrites(false));
                match result {
                    Ok(side) => {
                        self.solo_side = side;
                        match side {
                            Some(side) => self.ok(format!(
                                "{} speaker soloed. Tune this side, then choose Both before the \
                                 center check.",
                                side.label()
                            )),
                            None => self.ok("Speaker solo ended; the original pans were restored."),
                        }
                    }
                    Err(e) => {
                        self.solo_side = None;
                        self.error(format!("Speaker solo failed: {e}"));
                    }
                }
            }
            WingEvent::MainBalance(result) => match result {
                Ok(balance) => {
                    self.wing.send(WingCommand::EnableWrites(false));
                    self.ok(format!("WING Main 1 balance set to {balance:+.1} dB."));
                }
                Err(e) => {
                    self.wing.send(WingCommand::EnableWrites(false));
                    self.error(format!("Could not set the main balance: {e}"));
                }
            },
            WingEvent::MeasurementPrepared {
                slot,
                geq,
                oscillator,
                routed_channels,
                rta_previous,
                input_gain,
            } => {
                if !matches!(self.measure_state, MeasureState::Starting) {
                    self.wing
                        .send(WingCommand::StopOscillator(oscillator.index));
                    let restore = self.late_prepare_restore.take().or(rta_previous);
                    if let Some(config) = restore {
                        self.ensure_writes();
                        self.wing.send(WingCommand::RestoreRta(config));
                    }
                    self.wing.send(WingCommand::EnableWrites(false));
                    return;
                }
                self.geq_current = Some(geq.clone());
                self.measurement_geq = Some(geq);
                self.geq_slot = Some(slot);
                self.routed_channels = routed_channels;
                self.osc_started = true;
                self.oscillator = Some(oscillator);
                self.rta_config_before = rta_previous;
                self.measurement_gain_before = input_gain;
                if let Some(gain) = input_gain {
                    self.input_gain = Some(gain);
                }
                self.late_prepare_restore = None;
                self.measure_state = MeasureState::AwaitingSignal {
                    started: Instant::now(),
                    routed: self.routed_channels.clone(),
                    gain_steps: 0,
                };
                self.ok("Oscillator running. Waiting for a stable signal…");
                // The measurement itself is read-only; close the write window
                // again until an apply is separately confirmed.
                self.wing.send(WingCommand::EnableWrites(false));
            }
            WingEvent::GeqApplied { kind, receipt } => {
                self.awaiting_apply = false;
                self.apply_started = None;
                self.apply_timeout_reported = false;
                self.wing.send(WingCommand::EnableWrites(false));
                let success = receipt.is_ok();
                let journal_error = if success {
                    self.storage
                        .as_ref()
                        .and_then(|storage| storage.clear_pending_apply().err())
                } else {
                    None
                };
                match *receipt {
                    Ok(receipt) => {
                        self.geq_current = Some(receipt.after.clone());
                        self.geq_slot = Some(receipt.slot);
                        self.last_receipt = Some(receipt);
                        // Any GEQ write changes the state the center match was
                        // measured through; a previous confirmation is stale.
                        self.clear_pair_match();
                        self.balance_result = None;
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
                        if let Some(e) = journal_error {
                            // The correction is live, but the unresolved journal
                            // will block the next write. Keep this error visible;
                            // do not overwrite it with a success toast.
                            self.error(format!(
                                "The GEQ write succeeded, but the transaction journal could not \
                                 be cleared: {e}. Do not start another write; restart to create a \
                                 reviewed recovery snapshot."
                            ));
                        } else {
                            self.ok(kind.success_message());
                        }
                    }
                    Err(e) => {
                        self.error(format!("GEQ write failed: {e}"));
                        // Keep the journal visible in-session. The Start card
                        // can turn it into a reviewed recovery snapshot without
                        // a restart; the block on new writes remains until then.
                        self.refresh_pending_recovery();
                        if let (Some(slot), Some(destination)) = (self.geq_slot, self.destination) {
                            self.wing.send(WingCommand::ReadGeq { slot, destination });
                        }
                    }
                }
                if kind == wing_service::GeqWriteKind::Apply
                    && self
                        .auto_run
                        .as_ref()
                        .map(|r| r.phase.running())
                        .unwrap_or(false)
                {
                    self.auto_apply_finished(success);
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
        insert_at(info, self.insert_point)
    }

    pub(crate) fn eq_slot_label(&self) -> String {
        match self.geq_slot {
            Some(PIA_SLOT) => "PIA 560".into(),
            Some(slot) => format!("FX{slot}"),
            None => "Not selected".into(),
        }
    }

    pub(crate) fn correction_band_count(&self) -> usize {
        if self.geq_slot == Some(PIA_SLOT) {
            geq::PIA_BAND_COUNT
        } else {
            geq::BAND_COUNT
        }
    }

    fn set_destination(&mut self, dest: Destination) {
        if self.run_active() {
            self.error("Stop the current measurement before changing the target.");
            return;
        }
        if self.destination != Some(dest) {
            self.geq_current = None;
            self.destination_verified = None;
        }
        self.destination = Some(dest);
        self.destination_verified = None;
        self.clear_pair_match();
        self.balance_result = None;
        self.settings.destination = Some(dest);
        // Select the GEQ already inserted on this target, but do not read it
        // until the user asks. An insert may point at a non-GEQ effect, in
        // which case there is no valid slot to preselect.
        let keep_pia = self.geq_slot == Some(PIA_SLOT) && pia_destination_ok(dest);
        let inserted = if keep_pia {
            Some(PIA_SLOT)
        } else {
            self.destination_info(dest)
                .and_then(|info| inserted_geq_slot(info, self.insert_point, &self.geq_slots))
        };
        if inserted != self.geq_slot {
            self.geq_current = None;
        }
        self.geq_slot = inserted;
        self.settings.fx_slot = inserted;
        self.save_active_speaker_profile();
        self.persist_settings();
    }

    fn set_geq_slot(&mut self, slot: u8) {
        if self.run_active() {
            self.error("Stop the current measurement before changing the GEQ slot.");
            return;
        }
        if self.geq_slot != Some(slot) {
            self.geq_current = None;
            self.destination_verified = None;
            self.clear_pair_match();
            self.balance_result = None;
        }
        self.geq_slot = Some(slot);
        self.settings.fx_slot = Some(slot);
        self.save_active_speaker_profile();
        self.persist_settings();
    }

    fn set_pia_eq(&mut self, destination: Destination) {
        if self.run_active() {
            self.error("Stop the current action before changing the EQ.");
            return;
        }
        if !pia_destination_ok(destination) {
            self.error("The built-in PIA 560 is available on bus, matrix and main strips only.");
            return;
        }
        if self.settings.stereo_pair {
            self.error(
                "The built-in PIA 560 is available in single-target mode; turn off the stereo \
                 pair or use an FX-slot GEQ.",
            );
            return;
        }
        self.set_geq_slot(PIA_SLOT);
        if self.geq_slot == Some(PIA_SLOT) {
            self.insert_point = InsertPoint::Post;
            self.settings.insert_point = InsertPoint::Post;
            self.persist_settings();
            self.wing.send(WingCommand::ReadGeq {
                slot: PIA_SLOT,
                destination,
            });
            self.ok("Reading the built-in PIA 560 EQ…");
        }
    }

    fn active_speaker_profile(&self) -> SpeakerProfile {
        SpeakerProfile {
            destination: self.destination,
            insert_point: self.insert_point,
            fx_slot: self.geq_slot,
        }
    }

    fn speaker_profile(&self, side: PairSide) -> SpeakerProfile {
        match side {
            PairSide::Left => self.settings.left_speaker.clone(),
            PairSide::Right => self.settings.right_speaker.clone(),
        }
    }

    fn store_speaker_profile(&mut self, side: PairSide, profile: SpeakerProfile) {
        match side {
            PairSide::Left => self.settings.left_speaker = profile,
            PairSide::Right => self.settings.right_speaker = profile,
        }
    }

    /// Persist the live target into the active side. Called on every explicit
    /// destination/GEQ/insert change so switching sides never loses a binding.
    fn save_active_speaker_profile(&mut self) {
        if !self.settings.stereo_pair {
            return;
        }
        let side = self.settings.pair_side;
        let profile = self.active_speaker_profile();
        self.store_speaker_profile(side, profile);
    }

    fn clear_pair_match(&mut self) {
        self.center_match.clear();
    }

    fn clear_target_read_state(&mut self) {
        self.clear_pair_match();
        self.geq_current = None;
        self.destination_verified = None;
        self.last_receipt = None;
        self.proposal = None;
        self.proposal_expected = None;
        self.pending_result = None;
        self.measurement = None;
        self.measurement_usable = false;
        self.measurement_geq = None;
        self.measurement_binding = MeasurementBinding::default();
        self.measurement_id = None;
        self.awaiting_apply = false;
        self.balance_result = None;
    }

    fn apply_speaker_profile(&mut self, profile: SpeakerProfile) {
        self.destination = profile.destination;
        self.insert_point = profile.insert_point;
        self.geq_slot = profile.fx_slot;
        self.settings.destination = self.destination;
        self.settings.insert_point = self.insert_point;
        self.settings.fx_slot = self.geq_slot;
        self.clear_target_read_state();
        self.persist_settings();
    }

    fn sanitize_speaker_profile(&self, mut profile: SpeakerProfile) -> SpeakerProfile {
        if let Some(destination) = profile.destination {
            if !self.inventory.is_empty()
                && !self.inventory.iter().any(|s| s.destination == destination)
            {
                profile.destination = None;
                profile.fx_slot = None;
            }
        }
        if let Some(slot) = profile.fx_slot {
            if slot != PIA_SLOT
                && !self.geq_slots.is_empty()
                && !self.geq_slots.iter().any(|s| s.slot == slot)
            {
                profile.fx_slot = None;
            }
        }
        if profile.destination.is_none() {
            profile.fx_slot = None;
        }
        profile
    }

    fn set_stereo_pair(&mut self, enabled: bool) {
        if self.run_active() || self.solo_pending {
            self.error("Stop the current action before changing the speaker layout.");
            return;
        }
        if enabled == self.settings.stereo_pair {
            return;
        }
        if enabled {
            if self.geq_slot == Some(PIA_SLOT) {
                self.geq_slot = None;
                self.geq_current = None;
                self.settings.fx_slot = None;
                self.ok(
                    "The built-in PIA 560 is single-target only; choose an FX-slot GEQ for each \
                     side.",
                );
            }
            // Carry the current single-target binding into Left the first time
            // the pair is enabled. An existing Left binding is never replaced.
            if self.settings.left_speaker.destination.is_none() && self.destination.is_some() {
                self.settings.left_speaker = self.active_speaker_profile();
            }
            self.settings.stereo_pair = true;
            self.settings.pair_side = PairSide::Left;
            let profile = self.sanitize_speaker_profile(self.settings.left_speaker.clone());
            self.settings.left_speaker = profile.clone();
            self.apply_speaker_profile(profile);
            self.ok("Stereo L/R mode on. Isolate the left speaker first (solo or mute the right).");
        } else {
            self.save_active_speaker_profile();
            self.settings.stereo_pair = false;
            self.clear_pair_match();
            self.balance_result = None;
            self.persist_settings();
            if self.solo_side.is_some() || self.solo_pending {
                self.request_solo(None);
            }
            self.ok("Stereo L/R mode off. The active target stays selected.");
        }
    }

    fn switch_pair_side(&mut self, side: PairSide) {
        if self.run_active() || self.solo_pending {
            self.error("Stop the current action before switching speakers.");
            return;
        }
        if !self.settings.stereo_pair || side == self.settings.pair_side {
            return;
        }
        let previous = self.settings.pair_side;
        self.save_active_speaker_profile();
        self.settings.pair_side = side;
        let profile = self.sanitize_speaker_profile(self.speaker_profile(side));
        self.store_speaker_profile(side, profile.clone());
        self.apply_speaker_profile(profile);
        self.ok(format!(
            "{} speaker selected. Read its GEQ before tuning.",
            side.label()
        ));
        if self.solo_side == Some(previous) {
            // The operator was already listening to one side; follow the side
            // switch so the next tune cannot measure the wrong loudspeaker.
            self.request_solo(Some(side));
        }
    }

    fn request_solo(&mut self, side: Option<PairSide>) {
        if self.run_active() {
            self.error("Stop the current action before changing the speaker solo.");
            return;
        }
        if self.identity.is_none() {
            self.error("Connect the WING before soloing a speaker side.");
            return;
        }
        if self.solo_pending {
            return;
        }
        if side == self.solo_side {
            return;
        }
        if side.is_some() && self.routed_channels.is_empty() {
            self.error(
                "Check the WING oscillator routing in Setup first; solo needs to know which \
                 channels feed the PA.",
            );
            return;
        }
        self.ensure_writes();
        self.solo_pending = true;
        self.wing.send(WingCommand::SoloSide(side));
        self.ok(match side {
            Some(side) => format!("Steering the test noise to the {} speaker…", side.label()),
            None => "Restoring the original speaker pans…".into(),
        });
    }

    fn pair_bindings(&self) -> Result<(SideBinding, SideBinding), String> {
        let left = self.side_binding(PairSide::Left)?;
        let right = self.side_binding(PairSide::Right)?;
        if left.slot == PIA_SLOT || right.slot == PIA_SLOT {
            return Err(
                "The built-in PIA 560 is available in single-target mode; use FX-slot GEQs for \
                 a stereo center match."
                    .into(),
            );
        }
        if left.slot == right.slot || left.destination == right.destination {
            return Err(
                "Left and Right must use different destinations and GEQ slots for the center match."
                    .into(),
            );
        }
        Ok((left, right))
    }

    fn side_binding(&self, side: PairSide) -> Result<SideBinding, String> {
        let profile = self.speaker_profile(side);
        let destination = profile
            .destination
            .ok_or_else(|| format!("Choose a destination for the {} speaker.", side.label()))?;
        let slot = profile
            .fx_slot
            .ok_or_else(|| format!("Choose a GEQ slot for the {} speaker.", side.label()))?;
        if slot == PIA_SLOT {
            return Err(
                "The built-in PIA 560 is available in single-target mode; use an FX-slot GEQ \
                 for a stereo center match."
                    .into(),
            );
        }
        let Some(info) = self.destination_info(destination) else {
            return Err(format!(
                "The {} speaker's destination is not in the current console inventory. Refresh \
                 the console.",
                side.label()
            ));
        };
        if !self.geq_slots.iter().any(|loaded| loaded.slot == slot) {
            return Err(format!(
                "FX{slot} is not a loaded 31-band GEQ for the {} speaker.",
                side.label()
            ));
        }
        if !insert_matches_geq(info, profile.insert_point, slot) {
            return Err(format!(
                "The {} speaker's {} insert is not FX{slot}, or it is bypassed. Fix the insert \
                 in Setup first.",
                side.label(),
                profile.insert_point
            ));
        }
        Ok(SideBinding {
            slot,
            destination,
            point: profile.insert_point,
        })
    }

    fn begin_pair_trim(&mut self, plan: PairTrimPlan) {
        if self.run_active() || self.awaiting_apply {
            self.error("Stop the current action before writing a level trim.");
            return;
        }
        if self.solo_side.is_some() || self.solo_pending {
            self.error("Choose Both speakers before writing a center-match trim.");
            return;
        }
        if let Some(measured) = &self.balance_result {
            if measured.channels != self.routed_channels
                || measured.rta_channel != Some(self.rta_channel_applied)
            {
                self.error(
                    "The oscillator routing or RTA input changed after the center measurement. \
                     Measure both sides again.",
                );
                return;
            }
        }
        if self.identity.is_none() {
            self.error("Connect the WING before writing a level trim.");
            return;
        }
        if !self.settings.stereo_pair {
            self.error("Enable the left/right speaker pair before using per-side trims.");
            return;
        }
        if self.center_match.pending_trim.is_some() {
            return;
        }
        let binding = match self.side_binding(plan.side) {
            Ok(binding) => binding,
            Err(e) => {
                self.error(e);
                return;
            }
        };
        if binding.slot != plan.slot
            || binding.destination != plan.destination
            || binding.point != plan.point
        {
            self.error(
                "The selected GEQ or insert changed after the center measurement. Measure both \
                 sides again.",
            );
            return;
        }
        if (plan.expected_geq.trim_db - plan.current_trim_db).abs() > 0.13 {
            self.error("The measured trim changed. Measure both sides again.");
            return;
        }
        if (plan.new_trim_db - plan.current_trim_db).abs() < 0.125 {
            self.error("That trim is already at the measured value; no write is needed.");
            return;
        }
        let note = format!(
            "Before center-match trim: {} {} by {:.2} dB (FX{})",
            plan.kind.verb(),
            plan.side.label().to_lowercase(),
            plan.delta_db.abs(),
            plan.slot
        );
        if !self.persist_snapshot(
            plan.slot,
            &plan.expected_geq,
            plan.destination,
            plan.point,
            &note,
        ) {
            return;
        }
        self.center_match
            .queue_trim(self.balance_result.clone(), plan.clone());
        self.ensure_writes();
        self.wing.send(WingCommand::SetGeqTrim {
            side: plan.side,
            slot: plan.slot,
            expected: plan.expected_geq.clone(),
            trim_db: plan.new_trim_db,
            destination: plan.destination,
            point: plan.point,
        });
        self.ok(format!(
            "Writing the {} GEQ trim to {:+.2} dB…",
            plan.side.label(),
            plan.new_trim_db
        ));
    }

    fn speaker_side_summary(&self, side: PairSide) -> String {
        let profile = self.speaker_profile(side);
        let destination = profile
            .destination
            .map(|destination| destination.to_string())
            .unwrap_or_else(|| "Not set".into());
        let slot = profile
            .fx_slot
            .map(|slot| format!("FX{slot}"))
            .unwrap_or_else(|| "no GEQ".into());
        format!("{destination} · {} · {slot}", profile.insert_point)
    }

    fn retry_match_confirmation(&mut self) {
        if self.center_match.baseline.is_none() || self.center_match.applied.is_none() {
            self.error("There is no applied trim to confirm. Measure both sides first.");
            return;
        }
        let previous_confirmation = self.center_match.arm_retry();
        self.begin_balance_check();
        if !self.balance_running {
            // The sweep was refused before it started (for example because the
            // other oscillator is live). Leave the previous confirmation and
            // the normal measurement state untouched.
            self.center_match.cancel_retry(previous_confirmation);
        }
    }

    fn ensure_writes(&self) {
        self.wing.send(WingCommand::EnableWrites(true));
    }

    /// Raise the WING preamp in 3 dB steps while a measurement is waiting for
    /// signal. This is the same safe increment the automatic tune uses; the
    /// write gate is opened only for the verified gain write.
    fn raise_measurement_gain(&mut self, steps: &mut u8) -> bool {
        if self.measurement_gain_pending {
            return true;
        }
        let Some(gain) = self.input_gain else {
            return false;
        };
        if *steps >= 12 {
            return false;
        }
        let Some(gain_db) = next_measurement_gain(gain) else {
            return false;
        };
        self.measurement_gain_pending = true;
        self.ensure_writes();
        self.wing.send(WingCommand::SetInputGain {
            channel: self.settings.mic_channel,
            gain_db,
        });
        self.wing.send(WingCommand::EnableWrites(false));
        *steps += 1;
        self.ok(format!(
            "No signal yet; raising the reference-mic preamp to {gain_db:+.1} dB…"
        ));
        true
    }

    fn lower_measurement_gain(&mut self, steps: &mut u8) -> bool {
        if self.measurement_gain_pending {
            return true;
        }
        let Some(gain) = self.input_gain else {
            return false;
        };
        if *steps >= 12 {
            return false;
        }
        let Some(gain_db) = next_measurement_gain_down(gain) else {
            return false;
        };
        self.measurement_gain_pending = true;
        self.ensure_writes();
        self.wing.send(WingCommand::SetInputGain {
            channel: self.settings.mic_channel,
            gain_db,
        });
        self.wing.send(WingCommand::EnableWrites(false));
        *steps += 1;
        self.ok(format!(
            "Input is hot; lowering the reference-mic preamp to {gain_db:+.1} dB…"
        ));
        true
    }

    fn restore_measurement_gain(&mut self) {
        self.measurement_gain_pending = false;
        let Some(gain_db) = self.measurement_gain_before.take() else {
            return;
        };
        if self.identity.is_none() {
            return;
        }
        self.ensure_writes();
        self.wing.send(WingCommand::SetInputGain {
            channel: self.settings.mic_channel,
            gain_db,
        });
        self.wing.send(WingCommand::EnableWrites(false));
    }

    fn begin_measurement(&mut self) {
        if !self.measurement_identity_confirmed() {
            self.error(if self.wants_rta() {
                "Confirm phantom power and the reference-mic input in Connect → Mic before \
                 measuring."
            } else {
                "Confirm the selected USB interface and channel carry the reference microphone \
                 in Connect → Mic before measuring."
            });
            return;
        }
        self.measurement_gain_before = None;
        self.measurement_gain_pending = false;
        if self.center_match.awaiting_confirmation {
            self.error(
                "Confirm or retry the center-match sweep before starting another measurement.",
            );
            return;
        }
        if self.center_match.pending_trim.is_some() {
            self.error("Wait for the center-match trim write to finish before measuring.");
            return;
        }
        if !self.auto_active() {
            self.late_prepare_restore = None;
        }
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
            rta_channel: self.wants_rta().then_some(self.settings.mic_channel),
            input_channel: self.settings.mic_channel,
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

    /// A manual apply has no progress channel back from the worker. If the
    /// verified-write event does not arrive, report the uncertainty and keep
    /// the transaction open. Do not claim the console was restored and do not
    /// start another write while bands may still be in flight.
    fn enforce_apply_timeout(&mut self) {
        if !self.awaiting_apply || self.apply_timeout_reported || self.auto_active() {
            return;
        }
        let Some(started) = self.apply_started else {
            return;
        };
        if started.elapsed() < Duration::from_secs(90) {
            return;
        }
        self.apply_timeout_reported = true;
        self.error(
            "The console has not confirmed the GEQ write within 90 seconds. The outcome is \
             unknown; the transaction journal has a recovery snapshot. Do not close the app while \
             the console may still be writing.",
        );
    }

    fn enforce_auto_restore_timeout(&mut self) {
        let Some(deadline) = self.auto_restore_deadline else {
            return;
        };
        if Instant::now() < deadline || self.auto_restore.is_none() {
            return;
        }
        self.auto_restore = None;
        self.auto_restore_deadline = None;
        if let Some(run) = self.auto_run.as_mut() {
            run.summary.push_str(
                " Console restore acknowledgement timed out; check the WING RTA, preamp and \
                 oscillator.",
            );
        }
        self.error(
            "The console restore commands were not acknowledged within 10 seconds. Do not \
             assume the RTA or preamp is restored; check the WING before the next run.",
        );
    }

    /// Called only after the correlated restore transaction has answered.
    /// A successful auto run may have applied its correction, but the console
    /// is not described as restored until this point.
    fn finish_auto_restore(&mut self) {
        let Some(restore) = self.auto_restore.take() else {
            return;
        };
        self.auto_restore_deadline = None;
        let phase = self.auto_run.as_ref().map(|run| run.phase);
        if restore.failures.is_empty() {
            if let Some(run) = self.auto_run.as_mut() {
                if !run.summary.contains("Console settings restored") {
                    run.summary.push_str(" Console settings restored.");
                }
            }
            if matches!(
                phase,
                Some(auto_tune::AutoPhase::Done | auto_tune::AutoPhase::Cancelled)
            ) {
                self.ok("Console settings restored.");
            }
            return;
        }
        let detail = restore.failures.join("; ");
        if let Some(run) = self.auto_run.as_mut() {
            run.summary = format!("{} Console restore warning: {detail}", run.summary);
        }
        self.error(format!(
            "Console restoration needs attention: {detail}. Check the WING RTA, preamp and \
             oscillator before the next run."
        ));
    }

    fn stop_measurement(&mut self) {
        if self
            .auto_run
            .as_ref()
            .map(|r| r.phase.running())
            .unwrap_or(false)
        {
            self.stop_auto_tune();
        }
        self.restore_measurement_gain();
        let index = self.settings.oscillator_index;
        self.wing.send(WingCommand::StopOscillator(index));
        self.wing.send(WingCommand::EnableWrites(false));
        self.restore_rta_after_measurement();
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

    fn begin_balance_check(&mut self) {
        if self.identity.is_none() {
            self.error("Connect the WING before checking speaker balance.");
            return;
        }
        if self.auto_active()
            || self.measure_state.active()
            || self.awaiting_apply
            || self.balance_running
            || self.center_match.pending_trim.is_some()
        {
            self.error("Finish or stop the current action before checking balance.");
            return;
        }
        if self.solo_pending {
            self.error("Wait for the speaker solo to finish, then run the center check.");
            return;
        }
        if self.routed_channels.is_empty() {
            self.error(
                "Check the oscillator routing in Setup first; the balance check needs to know \
                 which channels feed the PA.",
            );
            return;
        }
        if !self.wants_rta() {
            self.error("The center match needs the WING network RTA, not the USB microphone.");
            return;
        }
        if !self.input_ready() {
            self.error(format!(
                "The WING RTA is not ready on CH{}. Wait for it and try again.",
                self.settings.mic_channel
            ));
            return;
        }
        if let Some(osc) = self.live_other_oscillator() {
            self.error(format!(
                "OSC{} is live ({} at {:+.1} dB). Mute it before the center match; its signal \
                 would contaminate both sides.",
                osc.index, osc.mode, osc.level_db
            ));
            return;
        }
        let (left_binding, right_binding) = if self.settings.stereo_pair {
            let (left, right) = match self.pair_bindings() {
                Ok(bindings) => bindings,
                Err(e) => {
                    self.error(format!("Both sides are not ready: {e}"));
                    return;
                }
            };
            (Some(left), Some(right))
        } else {
            (None, None)
        };
        let expected_input_gain = if self.center_match.awaiting_confirmation {
            let Some(gain) = self
                .center_match
                .baseline
                .as_ref()
                .and_then(|baseline| baseline.input_gain_db)
            else {
                self.error(
                    "The pre-trim sweep did not record the reference-mic preamp gain, so the \
                     confirmation cannot prove a valid level comparison. Start the center match \
                     over.",
                );
                return;
            };
            Some(gain)
        } else {
            None
        };
        self.balance_running = true;
        self.wing.reset_blocking();
        self.ensure_writes();
        // The center check owns the pans. Release a latched speaker solo in
        // the same command stream before the left/right sweep starts.
        if self.solo_side.is_some() {
            self.wing.send(WingCommand::SoloSide(None));
            self.solo_side = None;
        }
        self.wing.send(WingCommand::RunBalance {
            channels: self.routed_channels.clone(),
            oscillator: self.oscillator_config(),
            seconds: 2.0,
            left_binding,
            right_binding,
            input_channel: self.settings.mic_channel,
            expected_input_gain,
            rta_channel: Some(self.rta_channel_applied),
        });
        self.ok(
            "Matching left and right at the center seat; the test noise is steered side to side…",
        );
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
        if self.balance_running
            || self.center_match.pending_trim.is_some()
            || self.center_match.awaiting_confirmation
            || self.measure_state.active()
        {
            self.error("Finish the center match or trim write before applying a correction.");
            return;
        }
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
        if !proposal.constraints_satisfied() {
            self.error(
                "The proposal violates a hard safety limit or the per-pass movement limit; no \
                 write was made. Re-measure before applying.",
            );
            return;
        }
        if !self.persist_snapshot(
            slot,
            &expected,
            dest,
            self.insert_point,
            "Before AutoEQ apply",
        ) {
            return;
        }
        if !self.record_pending_write(
            slot,
            &expected,
            &proposal.proposed,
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
        self.apply_started = Some(Instant::now());
        self.apply_timeout_reported = false;
        self.ok("Applying the correction and verifying every changed band…");
    }

    fn begin_restore(
        &mut self,
        slot: u8,
        state: GeqState,
        destination: Destination,
        point: InsertPoint,
    ) {
        if self.run_active() {
            self.error("Stop the current action before restoring a snapshot.");
            return;
        }
        if self.identity.is_none() {
            self.error("The WING is not connected; no write was made.");
            return;
        }
        // A restore overwrites whatever is on the console now. Require a fresh
        // read of this slot, snapshot that state, and verify it immediately
        // before the write so a console edit cannot be silently discarded.
        let Some(current) = self.geq_current.clone() else {
            self.error(format!(
                "Read {} in Setup before restoring; no write was made.",
                if slot == PIA_SLOT {
                    "the built-in PIA 560".to_string()
                } else {
                    format!("FX{slot}")
                }
            ));
            return;
        };
        if self.geq_slot != Some(slot) {
            self.error(format!(
                "The current EQ view is not {}. Read that target before restoring; no write \
                 was made.",
                if slot == PIA_SLOT {
                    "PIA 560".to_string()
                } else {
                    format!("FX{slot}")
                }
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
        if !self.record_pending_write(
            slot,
            &current,
            &state,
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
        self.apply_started = Some(Instant::now());
        self.apply_timeout_reported = false;
        self.ok("Restoring the saved GEQ and verifying it…");
    }

    fn measurement_identity_confirmed(&self) -> bool {
        if self.wants_rta() {
            self.settings.mic_preflight_confirmed
        } else {
            self.settings.usb_preflight_confirmed
        }
    }

    fn can_measure(&self) -> bool {
        self.identity.is_some()
            && self.measurement_identity_confirmed()
            && self.input_ready()
            && self.geq_current.is_some()
            && self.geq_slot.is_some()
            && self.destination.is_some()
            && self.target_insert_matches()
            && !self.measure_state.active()
    }

    fn run_active(&self) -> bool {
        self.measure_state.active()
            || self.auto_active()
            || self.balance_running
            || self.center_match.pending_trim.is_some()
            || self.center_match.awaiting_confirmation
            || self.awaiting_apply
    }

    /// Close the console session without abandoning a changed RTA or preamp.
    /// The worker mutes both oscillators first; the snapshots here let it put
    /// back the measurement-specific state it did not capture itself.
    pub(crate) fn disconnect_console(&mut self) {
        if self.run_active() {
            self.error("Stop the current measurement, apply or center match before disconnecting.");
            return;
        }
        let rta = self
            .rta_config_before
            .clone()
            .or_else(|| self.center_rta_before.clone());
        let gain = self
            .center_gain_before
            .or(self.measurement_gain_before)
            .map(|gain_db| (self.settings.mic_channel, gain_db));
        self.wing.send(WingCommand::Disconnect {
            rta,
            input_gain: gain,
        });
    }

    /// Record the before/after state before any console write. A crash after
    /// this point leaves a durable recovery snapshot source; the write itself
    /// still requires the normal snapshot and confirmation path.
    fn record_pending_write(
        &mut self,
        slot: u8,
        before: &GeqState,
        proposed: &GeqState,
        destination: Destination,
        point: InsertPoint,
        note: &str,
    ) -> bool {
        let mut pending = PendingApply::new(
            slot,
            before.clone(),
            proposed.clone(),
            Some(destination),
            point,
            note,
        );
        pending.console = self.identity.clone();
        let Some(storage) = &self.storage else {
            self.error(
                "Persistence is unavailable, so the transaction journal cannot be written; no \
                 console write was made.",
            );
            return false;
        };
        match storage.load_pending_apply() {
            Ok(Some(existing)) => {
                self.error(format!(
                    "An unresolved transaction journal ({}) is still present. Recover that write \
                     before starting another; no console write was made.",
                    existing.id
                ));
                return false;
            }
            Ok(None) => {}
            Err(e) => {
                self.error(format!(
                    "Could not check the transaction journal; no console write was made: {e}"
                ));
                return false;
            }
        }
        match storage.save_pending_apply(&pending) {
            Ok(_) => true,
            Err(e) => {
                self.error(format!(
                    "Could not write the transaction journal; no console write was made: {e}"
                ));
                false
            }
        }
    }

    /// Surface an unresolved journal in the in-session Start card without
    /// changing or clearing it.
    fn refresh_pending_recovery(&mut self) {
        let Some(storage) = &self.storage else {
            return;
        };
        match storage.load_pending_apply() {
            Ok(Some(pending)) => self.pending_apply_recovery = Some(pending),
            Ok(None) => self.pending_apply_recovery = None,
            Err(e) => self.error(format!("Could not read the transaction journal: {e}")),
        }
    }

    /// Convert an unfinished pre-write journal into a normal GEQ snapshot. The
    /// user restores it through the same reviewed, verified path as any other
    /// snapshot; recovery never writes to the console automatically.
    fn recover_pending_apply(&mut self) {
        let Some(storage) = &self.storage else {
            return;
        };
        let pending = match storage.load_pending_apply() {
            Ok(Some(pending)) => pending,
            Ok(None) => return,
            Err(e) => {
                self.error(format!("Could not read the transaction journal: {e}"));
                return;
            }
        };
        let snapshot = pending.recovery_snapshot();
        let already_saved = self
            .snapshots
            .iter()
            .any(|existing| existing.note == snapshot.note);
        if !already_saved {
            if let Err(e) = storage.save_snapshot(&snapshot) {
                self.error(format!(
                    "An unfinished GEQ write was found, but its recovery snapshot could not be \
                     saved: {e}"
                ));
                return;
            }
            self.snapshots.insert(0, snapshot);
        }
        match storage.clear_pending_apply() {
            Ok(()) => {
                self.pending_apply_recovery = None;
                self.ok(
                    "The unfinished GEQ write was converted to a before-state recovery snapshot \
                     in History. No console write was made.",
                );
            }
            Err(e) => {
                // Never overwrite this with a generic recovery message: the
                // snapshot exists, but the unresolved journal still blocks
                // every new write until it is cleared.
                self.pending_apply_recovery = Some(pending);
                self.error(format!(
                    "The recovery snapshot was saved, but the unresolved journal could not be \
                     cleared: {e}. Do not start another write; retry Save recovery snapshot."
                ));
            }
        }
    }

    /// The GEQ must be the effect currently inserted at the selected target
    /// and insert point. The worker verifies this again before writing, but
    /// gating here keeps the UI from arming a tune it knows cannot work.
    fn target_insert_matches(&self) -> bool {
        let (Some(slot), Some(dest)) = (self.geq_slot, self.destination) else {
            return false;
        };
        if slot == PIA_SLOT {
            return pia_destination_ok(dest)
                && self
                    .geq_current
                    .as_ref()
                    .map(|state| state.kind == geq::GeqType::Pia560)
                    .unwrap_or(false);
        }
        let Some(info) = self.destination_info(dest) else {
            return false;
        };
        insert_matches_geq(info, self.insert_point, slot)
    }

    fn manual_measure_ready(&self) -> bool {
        self.can_measure()
            && !self.auto_active()
            && !self.balance_running
            && !self.center_match.awaiting_confirmation
            && self.center_match.pending_trim.is_none()
            && !self.awaiting_apply
    }

    fn start_audio(&mut self) {
        let Some(config) = self.engine_config() else {
            self.error("Select an audio input device first.");
            return;
        };
        if self.audio.tx.send(AudioCommand::Start(config)).is_err() {
            self.error("The audio worker is not running. Restart the application.");
            return;
        }
        self.apply_calibration_to_audio();
        self.ok("Opening the audio input…");
    }

    fn engine_config(&self) -> Option<EngineConfig> {
        let device_id = self.settings.audio_device.clone()?;
        Some(EngineConfig {
            device_id: Some(device_id),
            channel: self.settings.input_channel,
            fft_size: DEFAULT_FFT_SIZE,
            weighting: Weighting::Z,
            averaging_tau_s: self.averaging_tau_s,
            peak_hold: self.peak_hold,
        })
    }

    fn start_audio_diagnostic(&mut self) {
        let Some(config) = self.engine_config() else {
            self.error("Select an audio input device before testing the microphone.");
            return;
        };
        if self.audio_diagnostic_running {
            return;
        }
        if self.audio.tx.send(AudioCommand::Diagnose(config)).is_err() {
            self.error("The audio worker is not running. Restart the application.");
            return;
        }
        self.audio_diagnostic = None;
        self.audio_diagnostic_running = true;
        self.ok("Testing microphone permission and device capture…");
    }

    fn open_microphone_settings(&mut self) {
        let url = "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone";
        match std::process::Command::new("open").arg(url).spawn() {
            Ok(_) => self.ok("Opened macOS microphone privacy settings."),
            Err(e) => self.error(format!("Could not open System Settings: {e}")),
        }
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
        let path = self.import_path.trim().to_string();
        if path.is_empty() {
            self.error("Enter a CSV path to import.");
            return;
        }
        self.import_curve_from_path(Path::new(&path));
    }

    /// Load a target CSV, save it into the local curve library and make it the
    /// active goal. Drag/drop and the native file picker both use this path,
    /// so a dropped file cannot leave a half-selected draft behind.
    fn import_curve_from_path(&mut self, path: &Path) {
        if self.run_active() {
            self.error("Stop the current run before changing the target curve.");
            return;
        }
        let is_csv = path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.eq_ignore_ascii_case("csv"))
            .unwrap_or(false);
        if !is_csv {
            self.error("Drop a .csv target curve (frequency_hz,gain_db).");
            return;
        }
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) => {
                self.error(format!("Could not read the target curve: {e}"));
                return;
            }
        };
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Imported")
            .to_string();
        let curve = match TargetCurve::from_csv(name, &text) {
            Ok(curve) => curve,
            Err(e) => {
                self.error(format!("Could not parse the target curve: {e}"));
                return;
            }
        };
        self.curve_name = curve.name.clone();
        self.curve_draft = curve;
        self.import_path = path.display().to_string();
        // Re-importing the same filename updates that curve instead of piling
        // up duplicates in the saved-curve list.
        self.selected_curve_id = self
            .saved_curves
            .iter()
            .find(|saved| saved.curve.name.eq_ignore_ascii_case(&self.curve_name))
            .map(|saved| saved.id.clone());
        self.curve_error = None;
        self.target_editor_open = true;
        self.save_curve_draft();
        if self.selected_curve_id.is_some() {
            self.ok(format!(
                "Imported {} and made it the active target curve.",
                self.curve_name
            ));
        }
    }

    fn pick_curve_file(&mut self) {
        if self.run_active() {
            self.error("Stop the current run before changing the target curve.");
            return;
        }
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("Target curve CSV", &["csv"])
            .set_title("Choose a target curve CSV")
            .pick_file()
        {
            self.import_curve_from_path(&path);
        }
    }

    fn handle_dropped_curve_files(&mut self, ctx: &egui::Context) {
        let dropped = ctx.input_mut(|input| std::mem::take(&mut input.raw.dropped_files));
        if dropped.is_empty() {
            return;
        }
        if self.run_active() {
            self.error("Stop the current run before importing a target curve.");
            return;
        }
        let Some(path) = dropped.into_iter().find_map(|file| {
            let path = file.path();
            (!path.as_os_str().is_empty()).then(|| path.to_path_buf())
        }) else {
            self.error("This drop has no readable file path. Choose the CSV with the file picker.");
            return;
        };
        self.import_curve_from_path(&path);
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
        self.enforce_apply_timeout();
        self.enforce_auto_restore_timeout();
        self.tick_auto_tune();
        if self.identity.is_some() && self.last_connection_check.elapsed() >= Duration::from_secs(5)
        {
            self.last_connection_check = Instant::now();
            self.wing.send(WingCommand::CheckConnection);
        }
        if self.identity.is_some() && self.last_rta_poll.elapsed() >= Duration::from_millis(100) {
            self.last_rta_poll = Instant::now();
            self.wing.send(WingCommand::ReadRta);
        }
        if self.identity.is_some()
            && self.wants_rta()
            && (self.measure_state.active() || self.auto_active())
            && self.rta_config_before.is_some()
            && self.last_rta_config_check.elapsed() >= Duration::from_secs(3)
        {
            self.last_rta_config_check = Instant::now();
            self.wing.send(WingCommand::ReadRtaConfig);
        }

        let ctx = ui.ctx().clone();
        self.handle_dropped_curve_files(&ctx);
        if ctx.input(|i| i.modifiers.command && !i.modifiers.shift) {
            for (tab, key) in [
                (Tab::Start, egui::Key::Num1),
                (Tab::Setup, egui::Key::Num2),
                (Tab::Measure, egui::Key::Num3),
                (Tab::Tune, egui::Key::Num4),
                (Tab::History, egui::Key::Num5),
            ] {
                if ctx.input(|i| i.key_pressed(key)) {
                    self.tab = tab;
                }
            }
        }
        egui::Frame::central_panel(ui.style())
            .fill(BG)
            .inner_margin(egui::Margin::same(0))
            .show(ui, |ui| {
                egui::Panel::top("app_top")
                    .frame(
                        egui::Frame::new()
                            .fill(PANEL)
                            .inner_margin(egui::Margin::symmetric(18, 10))
                            .stroke(egui::Stroke::new(1.0, BORDER)),
                    )
                    .show(ui, |ui| self.top_bar(ui));
                egui::Panel::bottom("app_status")
                    .frame(
                        egui::Frame::new()
                            .fill(PANEL)
                            .inner_margin(egui::Margin::symmetric(18, 5)),
                    )
                    .show(ui, |ui| self.status_bar(ui));
                egui::Panel::left("app_nav")
                    .resizable(false)
                    .exact_size(208.0)
                    .frame(
                        egui::Frame::new()
                            .fill(PANEL)
                            .inner_margin(egui::Margin::symmetric(10, 0)),
                    )
                    .show(ui, |ui| self.sidebar(ui));
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::new()
                            .fill(BG)
                            .inner_margin(egui::Margin::symmetric(24, 18)),
                    )
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                let available = ui.available_width();
                                let content_width = available.min(1080.0);
                                ui.horizontal_top(|ui| {
                                    ui.add_space((available - content_width) * 0.5);
                                    ui.vertical(|ui| {
                                        ui.set_width(content_width);
                                        match self.tab {
                                            Tab::Start => self.ui_start(ui),
                                            Tab::Setup => self.ui_setup(ui),
                                            Tab::Measure => self.ui_measure(ui),
                                            Tab::Tune => self.ui_tune(ui),
                                            Tab::History => self.ui_history(ui),
                                        }
                                    });
                                });
                            });
                    });
            });

        self.target_editor_window(&ctx);
        if self.confirm.is_some() {
            self.confirm_modal(&ctx);
        }
        ctx.request_repaint_after(Duration::from_millis(33));
    }
}

impl Drop for AutoEqApp {
    fn drop(&mut self) {
        if self.settings_writable {
            if let Some(storage) = &self.storage {
                let _ = storage.save_settings(&self.settings);
            }
        }
        let index = self.settings.oscillator_index;
        self.wing.cancel_blocking();
        let rta = self
            .auto_run
            .as_ref()
            .and_then(|run| run.rta_original.clone())
            .or_else(|| self.rta_config_before.clone())
            .or_else(|| self.center_rta_before.clone());
        let center_gain = self
            .center_gain_before
            .take()
            .or_else(|| self.measurement_gain_before.take());
        if rta.is_some() || center_gain.is_some() {
            // Closing during a measurement or automatic tune must not leave the
            // console RTA repointed at the mic input or the preamp changed.
            // Queue the restores before
            // the shutdown command and keep the write gate open just long
            // enough for the worker to process it.
            let _ = self.wing.tx.send(WingCommand::EnableWrites(true));
            if let Some(gain) = center_gain {
                let _ = self.wing.tx.send(WingCommand::SetInputGain {
                    channel: self.settings.mic_channel,
                    gain_db: gain,
                });
            }
            if let Some(config) = rta {
                let _ = self.wing.tx.send(WingCommand::RestoreRta(config));
            }
        }
        let _ = self.wing.tx.send(WingCommand::StopOscillator(index));
        let _ = self.wing.tx.send(WingCommand::EnableWrites(false));
        let _ = self.wing.tx.send(WingCommand::Shutdown);
        // Give the worker a moment to mute a running oscillator before the
        // process exits. The worker bounds its own console reads.
        // A cancelled balance sweep has to restore the channel pans before the
        // worker can process shutdown. Allow a few seconds for those verified
        // writes; the worker bounds each console read.
        let deadline = Instant::now() + Duration::from_millis(3500);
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

/// Turn a WING RTA snapshot (120 one-twelfth-octave bands) into the frame the
/// existing measurement session already knows how to average and quality-check.
/// The measurement contract the controller writes and verifies before a
/// network capture. Drift in any of these fields changes what the RTA is
/// actually measuring, even if the source channel is still correct.
fn rta_measurement_config_matches(config: &RtaConfig, source: i32) -> bool {
    config.source == source
        && config.tap.eq_ignore_ascii_case("IN")
        && config.detector.eq_ignore_ascii_case("AVG")
        && config.auto_gain == 0
        && config.decay.eq_ignore_ascii_case("SLOW")
}

/// Provisional WING input-meter clipping ceiling. The WING protocol profile
/// gate (G1) must confirm that the selected input meter is dBFS and that this
/// threshold matches console behaviour; until then a measurement that trips it
/// is refused rather than accepted. A false positive stops a measurement; a
/// false negative would hide a clipped capture.
const WING_RTA_CLIP_CEILING_DB: f64 = -0.1;

fn rta_spectrum_frame(
    frame: &RtaFrame,
    seq: u64,
    calibration: Option<&MicCalibration>,
) -> Option<SpectrumFrame> {
    if frame.bands_db.len() != 120 {
        return None;
    }
    // The WING exposes 120 one-twelfth-octave bands. Apply the microphone
    // correction here, on that native grid, before interpolation. Doing it
    // after interpolation would invent resolution and smear the correction.
    let points = frame
        .bands_db
        .iter()
        .enumerate()
        .map(|(i, db)| {
            let frequency_hz = 20.0 * 2f64.powf(i as f64 / 12.0);
            let correction = calibration
                .map(|cal| cal.response_at(frequency_hz))
                .unwrap_or(0.0);
            ResponsePoint {
                frequency_hz,
                gain_db: *db - correction,
            }
        })
        .collect::<Vec<_>>();
    let response = FrequencyResponse::new(points).ok()?;
    let hires = hires_frequencies()
        .into_iter()
        .map(|f| response.gain_at(f))
        .collect::<Vec<_>>();
    let bands = std::array::from_fn(|i| response.gain_at(THIRD_OCTAVE_CENTERS[i]));
    Some(SpectrumFrame {
        sample_rate: 48_000,
        fft_size: 16_384,
        weighting: Weighting::Z,
        bands_db: bands,
        bands_instant_db: bands,
        peaks_db: None,
        hires_db: hires.clone(),
        hires_instant_db: hires,
        broadband: [frame.input_db; 4],
        peak: 10f64.powf(frame.input_db / 20.0),
        rms: 10f64.powf(frame.input_db / 20.0),
        clipped: frame.input_db >= WING_RTA_CLIP_CEILING_DB,
        bin_hz: Vec::new(),
        bin_power_db: Vec::new(),
        seq,
        stalled: false,
    })
}

/// The WING exposes its input channels as a USB audio capture device.
/// Detect by name or manufacturer; the user can always pick another endpoint.
pub(crate) fn is_wing_audio_device(device: &InputDeviceInfo) -> bool {
    let name = device.name.to_lowercase();
    let manufacturer = device
        .manufacturer
        .as_deref()
        .unwrap_or_default()
        .to_lowercase();
    name.contains("wing") || manufacturer.contains("wing")
}

/// The GEQ already inserted on a target, but only when that FX slot is loaded
/// with a 31-band GEQ. Inserts often hold a compressor or another effect, and
/// selecting one would turn a valid target choice into a misleading "not a
/// WING 31-band GEQ" error before the user asked to read anything.
fn inserted_geq_slot(info: &StripInfo, point: InsertPoint, slots: &[GeqSlot]) -> Option<u8> {
    insert_at(info, point)
        .fx
        .filter(|slot| slots.iter().any(|s| s.slot == *slot))
}

fn pia_destination_ok(destination: Destination) -> bool {
    matches!(
        destination.kind,
        StripKind::Bus | StripKind::Main | StripKind::Matrix
    )
}

fn insert_at(info: &StripInfo, point: InsertPoint) -> &InsertInfo {
    if point == InsertPoint::Pre {
        &info.pre
    } else {
        &info.post
    }
}

/// The chosen GEQ must be the active effect at the selected insert point.
fn insert_matches_geq(info: &StripInfo, point: InsertPoint, slot: u8) -> bool {
    let insert = insert_at(info, point);
    insert.on && insert.fx == Some(slot)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_measurement_gain_steps_stop_at_the_preamp_limit() {
        assert_eq!(next_measurement_gain(0.0), Some(3.0));
        assert_eq!(next_measurement_gain(44.5), Some(45.5));
        assert_eq!(next_measurement_gain(45.5), None);
        assert_eq!(next_measurement_gain_down(0.0), Some(-3.0));
        assert_eq!(next_measurement_gain_down(-3.0), None);
    }

    fn match_balance(difference_db: f64) -> BalanceResult {
        BalanceResult {
            left_db: -30.0,
            right_db: -30.0 + difference_db,
            channels: vec![1],
            main_balance_db: 0.0,
            left_bands_db: Vec::new(),
            right_bands_db: Vec::new(),
            left_geq: None,
            right_geq: None,
            left_binding: None,
            right_binding: None,
            rta_channel: Some(1),
            input_gain_db: Some(0.0),
        }
    }

    fn trim_plan() -> PairTrimPlan {
        PairTrimPlan {
            side: PairSide::Right,
            kind: TrimMatchKind::LowerLouder,
            delta_db: -3.0,
            current_trim_db: 0.0,
            new_trim_db: -3.0,
            before_level_db: -27.0,
            predicted_level_db: -30.0,
            target_level_db: -30.0,
            slot: 10,
            destination: Destination::new(wing_controller::StripKind::Bus, 2),
            point: InsertPoint::Post,
            expected_geq: GeqState::flat(geq::GeqType::Standard),
            recommended: true,
        }
    }

    #[test]
    fn center_match_arms_only_after_a_trim_is_written() {
        let mut center = CenterMatch::default();
        center.record_baseline(match_balance(3.0));
        center.queue_trim(None, trim_plan());
        assert!(center.pending_trim.is_some());
        assert!(!center.awaiting_confirmation);
        center.trim_applied(trim_plan());
        assert!(center.pending_trim.is_none());
        assert!(center.applied.is_some());
        assert!(center.awaiting_confirmation);
        assert!(center.baseline.is_some());
    }

    #[test]
    fn center_match_confirmation_and_failure_clear_armed_state() {
        let mut center = CenterMatch::default();
        center.record_baseline(match_balance(3.0));
        center.trim_applied(trim_plan());
        center.record_confirmation(match_balance(0.1));
        assert!(!center.awaiting_confirmation);
        assert!(center.confirmation.is_some());
        assert!(center.baseline.is_some());
        center.clear();
        assert!(center.baseline.is_none());
        assert!(center.confirmation.is_none());
        assert!(center.applied.is_none());
        assert!(center.pending_trim.is_none());
    }

    #[test]
    fn failed_second_trim_keeps_the_previous_confirmed_state() {
        let mut center = CenterMatch::default();
        center.record_baseline(match_balance(3.0));
        center.trim_applied(trim_plan());
        center.record_confirmation(match_balance(0.1));
        assert!(center.confirmation.is_some());
        assert!(center.applied.is_some());
        center.queue_trim(Some(match_balance(0.1)), trim_plan());
        assert!(center.pending_trim.is_some());
        assert!(center.confirmation.is_some());
        assert!(center.applied.is_some());
        assert!((center.baseline.as_ref().unwrap().difference_db() - 3.0).abs() < 1e-9);
        center.trim_failed();
        assert!(center.pending_trim.is_none());
        assert!(!center.awaiting_confirmation);
        assert!(center.confirmation.is_some());
        assert!(center.applied.is_some());
    }

    #[test]
    fn retry_arm_and_cancel_restore_the_previous_confirmation() {
        let mut center = CenterMatch::default();
        center.record_baseline(match_balance(3.0));
        center.trim_applied(trim_plan());
        center.record_confirmation(match_balance(0.1));
        let previous = center.arm_retry();
        assert!(center.awaiting_confirmation);
        assert!(center.confirmation.is_none());
        center.cancel_retry(previous);
        assert!(!center.awaiting_confirmation);
        assert!(center.confirmation.is_some());
    }

    fn device(name: &str, manufacturer: Option<&str>) -> InputDeviceInfo {
        InputDeviceInfo {
            id: name.to_lowercase(),
            name: name.into(),
            is_default: false,
            channels: 2,
            default_sample_rate: 48_000,
            sample_format: "F32".into(),
            manufacturer: manufacturer.map(str::to_string),
        }
    }

    #[test]
    fn detects_wing_usb_audio_by_name_or_manufacturer() {
        assert!(is_wing_audio_device(&device("WING USB Audio", None)));
        assert!(is_wing_audio_device(&device(
            "USB Audio",
            Some("Behringer WING")
        )));
        assert!(!is_wing_audio_device(&device(
            "MacBook Pro Microphone",
            Some("Apple Inc.")
        )));
        assert!(!is_wing_audio_device(&device("BlackHole 16ch", None)));
    }

    #[test]
    fn pia_560_is_limited_to_bus_matrix_and_main() {
        assert!(pia_destination_ok(Destination::new(StripKind::Bus, 1)));
        assert!(pia_destination_ok(Destination::new(StripKind::Main, 1)));
        assert!(pia_destination_ok(Destination::new(StripKind::Matrix, 1)));
        assert!(!pia_destination_ok(Destination::new(StripKind::Channel, 1)));
        assert!(!pia_destination_ok(Destination::new(StripKind::Aux, 1)));
    }

    fn strip(fx: Option<u8>, on: bool) -> StripInfo {
        StripInfo {
            destination: Destination::new(wing_controller::StripKind::Bus, 1),
            name: "Main PA".into(),
            pre: InsertInfo::default(),
            post: InsertInfo { fx, on, mode: None },
        }
    }

    #[test]
    fn inserted_geq_must_be_a_loaded_geq_slot() {
        let slots = vec![GeqSlot {
            slot: 2,
            model: "GEQ".into(),
        }];
        assert_eq!(
            inserted_geq_slot(&strip(Some(2), true), InsertPoint::Post, &slots),
            Some(2)
        );
        assert_eq!(
            inserted_geq_slot(&strip(Some(4), true), InsertPoint::Post, &slots),
            None
        );
        assert_eq!(
            inserted_geq_slot(&strip(None, false), InsertPoint::Post, &slots),
            None
        );
    }

    #[test]
    fn measurement_requires_the_active_inserted_geq() {
        assert!(insert_matches_geq(
            &strip(Some(2), true),
            InsertPoint::Post,
            2
        ));
        assert!(!insert_matches_geq(
            &strip(Some(2), false),
            InsertPoint::Post,
            2
        ));
        assert!(!insert_matches_geq(
            &strip(Some(4), true),
            InsertPoint::Post,
            2
        ));
        assert!(!insert_matches_geq(
            &strip(None, false),
            InsertPoint::Post,
            2
        ));
    }

    #[test]
    fn wing_rta_frame_becomes_a_measurement_frame() {
        let frame = RtaFrame {
            bands_db: (0..120).map(|i| -70.0 + i as f64 * 0.25).collect(),
            input_db: -24.0,
            seq: 7,
            channel: 1,
        };
        let spectrum = rta_spectrum_frame(&frame, 11, None).expect("valid RTA frame converts");
        assert_eq!(spectrum.seq, 11);
        assert_eq!(spectrum.bands_db.len(), THIRD_OCTAVE_CENTERS.len());
        assert_eq!(spectrum.hires_db.len(), hires_frequencies().len());
        assert!(spectrum.bands_db.iter().all(|db| db.is_finite()));
        assert!(spectrum.hires_db.iter().all(|db| db.is_finite()));
        assert!((spectrum.broadband[0] + 24.0).abs() < 1e-9);
        assert!(!spectrum.clipped);
    }

    #[test]
    fn rta_drift_check_includes_auto_gain_and_decay() {
        let mut config = RtaConfig {
            source: 1,
            tap: "IN".into(),
            detector: "AVG".into(),
            auto_gain: 0,
            decay: "SLOW".into(),
        };
        assert!(rta_measurement_config_matches(&config, 1));
        assert!(!rta_measurement_config_matches(&config, 2));
        config.auto_gain = 1;
        assert!(!rta_measurement_config_matches(&config, 1));
        config.auto_gain = 0;
        config.decay = "FAST".into();
        assert!(!rta_measurement_config_matches(&config, 1));
        config.decay = "SLOW".into();
        config.detector = "PEAK".into();
        assert!(!rta_measurement_config_matches(&config, 1));
    }

    #[test]
    fn wing_rta_frame_applies_mic_calibration_on_the_native_grid() {
        let frame = RtaFrame {
            bands_db: vec![-60.0; 120],
            input_db: -24.0,
            seq: 7,
            channel: 1,
        };
        let calibration = MicCalibration::from_text("UMIK", "20,2\n20000,2\n").unwrap();
        let spectrum = rta_spectrum_frame(&frame, 8, Some(&calibration)).unwrap();
        // A +2 dB microphone reading is subtracted from the 20 Hz band.
        assert!(
            (spectrum.bands_db[0] + 62.0).abs() < 1e-6,
            "20 Hz band was {}",
            spectrum.bands_db[0]
        );
    }

    #[test]
    fn wing_rta_frame_marks_a_full_scale_input_as_clipped() {
        let mut frame = RtaFrame {
            bands_db: vec![-60.0; 120],
            input_db: 0.0,
            seq: 7,
            channel: 1,
        };
        assert!(rta_spectrum_frame(&frame, 1, None).unwrap().clipped);
        frame.input_db = -6.0;
        assert!(!rta_spectrum_frame(&frame, 1, None).unwrap().clipped);
    }

    #[test]
    fn wing_rta_frame_rejects_wrong_band_count() {
        let frame = RtaFrame {
            bands_db: vec![-60.0; 119],
            input_db: -20.0,
            seq: 1,
            channel: 1,
        };
        assert!(rta_spectrum_frame(&frame, 1, None).is_none());
    }
}
