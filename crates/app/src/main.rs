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
    NoiseFloorSession, QualityIssue, QualityReport, ResponsePoint, SpatialCapture,
    MIN_NOISE_FLOOR_SECONDS,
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
    match_check, pair_trim_plans, BalanceResult, NoiseFloorPrepared, OscillatorConfig,
    PairTrimPlan, SideBinding, TrimMatchKind, WingCommand, WingEvent, WingService, GAIN_MAX_DB,
    GAIN_MIN_DB, GAIN_WINDOW_HIGH_DB, GAIN_WINDOW_LOW_DB, PAIR_LEVEL_TOLERANCE_DB,
    RESPONSE_AVG_TOLERANCE_DB, RESPONSE_WORST_TOLERANCE_DB,
};

// WING console palette: layered graphite surfaces, warm white lettering and a
// softer amber control highlight. Blue is deliberately absent from the primary
// controls so the app reads like a WING surface rather than a generic dark
// dashboard. The extra surface steps (BG → PANEL → PANEL_ALT → FIELD) carry the
// hierarchy now that corners are rounded; without them rounded cards on a
// near-black field look like outlines rather than raised panels.
const BG: Color32 = Color32::from_rgb(13, 14, 16);
/// Pseudo FX slot for the destination's built-in PIA 560 EQ. The controller
/// routes slot 0 through the bus/matrix/main EQ instead of `/fx/0`.
pub(crate) const PIA_SLOT: u8 = 0;

/// Operator-facing name for an EQ target. Slot 0 is the strip's built-in
/// PIA 560; the app never shows "FX0".
pub(crate) fn eq_target_label(slot: u8) -> String {
    if slot == PIA_SLOT {
        "PIA 560".into()
    } else {
        format!("FX{slot}")
    }
}
const PANEL: Color32 = Color32::from_rgb(23, 25, 29);
const PANEL_ALT: Color32 = Color32::from_rgb(31, 34, 39);
const FIELD: Color32 = Color32::from_rgb(38, 41, 47);
const FIELD_HOVER: Color32 = Color32::from_rgb(49, 53, 60);
const BORDER: Color32 = Color32::from_rgb(58, 63, 71);
const TEXT: Color32 = Color32::from_rgb(238, 236, 231);
const MUTED: Color32 = Color32::from_rgb(157, 162, 171);
const ACCENT: Color32 = Color32::from_rgb(230, 180, 60);
const ACCENT_DARK: Color32 = Color32::from_rgb(74, 57, 16);
/// Selected rows and chips: an amber-tinted surface instead of a full gold
/// fill. Large solid-gold blocks read as warnings; a tint keeps the navigation
/// calm while the accent still marks the active item.
const ACCENT_SOFT: Color32 = Color32::from_rgb(47, 40, 24);
const TARGET_COLOR: Color32 = Color32::from_rgb(255, 214, 92);
const PREDICTED_COLOR: Color32 = Color32::from_rgb(112, 219, 142);
const MEASURED_COLOR: Color32 = Color32::from_rgb(244, 241, 232);
const WARN: Color32 = Color32::from_rgb(242, 164, 58);
const DANGER: Color32 = Color32::from_rgb(236, 100, 100);
const OK: Color32 = Color32::from_rgb(86, 199, 124);
const METER_OFF: Color32 = Color32::from_rgb(47, 50, 56);
const GRID_LINE: Color32 = Color32::from_rgb(82, 78, 68);
const GEQ_CURRENT: Color32 = Color32::from_rgb(112, 106, 92);
const GEQ_IDLE: Color32 = Color32::from_rgb(70, 67, 60);

// One radius family for the whole interface: cards are larger than the
// controls inside them, navigation rows sit between the two, and pills are
// clamped to half their height by the painter.
pub(crate) const RADIUS_CARD: f32 = 12.0;
pub(crate) const RADIUS_NAV: f32 = 10.0;
pub(crate) const RADIUS_CONTROL: f32 = 8.0;
pub(crate) const RADIUS_PILL: f32 = 999.0;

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
    FloorStarting {
        started: Instant,
    },
    FloorCapturing {
        session: Box<NoiseFloorSession>,
        started: Instant,
    },
    /// Signal-off floor captured at the start of a measurement, before the
    /// oscillator is restarted for the actual capture.
    PreFloorCapturing {
        session: Box<NoiseFloorSession>,
        started: Instant,
    },
}

impl MeasureState {
    fn active(&self) -> bool {
        !matches!(self, MeasureState::Idle)
    }
}

/// One multi-position set captured through a single console binding. The
/// positions are kept until the operator explicitly builds the average, so a
/// bad position can be removed instead of silently entering the curve.
struct SpatialSession {
    capture: SpatialCapture,
    binding: MeasurementBinding,
    /// Captured after the first accepted position. Later positions must match
    /// the same source, channel, preamp, oscillator setup, measurement config
    /// and GEQ state or the average would mix incomparable captures.
    context: Option<SpatialContext>,
}

/// The input path shared by spatial positions and noise-floor snapshots.
/// Everything here changes what the microphone actually measured. The GEQ and
/// oscillator setup are spatial-only extensions; the floor is captured with the
/// oscillator muted and the correction unchanged.
#[derive(Clone, Debug, PartialEq)]
struct InputPathContext {
    source: MeasurementSource,
    mic_channel: u8,
    /// CoreAudio input channel used by the USB fallback.
    usb_input_channel: usize,
    audio_device: Option<String>,
    preamp_gain_db: f64,
    config: MeasurementConfig,
    /// Name plus the actual calibration points. A same-named but different
    /// calibration would otherwise pass the measurement's name-only check.
    calibration: Option<String>,
    /// Console RTA configuration the worker wrote and verified. `None` for the
    /// USB path, which has no console RTA. Without this, a capture taken after
    /// someone changed the console RTA source, tap, detector, auto-gain or
    /// decay could be combined with a different measurement path.
    rta: Option<RtaConfig>,
}

/// The name plus every calibration point. A same-named but different
/// calibration must not pass a name-only comparison.
fn calibration_signature(app: &AutoEqApp) -> Option<String> {
    app.calibration.as_ref().map(|calibration| {
        format!(
            "{}|{}",
            calibration.name,
            calibration
                .points
                .iter()
                .map(|(frequency, gain)| format!("{frequency:.6}:{gain:.6}"))
                .collect::<Vec<_>>()
                .join(",")
        )
    })
}

impl InputPathContext {
    fn capture(app: &AutoEqApp) -> Option<Self> {
        Some(Self {
            source: app.settings.measurement_source,
            mic_channel: app.settings.mic_channel,
            usb_input_channel: app.settings.input_channel,
            audio_device: app.settings.audio_device.clone(),
            preamp_gain_db: app.input_gain?,
            config: app.measurement_config(),
            calibration: calibration_signature(app),
            rta: app.measurement_rta.clone(),
        })
    }

    fn mismatch(&self, other: &Self) -> Option<&'static str> {
        if self.source != other.source {
            return Some("the measurement source changed");
        }
        if self.mic_channel != other.mic_channel {
            return Some("the reference-mic input channel changed");
        }
        if self.usb_input_channel != other.usb_input_channel {
            return Some("the USB input channel changed");
        }
        if self.audio_device != other.audio_device {
            return Some("the USB audio device changed");
        }
        if (self.preamp_gain_db - other.preamp_gain_db).abs() > 1e-9 {
            return Some("the reference-mic preamp gain changed");
        }
        if self.config != other.config {
            return Some("the measurement time, range or smoothing changed");
        }
        if self.calibration != other.calibration {
            return Some("the microphone calibration changed");
        }
        if !optional_rta_matches(&self.rta, &other.rta) {
            return Some("the console RTA measurement configuration changed");
        }
        None
    }
}

#[derive(Clone, Debug, PartialEq)]
struct SpatialContext {
    path: InputPathContext,
    /// Oscillator-fed console channels the prepare step verified.
    routed_channels: Vec<u8>,
    oscillator_index: u8,
    oscillator_mode: String,
    oscillator_level_db: f64,
    geq: GeqState,
}

impl SpatialContext {
    fn capture(app: &AutoEqApp) -> Option<Self> {
        Some(Self {
            path: InputPathContext::capture(app)?,
            routed_channels: app.routed_channels.clone(),
            oscillator_index: app.settings.oscillator_index,
            oscillator_mode: app.settings.oscillator_mode.clone(),
            oscillator_level_db: app.settings.oscillator_level_db,
            geq: app.measurement_geq.clone()?,
        })
    }

    fn summary(&self) -> String {
        let source = match self.path.source {
            MeasurementSource::WingNetwork => "WING network",
            MeasurementSource::UsbAudio => "USB audio",
        };
        format!(
            "{source} CH{} · preamp {:+.1} dB · oscillator {} {:+.1} dB",
            self.path.mic_channel,
            self.path.preamp_gain_db,
            self.oscillator_mode,
            self.oscillator_level_db
        )
    }

    fn mismatch_other(&self, other: &Self) -> Option<&'static str> {
        if let Some(reason) = self.path.mismatch(&other.path) {
            return Some(reason);
        }
        if self.routed_channels != other.routed_channels {
            return Some("the oscillator-fed channel routing changed");
        }
        if self.oscillator_index != other.oscillator_index
            || self.oscillator_mode != other.oscillator_mode
            || (self.oscillator_level_db - other.oscillator_level_db).abs() > 1e-9
        {
            return Some("the oscillator setup changed");
        }
        if self.geq != other.geq {
            return Some("the GEQ state changed");
        }
        None
    }
}

/// The console a saved floor belongs to. The host alone is not enough: a
/// replacement console can reuse the same address, and its input chain is not
/// the one the floor was captured through.
#[derive(Clone, Debug, PartialEq)]
struct ConsoleKey {
    host: String,
    serial: String,
}

/// The signal path a signal-off noise-floor snapshot belongs to. It excludes
/// the oscillator and GEQ because the floor is captured with the test signal
/// muted and the correction unchanged; neither changes the input noise. It
/// includes the console identity so a floor captured on a different console is
/// never reused after a reconnect.
#[derive(Clone, Debug, PartialEq)]
struct NoiseFloorContext {
    console: Option<ConsoleKey>,
    path: InputPathContext,
}

impl NoiseFloorContext {
    fn capture(app: &AutoEqApp) -> Option<Self> {
        Some(Self {
            console: app.identity.as_ref().map(|identity| ConsoleKey {
                host: identity.host.clone(),
                serial: identity.serial.clone(),
            }),
            path: InputPathContext::capture(app)?,
        })
    }

    fn mismatch(&self, other: &Self) -> Option<&'static str> {
        if self.console != other.console {
            return Some("the console changed");
        }
        self.path.mismatch(&other.path)
    }
}

fn optional_rta_matches(actual: &Option<RtaConfig>, expected: &Option<RtaConfig>) -> bool {
    match (actual, expected) {
        (Some(actual), Some(expected)) => rta_configs_match(actual, expected),
        (None, None) => true,
        _ => false,
    }
}

/// A captured floor kept together with the path it is valid for.
#[derive(Clone)]
struct StoredNoiseFloor {
    floor: measurement::NoiseFloor,
    context: NoiseFloorContext,
    /// The preamp gain this floor was actually captured at, when it has since
    /// been rescaled. Measurements that use it record where the floor came
    /// from, so a reviewer can tell it was not captured at their gain.
    rescaled_from_gain_db: Option<f64>,
}

/// Explain a floor carried across a preamp change, for the saved measurement.
fn rescaled_floor_note(from_gain_db: f64, to_gain_db: f64) -> String {
    format!(
        "Noise floor rescaled from {from_gain_db:+.1} dB to {to_gain_db:+.1} dB preamp gain \
         ({:+.1} dB). The preamp moves the floor and the signal equally, so SNR is unchanged.",
        to_gain_db - from_gain_db
    )
}

enum FloorMismatch {
    UnknownGain,
    Path(&'static str),
}

impl StoredNoiseFloor {
    /// Why this floor cannot describe the current measurement path, or `None`
    /// when it still matches it.
    fn mismatch(&self, app: &AutoEqApp) -> Option<FloorMismatch> {
        match NoiseFloorContext::capture(app) {
            Some(context) => self.context.mismatch(&context).map(FloorMismatch::Path),
            None => Some(FloorMismatch::UnknownGain),
        }
    }

    /// True when this floor was captured through the path the next measurement
    /// will use (same source, preamp, RTA, calibration and time base).
    fn matches_path(&self, app: &AutoEqApp) -> bool {
        self.mismatch(app).is_none()
    }

    /// The decibel shift when the only path difference is the preamp gain.
    /// The preamp is ahead of the RTA, so both the floor and the measurement
    /// move by this amount: the stored floor can be rescaled instead of cutting
    /// the test tone to capture a new one, which would average the tone's tail
    /// into a supposedly signal-off floor.
    fn gain_shift(&self, app: &AutoEqApp) -> Option<f64> {
        let current = NoiseFloorContext::capture(app)?;
        let delta = current.path.preamp_gain_db - self.context.path.preamp_gain_db;
        let mut stored = self.context.clone();
        let mut now = current;
        stored.path.preamp_gain_db = 0.0;
        now.path.preamp_gain_db = 0.0;
        (delta.abs() > 1e-9 && stored == now).then_some(delta)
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
    brand_icon: egui::TextureHandle,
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
    /// The RTA configuration the worker verified for the current/last
    /// measurement preparation. It is part of the spatial and noise-floor
    /// context, and the periodic drift check compares against it.
    measurement_rta: Option<RtaConfig>,
    /// Console RTA to restore after a signal-off floor capture.
    floor_rta_before: Option<RtaConfig>,
    noise_floor: Option<StoredNoiseFloor>,
    /// Why the saved floor was not applied to the latest measurement, shown in
    /// Measure instead of overwriting a more important toast.
    noise_floor_note: Option<String>,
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
    /// Manual multi-position capture. Auto-tune intentionally remains a
    /// single-position process; the operator moves the mic between manual
    /// captures and decides when the set is complete.
    spatial_mode: bool,
    /// Optional measurement tools expanded on the Measure page.
    measure_show_more: bool,
    spatial_session: Option<SpatialSession>,
    /// Context captured when the worker confirms the measurement preparation.
    /// It is consumed by the next accepted or rejected position, so later
    /// oscillator/RTA cleanup cannot change what the position is compared with.
    spatial_prepared_context: Option<SpatialContext>,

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
}

/// The packaged icon bitmap, decoded once and shared by the Dock icon and the
/// in-app mark.
fn bundled_app_icon() -> &'static egui::IconData {
    static ICON: std::sync::OnceLock<egui::IconData> = std::sync::OnceLock::new();
    ICON.get_or_init(|| {
        eframe::icon_data::from_png_bytes(include_bytes!("../../../macos/AppIcon.png"))
            .expect("the bundled app icon is a valid PNG")
    })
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

    let args: Vec<String> = std::env::args().collect();
    if let Some(position) = args.iter().position(|arg| arg == "--wing-rta-probe") {
        let host = match args.get(position + 1) {
            Some(host) if !host.starts_with("--") => host.clone(),
            _ => {
                eprintln!("usage: wing-autoeq --wing-rta-probe <host> [--channel N] [--seconds N]");
                std::process::exit(2);
            }
        };
        let channel = match argument_value(&args, "--channel") {
            Some(value) => match value.parse::<u8>() {
                Ok(channel) if (1..=48).contains(&channel) => channel,
                _ => {
                    eprintln!("--channel must be a WING input channel from 1 to 48");
                    std::process::exit(2);
                }
            },
            None => 1,
        };
        let seconds = match argument_value(&args, "--seconds") {
            Some(value) => match value.parse::<f64>() {
                Ok(seconds) if (1.0..=60.0).contains(&seconds) => seconds,
                _ => {
                    eprintln!("--seconds must be between 1 and 60");
                    std::process::exit(2);
                }
            },
            None => 10.0,
        };
        return match wing_rta_probe(&host, channel, seconds) {
            Ok(()) => Ok(()),
            Err(error) => {
                eprintln!("RTA probe failed: {error}");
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

    let inner_size = [1460.0, 960.0];
    // eframe falls back to its own default icon and installs it at runtime,
    // which overrides the bundle icon in the Dock. Supplying the packaged art
    // keeps the Dock, window and About panel on the same mark.
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size(inner_size)
            .with_min_inner_size([1120.0, 720.0])
            .with_icon(bundled_app_icon().clone())
            .with_title("WING AutoEQ"),
        ..Default::default()
    };
    eframe::run_native(
        "WING AutoEQ",
        options,
        Box::new(|cc| Ok(Box::new(AutoEqApp::new(cc)))),
    )
}

fn argument_value(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|arg| arg == name)
        .and_then(|index| args.get(index + 1))
        .cloned()
}

/// Read-only WING RTA capture for hardware/protocol work. It deliberately
/// never enables writes: it only subscribes to the meter and prints one JSON
/// object per frame, so a capture can be compared with the console screen and
/// an independent analyzer without changing the show file.
fn wing_rta_probe(host: &str, channel: u8, seconds: f64) -> Result<(), String> {
    use std::io::Write;
    use wing_controller::WingController;

    let mut controller = WingController::new(wing_controller::LibwingTransport::new());
    let identity = controller
        .connect(host)
        .map_err(|e| format!("connect: {e}"))?;
    controller
        .set_rta_channel(channel)
        .map_err(|e| format!("subscribe to RTA channel {channel}: {e}"))?;
    eprintln!(
        "connected to {} ({}, firmware {}) · RTA CH{} · {:.1} s",
        identity.name, identity.host, identity.firmware, channel, seconds
    );
    let started = Instant::now();
    let mut last_seq = None;
    let mut frames = 0u64;
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let mut last_print = Instant::now();
    while started.elapsed().as_secs_f64() < seconds {
        match controller.read_rta() {
            Ok(frame) => {
                if last_seq == Some(frame.seq) {
                    // read_rta can return the same snapshot immediately; without
                    // a short wait this loop would burn a core between frames.
                    std::thread::sleep(Duration::from_millis(10));
                    continue;
                }
                last_seq = Some(frame.seq);
                frames += 1;
                let elapsed = started.elapsed().as_secs_f64();
                let bands: Vec<f64> = frame.bands_db.to_vec();
                let json = serde_json::json!({
                    "elapsed_s": elapsed,
                    "seq": frame.seq,
                    "channel": frame.channel,
                    "input_db": frame.input_db,
                    "bands_db": bands,
                    "frequency_hz": (0..120).map(|i| 20.0 * 2f64.powf(i as f64 / 12.0)).collect::<Vec<_>>(),
                });
                writeln!(out, "{json}").map_err(|e| format!("write capture: {e}"))?;
                if last_print.elapsed() >= Duration::from_millis(250) {
                    last_print = Instant::now();
                    eprintln!(
                        "frame {} · seq {} · input {:.1} dB · {} bands",
                        frames,
                        frame.seq,
                        frame.input_db,
                        frame.bands_db.len()
                    );
                }
            }
            Err(e) => {
                eprintln!("RTA read warning ({frames} frames so far): {e}");
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
    controller.disconnect();
    eprintln!("captured {frames} frames; no console writes were enabled");
    if frames == 0 {
        return Err(
            "connected, but no RTA frames arrived; check the RTA source and channel subscription"
                .into(),
        );
    }
    Ok(())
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

/// Saved curves carry file-style names, so `villas_mains_house_curve` should
/// read as "Villas mains house" in the guided path. The stored name is
/// untouched; this is display only.
pub(crate) fn friendly_curve_name(name: &str) -> String {
    let trimmed = name
        .trim()
        .trim_end_matches("_curve")
        .trim_end_matches(" curve")
        .replace(['_', '-'], " ");
    let words = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = words.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => "Custom target".into(),
    }
}

#[cfg(test)]
mod friendly_curve_name_tests {
    use super::friendly_curve_name;

    #[test]
    fn strips_file_style_suffixes() {
        assert_eq!(
            friendly_curve_name("villas_mains_only_house_curve"),
            "Villas mains only house"
        );
    }

    #[test]
    fn keeps_plain_names() {
        assert_eq!(friendly_curve_name("Flat"), "Flat");
        assert_eq!(friendly_curve_name("warm-top"), "Warm top");
    }

    #[test]
    fn empty_names_get_a_label() {
        assert_eq!(friendly_curve_name("   "), "Custom target");
    }
}

impl AutoEqApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        ui::common::configure_style(&cc.egui_ctx);
        // The header mark is the packaged icon itself, so it cannot drift from
        // the Dock artwork.
        let icon = bundled_app_icon();
        let brand_icon = cc.egui_ctx.load_texture(
            "app-icon",
            egui::ColorImage::from_rgba_unmultiplied(
                [icon.width as usize, icon.height as usize],
                &icon.rgba,
            ),
            egui::TextureOptions::LINEAR,
        );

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
        Self::base(
            storage,
            settings,
            settings_writable,
            toast,
            AudioService::spawn(),
            WingService::spawn(),
            brand_icon,
        )
    }

    /// Build the app state around already-constructed services. Tests use this
    /// with disconnected service handles to drive the real workflow methods
    /// without a console, audio device or the user's storage file.
    fn base(
        storage: Option<Storage>,
        settings: AppSettings,
        settings_writable: bool,
        toast: Option<(String, bool)>,
        audio: AudioService,
        wing: WingService,
        brand_icon: egui::TextureHandle,
    ) -> Self {
        let initial_mic_channel = settings.mic_channel;
        let mut app = Self {
            tab: Tab::Start,
            brand_icon,
            setup_step: 0,
            target_editor_open: false,
            storage,
            settings,
            settings_writable,
            pending_disconnect_warning: None,
            toast,
            audio,
            wing,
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
            measurement_rta: None,
            floor_rta_before: None,
            noise_floor: None,
            noise_floor_note: None,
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
            spatial_mode: false,
            measure_show_more: false,
            spatial_session: None,
            spatial_prepared_context: None,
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
            friendly_curve_name(&self.target.name)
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

    /// Put back the channel and output mutes the measurement applied. Safe to
    /// call when nothing was muted: the worker answers Ok without writing.
    fn restore_console_isolation(&mut self) {
        self.wing.send(WingCommand::RestoreIsolation);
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
        let mut finished_floor: Option<NoiseFloorSession> = None;
        let mut finished_pre_floor: Option<NoiseFloorSession> = None;
        let mut stop_noise = false;
        let mut floor_aborted = false;
        let mut pre_floor_aborted: Option<String> = None;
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
                } else if self.spatial_gain_locked() {
                    // The first position established the preamp context. Do not
                    // move it again: a gain change would silently reweight the
                    // power average. An out-of-window position will fail the
                    // normal quality gate instead.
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
            MeasureState::FloorCapturing {
                mut session,
                started,
            } => match rta_spectrum_frame(&frame, frame.seq, self.calibration.as_ref()) {
                Some(spectrum) => match session.push(&spectrum, self.rta_frame_dt_s) {
                    Ok(()) => {
                        if session.progress().ready {
                            finished_floor = Some(*session);
                            stop_noise = true;
                            MeasureState::Idle
                        } else {
                            MeasureState::FloorCapturing { session, started }
                        }
                    }
                    Err(e) => {
                        stop_noise = true;
                        floor_aborted = true;
                        message = Some((format!("Noise-floor capture failed: {e}"), true));
                        MeasureState::Idle
                    }
                },
                None => MeasureState::FloorCapturing { session, started },
            },
            MeasureState::PreFloorCapturing {
                mut session,
                started,
            } => match rta_spectrum_frame(&frame, frame.seq, self.calibration.as_ref()) {
                Some(spectrum) => match session.push(&spectrum, self.rta_frame_dt_s) {
                    Ok(()) => {
                        if session.progress().ready {
                            finished_pre_floor = Some(*session);
                            MeasureState::Idle
                        } else {
                            MeasureState::PreFloorCapturing { session, started }
                        }
                    }
                    Err(e) => {
                        pre_floor_aborted = Some(format!("Noise-floor capture failed: {e}"));
                        MeasureState::Idle
                    }
                },
                None => MeasureState::PreFloorCapturing { session, started },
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
        if floor_aborted {
            // The floor capture repointed the console RTA. Restore the previous
            // configuration even when no floor is produced. The stop block above
            // has already closed the write gate.
            self.restore_noise_floor_rta();
        }
        if let Some(reason) = pre_floor_aborted {
            self.abort_measurement(reason);
            return;
        }
        if let Some((msg, err)) = message {
            self.set_toast(msg, err);
        }
        if let Some(session) = finished_floor {
            self.finish_noise_floor(session);
        }
        if let Some(session) = finished_pre_floor {
            self.finish_pre_measurement_floor(session);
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
        let mut finished_floor: Option<NoiseFloorSession> = None;
        let mut finished_pre_floor: Option<NoiseFloorSession> = None;
        let mut stop_oscillator = false;
        let mut floor_aborted = false;
        let mut pre_floor_aborted: Option<String> = None;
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
                } else if self.spatial_gain_locked() {
                    // Keep the preamp fixed at the first position's setting. The
                    // quality gate rejects a clipped or too-quiet position; it
                    // must not be reweighted by an automatic gain change.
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
            MeasureState::FloorCapturing {
                mut session,
                started,
            } => match session.push(&frame, dt_s) {
                Ok(()) => {
                    if session.progress().ready {
                        finished_floor = Some(*session);
                        stop_oscillator = true;
                        MeasureState::Idle
                    } else {
                        MeasureState::FloorCapturing { session, started }
                    }
                }
                Err(e) => {
                    stop_oscillator = true;
                    floor_aborted = true;
                    message = Some((format!("Noise-floor capture failed: {e}"), true));
                    MeasureState::Idle
                }
            },
            MeasureState::PreFloorCapturing {
                mut session,
                started,
            } => match session.push(&frame, dt_s) {
                Ok(()) => {
                    if session.progress().ready {
                        finished_pre_floor = Some(*session);
                        MeasureState::Idle
                    } else {
                        MeasureState::PreFloorCapturing { session, started }
                    }
                }
                Err(e) => {
                    pre_floor_aborted = Some(format!("Noise-floor capture failed: {e}"));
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
        if floor_aborted {
            // The floor capture repointed the console RTA. Restore the previous
            // configuration even when no floor is produced. The USB path has no
            // console RTA to restore, so this is a no-op there. The stop block
            // above has already closed the write gate.
            self.restore_noise_floor_rta();
        }
        if let Some(reason) = pre_floor_aborted {
            self.abort_measurement(reason);
            return;
        }
        if let Some((msg, err)) = message {
            self.set_toast(msg, err);
        }
        if let Some(session) = finished_floor {
            self.finish_noise_floor(session);
        }
        if let Some(session) = finished_pre_floor {
            self.finish_pre_measurement_floor(session);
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
            Ok(mut result) => {
                self.apply_noise_floor(&mut result);
                if self.spatial_mode && !self.auto_active() {
                    self.finish_spatial_position(result);
                    self.measure_state = MeasureState::Idle;
                    return;
                }
                self.measurement_usable = result.usable(self.allow_loopback);
                self.measurement = Some(result.clone());
                self.proposal = None;
                self.proposal_expected = None;
                // On a storage failure the error is already visible; do not
                // replace it with a success toast that hides the missing record.
                if self.save_measurement_record(&result) {
                    if self.measurement_usable {
                        self.ok("Measurement complete. Review it, then generate a correction.");
                    } else {
                        self.error(
                            "Measurement completed but failed the signal-quality checks. It is \
                             saved for review, but no correction will be generated.",
                        );
                    }
                }
            }
            Err(e) => self.error(format!("Measurement could not be finalised: {e}")),
        }
        self.measure_state = MeasureState::Idle;
        if !self.auto_active() && !self.spatial_mode {
            self.restore_console_isolation();
        }
        self.auto_measurement_finished();
    }

    fn save_measurement_record(&mut self, result: &MeasurementResult) -> bool {
        self.save_measurement_record_named(result, "Measurement", "")
    }

    fn save_measurement_record_named(
        &mut self,
        result: &MeasurementResult,
        label: &str,
        note: &str,
    ) -> bool {
        let Some(storage) = &self.storage else {
            return true;
        };
        let mut record = SavedMeasurement::new(label, result.clone());
        record.target = Some(self.target.clone());
        record.slot = self.measurement_binding.slot;
        record.destination = self.measurement_binding.destination;
        record.point = self.measurement_binding.point;
        record.geq = self.measurement_geq.clone();
        record.note = if note.is_empty() && !self.measurement_usable {
            "Rejected by signal-quality checks".into()
        } else {
            note.to_string()
        };
        match storage.save_measurement(&record) {
            Ok(_) => {
                self.measurement_id = Some(record.id.clone());
                self.settings.last_measurement_id = Some(record.id.clone());
                self.measurements.insert(0, record);
                self.persist_settings();
                true
            }
            Err(e) => {
                self.error(format!("Could not save measurement: {e}"));
                false
            }
        }
    }

    fn start_spatial_set(&mut self) {
        if self.run_active() {
            self.error("Stop the current measurement before starting a spatial set.");
            return;
        }
        if !self.manual_measure_ready() {
            self.error("Finish Setup before starting a spatial set.");
            return;
        }
        if self.input_gain.is_none() {
            self.error(
                "Read the reference-mic preamp gain in Setup before starting a spatial set; the \
                 preamp must stay comparable across positions.",
            );
            return;
        }
        self.spatial_mode = true;
        self.spatial_session = None;
        self.spatial_prepared_context = None;
        self.measurement = None;
        self.measurement_usable = false;
        self.measurement_id = None;
        self.allow_loopback = false;
        self.proposal = None;
        self.proposal_expected = None;
        self.ok("Spatial set started. Capture at least two positions, then build the average.");
    }

    fn finish_spatial_position(&mut self, result: MeasurementResult) {
        // The context is recorded when the worker confirms the measurement
        // preparation, before the oscillator and RTA cleanup can change the
        // live fields. Consume it even when this position is rejected.
        let prepared_context = self.spatial_prepared_context.take();
        // A failed or rejected attempt must not leave the previous position's
        // UI text claiming that the latest capture was added.
        self.measurement = None;
        self.measurement_id = None;
        if !result.usable(self.allow_loopback) {
            self.error(
                "This position failed the measurement quality checks and was not added to the \
                 spatial set. Fix the signal and capture the position again.",
            );
            return;
        }
        let Some(context) = prepared_context else {
            self.error(
                "The measurement path was not recorded for this position, so it was not added. \
                 Read the GEQ, preamp gain and RTA state in Setup, then capture it again.",
            );
            return;
        };
        if let Some(existing) = self
            .spatial_session
            .as_ref()
            .and_then(|session| session.context.as_ref())
        {
            if let Some(reason) = existing.mismatch_other(&context) {
                self.error(format!(
                    "This position was not added because {reason}. Finish and discard the set, \
                     restore the original setup, then start a new set."
                ));
                return;
            }
        }
        let Some(session) = self.spatial_session.as_mut() else {
            self.error("The spatial set was not initialized. Start it again.");
            return;
        };
        if session.capture.len() >= 32 {
            self.error("A spatial set is limited to 32 positions per speaker or zone.");
            return;
        }
        if session.context.is_none() {
            session.context = Some(context);
        }
        let position = session.capture.len() + 1;
        session.capture.push(result.clone());
        let context_summary = session
            .context
            .as_ref()
            .map(SpatialContext::summary)
            .unwrap_or_default();
        self.measurement = Some(result.clone());
        // Do not allow a correction from a partial spatial set. The combined
        // result becomes the usable measurement only when the operator finishes.
        self.measurement_usable = false;
        self.proposal = None;
        self.proposal_expected = None;
        let saved = self.save_measurement_record_named(
            &result,
            &format!("Spatial position {position}"),
            &format!(
                "Multi-position capture; not used until the set is averaged; {context_summary}"
            ),
        );
        if saved {
            self.ok(format!(
                "Position {position} added. Move the microphone to the next seat or zone, then \
                 capture the next position."
            ));
        }
    }

    fn finish_spatial_average(&mut self) {
        if self.run_active() {
            self.error("Stop the current measurement before building the spatial average.");
            return;
        }
        // The positions were each checked against the set's recorded context at
        // capture time. Comparing against live app fields here would fail after
        // the worker's normal oscillator mute clears the routing, without
        // changing the stored captures at all.
        self.spatial_prepared_context = None;
        let Some(session) = self.spatial_session.take() else {
            self.error("Capture at least two positions before building the average.");
            return;
        };
        if !session
            .binding
            .matches(self.geq_slot, self.destination, self.insert_point)
        {
            self.spatial_session = Some(session);
            self.error(
                "The selected GEQ slot, destination or insert point changed during the spatial \
                 set. Finish or discard the set before changing the signal path.",
            );
            return;
        }
        if session.capture.len() < 2 {
            self.spatial_session = Some(session);
            self.error("A spatial average needs at least two positions.");
            return;
        }
        let position_count = session.capture.len();
        let context_summary = session
            .context
            .as_ref()
            .map(SpatialContext::summary)
            .unwrap_or_default();
        match measurement::average_positions(&session.capture.positions, self.allow_loopback) {
            Ok(result) => {
                self.measurement_binding = session.binding;
                self.measurement = Some(result.clone());
                self.measurement_usable = result.usable(self.allow_loopback);
                self.proposal = None;
                self.proposal_expected = None;
                let saved = self.save_measurement_record_named(
                    &result,
                    &format!("Spatial average ({position_count} positions)"),
                    &format!(
                        "Power-domain average of {position_count} positions; RMS spatial \
                         spread {:.2} dB; {context_summary}",
                        result.quality.spatial_spread_db
                    ),
                );
                self.spatial_mode = false;
                self.spatial_session = None;
                self.restore_console_isolation();
                // The average remains in memory for Review even when saving
                // failed; the storage error must stay the visible message.
                if saved {
                    if self.measurement_usable {
                        self.ok(format!(
                            "Spatial average ready: {position_count} positions, RMS spread \
                             {:.2} dB. Review the correction.",
                            result.quality.spatial_spread_db
                        ));
                    } else {
                        self.error(
                            "The spatial average was built, but it failed the quality checks. No \
                             correction will be generated.",
                        );
                    }
                }
            }
            Err(e) => {
                self.spatial_session = Some(session);
                self.error(format!("Could not build the spatial average: {e}"));
            }
        }
    }

    fn noise_floor_capturing(&self) -> bool {
        matches!(
            self.measure_state,
            MeasureState::FloorStarting { .. } | MeasureState::FloorCapturing { .. }
        )
    }

    /// Start the signal-off floor that precedes every capture. The measurement
    /// preparation has already repointed the RTA and read the preamp, so the
    /// floor is captured through exactly the path the measurement will use.
    fn begin_pre_measurement_floor(&mut self) {
        // An automatic run already captured its opening floor through this
        // exact path (same preamp, RTA, calibration and time base). Reuse it
        // instead of cutting the test tone again for a floor we already trust;
        // a changed path or gain makes the context mismatch and falls through
        // to a fresh capture.
        let reusable = self.auto_active()
            && self
                .noise_floor
                .as_ref()
                .is_some_and(|floor| floor.matches_path(self));
        if reusable {
            self.start_signal_after_floor(true);
            return;
        }
        // A preamp change inside an automatic run is not a new measurement
        // path: the preamp scales the floor and the measurement by the same
        // decibels. Rescale the opening floor rather than stopping the tone and
        // averaging its decay into the next capture, which is what pushed the
        // SNR towards the blocking threshold.
        if self.auto_active() {
            let rescaled = self.noise_floor.as_ref().and_then(|stored| {
                let delta = stored.gain_shift(self)?;
                let context = NoiseFloorContext::capture(self)?;
                // Raising the preamp raises the floor with it. A shift that
                // would reach full scale cannot describe this capture, so it
                // returns None and a fresh floor is captured instead.
                let floor = stored.floor.shifted_db(delta)?;
                Some(StoredNoiseFloor {
                    floor,
                    context,
                    rescaled_from_gain_db: stored
                        .rescaled_from_gain_db
                        .or(Some(stored.context.path.preamp_gain_db)),
                })
            });
            if let Some(floor) = rescaled {
                self.noise_floor = Some(floor);
                self.start_signal_after_floor(true);
                return;
            }
        }
        let session = NoiseFloorSession::new(
            self.measurement_config(),
            self.calibration
                .as_ref()
                .map(|calibration| calibration.name.clone()),
            now_epoch(),
        );
        let Ok(session) = session else {
            // A floor is diagnostic. If it cannot start, measure anyway and
            // report the missing SNR instead of failing the whole tune.
            self.noise_floor_note =
                Some("SNR not measured: the noise floor could not start.".into());
            self.start_signal_after_floor(false);
            return;
        };
        self.noise_floor = None;
        self.noise_floor_note = None;
        self.ensure_writes();
        self.wing
            .send(WingCommand::StopOscillator(self.settings.oscillator_index));
        self.wing.send(WingCommand::EnableWrites(false));
        self.osc_started = false;
        self.measure_state = MeasureState::PreFloorCapturing {
            session: Box::new(session),
            started: Instant::now(),
        };
        self.ok(format!(
            "Capturing a {MIN_NOISE_FLOOR_SECONDS:.0} s signal-off noise floor, then starting the \
             test signal…"
        ));
    }

    /// Store the pre-measurement floor and start the test signal. The
    /// preparation configures the oscillator but never starts it, so this is
    /// the first moment the tone exists. A failed or clipped floor never blocks
    /// the tune; it only leaves SNR unreported for this capture.
    fn finish_pre_measurement_floor(&mut self, session: NoiseFloorSession) {
        match session.finalize() {
            Ok(floor) if floor.clipped => {
                self.noise_floor_note = Some(
                    "SNR not measured: the signal-off floor clipped at the current preamp.".into(),
                );
            }
            Ok(floor) => match NoiseFloorContext::capture(self) {
                Some(context) => {
                    self.noise_floor = Some(StoredNoiseFloor {
                        floor,
                        context,
                        rescaled_from_gain_db: None,
                    });
                }
                None => {
                    self.noise_floor_note =
                        Some("SNR not measured: the reference-mic preamp gain is unknown.".into());
                }
            },
            Err(e) => {
                self.noise_floor_note = Some(format!(
                    "SNR not measured: the floor could not be finalised ({e})."
                ));
            }
        }
        self.start_signal_after_floor(false);
    }

    fn start_signal_after_floor(&mut self, reused: bool) {
        let index = self.settings.oscillator_index;
        self.ensure_writes();
        self.wing.send(WingCommand::StartOscillator(index));
        self.wing.send(WingCommand::EnableWrites(false));
        self.osc_started = true;
        // An automatic run opens with this floor: hand over to its gain phase
        // rather than the manual wait-for-signal state, and let the later
        // passes reuse the stored floor instead of cutting the tone again.
        let auto_preparing = self.auto_active()
            && self
                .auto_run
                .as_ref()
                .map(|run| run.phase == auto_tune::AutoPhase::Preparing)
                .unwrap_or(false);
        if auto_preparing {
            self.measure_state = MeasureState::Idle;
            if let Some(run) = self.auto_run.as_mut() {
                run.floor_stored();
            }
        } else {
            self.measure_state = MeasureState::AwaitingSignal {
                started: Instant::now(),
                routed: self.routed_channels.clone(),
                gain_steps: 0,
            };
        }
        if reused {
            self.ok("Noise floor still valid: the test signal keeps running.");
        } else {
            self.ok("Noise floor captured. Starting the test signal…");
        }
    }

    /// Capture a short signal-off snapshot through the measurement path. The
    /// oscillator must already be muted; the console RTA is repointed only for
    /// this capture and restored immediately afterwards.
    fn begin_noise_floor(&mut self) {
        if self.run_active() {
            self.error("Stop the current measurement before capturing a noise floor.");
            return;
        }
        if self.spatial_mode || self.spatial_session.is_some() {
            self.error(
                "Capture the signal-off noise floor before starting a spatial set. A floor \
                 captured between positions would leave the earlier positions without SNR.",
            );
            return;
        }
        if !self.manual_measure_ready() {
            self.error("Finish Setup before capturing the signal-off noise floor.");
            return;
        }
        if self.osc_started || self.live_other_oscillator().is_some() {
            self.error(
                "Mute the console oscillator before capturing the noise floor; the floor must \
                 be signal-off.",
            );
            return;
        }
        if !self.wants_rta() && !self.input_ready() {
            self.error("Start the reference-mic USB capture before capturing the noise floor.");
            return;
        }
        if self.input_gain.is_none() {
            self.error(
                "Read the reference-mic preamp gain in Setup before capturing the noise floor; \
                 the floor must use the same preamp as the measurement.",
            );
            return;
        }
        self.noise_floor = None;
        self.noise_floor_note = None;
        self.floor_rta_before = None;
        self.measurement_rta = None;
        if self.wants_rta() {
            self.ensure_writes();
            self.wing.send(WingCommand::PrepareNoiseFloor {
                rta_channel: Some(self.settings.mic_channel),
                input_channel: self.settings.mic_channel,
            });
            self.measure_state = MeasureState::FloorStarting {
                started: Instant::now(),
            };
            self.ok("Preparing a signal-off noise-floor capture…");
            return;
        }
        match NoiseFloorSession::new(
            self.measurement_config(),
            self.calibration
                .as_ref()
                .map(|calibration| calibration.name.clone()),
            now_epoch(),
        ) {
            Ok(session) => {
                self.measure_state = MeasureState::FloorCapturing {
                    session: Box::new(session),
                    started: Instant::now(),
                };
                self.ok(format!(
                    "Capturing a {MIN_NOISE_FLOOR_SECONDS:.0} s signal-off noise floor…"
                ));
            }
            Err(e) => self.error(format!("Could not start the noise-floor capture: {e}")),
        }
    }

    fn noise_floor_prepared(&mut self, result: Result<NoiseFloorPrepared, String>) {
        if !matches!(self.measure_state, MeasureState::FloorStarting { .. }) {
            // A late reply must not restart a capture the operator cancelled.
            // Put the console RTA back unless another operation now owns it.
            if !self.measure_state.active() && !self.auto_active() && !self.balance_running {
                if let Ok((Some(previous), _, _)) = result {
                    self.ensure_writes();
                    self.wing.send(WingCommand::RestoreRta(previous));
                    self.wing.send(WingCommand::EnableWrites(false));
                }
            }
            return;
        }
        match result {
            Ok((rta_previous, rta_measurement, input_gain)) => {
                self.floor_rta_before = rta_previous;
                self.measurement_rta = rta_measurement;
                self.input_gain = Some(input_gain);
                match NoiseFloorSession::new(
                    self.measurement_config(),
                    self.calibration
                        .as_ref()
                        .map(|calibration| calibration.name.clone()),
                    now_epoch(),
                ) {
                    Ok(session) => {
                        self.measure_state = MeasureState::FloorCapturing {
                            session: Box::new(session),
                            started: Instant::now(),
                        };
                        self.wing.send(WingCommand::EnableWrites(false));
                        self.ok(format!(
                            "Capturing a {MIN_NOISE_FLOOR_SECONDS:.0} s signal-off noise floor…"
                        ));
                    }
                    Err(e) => {
                        self.measure_state = MeasureState::Idle;
                        self.restore_noise_floor_rta();
                        self.wing.send(WingCommand::EnableWrites(false));
                        self.error(format!("Could not start the noise-floor capture: {e}"));
                    }
                }
            }
            Err(e) => {
                self.measure_state = MeasureState::Idle;
                self.floor_rta_before = None;
                self.wing.send(WingCommand::EnableWrites(false));
                self.error(format!(
                    "The noise-floor capture could not be prepared: {e}"
                ));
            }
        }
    }

    fn finish_noise_floor(&mut self, session: NoiseFloorSession) {
        self.measure_state = MeasureState::Idle;
        let floor = match session.finalize() {
            Ok(floor) => floor,
            Err(e) => {
                self.restore_noise_floor_rta();
                self.error(format!(
                    "The noise-floor capture could not be finalised: {e}"
                ));
                return;
            }
        };
        self.restore_noise_floor_rta();
        if floor.clipped {
            self.error(
                "The noise floor clipped. Lower the reference-mic preamp and capture the floor \
                 again; a clipped floor would overstate the signal-to-noise ratio.",
            );
            return;
        }
        let Some(context) = NoiseFloorContext::capture(self) else {
            self.error(
                "The noise floor was captured, but the reference-mic preamp gain is unknown, so \
                 it cannot be compared with a measurement.",
            );
            return;
        };
        let level = floor.level_dbfs;
        let duration = floor.duration_s;
        self.noise_floor = Some(StoredNoiseFloor {
            floor,
            context,
            rescaled_from_gain_db: None,
        });
        self.ok(format!(
            "Signal-off noise floor captured: {level:.1} dBFS over {duration:.1} s. Measurements \
             with the same path and preamp will show worst-band and median SNR."
        ));
    }

    fn restore_noise_floor_rta(&mut self) {
        let Some(config) = self.floor_rta_before.take() else {
            return;
        };
        self.ensure_writes();
        self.wing.send(WingCommand::RestoreRta(config));
        self.wing.send(WingCommand::EnableWrites(false));
    }

    /// Attach the SNR summary to a finalized measurement when a comparable
    /// floor exists. A stale floor is never silently reused: the reason is kept for
    /// the Measure tab instead of overwriting a status toast.
    fn apply_noise_floor(&mut self, result: &mut MeasurementResult) {
        self.noise_floor_note = None;
        let Some(stored) = self.noise_floor.clone() else {
            return;
        };
        match stored.mismatch(self) {
            Some(FloorMismatch::UnknownGain) => {
                self.noise_floor_note =
                    Some("SNR not measured: the reference-mic preamp gain is unknown.".into());
                return;
            }
            Some(FloorMismatch::Path(reason)) => {
                self.noise_floor_note = Some(format!(
                    "SNR not measured: the saved noise floor is from a different setup because \
                     {reason}. Capture a new signal-off floor for this path."
                ));
                return;
            }
            None => {}
        }
        match measurement::apply_signal_to_noise(result, &stored.floor) {
            Ok(_) => {
                if let Some(from_gain_db) = stored.rescaled_from_gain_db {
                    let to_gain_db = self.input_gain.unwrap_or(from_gain_db);
                    result.quality.noise_floor_note =
                        Some(rescaled_floor_note(from_gain_db, to_gain_db));
                }
            }
            Err(e) => {
                self.noise_floor_note = Some(format!(
                    "SNR not measured: the saved noise floor could not be compared ({e})."
                ));
            }
        }
    }

    fn remove_last_spatial_position(&mut self) {
        if self.measure_state.active() {
            self.error("Stop the current capture before removing a position.");
            return;
        }
        let Some(session) = self.spatial_session.as_mut() else {
            return;
        };
        if session.capture.remove_last().is_none() {
            return;
        }
        self.spatial_prepared_context = None;
        if session.capture.is_empty() {
            // The next position establishes a fresh preamp/GEQ context.
            session.context = None;
        }
        self.measurement = session.capture.positions.last().cloned();
        self.measurement_usable = false;
        self.measurement_id = None;
        self.proposal = None;
        self.proposal_expected = None;
        self.ok("Last spatial position removed. It remains in History as a saved capture.");
    }

    fn discard_spatial_set(&mut self) {
        self.restore_console_isolation();
        self.spatial_mode = false;
        self.spatial_session = None;
        self.spatial_prepared_context = None;
        self.measurement = None;
        self.measurement_usable = false;
        self.measurement_id = None;
        self.proposal = None;
        self.proposal_expected = None;
        self.ok("Spatial set discarded. No correction was generated.");
    }

    fn abort_measurement(&mut self, reason: String) {
        let floor = self.noise_floor_capturing();
        self.spatial_prepared_context = None;
        self.measure_state = MeasureState::Idle;
        if floor {
            self.restore_noise_floor_rta();
            self.wing.send(WingCommand::EnableWrites(false));
            // A stalled opening floor must fail the automatic run with its own
            // reason; otherwise the run waits in Preparing until the generic
            // "did not prepare in time" timeout, which names the wrong step.
            let auto_preparing = self
                .auto_run
                .as_ref()
                .map(|run| run.phase == auto_tune::AutoPhase::Preparing)
                .unwrap_or(false);
            if auto_preparing {
                self.auto_fail(reason);
            } else {
                self.error(reason);
            }
            return;
        }
        if self.spatial_mode {
            self.measurement = None;
            self.measurement_id = None;
            self.measurement_usable = false;
        }
        self.restore_measurement_gain();
        let index = self.settings.oscillator_index;
        self.wing.send(WingCommand::StopOscillator(index));
        self.wing.send(WingCommand::EnableWrites(false));
        self.restore_rta_after_measurement();
        self.restore_console_isolation();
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
                self.clear_pair_match();
                self.balance_result = None;
                self.spatial_mode = false;
                self.spatial_session = None;
                self.spatial_prepared_context = None;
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
                    .or_else(|| self.center_rta_before.take())
                    .or_else(|| self.floor_rta_before.take());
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
                self.clear_pair_match();
                self.balance_result = None;
                self.spatial_mode = false;
                self.spatial_session = None;
                self.spatial_prepared_context = None;
                self.balance_running = false;
                self.auto_restore = None;
                self.auto_restore_deadline = None;
                self.measure_state = MeasureState::Idle;
                self.osc_started = false;
                self.measurement_gain_pending = false;
                self.measurement_rta = None;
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
                // Compare against the configuration the worker verified for this
                // measurement, not a freshly constructed expectation. A drift
                // in any field means the captured frames came from a different
                // measurement path.
                let expected = self.measurement_rta.clone();
                if let (Ok(config), Some(expected)) = (result, expected) {
                    if (self.measure_state.active() || self.auto_active())
                        && !rta_configs_match(&config, &expected)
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
                        let balance = *balance;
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
                        let noise_note = match (
                            balance.noise_floor_db,
                            balance.left_snr_db,
                            balance.right_snr_db,
                        ) {
                            (Some(floor), Some(left), Some(right)) => format!(
                                " Room noise {floor:.1} dBFS; left sits {left:.1} dB above it and \
                                 right {right:.1} dB, so the difference is noise-corrected."
                            ),
                            _ => String::new(),
                        };
                        self.balance_result = Some(balance);
                        self.ok(format!("{message}{gain_note}{noise_note}"));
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
                // The journal exists only for the duration of this write, so
                // settle it on both endings. A failed trim keeps it visible in
                // the Start recovery card instead of disappearing.
                let mut journal_clear_error = None;
                if let Some(storage) = &self.storage {
                    if result.is_ok() {
                        if let Err(e) = storage.clear_pending_apply() {
                            journal_clear_error = Some(format!(
                                "The trim write succeeded, but the transaction journal could not \
                                 be cleared: {e}. Do not start another write; restart to create a \
                                 reviewed recovery snapshot."
                            ));
                        }
                    }
                }
                if result.is_err() {
                    self.refresh_pending_recovery();
                }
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
                        match journal_clear_error {
                            // Never hide an unresolved journal behind a success
                            // message: it blocks every later write.
                            Some(e) => self.error(e),
                            None => self.ok(format!(
                                "{} trim written at {:+.2} dB. Run the confirmation sweep to \
                                 check level and response.",
                                side.label(),
                                plan.new_trim_db
                            )),
                        }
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
            WingEvent::IsolationRestored(result) => {
                if let Err(e) = result {
                    self.error(format!(
                        "Could not restore the console channel mutes: {e}. Check the WING \
                         input and output mutes before the next service."
                    ));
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
                rta_measurement,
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
                self.geq_current = Some((*geq).clone());
                self.measurement_geq = Some(*geq);
                self.geq_slot = Some(slot);
                self.routed_channels = routed_channels;
                self.osc_started = false; // the floor starts it
                self.oscillator = Some(oscillator);
                self.rta_config_before = rta_previous;
                self.measurement_rta = rta_measurement;
                self.measurement_gain_before = Some(input_gain);
                self.input_gain = Some(input_gain);
                self.late_prepare_restore = None;
                let prepared = if self.spatial_mode {
                    SpatialContext::capture(self)
                } else {
                    None
                };
                self.spatial_prepared_context = prepared;
                // Every capture now starts with a signal-off floor through the
                // same input, preamp and RTA path, then restarts the test noise.
                self.begin_pre_measurement_floor();
                // The measurement itself is read-only; close the write window
                // again until an apply is separately confirmed.
                self.wing.send(WingCommand::EnableWrites(false));
            }
            WingEvent::NoiseFloorPrepared { result } => self.noise_floor_prepared(result),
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
                    self.spatial_prepared_context = None;
                    self.measurement_rta = None;
                    // begin_measurement opened the write gate before asking
                    // the worker to prepare. A failed preparation sends this
                    // error instead of a prepared event, and no later event
                    // would close the gate.
                    self.wing.send(WingCommand::EnableWrites(false));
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
            self.error("Stop the current measurement before changing the EQ.");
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
        // The built-in EQ lives on the strip; an insert point is not part of
        // the binding. Record Post before the side profile is saved so it never
        // keeps a stale Pre from an earlier FX-slot profile.
        self.insert_point = InsertPoint::Post;
        self.settings.insert_point = InsertPoint::Post;
        self.set_geq_slot(PIA_SLOT);
        if self.geq_slot == Some(PIA_SLOT) {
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
        self.spatial_mode = false;
        self.spatial_session = None;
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
        // PIA is a property of a bus, matrix or main strip, so a profile that
        // moves a side to a channel (or has no destination) cannot keep it.
        if profile.fx_slot == Some(PIA_SLOT) && !profile.destination.is_some_and(pia_destination_ok)
        {
            profile.fx_slot = None;
        }
        if profile.destination.is_none() {
            profile.fx_slot = None;
        }
        profile
    }

    fn set_stereo_pair(&mut self, enabled: bool) {
        if self.run_active() {
            self.error("Stop the current action before changing the speaker layout.");
            return;
        }
        if enabled == self.settings.stereo_pair {
            return;
        }
        if enabled {
            // Carry the current binding into Left the first time
            // the pair is enabled. An existing Left binding is never replaced.
            if self.settings.left_speaker.destination.is_none() && self.destination.is_some() {
                self.settings.left_speaker = self.active_speaker_profile();
            }
            self.settings.stereo_pair = true;
            self.settings.pair_side = PairSide::Left;
            let profile = self.sanitize_speaker_profile(self.settings.left_speaker.clone());
            self.settings.left_speaker = profile.clone();
            self.apply_speaker_profile(profile);
            self.ok("Stereo L/R mode on. The app mutes the other channels and outputs for each capture.");
        } else {
            self.save_active_speaker_profile();
            self.settings.stereo_pair = false;
            self.clear_pair_match();
            self.balance_result = None;
            self.persist_settings();
            self.ok("Stereo L/R mode off. The active target stays selected.");
        }
    }

    fn switch_pair_side(&mut self, side: PairSide) {
        if self.run_active() {
            self.error("Stop the current action before switching speakers.");
            return;
        }
        if !self.settings.stereo_pair || side == self.settings.pair_side {
            return;
        }
        self.save_active_speaker_profile();
        self.settings.pair_side = side;
        let profile = self.sanitize_speaker_profile(self.speaker_profile(side));
        self.store_speaker_profile(side, profile.clone());
        self.apply_speaker_profile(profile);
        self.ok(format!(
            "{} speaker selected. Read its EQ before tuning.",
            side.label()
        ));
    }

    fn pair_bindings(&self) -> Result<(SideBinding, SideBinding), String> {
        let left = self.side_binding(PairSide::Left)?;
        let right = self.side_binding(PairSide::Right)?;
        if left.destination == right.destination {
            return Err(
                "Left and Right must use different destinations for the center match.".into(),
            );
        }
        // Both sides may use the built-in EQ: those are separate EQs on
        // separate strips even though both are slot 0. Two FX sides still need
        // separate slots, because one slot holds one effect.
        if left.slot != PIA_SLOT && left.slot == right.slot {
            return Err("Left and Right must use different GEQ slots for the center match.".into());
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
            .ok_or_else(|| format!("Choose an EQ for the {} speaker.", side.label()))?;
        let Some(info) = self.destination_info(destination) else {
            return Err(format!(
                "The {} speaker's destination is not in the current console inventory. Refresh \
                 the console.",
                side.label()
            ));
        };
        if slot == PIA_SLOT {
            if !pia_destination_ok(destination) {
                return Err(format!(
                    "The built-in PIA 560 is available on bus, matrix and main strips only; \
                     choose an FX-slot EQ for the {} speaker.",
                    side.label()
                ));
            }
            return Ok(SideBinding {
                slot,
                destination,
                point: profile.insert_point,
            });
        }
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
            "Before center-match trim: {} {} by {:.2} dB ({})",
            plan.kind.verb(),
            plan.side.label().to_lowercase(),
            plan.delta_db.abs(),
            eq_target_label(plan.slot)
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
        // A trim is a console write like any other. Journal it before it is
        // sent so a crash or a lost process leaves the pre-trim bands and trim
        // recoverable, exactly like a full correction.
        let mut proposed = plan.expected_geq.clone();
        proposed.trim_db = plan.new_trim_db;
        if !self.record_pending_write(
            plan.slot,
            &plan.expected_geq,
            &proposed,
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
        match profile.fx_slot {
            Some(PIA_SLOT) => format!("{destination} · PIA 560"),
            Some(slot) => format!("{destination} · {} · FX{slot}", profile.insert_point),
            None => format!("{destination} · no EQ"),
        }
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
        let binding = MeasurementBinding::new(slot, dest, self.insert_point);
        if self.spatial_mode {
            if let Some(session) = &self.spatial_session {
                if session.binding != binding {
                    self.error(
                        "The GEQ slot, destination or insert point changed during the spatial \
                         set. Finish or discard it before changing the signal path.",
                    );
                    return;
                }
            } else {
                self.spatial_session = Some(SpatialSession {
                    capture: SpatialCapture::new(),
                    binding,
                    context: None,
                });
            }
        }
        self.measurement_binding = binding;
        self.measurement_geq = Some(expected.clone());
        // Loopback protection is always on for a new measurement. The review
        // override is intentionally per-measurement, never persisted.
        self.allow_loopback = false;
        // Clear the previous verification only once this measurement is
        // actually being prepared. A refused start must not wipe the context of
        // an open spatial set.
        self.measurement_rta = None;
        self.spatial_prepared_context = None;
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
            MeasureState::FloorStarting { started }
                if started.elapsed() >= Duration::from_secs(12) =>
            {
                Some(
                    "The console did not confirm the noise-floor preparation. The capture was \
                     cancelled without changing the test signal.",
                )
            }
            MeasureState::FloorCapturing { started, .. }
                if started.elapsed() >= Duration::from_secs(30) =>
            {
                Some(
                    "The signal-off noise-floor capture stalled. Check the input stream and \
                     capture the floor again.",
                )
            }
            MeasureState::PreFloorCapturing { started, .. }
                if started.elapsed() >= Duration::from_secs(15) =>
            {
                Some(
                    "The noise floor before the measurement did not finish. The measurement was \
                     cancelled and the console is being restored.",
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
        self.measurement_rta = None;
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
            // The automatic run owns its cleanup, including the deferred case
            // where a GEQ write is still in flight. Falling through here would
            // restore the RTA and preamp while bands are still being written,
            // which is exactly the false-safety Stop this app must not offer.
            self.stop_auto_tune();
            return;
        }
        if self.noise_floor_capturing() {
            self.measure_state = MeasureState::Idle;
            self.restore_noise_floor_rta();
            self.wing.send(WingCommand::EnableWrites(false));
            self.ok("Noise-floor capture stopped.");
            return;
        }
        self.restore_measurement_gain();
        let index = self.settings.oscillator_index;
        self.wing.send(WingCommand::StopOscillator(index));
        self.wing.send(WingCommand::EnableWrites(false));
        self.restore_rta_after_measurement();
        self.restore_console_isolation();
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

    /// A restore must happen on the target the snapshot was taken from. A PIA
    /// snapshot has no insert point; an FX-slot snapshot must match it too.
    fn restore_path_selected(
        &self,
        slot: u8,
        destination: Destination,
        point: InsertPoint,
    ) -> bool {
        self.destination == Some(destination) && (slot == PIA_SLOT || self.insert_point == point)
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
                eq_target_label(slot)
            ));
            return;
        };
        if self.geq_slot != Some(slot) {
            self.error(format!(
                "The current EQ view is not {}. Read that target before restoring; no write \
                 was made.",
                eq_target_label(slot)
            ));
            return;
        }
        if !self.restore_path_selected(slot, destination, point) {
            let target = if slot == PIA_SLOT {
                destination.to_string()
            } else {
                format!("{destination} {point}")
            };
            self.error(format!(
                "Select {target} before restoring this snapshot; no write was made."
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

    /// Everything that blocks a measurement, in the order the guided path
    /// asks for it. The setup footer and the auto card read this same list, so
    /// the checklist can no longer go green while the tune button stays off.
    pub(crate) fn measurement_blockers(&self) -> Vec<&'static str> {
        let mut blockers = Vec::new();
        if self.identity.is_none() {
            blockers.push("Connect the console.");
        }
        if !self.input_ready() {
            blockers.push("Wait until the mic is hearing the room.");
        }
        if !self.measurement_identity_confirmed() {
            blockers.push("Tick the powered-mic check in Setup.");
        }
        if self.destination.is_none() {
            blockers.push("Choose the speakers in Setup.");
        }
        if self.geq_slot.is_none() {
            blockers.push("Choose the EQ in Setup.");
        }
        if self.geq_current.is_none() {
            blockers.push("Read the EQ in Setup.");
        }
        if self.destination.is_some()
            && self.geq_slot.is_some()
            && self.geq_current.is_some()
            && !self.target_insert_matches()
        {
            blockers.push("Fix the EQ insert mismatch in Setup.");
        }
        if self.target.validate().is_err() {
            blockers.push("Fix the target curve.");
        }
        if self.live_other_oscillator().is_some() {
            blockers.push("Mute the console's test tone.");
        }
        if self.measure_state.active() {
            blockers.push("Stop the current capture first.");
        }
        if self.balance_running {
            blockers.push("Finish the left/right balance run first.");
        }
        if self.awaiting_apply {
            blockers.push("Wait for the current apply to finish.");
        }
        if self.spatial_mode {
            blockers.push("Finish the multi-position measurement first.");
        }
        if self.auto_restore.is_some() {
            blockers.push("Wait for the EQ restore to finish.");
        }
        if self
            .auto_run
            .as_ref()
            .map(|r| r.phase.running())
            .unwrap_or(false)
        {
            blockers.push("Wait for the current tune to finish.");
        }
        blockers
    }

    pub(crate) fn measurement_identity_confirmed(&self) -> bool {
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
            .or_else(|| self.center_rta_before.clone())
            .or_else(|| self.floor_rta_before.clone());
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
    pub(crate) fn target_insert_matches(&self) -> bool {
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

    fn spatial_gain_locked(&self) -> bool {
        self.spatial_mode
            && self
                .spatial_session
                .as_ref()
                .and_then(|session| session.context.as_ref())
                .is_some()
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
            && self.measurement_rta.is_some()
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
                    .exact_size(228.0)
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
                            .inner_margin(egui::Margin::symmetric(28, 22)),
                    )
                    .show(ui, |ui| {
                        // Setup is a wizard: its Back/Continue row is pinned so
                        // a long step can never hide the way forward.
                        if self.tab == Tab::Setup {
                            egui::Panel::bottom("setup_footer")
                                .exact_size(62.0)
                                .frame(
                                    egui::Frame::new()
                                        .fill(BG)
                                        .inner_margin(egui::Margin::symmetric(0, 10)),
                                )
                                .show(ui, |ui| {
                                    ui.separator();
                                    let available = ui.available_width();
                                    let content_width = available.min(1040.0);
                                    ui.horizontal_top(|ui| {
                                        ui.add_space((available - content_width) * 0.5);
                                        ui.vertical(|ui| {
                                            ui.set_width(content_width);
                                            self.setup_footer(ui);
                                        });
                                    });
                                });
                        }
                        egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                let available = ui.available_width();
                                let content_width = available.min(1040.0);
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
#[cfg(test)]
fn rta_measurement_config_matches(config: &RtaConfig, source: i32) -> bool {
    rta_configs_match(
        config,
        &RtaConfig {
            source,
            tap: "IN".into(),
            detector: "AVG".into(),
            auto_gain: 0,
            decay: "SLOW".into(),
        },
    )
}

/// Compare the fields that change what the RTA is measuring. Strings are
/// case-insensitive because the console may normalise their spelling.
fn rta_configs_match(actual: &RtaConfig, expected: &RtaConfig) -> bool {
    actual.source == expected.source
        && actual.tap.eq_ignore_ascii_case(&expected.tap)
        && actual.detector.eq_ignore_ascii_case(&expected.detector)
        && actual.auto_gain == expected.auto_gain
        && actual.decay.eq_ignore_ascii_case(&expected.decay)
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
    // The console reports one broadband level whatever the weighting, so the A
    // and C readings are that level plus each weighting's offset across these
    // bands. Without the offset the conversion would label one number as A, C
    // and Z, and every dBA/dBC reading would simply repeat the Z level.
    let a_offset = audio_engine::weighted_band_offset_db(&frame.bands_db, Weighting::A);
    let c_offset = audio_engine::weighted_band_offset_db(&frame.bands_db, Weighting::C);
    Some(SpectrumFrame {
        sample_rate: 48_000,
        fft_size: 16_384,
        weighting: Weighting::Z,
        bands_db: bands,
        bands_instant_db: bands,
        peaks_db: None,
        hires_db: hires.clone(),
        hires_instant_db: hires,
        broadband: [
            a_offset.map_or(f64::NAN, |offset| frame.input_db + offset),
            frame.input_db,
            c_offset.map_or(f64::NAN, |offset| frame.input_db + offset),
            frame.input_db,
        ],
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
    fn probe_argument_parser_takes_the_value_after_the_flag() {
        let args = vec![
            "wing-autoeq".to_string(),
            "--channel".to_string(),
            "7".to_string(),
        ];
        assert_eq!(argument_value(&args, "--channel").as_deref(), Some("7"));
        assert_eq!(argument_value(&args, "--seconds"), None);
    }

    fn measurement_rta() -> RtaConfig {
        RtaConfig {
            source: 1,
            tap: "IN".into(),
            detector: "AVG".into(),
            auto_gain: 0,
            decay: "SLOW".into(),
        }
    }

    fn spatial_context() -> SpatialContext {
        SpatialContext {
            path: InputPathContext {
                source: MeasurementSource::WingNetwork,
                mic_channel: 1,
                usb_input_channel: 0,
                audio_device: None,
                preamp_gain_db: 12.0,
                config: MeasurementConfig::default(),
                calibration: None,
                rta: Some(measurement_rta()),
            },
            routed_channels: vec![1, 2],
            oscillator_index: 0,
            oscillator_mode: "Pink".into(),
            oscillator_level_db: -18.0,
            geq: GeqState::default(),
        }
    }

    #[test]
    fn spatial_context_rejects_incomparable_positions() {
        let context = spatial_context();
        assert_eq!(context.mismatch_other(&context), None);

        let mut preamp = context.clone();
        preamp.path.preamp_gain_db += 3.0;
        assert!(context.mismatch_other(&preamp).is_some());

        let mut channel = context.clone();
        channel.path.mic_channel = 2;
        assert!(context.mismatch_other(&channel).is_some());

        let mut usb = context.clone();
        usb.path.usb_input_channel = 1;
        assert!(context.mismatch_other(&usb).is_some());

        let mut routing = context.clone();
        routing.routed_channels = vec![3, 4];
        assert!(context.mismatch_other(&routing).is_some());

        let mut smoothing = context.clone();
        smoothing.path.config.smoothing_octaves = 0.5;
        assert!(context.mismatch_other(&smoothing).is_some());

        let mut geq = context.clone();
        geq.geq.gains_db[0] += 1.0;
        assert!(context.mismatch_other(&geq).is_some());

        let mut calibration = context.clone();
        calibration.path.calibration = Some("mic.csv|1000.000000:0.000000".into());
        assert!(context.mismatch_other(&calibration).is_some());

        let mut rta = context.clone();
        rta.path.rta.as_mut().unwrap().detector = "PEAK".into();
        assert!(context.mismatch_other(&rta).is_some());
    }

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
            left_dba_db: None,
            left_dbc_db: None,
            right_dba_db: None,
            right_dbc_db: None,
            noise_floor_db: None,
            left_snr_db: None,
            right_snr_db: None,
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

    fn strip_at(destination: Destination) -> StripInfo {
        StripInfo {
            destination,
            name: destination.to_string(),
            pre: InsertInfo::default(),
            post: InsertInfo::default(),
        }
    }

    fn speaker_side(destination: Destination, fx_slot: u8) -> SpeakerProfile {
        SpeakerProfile {
            destination: Some(destination),
            insert_point: InsertPoint::Post,
            fx_slot: Some(fx_slot),
        }
    }

    #[test]
    fn a_pair_side_may_use_the_built_in_pia_560() {
        let mut app = test_app();
        let right = Destination::new(StripKind::Bus, 2);
        app.settings.stereo_pair = true;
        app.settings.left_speaker = speaker_side(Destination::new(StripKind::Bus, 1), PIA_SLOT);
        app.settings.right_speaker = speaker_side(right, 2);
        app.geq_slots = vec![GeqSlot {
            slot: 2,
            model: "GEQ".into(),
        }];
        app.inventory.push(StripInfo {
            post: InsertInfo {
                fx: Some(2),
                on: true,
                mode: None,
            },
            ..strip_at(right)
        });

        let (left_binding, right_binding) = app.pair_bindings().expect("both sides bind");
        assert_eq!(left_binding.slot, PIA_SLOT);
        assert_eq!(right_binding.slot, 2);
        assert_ne!(left_binding.destination, right_binding.destination);
    }

    #[test]
    fn both_sides_may_use_their_own_built_in_eq() {
        let mut app = test_app();
        let right = Destination::new(StripKind::Bus, 2);
        app.settings.stereo_pair = true;
        app.settings.left_speaker = speaker_side(Destination::new(StripKind::Bus, 1), PIA_SLOT);
        app.settings.right_speaker = speaker_side(right, PIA_SLOT);
        app.inventory.push(strip_at(right));

        let (left_binding, right_binding) = app
            .pair_bindings()
            .expect("two built-in EQs on different strips bind");
        assert_eq!(left_binding.slot, PIA_SLOT);
        assert_eq!(right_binding.slot, PIA_SLOT);
    }

    #[test]
    fn the_built_in_eq_can_be_chosen_inside_the_stereo_pair() {
        let (wing, _commands) = WingService::recording();
        let mut app = test_app_with_wing(wing);
        app.settings.stereo_pair = true;
        app.settings.pair_side = PairSide::Left;
        app.insert_point = InsertPoint::Pre;
        app.settings.insert_point = InsertPoint::Pre;

        app.set_pia_eq(Destination::new(StripKind::Bus, 1));

        assert_eq!(app.geq_slot, Some(PIA_SLOT));
        assert_eq!(app.settings.left_speaker.fx_slot, Some(PIA_SLOT));
        assert_eq!(
            app.settings.left_speaker.insert_point,
            InsertPoint::Post,
            "a saved side must not keep a stale insert point for the built-in EQ"
        );
        assert!(app.settings.stereo_pair, "the pair workflow stays on");
    }

    #[test]
    fn turning_on_the_stereo_pair_keeps_a_built_in_eq() {
        let (wing, _commands) = WingService::recording();
        let mut app = test_app_with_wing(wing);
        app.geq_slot = Some(PIA_SLOT);

        app.set_stereo_pair(true);

        assert_eq!(app.geq_slot, Some(PIA_SLOT));
        assert_eq!(app.settings.left_speaker.fx_slot, Some(PIA_SLOT));
    }

    #[test]
    fn a_pia_snapshot_restores_regardless_of_insert_point() {
        let mut app = test_app();
        let dest = Destination::new(StripKind::Bus, 1);
        app.insert_point = InsertPoint::Post;
        assert!(app.restore_path_selected(PIA_SLOT, dest, InsertPoint::Pre));
        assert!(app.restore_path_selected(2, dest, InsertPoint::Post));
        assert!(!app.restore_path_selected(2, dest, InsertPoint::Pre));
        assert!(!app.restore_path_selected(
            PIA_SLOT,
            Destination::new(StripKind::Bus, 2),
            InsertPoint::Post
        ));
    }

    #[test]
    fn a_built_in_eq_does_not_follow_a_side_to_a_channel_strip() {
        let mut app = test_app();
        app.inventory.clear();
        let profile = speaker_side(Destination::new(StripKind::Channel, 4), PIA_SLOT);
        assert_eq!(app.sanitize_speaker_profile(profile).fx_slot, None);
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
        // A and C are the console's broadband level plus each weighting's
        // offset across these bands; only B and Z are the raw level. The offset
        // may be negative or positive depending on where the energy sits, but
        // it must not simply repeat the level.
        assert!((spectrum.broadband[1] + 24.0).abs() < 1e-9);
        assert!((spectrum.broadband[3] + 24.0).abs() < 1e-9);
        assert!(spectrum.broadband[0].is_finite());
        assert!(spectrum.broadband[2].is_finite());
        assert!((spectrum.broadband[0] - spectrum.broadband[3]).abs() > 1e-6);
        assert!((spectrum.broadband[2] - spectrum.broadband[3]).abs() > 1e-6);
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

    fn test_app() -> AutoEqApp {
        test_app_with_wing(WingService::disconnected())
    }

    fn test_app_with_wing(wing: WingService) -> AutoEqApp {
        let mut app = AutoEqApp::base(
            None,
            AppSettings::default(),
            false,
            None,
            AudioService::disconnected(),
            wing,
            egui::Context::default().load_texture(
                "test-icon",
                egui::ColorImage::from_rgba_unmultiplied([1, 1], &[0, 0, 0, 0]),
                egui::TextureOptions::LINEAR,
            ),
        );
        let destination = Destination::new(StripKind::Bus, 1);
        app.settings.measurement_source = MeasurementSource::UsbAudio;
        app.settings.averaging_seconds = 1.0;
        app.settings.audio_device = Some("wing usb audio".into());
        app.settings.input_channel = 0;
        app.settings.mic_channel = 1;
        app.settings.usb_preflight_confirmed = true;
        app.settings.mic_preflight_confirmed = true;
        app.devices = vec![device("WING USB Audio", None)];
        app.audio_status = EngineStatus {
            running: true,
            device_name: "WING USB Audio".into(),
            sample_rate: 48_000,
            channels: 2,
            channel: 0,
            error: None,
        };
        app.identity = Some(ConsoleIdentity {
            host: "192.0.2.10".into(),
            name: "WING TEST".into(),
            firmware: "3.0".into(),
            serial: "TEST-1".into(),
            model: None,
        });
        app.destination = Some(destination);
        app.geq_slot = Some(2);
        app.geq_current = Some(GeqState::default());
        app.inventory = vec![StripInfo {
            destination,
            name: "Main PA".into(),
            pre: InsertInfo::default(),
            post: InsertInfo {
                fx: Some(2),
                on: true,
                mode: None,
            },
        }];
        app.input_gain = Some(0.0);
        app.rta_channel_applied = app.settings.mic_channel;
        app
    }

    fn test_frame(level_db: f64, seq: u64) -> SpectrumFrame {
        let freqs = hires_frequencies();
        let db: Vec<f64> = freqs
            .iter()
            .map(|f| {
                if *f < 100.0 {
                    level_db - 12.0
                } else if *f < 1_000.0 {
                    level_db - 3.0
                } else {
                    level_db
                }
            })
            .collect();
        SpectrumFrame {
            sample_rate: 48_000,
            fft_size: 16_384,
            weighting: Weighting::Z,
            bands_db: [level_db; audio_engine::BAND_COUNT],
            bands_instant_db: [level_db; audio_engine::BAND_COUNT],
            peaks_db: None,
            hires_db: db.clone(),
            hires_instant_db: db,
            broadband: [level_db; 4],
            peak: 0.1,
            rms: 0.05,
            clipped: false,
            bin_hz: Vec::new(),
            bin_power_db: Vec::new(),
            seq,
            stalled: false,
        }
    }

    fn test_floor_frame(level_db: f64, seq: u64) -> SpectrumFrame {
        let mut frame = test_frame(level_db, seq);
        frame.hires_db = vec![level_db; hires_frequencies().len()];
        frame.hires_instant_db = frame.hires_db.clone();
        frame
    }

    fn measurement_prepared(rta: Option<RtaConfig>) -> WingEvent {
        WingEvent::MeasurementPrepared {
            slot: 2,
            geq: Box::new(GeqState::default()),
            oscillator: OscillatorState {
                index: 1,
                mode: "PINK".into(),
                frequency_hz: 1_000.0,
                level_db: -20.0,
                muted: false,
                channel_mode: "MAIN".into(),
            },
            routed_channels: vec![1],
            rta_previous: None,
            rta_measurement: rta,
            input_gain: 0.0,
        }
    }

    fn muted_oscillator_event() -> WingEvent {
        WingEvent::Oscillator(Ok(OscillatorState {
            index: 1,
            mode: "PINK".into(),
            frequency_hz: 1_000.0,
            level_db: -20.0,
            muted: true,
            channel_mode: "MAIN".into(),
        }))
    }

    /// Simulate the worker's normal post-capture cleanup: the oscillator mute
    /// clears the live routing but must not invalidate the captured position.
    fn finish_with_worker_mute(app: &mut AutoEqApp, what: &str) {
        assert!(!app.measure_state.active(), "the {what} did not finish");
        app.on_wing_event(muted_oscillator_event());
        assert!(
            app.routed_channels.is_empty(),
            "the worker's mute clears the live oscillator routing"
        );
    }

    /// Drive the automatic signal-off floor that now precedes every capture,
    /// then leave the measurement waiting for the test signal.
    fn pass_pre_measurement_floor(app: &mut AutoEqApp) {
        assert!(matches!(
            app.measure_state,
            MeasureState::PreFloorCapturing { .. }
        ));
        match app.settings.measurement_source {
            MeasurementSource::UsbAudio => {
                for seq in 1..=50u64 {
                    app.on_audio_frame(test_floor_frame(-80.0, seq), 0.05);
                    if !matches!(app.measure_state, MeasureState::PreFloorCapturing { .. }) {
                        break;
                    }
                }
            }
            MeasurementSource::WingNetwork => {
                app.rta_frame = Some(floor_rta_frame(1));
                app.rta_last_seen = Some(Instant::now());
                for seq in 1..=50u64 {
                    app.on_rta_frame(floor_rta_frame(seq));
                    if !matches!(app.measure_state, MeasureState::PreFloorCapturing { .. }) {
                        break;
                    }
                }
            }
        }
        assert!(
            matches!(app.measure_state, MeasureState::AwaitingSignal { .. }),
            "the capture did not continue after the automatic noise floor"
        );
    }

    fn capture_usb_position(app: &mut AutoEqApp) {
        app.begin_measurement();
        assert!(matches!(app.measure_state, MeasureState::Starting));
        app.on_wing_event(measurement_prepared(None));
        pass_pre_measurement_floor(app);
        app.last_level_db = -20.0;
        for seq in 1..=45u64 {
            app.on_audio_frame(test_frame(-20.0, seq), 0.05);
            if !app.measure_state.active() {
                break;
            }
        }
        finish_with_worker_mute(app, "USB position");
    }

    fn capture_floor(app: &mut AutoEqApp) {
        app.begin_noise_floor();
        assert!(matches!(
            app.measure_state,
            MeasureState::FloorCapturing { .. }
        ));
        for seq in 1..=50u64 {
            app.on_audio_frame(test_floor_frame(-80.0, seq), 0.05);
            if !app.measure_state.active() {
                return;
            }
        }
        panic!("the noise-floor capture did not finish");
    }

    fn rta_band_frame(seq: u64) -> RtaFrame {
        RtaFrame {
            bands_db: (0..120)
                .map(|i| {
                    if i < 12 {
                        -32.0
                    } else if i < 36 {
                        -23.0
                    } else {
                        -20.0
                    }
                })
                .collect(),
            input_db: -20.0,
            seq,
            channel: 1,
        }
    }

    fn capture_rta_position(app: &mut AutoEqApp, rta: RtaConfig) {
        // begin_measurement requires a live subscription on the selected input.
        app.rta_last_seen = Some(Instant::now());
        app.rta_frame = Some(rta_band_frame(1));
        app.begin_measurement();
        assert!(matches!(app.measure_state, MeasureState::Starting));
        app.on_wing_event(measurement_prepared(Some(rta)));
        pass_pre_measurement_floor(app);
        let MeasureState::AwaitingSignal { started, .. } = &mut app.measure_state else {
            panic!("the measurement did not enter AwaitingSignal");
        };
        // Skip the real 900 ms detector-settle wait without weakening the path.
        *started = Instant::now() - Duration::from_secs(2);
        for seq in 1..=45u64 {
            app.on_rta_frame(rta_band_frame(seq));
            if !app.measure_state.active() {
                break;
            }
        }
        finish_with_worker_mute(app, "RTA position");
    }

    fn floor_rta_frame(seq: u64) -> RtaFrame {
        RtaFrame {
            bands_db: vec![-80.0; 120],
            input_db: -80.0,
            seq,
            channel: 1,
        }
    }

    #[test]
    fn spatial_workflow_captures_partial_positions_and_only_averages_on_request() {
        let mut app = test_app();
        capture_floor(&mut app);
        let stored = app.noise_floor.as_ref().expect("the floor is stored");
        assert!((stored.floor.level_dbfs + 80.0).abs() < 0.5);
        assert!(app.noise_floor_note.is_none());

        app.start_spatial_set();
        assert!(app.spatial_mode);
        assert!(app.spatial_session.is_none());

        capture_usb_position(&mut app);
        assert_eq!(app.spatial_session.as_ref().unwrap().capture.len(), 1);
        assert!(!app.measurement_usable);
        assert!(app.proposal.is_none());
        assert!(app
            .measurement
            .as_ref()
            .unwrap()
            .quality
            .snr_worst_db
            .is_some());

        capture_usb_position(&mut app);
        assert_eq!(app.spatial_session.as_ref().unwrap().capture.len(), 2);
        assert!(!app.measurement_usable);
        assert!(
            app.routed_channels.is_empty(),
            "the worker mutes and clears routing after each capture"
        );
        assert_eq!(
            app.measure_state_text(),
            "2 seat(s) recorded — one more and the average is ready"
        );

        // A partial set must not turn into a correction even if Review is open.
        app.generate_proposal();
        assert!(
            app.proposal.is_none(),
            "a partial spatial set cannot generate a correction"
        );
        let (message, error) = app.toast.clone().expect("the partial set is refused");
        assert!(error);
        assert!(message.contains("not reliable"), "{message}");
        assert_eq!(
            app.measurement.as_ref().unwrap().quality.position_count,
            1,
            "the displayed capture is one position, not the unfinished set"
        );

        app.remove_last_spatial_position();
        assert_eq!(app.spatial_session.as_ref().unwrap().capture.len(), 1);
        assert!(app.measurement_id.is_none());
        assert!(!app.measurement_usable);

        capture_usb_position(&mut app);
        app.finish_spatial_average();
        assert!(!app.spatial_mode);
        assert!(app.spatial_session.is_none());
        let averaged = app.measurement.as_ref().expect("the average is displayed");
        assert!(app.measurement_usable);
        assert_eq!(averaged.quality.position_count, 2);
        assert!(averaged.quality.spatial_spread_db >= 0.0);
        assert!(averaged.quality.snr_worst_db.is_some());
        assert!(averaged.quality.snr_median_db.is_some());
        assert!(
            app.proposal.is_none(),
            "Review must still generate the correction explicitly"
        );
        assert_eq!(app.measurement_binding.slot, Some(2));

        app.generate_proposal();
        assert!(
            app.proposal.is_some(),
            "Review can generate from the averaged measurement"
        );
    }

    #[test]
    fn a_spatial_position_from_a_changed_rta_setup_is_refused() {
        let mut app = test_app();
        app.settings.measurement_source = MeasurementSource::WingNetwork;
        app.rta_frame = Some(rta_band_frame(1));
        app.rta_last_seen = Some(Instant::now());
        app.start_spatial_set();
        assert!(app.spatial_mode);
        let expected = measurement_rta();
        capture_rta_position(&mut app, expected.clone());
        assert_eq!(app.spatial_session.as_ref().unwrap().capture.len(), 1);
        assert!(!app.measurement_usable);

        let mut changed = expected;
        changed.decay = "FAST".into();
        capture_rta_position(&mut app, changed);
        assert_eq!(
            app.spatial_session.as_ref().unwrap().capture.len(),
            1,
            "the position captured with a different RTA setup must not enter the set"
        );
        assert!(app.measurement.is_none());
        let (message, error) = app.toast.clone().expect("the mismatch is reported");
        assert!(error);
        assert!(
            message.contains("console RTA measurement configuration changed"),
            "{message}"
        );
    }

    #[test]
    fn noise_floor_context_rejects_an_incomparable_path() {
        let app = test_app();
        let context = NoiseFloorContext::capture(&app).expect("the path is known");
        assert_eq!(context.mismatch(&context), None);

        let mut preamp = context.clone();
        preamp.path.preamp_gain_db += 3.0;
        assert!(context.mismatch(&preamp).is_some());

        let mut device = context.clone();
        device.path.audio_device = Some("another device".into());
        assert!(context.mismatch(&device).is_some());

        let mut calibration = context.clone();
        calibration.path.calibration = Some("mic.csv|1000.000000:0.000000".into());
        assert!(context.mismatch(&calibration).is_some());

        let mut rta = context.clone();
        rta.path.rta = Some(measurement_rta());
        assert!(context.mismatch(&rta).is_some());

        let mut console = context.clone();
        console.console.as_mut().unwrap().host = "192.0.2.99".into();
        assert!(context.mismatch(&console).is_some());

        let mut swapped = context.clone();
        swapped.console.as_mut().unwrap().serial = "ANOTHER-CONSOLE".into();
        assert!(
            context.mismatch(&swapped).is_some(),
            "the same host with a different console serial must not reuse the floor"
        );
    }

    #[test]
    fn a_refused_start_keeps_the_open_spatial_set_context() {
        let mut app = test_app();
        app.settings.measurement_source = MeasurementSource::WingNetwork;
        app.rta_frame = Some(rta_band_frame(1));
        app.rta_last_seen = Some(Instant::now());
        app.start_spatial_set();
        capture_rta_position(&mut app, measurement_rta());
        let context = app
            .spatial_session
            .as_ref()
            .and_then(|session| session.context.clone());
        assert!(context.is_some(), "the first position recorded its context");
        let verified_rta = app.measurement_rta.clone();
        assert!(verified_rta.is_some());

        // The live meter subscription goes stale, so the next start is refused
        // before any prepare command is sent.
        app.rta_last_seen = None;
        app.begin_measurement();
        assert!(!app.measure_state.active());
        let (message, error) = app.toast.clone().expect("the refusal is reported");
        assert!(error);
        assert!(message.contains("prerequisites changed"), "{message}");
        assert_eq!(
            app.measurement_rta, verified_rta,
            "a refused start must not clear the verified RTA config"
        );
        assert_eq!(
            app.spatial_session.as_ref().unwrap().context,
            context,
            "a refused start must not clear the open set's context"
        );

        app.rta_last_seen = Some(Instant::now());
        capture_rta_position(&mut app, measurement_rta());
        app.finish_spatial_average();
        assert!(app.measurement_usable);
        assert_eq!(app.measurement.as_ref().unwrap().quality.position_count, 2);
    }

    #[test]
    fn rta_configuration_drift_during_a_capture_aborts_it() {
        let mut app = test_app();
        app.settings.measurement_source = MeasurementSource::WingNetwork;
        app.rta_frame = Some(rta_band_frame(1));
        app.rta_last_seen = Some(Instant::now());
        app.begin_measurement();
        assert!(matches!(app.measure_state, MeasureState::Starting));
        app.on_wing_event(measurement_prepared(Some(measurement_rta())));
        assert!(app.measure_state.active());

        let mut changed = measurement_rta();
        changed.decay = "FAST".into();
        app.on_wing_event(WingEvent::RtaConfig(Ok(changed)));
        assert!(
            !app.measure_state.active(),
            "drift in the verified RTA configuration discards the capture"
        );
        let (message, error) = app.toast.clone().expect("the drift is reported");
        assert!(error);
        assert!(
            message.contains("configuration changed during the measurement"),
            "{message}"
        );
    }

    #[test]
    fn wing_noise_floor_records_the_verified_rta_configuration() {
        let (wing, commands) = WingService::recording();
        let mut app = test_app_with_wing(wing);
        app.settings.measurement_source = MeasurementSource::WingNetwork;
        app.rta_frame = Some(rta_band_frame(1));
        app.rta_last_seen = Some(Instant::now());
        app.begin_noise_floor();
        assert!(matches!(
            app.measure_state,
            MeasureState::FloorStarting { .. }
        ));
        let previous = RtaConfig {
            source: 7,
            tap: "MAIN".into(),
            detector: "SLOW".into(),
            auto_gain: 0,
            decay: "FAST".into(),
        };
        let verified = measurement_rta();
        app.on_wing_event(WingEvent::NoiseFloorPrepared {
            result: Ok((Some(previous.clone()), Some(verified.clone()), 0.0)),
        });
        assert!(matches!(
            app.measure_state,
            MeasureState::FloorCapturing { .. }
        ));
        for seq in 1..=45u64 {
            app.on_rta_frame(floor_rta_frame(seq));
            if !app.measure_state.active() {
                break;
            }
        }
        assert!(!app.measure_state.active(), "the floor did not finish");
        let stored = app.noise_floor.as_ref().expect("the floor is stored");
        assert_eq!(
            stored.context.path.rta,
            Some(verified),
            "the floor is tied to the RTA configuration the worker verified"
        );
        assert_eq!(stored.context.path.source, MeasurementSource::WingNetwork);
        assert!(
            app.floor_rta_before.is_none(),
            "the previous RTA configuration was restored"
        );
        let sent: Vec<_> = commands.try_iter().collect();
        assert!(sent.len() >= 3);
        let last_three = &sent[sent.len() - 3..];
        assert!(matches!(last_three[0], WingCommand::EnableWrites(true)));
        assert!(matches!(
            &last_three[1],
            WingCommand::RestoreRta(config) if config == &previous
        ));
        assert!(matches!(last_three[2], WingCommand::EnableWrites(false)));
    }

    #[test]
    fn a_noise_floor_is_refused_while_a_spatial_set_is_open() {
        let mut app = test_app();
        app.start_spatial_set();
        assert!(app.spatial_mode);
        app.begin_noise_floor();
        assert!(
            !app.measure_state.active(),
            "a floor must not start between spatial positions"
        );
        assert!(app.noise_floor.is_none());
        let (message, error) = app.toast.clone().expect("the refusal is reported");
        assert!(error);
        assert!(
            message.contains("before starting a spatial set"),
            "{message}"
        );
    }

    #[test]
    fn a_failed_preparation_closes_the_write_gate() {
        let (wing, commands) = WingService::recording();
        let mut app = test_app_with_wing(wing);
        app.begin_measurement();
        assert!(matches!(app.measure_state, MeasureState::Starting));
        app.on_wing_event(WingEvent::Error(
            "could not read the reference-mic preamp gain: timed out".into(),
        ));
        assert!(!app.measure_state.active());
        let sent: Vec<_> = commands.try_iter().collect();
        assert!(
            sent.iter()
                .any(|command| matches!(command, WingCommand::EnableWrites(false))),
            "a failed preparation must close the write gate"
        );
        let (message, error) = app.toast.clone().expect("the error is reported");
        assert!(error);
        assert!(message.contains("preamp gain"), "{message}");
    }

    #[test]
    fn the_test_signal_starts_after_the_noise_floor_is_stored() {
        let (wing, commands) = WingService::recording();
        let mut app = test_app_with_wing(wing);
        app.settings.measurement_source = MeasurementSource::WingNetwork;
        app.rta_frame = Some(rta_band_frame(1));
        app.rta_last_seen = Some(Instant::now());
        app.begin_measurement();
        assert!(matches!(app.measure_state, MeasureState::Starting));

        app.on_wing_event(measurement_prepared(Some(measurement_rta())));
        assert!(
            matches!(app.measure_state, MeasureState::PreFloorCapturing { .. }),
            "the capture starts with the signal-off floor"
        );
        assert!(
            !app.osc_started,
            "the oscillator must not run before the floor is stored"
        );
        let before: Vec<_> = commands.try_iter().collect();
        assert!(
            !before
                .iter()
                .any(|command| matches!(command, WingCommand::StartOscillator(_))),
            "no test signal may start before the floor"
        );

        pass_pre_measurement_floor(&mut app);
        assert!(app.osc_started, "the test signal starts after the floor");
        let after: Vec<_> = commands.try_iter().collect();
        assert!(
            after
                .iter()
                .any(|command| matches!(command, WingCommand::StartOscillator(_))),
            "the oscillator is started once the floor is stored"
        );
    }

    #[test]
    fn an_automatic_run_captures_the_noise_floor_before_the_test_tone() {
        let (wing, commands) = WingService::recording();
        let mut app = test_app_with_wing(wing);
        app.settings.measurement_source = MeasurementSource::WingNetwork;
        app.rta_frame = Some(rta_band_frame(1));
        app.rta_last_seen = Some(Instant::now());
        app.begin_auto_tune();
        let run_id = app.auto_run.as_ref().expect("automatic run").id;
        let previous = OscillatorState {
            index: 1,
            mode: "PINK".into(),
            frequency_hz: 1_000.0,
            level_db: -20.0,
            muted: true,
            channel_mode: "MAIN".into(),
        };
        app.on_wing_event(WingEvent::AutoPrepared {
            run_id,
            result: Ok((measurement_rta(), measurement_rta(), -10.0, previous)),
        });

        assert!(
            matches!(app.measure_state, MeasureState::PreFloorCapturing { .. }),
            "the run opens with the signal-off floor"
        );
        assert!(!app.osc_started, "no tone before the floor is stored");
        let before: Vec<_> = commands.try_iter().collect();
        assert!(
            !before
                .iter()
                .any(|command| matches!(command, WingCommand::StartOscillator(_))),
            "the automatic run must not start the tone before its floor"
        );

        app.rta_frame = Some(floor_rta_frame(1));
        app.rta_last_seen = Some(Instant::now());
        for seq in 1..=50u64 {
            app.on_rta_frame(floor_rta_frame(seq));
            if !matches!(app.measure_state, MeasureState::PreFloorCapturing { .. }) {
                break;
            }
        }
        assert_eq!(
            app.auto_run.as_ref().map(|run| run.phase),
            Some(auto_tune::AutoPhase::Gain),
            "the gain phase starts once the floor is stored"
        );
        assert!(app.osc_started, "the test tone starts after the floor");
        let after: Vec<_> = commands.try_iter().collect();
        assert!(
            after
                .iter()
                .any(|command| matches!(command, WingCommand::StartOscillator(_))),
            "the tone is started after the floor"
        );

        // The first measurement reuses that floor: same path, same preamp.
        app.begin_measurement();
        assert!(matches!(app.measure_state, MeasureState::Starting));
        app.on_wing_event(WingEvent::MeasurementPrepared {
            slot: 2,
            geq: Box::new(GeqState::default()),
            oscillator: OscillatorState {
                index: 1,
                mode: "PINK".into(),
                frequency_hz: 1_000.0,
                level_db: -20.0,
                muted: true,
                channel_mode: "MAIN".into(),
            },
            routed_channels: vec![1],
            rta_previous: None,
            rta_measurement: Some(measurement_rta()),
            input_gain: -10.0,
        });
        assert!(
            matches!(app.measure_state, MeasureState::AwaitingSignal { .. }),
            "a valid opening floor is reused instead of cutting the tone again"
        );
    }

    #[test]
    fn the_automatic_gain_step_opens_the_write_gate() {
        let (wing, commands) = WingService::recording();
        let mut app = test_app_with_wing(wing);
        app.settings.measurement_source = MeasurementSource::WingNetwork;
        app.rta_frame = Some(rta_band_frame(1));
        app.rta_last_seen = Some(Instant::now());
        app.begin_auto_tune();
        let run_id = app.auto_run.as_ref().expect("automatic run").id;
        let previous = OscillatorState {
            index: 1,
            mode: "PINK".into(),
            frequency_hz: 1_000.0,
            level_db: -20.0,
            muted: true,
            channel_mode: "MAIN".into(),
        };
        app.on_wing_event(WingEvent::AutoPrepared {
            run_id,
            result: Ok((measurement_rta(), measurement_rta(), -10.0, previous)),
        });
        app.rta_frame = Some(floor_rta_frame(1));
        app.rta_last_seen = Some(Instant::now());
        for seq in 1..=50u64 {
            app.on_rta_frame(floor_rta_frame(seq));
            if !matches!(app.measure_state, MeasureState::PreFloorCapturing { .. }) {
                break;
            }
        }
        let _: Vec<_> = commands.try_iter().collect();
        // Starting the tone after the floor closed the write gate; the gain
        // phase runs after that, so its preamp step has to open it again or the
        // worker answers "writes are disabled" and the run aborts.
        app.auto_run.as_mut().expect("automatic run").settle_until = None;
        app.rta_frame = Some(floor_rta_frame(60));
        app.rta_last_seen = Some(Instant::now());

        app.tick_auto_tune();

        let sent: Vec<_> = commands.try_iter().collect();
        let gain_at = sent
            .iter()
            .position(|command| matches!(command, WingCommand::SetInputGain { .. }))
            .expect("the gain phase steps the preamp");
        assert!(
            matches!(sent[gain_at - 1], WingCommand::EnableWrites(true)),
            "the gain step opens the write gate"
        );
        assert!(
            matches!(sent[gain_at + 1], WingCommand::EnableWrites(false)),
            "the gain step closes the write gate again"
        );
    }

    #[test]
    fn the_shared_stop_button_does_not_restore_the_console_during_a_write() {
        let (wing, commands) = WingService::recording();
        let mut app = test_app_with_wing(wing);
        app.settings.measurement_source = MeasurementSource::WingNetwork;
        app.rta_frame = Some(rta_band_frame(1));
        app.rta_last_seen = Some(Instant::now());
        app.begin_auto_tune();
        if let Some(run) = app.auto_run.as_mut() {
            run.phase = auto_tune::AutoPhase::Apply;
            run.rta_original = Some(measurement_rta());
            run.gain_before = Some(-10.0);
        }
        app.awaiting_apply = true;
        let _: Vec<_> = commands.try_iter().collect();

        // Stop on the shared status bar while the worker is writing. The test
        // noise may stop at once, but the RTA, preamp and channel mutes must
        // stay in place until the verified write event arrives.
        app.stop_measurement();
        assert_eq!(
            app.auto_run.as_ref().map(|run| run.phase),
            Some(auto_tune::AutoPhase::Apply),
            "the run stays open while the write is unconfirmed"
        );
        let sent: Vec<_> = commands.try_iter().collect();
        assert!(
            sent.iter()
                .any(|command| matches!(command, WingCommand::StopOscillator(_))),
            "the test noise is muted immediately"
        );
        assert!(
            !sent
                .iter()
                .any(|command| matches!(command, WingCommand::RestoreRta(_))),
            "the RTA must stay pointed at the mic until the write verifies"
        );
        assert!(
            !sent
                .iter()
                .any(|command| matches!(command, WingCommand::RestoreAutoState { .. })),
            "the preamp restore must wait for the verified write"
        );
        assert!(
            !sent
                .iter()
                .any(|command| matches!(command, WingCommand::RestoreIsolation)),
            "channel mutes must stay in place while the write is open"
        );
        assert!(
            !sent
                .iter()
                .any(|command| matches!(command, WingCommand::SetInputGain { .. })),
            "the preamp must not move during an open write"
        );
    }

    #[test]
    fn stopping_during_preparation_still_restores_the_console() {
        let (wing, commands) = WingService::recording();
        let mut app = test_app_with_wing(wing);
        app.settings.measurement_source = MeasurementSource::WingNetwork;
        app.rta_frame = Some(rta_band_frame(1));
        app.rta_last_seen = Some(Instant::now());
        app.begin_auto_tune();
        let run_id = app.auto_run.as_ref().expect("automatic run").id;
        assert_eq!(
            app.auto_run.as_ref().map(|run| run.phase),
            Some(auto_tune::AutoPhase::Preparing)
        );

        // Stop arrives while the worker is still pointing the RTA, isolating
        // the console and configuring the oscillator. Nothing has been
        // measured, so the run is cancelled at once.
        app.stop_auto_tune();
        assert!(!app.auto_run.as_ref().expect("run").phase.running());
        assert!(!app.measure_state.active());

        // The late preparation reply must undo what the worker changed, not
        // attach it to a cancelled run.
        app.on_wing_event(WingEvent::AutoPrepared {
            run_id,
            result: Ok((
                RtaConfig {
                    source: 7,
                    tap: "IN".into(),
                    detector: "SLOW".into(),
                    auto_gain: 1,
                    decay: "FAST".into(),
                },
                measurement_rta(),
                -10.0,
                OscillatorState {
                    index: 1,
                    mode: "PINK".into(),
                    frequency_hz: 1_000.0,
                    level_db: -20.0,
                    muted: true,
                    channel_mode: "MAIN".into(),
                },
            )),
        });

        assert!(!app.measure_state.active());
        let sent: Vec<_> = commands.try_iter().collect();
        assert!(
            sent.iter()
                .any(|command| matches!(command, WingCommand::RestoreRta(_))),
            "the console RTA is restored after a cancelled preparation"
        );
        assert!(
            sent.iter()
                .any(|command| matches!(command, WingCommand::RestoreIsolation)),
            "the channels muted for the cancelled run are restored"
        );
        assert!(
            sent.iter()
                .any(|command| matches!(command, WingCommand::StopOscillator(_))),
            "the test noise is muted"
        );
        assert!(
            sent.iter()
                .any(|command| matches!(command, WingCommand::EnableWrites(false))),
            "the write gate is closed"
        );
    }

    #[test]
    fn an_automatic_pass_rescales_the_floor_instead_of_capturing_a_new_one() {
        let (wing, commands) = WingService::recording();
        let mut app = test_app_with_wing(wing);
        app.settings.measurement_source = MeasurementSource::WingNetwork;
        app.rta_frame = Some(rta_band_frame(1));
        app.rta_last_seen = Some(Instant::now());
        app.begin_auto_tune();
        let run_id = app.auto_run.as_ref().expect("automatic run").id;
        let previous = OscillatorState {
            index: 1,
            mode: "PINK".into(),
            frequency_hz: 1_000.0,
            level_db: -20.0,
            muted: true,
            channel_mode: "MAIN".into(),
        };
        app.on_wing_event(WingEvent::AutoPrepared {
            run_id,
            result: Ok((measurement_rta(), measurement_rta(), -10.0, previous)),
        });
        app.rta_frame = Some(floor_rta_frame(1));
        app.rta_last_seen = Some(Instant::now());
        for seq in 1..=50u64 {
            app.on_rta_frame(floor_rta_frame(seq));
            if !matches!(app.measure_state, MeasureState::PreFloorCapturing { .. }) {
                break;
            }
        }
        let stored = app
            .noise_floor
            .as_ref()
            .expect("the opening floor is stored");
        assert_eq!(stored.context.path.preamp_gain_db, -10.0);
        let level_before = stored.floor.level_dbfs;
        let _: Vec<_> = commands.try_iter().collect();

        // The gain phase moves the preamp while the test tone is running.
        app.input_gain = Some(-7.0);
        app.begin_pre_measurement_floor();

        assert!(
            matches!(app.measure_state, MeasureState::AwaitingSignal { .. }),
            "the pass continues on the stored floor"
        );
        let rescaled = app.noise_floor.as_ref().expect("the floor is kept");
        assert_eq!(rescaled.context.path.preamp_gain_db, -7.0);
        assert!(
            (rescaled.floor.level_dbfs - (level_before + 3.0)).abs() < 1e-9,
            "the floor follows the preamp gain"
        );
        assert_eq!(
            rescaled.rescaled_from_gain_db,
            Some(-10.0),
            "the measurement records the gain the floor was captured at"
        );
        let sent: Vec<_> = commands.try_iter().collect();
        assert!(
            !sent
                .iter()
                .any(|command| matches!(command, WingCommand::StopOscillator(_))),
            "the test tone must keep running across a gain change"
        );
    }

    #[test]
    fn a_floor_that_would_clip_at_the_new_gain_is_captured_fresh() {
        let (wing, commands) = WingService::recording();
        let mut app = test_app_with_wing(wing);
        app.settings.measurement_source = MeasurementSource::WingNetwork;
        app.rta_frame = Some(rta_band_frame(1));
        app.rta_last_seen = Some(Instant::now());
        app.begin_auto_tune();
        let run_id = app.auto_run.as_ref().expect("automatic run").id;
        let previous = OscillatorState {
            index: 1,
            mode: "PINK".into(),
            frequency_hz: 1_000.0,
            level_db: -20.0,
            muted: true,
            channel_mode: "MAIN".into(),
        };
        app.on_wing_event(WingEvent::AutoPrepared {
            run_id,
            result: Ok((measurement_rta(), measurement_rta(), -10.0, previous)),
        });
        app.rta_frame = Some(floor_rta_frame(1));
        app.rta_last_seen = Some(Instant::now());
        for seq in 1..=50u64 {
            app.on_rta_frame(floor_rta_frame(seq));
            if !matches!(app.measure_state, MeasureState::PreFloorCapturing { .. }) {
                break;
            }
        }
        // A floor this hot would cross full scale once the preamp is raised.
        app.noise_floor
            .as_mut()
            .expect("the opening floor is stored")
            .floor
            .level_dbfs = -1.0;
        let _: Vec<_> = commands.try_iter().collect();

        app.input_gain = Some(-7.0);
        app.begin_pre_measurement_floor();

        assert!(
            matches!(app.measure_state, MeasureState::PreFloorCapturing { .. }),
            "a rescaled floor must not exceed what the console can measure"
        );
        let sent: Vec<_> = commands.try_iter().collect();
        assert!(
            sent.iter()
                .any(|command| matches!(command, WingCommand::StopOscillator(_))),
            "the clipping floor falls back to a fresh signal-off capture"
        );
    }

    #[test]
    fn a_rescaled_floor_note_reaches_the_measurement_quality() {
        let mut app = test_app();
        capture_floor(&mut app);
        capture_usb_position(&mut app);
        let mut result = app
            .measurement
            .as_ref()
            .expect("the position was measured")
            .clone();
        result.quality.noise_floor_note = None;
        let gain = app.input_gain.expect("the preamp gain is known");
        app.noise_floor
            .as_mut()
            .expect("the floor is stored")
            .rescaled_from_gain_db = Some(gain - 3.0);

        app.apply_noise_floor(&mut result);

        let note = result
            .quality
            .noise_floor_note
            .clone()
            .expect("the carried floor is recorded on the measurement");
        assert!(note.contains("rescaled from"), "{note}");
        let json = serde_json::to_string(&result.quality).expect("quality serialises");
        assert!(
            json.contains("noise_floor_note"),
            "the saved measurement carries the note: {json}"
        );
    }

    #[test]
    fn a_rescaled_floor_note_names_both_gains() {
        let note = rescaled_floor_note(-10.0, -7.0);
        assert!(note.contains("-10.0 dB"), "{note}");
        assert!(note.contains("-7.0 dB"), "{note}");
        assert!(note.contains("+3.0 dB"), "{note}");
    }

    #[test]
    fn a_failed_floor_frame_restores_the_previous_rta() {
        let (wing, commands) = WingService::recording();
        let mut app = test_app_with_wing(wing);
        app.begin_noise_floor();
        assert!(matches!(
            app.measure_state,
            MeasureState::FloorCapturing { .. }
        ));
        let previous = RtaConfig {
            source: 5,
            tap: "MAIN".into(),
            detector: "SLOW".into(),
            auto_gain: 1,
            decay: "FAST".into(),
        };
        app.floor_rta_before = Some(previous.clone());
        let mut frame = test_floor_frame(-80.0, 1);
        frame.weighting = Weighting::A;
        app.on_audio_frame(frame, 0.05);
        assert!(!app.measure_state.active());
        assert!(
            app.floor_rta_before.is_none(),
            "a failed floor capture must queue the previous RTA restore"
        );
        let (message, error) = app.toast.clone().expect("the failure is reported");
        assert!(error);
        assert!(message.contains("Noise-floor capture failed"), "{message}");
        let sent: Vec<_> = commands.try_iter().collect();
        let labels: Vec<&str> = sent
            .iter()
            .map(|command| match command {
                WingCommand::EnableWrites(true) => "on",
                WingCommand::EnableWrites(false) => "off",
                WingCommand::RestoreRta(_) => "restore",
                WingCommand::StopOscillator(_) => "stop",
                WingCommand::PrepareNoiseFloor { .. } => "prepare",
                WingCommand::SetInputGain { .. } => "gain",
                _ => "other",
            })
            .collect();
        assert!(sent.len() >= 3, "commands: {labels:?}");
        let last_three = &sent[sent.len() - 3..];
        assert!(
            matches!(last_three[0], WingCommand::EnableWrites(true)),
            "commands: {labels:?}"
        );
        assert!(
            matches!(&last_three[1], WingCommand::RestoreRta(config) if config == &previous),
            "commands: {labels:?}"
        );
        assert!(
            matches!(last_three[2], WingCommand::EnableWrites(false)),
            "the restore window must close after the RTA is restored: {labels:?}"
        );
    }

    fn test_icon() -> egui::TextureHandle {
        egui::Context::default().load_texture(
            "test-icon",
            egui::ColorImage::from_rgba_unmultiplied([1, 1], &[0, 0, 0, 0]),
            egui::TextureOptions::LINEAR,
        )
    }

    #[test]
    fn restart_with_a_pending_journal_saves_one_snapshot_and_writes_nothing() {
        let root = std::env::temp_dir().join(format!(
            "wing-autoeq-restart-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let storage = Storage::open(&root).expect("temp storage");
        let mut before = GeqState::default();
        before.gains_db[5] = -3.5;
        let mut proposed = before.clone();
        proposed.gains_db[5] = -6.0;
        let pending = PendingApply::new(
            2,
            before.clone(),
            proposed,
            Some(Destination::new(StripKind::Bus, 1)),
            InsertPoint::Post,
            "Before AutoEQ apply",
        );
        storage.save_pending_apply(&pending).expect("journal");

        // A fresh launch finds the journal left by a killed apply.
        let (wing, commands) = WingService::recording();
        let app = AutoEqApp::base(
            Some(storage),
            AppSettings::default(),
            false,
            None,
            AudioService::disconnected(),
            wing,
            test_icon(),
        );
        assert!(
            app.pending_apply_recovery.is_none(),
            "the journal was settled at startup"
        );
        let (message, is_error) = app.toast.clone().expect("startup message");
        assert!(!is_error, "{message}");
        assert!(message.contains("recovery snapshot"), "{message}");
        assert!(
            commands.try_recv().is_err(),
            "startup must not send a console command"
        );

        let reopened = Storage::open(&root).expect("reopened storage");
        let snapshots = reopened.list_snapshots().expect("history");
        assert_eq!(snapshots.len(), 1);
        assert_eq!(snapshots[0].state.gains_db[5], before.gains_db[5]);
        assert!(snapshots[0].note.starts_with("Recovery:"));
        assert!(reopened.load_pending_apply().unwrap().is_none());

        // A second launch must not duplicate the recovery snapshot.
        let (wing, _commands) = WingService::recording();
        let _second = AutoEqApp::base(
            Some(reopened),
            AppSettings::default(),
            false,
            None,
            AudioService::disconnected(),
            wing,
            test_icon(),
        );
        let after_restart = Storage::open(&root).expect("reopened storage");
        assert_eq!(after_restart.list_snapshots().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_apply_with_no_reply_is_reported_as_unknown_and_stays_open() {
        let mut app = test_app();
        app.awaiting_apply = true;
        app.apply_started = Some(Instant::now() - Duration::from_secs(91));

        app.enforce_apply_timeout();

        assert!(app.apply_timeout_reported);
        assert!(
            app.awaiting_apply,
            "the transaction stays open while a write may still be in flight"
        );
        let (message, is_error) = app.toast.clone().expect("warning toast");
        assert!(is_error);
        assert!(message.contains("outcome is unknown"), "{message}");
        // The warning is reported once; later frames do not repeat it.
        app.enforce_apply_timeout();
        assert!(app.awaiting_apply);
    }
}
