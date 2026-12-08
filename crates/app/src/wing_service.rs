//! WING worker. All console I/O happens here so a slow or silent console can
//! never freeze the UI. Every mutating command is explicit; the controller's
//! write gate is enabled only after the user confirms an action.

// The worker tests sit beside the state machine they exercise; moving them to
// the bottom of this file would separate the assertions from their helpers.
#![allow(clippy::items_after_test_module)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use audio_engine::{weighted_band_offset_db, Weighting};
use geq::GeqState;
use storage::PairSide;
use wing_controller::{
    ConsoleIdentity, Destination, DiscoveredConsole, GeqSlot, GeqWriteReceipt, InsertInfo,
    InsertPoint, IsolationSnapshot, LibwingTransport, OscillatorState, RtaConfig, RtaFrame,
    StripInfo, WingController, WingError, WingTransport, INPUT_GAIN_TOLERANCE_DB,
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
    /// Raw WING RTA bands captured with the noise steered left and right.
    /// Keeping the bands lets the center-seat check compare the two sides'
    /// frequency response, not just their broadband level.
    pub left_bands_db: Vec<f64>,
    pub right_bands_db: Vec<f64>,
    /// A- and C-weighted level of each side, from the same captured bands.
    /// A-weighted level is how loud the side sounds; C-weighted level keeps
    /// the low end flat. `None` when the capture carried no usable bands.
    pub left_dba_db: Option<f64>,
    pub left_dbc_db: Option<f64>,
    pub right_dba_db: Option<f64>,
    pub right_dbc_db: Option<f64>,
    /// Signal-off broadband level of the room, captured through the same input,
    /// preamp and RTA setup just before the tone starts. `None` when that
    /// capture failed; the comparison then falls back to the raw levels.
    pub noise_floor_db: Option<f64>,
    /// How far each side's signal sat above that floor, with the noise power
    /// removed. This is the signal the microphone actually picked up from that
    /// speaker, so comparing the two is the volume difference between them.
    pub left_snr_db: Option<f64>,
    pub right_snr_db: Option<f64>,
    /// GEQ snapshots read after the sweep when the match is part of the
    /// stereo workflow. Their trims are the level controls this pass adjusts.
    pub left_geq: Option<GeqState>,
    pub right_geq: Option<GeqState>,
    /// Exact effects that produced the two sides during this sweep. A
    /// confirmation must have run through the same bindings, otherwise the
    /// saved trim cannot be the one being verified.
    pub left_binding: Option<SideBinding>,
    pub right_binding: Option<SideBinding>,
    /// WING RTA input channel used for the sweep. A confirmation must use the
    /// same input or its level comparison is meaningless.
    pub rta_channel: Option<u8>,
    /// Verified WING preamp gain used for the sweep. The app may adjust it once
    /// during a baseline sweep, then holds this value for the confirmation.
    pub input_gain_db: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrimMatchKind {
    LowerLouder,
    RaiseQuieter,
}

impl TrimMatchKind {
    pub fn verb(self) -> &'static str {
        match self {
            Self::LowerLouder => "lower",
            Self::RaiseQuieter => "raise",
        }
    }

    pub fn verb_cap(self) -> &'static str {
        match self {
            Self::LowerLouder => "Lower",
            Self::RaiseQuieter => "Raise",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SideBinding {
    pub slot: u8,
    pub destination: Destination,
    pub point: InsertPoint,
}

/// One reviewed per-side GEQ trim move. The expected GEQ state makes the
/// worker refuse if the console changed after the center measurement.
#[derive(Clone, Debug, PartialEq)]
pub struct PairTrimPlan {
    pub side: PairSide,
    pub kind: TrimMatchKind,
    pub delta_db: f64,
    pub current_trim_db: f64,
    pub new_trim_db: f64,
    pub before_level_db: f64,
    pub predicted_level_db: f64,
    pub target_level_db: f64,
    pub slot: u8,
    pub destination: Destination,
    pub point: InsertPoint,
    pub expected_geq: GeqState,
    pub recommended: bool,
}

impl PairTrimPlan {
    pub fn residual_db(&self) -> f64 {
        self.predicted_level_db - self.target_level_db
    }
}

const PAIR_TRIM_MIN_DB: f64 = -15.0;
const PAIR_TRIM_MAX_DB: f64 = 15.0;
pub const PAIR_LEVEL_TOLERANCE_DB: f64 = 0.75;
pub const RESPONSE_AVG_TOLERANCE_DB: f64 = 1.5;
pub const RESPONSE_WORST_TOLERANCE_DB: f64 = 4.0;
const MIN_CENTER_LEVEL_DBFS: f64 = -60.0;
const MAX_CENTER_LEVEL_SPREAD_DB: f64 = 8.0;
pub(crate) const GAIN_TARGET_DB: f64 = -17.0;
pub(crate) const GAIN_WINDOW_LOW_DB: f64 = -26.0;
pub(crate) const GAIN_WINDOW_HIGH_DB: f64 = -8.0;
pub(crate) const GAIN_MIN_DB: f64 = -3.0;
pub(crate) const GAIN_MAX_DB: f64 = 45.5;

fn quantize_pair_trim(trim_db: f64) -> f64 {
    ((trim_db * 4.0).round() / 4.0).clamp(PAIR_TRIM_MIN_DB, PAIR_TRIM_MAX_DB)
}

/// Pick a new preamp gain only when the *common* level is outside the healthy
/// window. A single quiet side is a balance problem for the trim step, not a
/// reason to raise gain and risk clipping the louder side.
fn desired_input_gain(current_gain_db: f64, min_level_db: f64, max_level_db: f64) -> Option<f64> {
    if !current_gain_db.is_finite() || !min_level_db.is_finite() || !max_level_db.is_finite() {
        return None;
    }
    let delta = if max_level_db < GAIN_WINDOW_LOW_DB {
        (GAIN_TARGET_DB - max_level_db).clamp(0.5, 18.0)
    } else if min_level_db > GAIN_WINDOW_HIGH_DB {
        (GAIN_TARGET_DB - min_level_db).clamp(-18.0, -0.5)
    } else {
        return None;
    };
    let desired = (((current_gain_db + delta) * 2.0).round() / 2.0).clamp(GAIN_MIN_DB, GAIN_MAX_DB);
    ((desired - current_gain_db).abs() >= 0.5).then_some(desired)
}

fn plan_for_side(
    result: &BalanceResult,
    side: PairSide,
    binding: SideBinding,
    state: &GeqState,
    kind: TrimMatchKind,
    delta_db: f64,
) -> PairTrimPlan {
    let current_trim_db = state.trim_db;
    let new_trim_db = quantize_pair_trim(current_trim_db + delta_db);
    let actual_delta = new_trim_db - current_trim_db;
    let before_level_db = result.signal_level_db(side);
    PairTrimPlan {
        side,
        kind,
        delta_db: actual_delta,
        current_trim_db,
        new_trim_db,
        before_level_db,
        predicted_level_db: before_level_db + actual_delta,
        target_level_db: result.signal_level_db(match side {
            PairSide::Left => PairSide::Right,
            PairSide::Right => PairSide::Left,
        }),
        slot: binding.slot,
        destination: binding.destination,
        point: binding.point,
        expected_geq: state.clone(),
        recommended: false,
    }
}

/// Build both ways to match the two measured levels and mark the safer one as
/// recommended. Lowering the louder side is preferred because it cannot add
/// headroom pressure; raising the quieter side is the alternative when the
/// louder side is already at the bottom of its trim range.
pub fn pair_trim_plans(
    result: &BalanceResult,
    left: SideBinding,
    right: SideBinding,
) -> (Option<PairTrimPlan>, Option<PairTrimPlan>) {
    let (Some(left_geq), Some(right_geq)) = (&result.left_geq, &result.right_geq) else {
        return (None, None);
    };
    if !result.left_db.is_finite()
        || !result.right_db.is_finite()
        || !left_geq.trim_db.is_finite()
        || !right_geq.trim_db.is_finite()
    {
        return (None, None);
    }
    let difference = result.right_db - result.left_db;
    if difference.abs() <= PAIR_LEVEL_TOLERANCE_DB {
        return (None, None);
    }
    let louder = if difference > 0.0 {
        PairSide::Right
    } else {
        PairSide::Left
    };
    let quieter = match louder {
        PairSide::Left => PairSide::Right,
        PairSide::Right => PairSide::Left,
    };
    let louder_state = match louder {
        PairSide::Left => left_geq,
        PairSide::Right => right_geq,
    };
    let quieter_state = match quieter {
        PairSide::Left => left_geq,
        PairSide::Right => right_geq,
    };
    let louder_binding = match louder {
        PairSide::Left => left,
        PairSide::Right => right,
    };
    let quieter_binding = match quieter {
        PairSide::Left => left,
        PairSide::Right => right,
    };

    let mut lower = plan_for_side(
        result,
        louder,
        louder_binding,
        louder_state,
        TrimMatchKind::LowerLouder,
        -difference.abs(),
    );
    let mut raise = plan_for_side(
        result,
        quieter,
        quieter_binding,
        quieter_state,
        TrimMatchKind::RaiseQuieter,
        difference.abs(),
    );

    let lower_moves = lower.delta_db.abs() >= 0.125;
    let raise_moves = raise.delta_db.abs() >= 0.125;
    let lower_exact = lower.residual_db().abs() <= 0.25;
    let raise_exact = raise.residual_db().abs() <= 0.25;
    let recommend_lower = if lower_moves && raise_moves {
        if lower_exact != raise_exact {
            lower_exact
        } else {
            // Both reach the target, or both hit a stop. Prefer the smaller
            // residual, and keep lowering on a tie: it adds no headroom.
            (lower.residual_db().abs() - raise.residual_db().abs()).abs() < 0.01
                || lower.residual_db().abs() < raise.residual_db().abs()
        }
    } else {
        lower_moves
    };
    lower.recommended = lower_moves && recommend_lower;
    raise.recommended = raise_moves && !recommend_lower;
    (lower_moves.then_some(lower), raise_moves.then_some(raise))
}

impl BalanceResult {
    /// Broadband level of one side with the room noise removed. Falls back to
    /// the measured level when no floor was captured, so an old result still
    /// compares the way it did before.
    pub fn signal_level_db(&self, side: PairSide) -> f64 {
        let (level, snr) = match side {
            PairSide::Left => (self.left_db, self.left_snr_db),
            PairSide::Right => (self.right_db, self.right_snr_db),
        };
        match (self.noise_floor_db, snr) {
            (Some(floor), Some(snr)) => floor + snr,
            _ => level,
        }
    }

    /// True when both sides were measured against a floor, i.e. the difference
    /// below is a signal difference rather than a raw level difference.
    pub fn noise_removed(&self) -> bool {
        self.noise_floor_db.is_some() && self.left_snr_db.is_some() && self.right_snr_db.is_some()
    }

    pub fn difference_db(&self) -> f64 {
        self.signal_level_db(PairSide::Right) - self.signal_level_db(PairSide::Left)
    }

    /// Compare the two sides over the speech/music band. The WING's 120 raw
    /// bands are 1/12-octave apart; a three-band average keeps a single noisy
    /// bin from dominating the summary.
    pub fn response_match(&self) -> Option<ResponseMatch> {
        let count = self.left_bands_db.len().min(self.right_bands_db.len());
        if count < 3 {
            return None;
        }
        let mut sum = 0.0;
        let mut worst = 0.0f64;
        let mut worst_hz = 0.0;
        let mut compared = 0usize;
        for index in 1..count - 1 {
            let frequency_hz = 20.0 * 2f64.powf(index as f64 / 12.0);
            if !(100.0..=10_000.0).contains(&frequency_hz) {
                continue;
            }
            let left = (self.left_bands_db[index - 1]
                + self.left_bands_db[index]
                + self.left_bands_db[index + 1])
                / 3.0;
            let right = (self.right_bands_db[index - 1]
                + self.right_bands_db[index]
                + self.right_bands_db[index + 1])
                / 3.0;
            if !left.is_finite() || !right.is_finite() {
                continue;
            }
            let difference = (left - right).abs();
            sum += difference;
            compared += 1;
            if difference > worst {
                worst = difference;
                worst_hz = frequency_hz;
            }
        }
        (compared > 0).then_some(ResponseMatch {
            average_abs_db: sum / compared as f64,
            worst_abs_db: worst,
            worst_frequency_hz: worst_hz,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResponseMatch {
    pub average_abs_db: f64,
    pub worst_abs_db: f64,
    pub worst_frequency_hz: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MatchCheck {
    pub baseline_difference_db: f64,
    pub after_difference_db: f64,
    pub level_pass: bool,
    pub after_response: ResponseMatch,
    pub response_pass: bool,
    pub passed: bool,
}

/// Compare the confirmation sweep with the sweep that was used to plan the
/// trim. Level is the value being corrected; response is verified because a
/// level trim must not disguise an EQ mismatch.
pub fn match_check(
    baseline: &BalanceResult,
    after: &BalanceResult,
    applied: Option<&PairTrimPlan>,
) -> Option<MatchCheck> {
    if baseline.channels != after.channels
        || baseline.rta_channel != after.rta_channel
        || baseline.left_binding != after.left_binding
        || baseline.right_binding != after.right_binding
        || (baseline.main_balance_db - after.main_balance_db).abs() > 0.11
    {
        return None;
    }
    match (baseline.input_gain_db, after.input_gain_db) {
        (Some(before), Some(after)) if (before - after).abs() <= 0.26 => {}
        (None, None) => {}
        _ => return None,
    }
    if let Some(plan) = applied {
        if !trim_confirmation_matches(baseline, after, plan) {
            return None;
        }
    }
    let after_response = after.response_match()?;
    let baseline_difference_db = baseline.difference_db();
    let after_difference_db = after.difference_db();
    if !baseline_difference_db.is_finite() || !after_difference_db.is_finite() {
        return None;
    }
    let level_pass = after_difference_db.abs() <= PAIR_LEVEL_TOLERANCE_DB;
    let response_pass = after_response.average_abs_db <= RESPONSE_AVG_TOLERANCE_DB
        && after_response.worst_abs_db <= RESPONSE_WORST_TOLERANCE_DB;
    Some(MatchCheck {
        baseline_difference_db,
        after_difference_db,
        level_pass,
        after_response,
        response_pass,
        passed: level_pass && response_pass,
    })
}

/// Prove that the confirmation ran through the same effect and that the trim
/// that was written is still the one on the console. Bands must be unchanged:
/// a room-EQ write between the trim and its confirmation invalidates the test.
fn trim_confirmation_matches(
    baseline: &BalanceResult,
    after: &BalanceResult,
    plan: &PairTrimPlan,
) -> bool {
    let (Some(before_gain), Some(after_gain)) = (baseline.input_gain_db, after.input_gain_db)
    else {
        return false;
    };
    if (before_gain - after_gain).abs() > 0.26 {
        return false;
    }
    let (before_side, after_side, before_other, after_other, after_binding) = match plan.side {
        PairSide::Left => (
            baseline.left_geq.as_ref(),
            after.left_geq.as_ref(),
            baseline.right_geq.as_ref(),
            after.right_geq.as_ref(),
            after.left_binding,
        ),
        PairSide::Right => (
            baseline.right_geq.as_ref(),
            after.right_geq.as_ref(),
            baseline.left_geq.as_ref(),
            after.left_geq.as_ref(),
            after.right_binding,
        ),
    };
    let (Some(before_side), Some(after_side), Some(before_other), Some(after_other)) =
        (before_side, after_side, before_other, after_other)
    else {
        return false;
    };
    if after_binding
        != Some(SideBinding {
            slot: plan.slot,
            destination: plan.destination,
            point: plan.point,
        })
    {
        return false;
    }
    if (after_side.trim_db - plan.new_trim_db).abs() > 0.13 {
        return false;
    }
    same_geq_shape(before_side, after_side) && same_geq_shape(before_other, after_other)
}

fn same_geq_shape(before: &GeqState, after: &GeqState) -> bool {
    before.kind == after.kind
        && before
            .gains_db
            .iter()
            .zip(&after.gains_db)
            .all(|(left, right)| (left - right).abs() <= 0.13)
}

pub enum WingCommand {
    Scan,
    Connect(String),
    /// Restore the console state captured for the active/inactive measurement
    /// before closing the session. The worker also falls back to the snapshot
    /// it captured while preparing an automatic run.
    Disconnect {
        rta: Option<RtaConfig>,
        input_gain: Option<(u8, f64)>,
    },
    CheckConnection,
    RefreshInventory,
    ListGeqSlots,
    ReadGeq {
        slot: u8,
        destination: Destination,
    },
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
    /// One correlated cleanup transaction for an automatic run. The worker
    /// mutes, restores the preamp/oscillator/RTA, and returns a single ack so
    /// an older gain or RTA event cannot satisfy this run's restore.
    RestoreAutoState {
        token: u64,
        index: u8,
        rta: Option<RtaConfig>,
        input_gain: Option<(u8, f64)>,
        oscillator: Option<OscillatorConfig>,
    },
    PrepareAuto {
        run_id: u64,
        slot: u8,
        point: InsertPoint,
        rta_channel: u8,
        oscillator: OscillatorConfig,
        /// The GEQ target. The worker verifies it, then isolates it (mutes every
        /// other input and output) before the run's opening signal-off floor,
        /// so that floor is captured under the same conditions as the passes.
        destination: Destination,
    },
    RunBalance {
        channels: Vec<u8>,
        oscillator: OscillatorConfig,
        seconds: f64,
        /// Optional per-side effects. When both are present the worker reads
        /// their states before and after the sweep so the app can plan a
        /// per-side trim from a stable console state and later prove the
        /// confirmation ran through the same effects.
        left_binding: Option<SideBinding>,
        right_binding: Option<SideBinding>,
        /// WING input carrying the reference mic; the worker may normalize its
        /// preamp when needed for the sweep.
        input_channel: u8,
        /// When set, the sweep must use exactly this gain (used by the
        /// confirmation so the level comparison is valid). When absent the
        /// worker may adjust the preamp once to a healthier level.
        expected_input_gain: Option<f64>,
        /// The WING RTA input to configure for the sweep. The worker saves and
        /// restores the console RTA configuration around the measurement.
        rta_channel: Option<u8>,
    },
    SetGeqTrim {
        side: PairSide,
        slot: u8,
        expected: GeqState,
        trim_db: f64,
        destination: Destination,
        point: InsertPoint,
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
        input_channel: u8,
    },
    /// Point the console RTA at the measurement input without starting the
    /// oscillator, so a signal-off noise floor can be captured through the same
    /// path as the measurement.
    PrepareNoiseFloor {
        rta_channel: Option<u8>,
        input_channel: u8,
    },
    /// Put back the channel mutes captured when a measurement isolated the
    /// speaker under test.
    RestoreIsolation,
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
    /// A disconnect completed, but the console could not be fully restored.
    /// Kept separate from `Error` so the subsequent `Disconnected` event cannot
    /// overwrite the warning with an optimistic success toast.
    DisconnectWarning(String),
    Inventory(Vec<StripInfo>),
    GeqSlots(Vec<GeqSlot>),
    GeqRead {
        slot: u8,
        destination: Destination,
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
    AutoStateRestored {
        token: u64,
        errors: Vec<String>,
    },
    AutoPrepared {
        run_id: u64,
        /// Previous RTA, verified measurement RTA, previous preamp gain, and
        /// the oscillator state that must be put back when the run ends.
        result: Result<(RtaConfig, RtaConfig, f64, OscillatorState), String>,
    },
    /// Sent after the center sweep repoints the console RTA and before the
    /// test noise starts. The app keeps this so a lost connection can restore
    /// the console RTA configuration on reconnect.
    BalancePrepared {
        previous_rta: Option<RtaConfig>,
    },
    /// Pre-change preamp gain for reconnect restoration.
    BalanceGainPrepared {
        previous_gain: Option<f64>,
    },
    /// Result of the worker's own RTA cleanup after a center sweep. True lets
    /// the app drop its reconnect copy; false keeps it for recovery.
    BalanceRtaRestored(bool),
    BalanceGainRestored(bool),
    /// Boxed because the result carries both spectra, the GEQ snapshots and
    /// the noise readings, and every other event is much smaller.
    BalanceMeasured(Result<Box<BalanceResult>, String>),
    GeqTrimApplied {
        side: PairSide,
        result: Result<GeqState, String>,
    },
    IsolationRestored(Result<(), String>),
    MainBalance(Result<f64, String>),
    MeasurementPrepared {
        slot: u8,
        /// Boxed: a GEQ snapshot is the largest payload in this enum, and the
        /// event is sent while the console is isolated, so keeping the enum
        /// small keeps every other event cheap to move.
        geq: Box<GeqState>,
        oscillator: OscillatorState,
        routed_channels: Vec<u8>,
        rta_previous: Option<RtaConfig>,
        /// The RTA configuration the worker wrote and verified for this
        /// measurement, not the previous one. The app records it in the spatial
        /// context so a position from a different measurement path is refused.
        rta_measurement: Option<RtaConfig>,
        input_gain: f64,
    },
    NoiseFloorPrepared {
        result: Result<NoiseFloorPrepared, String>,
    },
    GeqApplied {
        kind: GeqWriteKind,
        receipt: Box<Result<GeqWriteReceipt, String>>,
    },
    ShutdownComplete,
    Error(String),
}

/// Previous RTA, verified measurement RTA, and the preamp gain read while
/// preparing a signal-off noise-floor capture.
pub(crate) type NoiseFloorPrepared = (Option<RtaConfig>, Option<RtaConfig>, f64);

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
impl WingService {
    /// A handle with no console worker. Commands are queued to a closed channel
    /// and discarded so app-level tests can drive the UI state machines without
    /// a connected WING.
    pub(crate) fn disconnected() -> Self {
        let (tx, _commands) = channel();
        let (_events, rx) = channel();
        Self {
            tx,
            rx,
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    /// A handle that records every command sent to the (absent) console worker,
    /// so tests can assert what would have reached the console.
    pub(crate) fn recording() -> (Self, std::sync::mpsc::Receiver<WingCommand>) {
        let (tx, commands) = channel();
        let (_events, rx) = channel();
        (
            Self {
                tx,
                rx,
                cancel: Arc::new(AtomicBool::new(false)),
            },
            commands,
        )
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

    fn balance(left: Vec<f64>, right: Vec<f64>) -> BalanceResult {
        let (left_dba_db, left_dbc_db) = weighted_side_levels(-30.0, &left);
        let (right_dba_db, right_dbc_db) = weighted_side_levels(-28.0, &right);
        BalanceResult {
            left_db: -30.0,
            right_db: -28.0,
            channels: vec![1],
            main_balance_db: 0.0,
            left_bands_db: left,
            right_bands_db: right,
            left_dba_db,
            left_dbc_db,
            right_dba_db,
            right_dbc_db,
            noise_floor_db: None,
            left_snr_db: None,
            right_snr_db: None,
            left_geq: None,
            right_geq: None,
            left_binding: None,
            right_binding: None,
            rta_channel: Some(1),
            input_gain_db: None,
        }
    }

    fn bindings() -> (SideBinding, SideBinding) {
        (
            SideBinding {
                slot: 9,
                destination: Destination::new(wing_controller::StripKind::Bus, 1),
                point: InsertPoint::Post,
            },
            SideBinding {
                slot: 10,
                destination: Destination::new(wing_controller::StripKind::Bus, 2),
                point: InsertPoint::Post,
            },
        )
    }

    fn matched_balance(
        left_db: f64,
        right_db: f64,
        left_trim: f64,
        right_trim: f64,
    ) -> BalanceResult {
        let mut left = GeqState::flat(geq::GeqType::Standard);
        let mut right = GeqState::flat(geq::GeqType::Standard);
        left.trim_db = left_trim;
        right.trim_db = right_trim;
        BalanceResult {
            left_db,
            right_db,
            left_bands_db: vec![-60.0; 120],
            right_bands_db: vec![-60.0; 120],
            left_geq: Some(left),
            right_geq: Some(right),
            input_gain_db: Some(0.0),
            ..balance(vec![-60.0; 120], vec![-60.0; 120])
        }
    }

    #[test]
    fn a_side_only_a_little_above_the_noise_has_a_corrected_level() {
        // A measured level of exactly twice the floor power is 3.01 dB above
        // it, and the signal power left after removing the floor is the floor
        // itself, so the noise-removed level equals the floor.
        let level_db = -60.0 + 10.0 * 2f64.log10();
        let snr = signal_to_noise_db(level_db, -60.0).expect("level above floor");
        assert!(snr.abs() < 1e-9, "SNR reads {snr}");
        assert!(((-60.0 + snr) + 60.0).abs() < 1e-9);
    }

    #[test]
    fn removing_the_floor_widens_a_small_difference() {
        // -57 and -56 dBFS over a -60 dBFS floor: total powers are 2 and 2.51
        // times the floor, so the signal powers are 1 and 1.51 times it. The
        // true level difference is 1.81 dB, larger than the 1 dB the raw
        // levels show: the floor hid part of the gap.
        let left = signal_to_noise_db(-57.0, -60.0).expect("left above floor");
        let right = signal_to_noise_db(-56.0, -60.0).expect("right above floor");
        let corrected = (right + -60.0) - (left + -60.0);
        assert!(corrected > 1.7 && corrected < 1.95, "corrected {corrected}");
    }

    #[test]
    fn a_signal_at_or_below_the_floor_has_no_ratio() {
        assert_eq!(signal_to_noise_db(-60.0, -60.0), None);
        assert_eq!(signal_to_noise_db(-65.0, -60.0), None);
    }

    #[test]
    fn a_side_below_the_snr_block_is_refused() {
        assert!(validate_side_snr("left", Some(3.0)).is_err());
        assert!(validate_side_snr("left", None).is_err());
        assert!(validate_side_snr("left", Some(measurement::SNR_BLOCK_DB + 0.1)).is_ok());
    }

    #[test]
    fn side_level_validation_rejects_a_noise_floor_capture() {
        assert!(validate_side_level(-80.0, 1.0).is_err());
        assert!(validate_side_level(-65.0, 1.0).is_err());
        assert!(validate_side_level(-30.0, 1.0).is_ok());
    }

    #[test]
    fn side_level_validation_rejects_an_unstable_capture() {
        assert!(validate_side_level(-30.0, 9.0).is_err());
        assert!(validate_side_level(-30.0, 6.0).is_ok());
    }

    #[test]
    fn center_sweep_ignores_frames_from_another_rta_channel() {
        assert!(rta_frame_channel_matches(3, Some(3)));
        assert!(!rta_frame_channel_matches(2, Some(3)));
    }

    #[test]
    fn gain_moves_only_when_both_sides_are_outside_the_window() {
        assert_eq!(desired_input_gain(0.0, -70.0, -68.0), Some(18.0));
        assert_eq!(desired_input_gain(0.0, -30.0, -27.0), Some(10.0));
        assert_eq!(desired_input_gain(0.0, -5.0, -3.0), Some(-3.0));
        assert_eq!(desired_input_gain(0.0, -70.0, -20.0), None);
        assert_eq!(desired_input_gain(45.5, -70.0, -68.0), None);
    }

    #[test]
    fn trim_plan_prefers_lowering_the_louder_side() {
        let result = matched_balance(-30.0, -27.0, 0.0, 0.0);
        let (left, right) = bindings();
        let (lower, raise) = pair_trim_plans(&result, left, right);
        let lower = lower.expect("lower plan");
        assert_eq!(lower.side, PairSide::Right);
        assert_eq!(lower.kind, TrimMatchKind::LowerLouder);
        assert!((lower.delta_db + 3.0).abs() < 1e-9);
        assert!((lower.new_trim_db + 3.0).abs() < 1e-9);
        assert!((lower.predicted_level_db + 30.0).abs() < 1e-9);
        assert!(lower.recommended);
        let raise = raise.expect("raise plan");
        assert_eq!(raise.side, PairSide::Left);
        assert!(!raise.recommended);
    }

    #[test]
    fn trim_plan_raises_when_the_louder_side_cannot_be_lowered() {
        let result = matched_balance(-30.0, -27.0, 0.0, -14.75);
        let (left, right) = bindings();
        let (lower, raise) = pair_trim_plans(&result, left, right);
        let lower = lower.expect("lower plan");
        assert!((lower.new_trim_db + 15.0).abs() < 1e-9);
        assert!(!lower.recommended);
        let raise = raise.expect("raise plan");
        assert!((raise.new_trim_db - 3.0).abs() < 1e-9);
        assert!(raise.recommended);
    }

    #[test]
    fn trim_plan_prefers_the_closer_match_when_both_hit_a_stop() {
        let result = matched_balance(-30.0, -27.0, 14.5, -14.75);
        let (left, right) = bindings();
        let (lower, raise) = pair_trim_plans(&result, left, right);
        let lower = lower.expect("lower plan");
        let raise = raise.expect("raise plan");
        assert!(raise.recommended);
        assert!(!lower.recommended);
        assert!(raise.residual_db().abs() < lower.residual_db().abs());
    }

    #[test]
    fn trim_plan_handles_a_louder_left_side() {
        let result = matched_balance(-27.0, -30.0, 0.0, 0.0);
        let (left, right) = bindings();
        let (lower, raise) = pair_trim_plans(&result, left, right);
        let lower = lower.expect("lower plan");
        assert_eq!(lower.side, PairSide::Left);
        assert!((lower.new_trim_db + 3.0).abs() < 1e-9);
        assert!(lower.recommended);
        let raise = raise.expect("raise plan");
        assert_eq!(raise.side, PairSide::Right);
    }

    #[test]
    fn trim_plan_ignores_a_small_level_difference() {
        let result = matched_balance(-30.0, -29.5, 0.0, 0.0);
        let (left, right) = bindings();
        assert!(pair_trim_plans(&result, left, right).0.is_none());
    }

    #[test]
    fn trim_plan_needs_both_geq_states() {
        let mut result = matched_balance(-30.0, -27.0, 0.0, 0.0);
        result.left_geq = None;
        let (left, right) = bindings();
        assert!(pair_trim_plans(&result, left, right).0.is_none());
    }

    #[test]
    fn confirmation_passes_when_level_and_response_match() {
        let before = matched_balance(-30.0, -27.0, 0.0, 0.0);
        let after = matched_balance(-27.1, -27.0, 0.0, -3.0);
        let check = match_check(&before, &after, None).expect("both spectra present");
        assert!(check.level_pass);
        assert!(check.response_pass);
        assert!(check.passed);
        assert!((check.after_difference_db - 0.1).abs() < 1e-9);
    }

    #[test]
    fn confirmation_rejects_a_different_measurement_channel_set() {
        let before = matched_balance(-30.0, -27.0, 0.0, 0.0);
        let mut after = matched_balance(-27.0, -27.0, 0.0, -3.0);
        after.channels = vec![2];
        assert!(match_check(&before, &after, None).is_none());
    }

    #[test]
    fn confirmation_rejects_a_different_rta_channel() {
        let before = matched_balance(-30.0, -27.0, 0.0, 0.0);
        let mut after = matched_balance(-27.0, -27.0, 0.0, -3.0);
        after.rta_channel = Some(2);
        assert!(match_check(&before, &after, None).is_none());
    }

    #[test]
    fn confirmation_validates_the_applied_trim_and_side_binding() {
        let (left, right) = bindings();
        let mut before = matched_balance(-30.0, -28.0, 0.0, 0.0);
        before.left_binding = Some(left);
        before.right_binding = Some(right);
        let (plan, _) = pair_trim_plans(&before, left, right);
        let plan = plan.expect("the louder right side should have a lower plan");

        let mut after = matched_balance(-29.0, -29.0, 0.0, plan.new_trim_db);
        after.left_binding = Some(left);
        after.right_binding = Some(right);
        let check = match_check(&before, &after, Some(&plan)).expect("trim is verified");
        assert!(check.level_pass);

        let mut wrong_trim = after.clone();
        wrong_trim.right_geq.as_mut().unwrap().trim_db += 0.5;
        assert!(match_check(&before, &wrong_trim, Some(&plan)).is_none());

        let mut wrong_side = after.clone();
        wrong_side.left_geq.as_mut().unwrap().gains_db[3] += 0.5;
        assert!(match_check(&before, &wrong_side, Some(&plan)).is_none());

        let mut wrong_shape = after.clone();
        wrong_shape.right_geq.as_mut().unwrap().gains_db[4] += 0.5;
        assert!(match_check(&before, &wrong_shape, Some(&plan)).is_none());

        let mut wrong_binding = after.clone();
        wrong_binding.right_binding = Some(SideBinding {
            slot: 10,
            destination: Destination::new(wing_controller::StripKind::Bus, 3),
            point: InsertPoint::Post,
        });
        assert!(match_check(&before, &wrong_binding, Some(&plan)).is_none());

        let mut wrong_gain = after;
        wrong_gain.input_gain_db = Some(before.input_gain_db.unwrap() + 1.0);
        assert!(match_check(&before, &wrong_gain, Some(&plan)).is_none());
    }

    #[test]
    fn confirmation_rejects_a_changed_main_balance() {
        let before = matched_balance(-30.0, -27.0, 0.0, 0.0);
        let mut after = matched_balance(-27.0, -27.0, 0.0, -3.0);
        after.main_balance_db = -1.0;
        assert!(match_check(&before, &after, None).is_none());
    }

    #[test]
    fn confirmation_rejects_a_level_that_is_still_off() {
        let before = matched_balance(-30.0, -27.0, 0.0, 0.0);
        let after = matched_balance(-29.0, -27.0, 0.0, -3.0);
        let check = match_check(&before, &after, None).expect("both spectra present");
        assert!(!check.level_pass);
        assert!(!check.passed);
    }

    #[test]
    fn confirmation_rejects_a_response_mismatch() {
        let before = matched_balance(-30.0, -27.0, 0.0, 0.0);
        let mut after = matched_balance(-27.0, -27.0, 0.0, -3.0);
        after.right_bands_db = vec![-50.0; 120];
        let check = match_check(&before, &after, None).expect("both spectra present");
        assert!(check.level_pass);
        assert!(!check.response_pass);
        assert!(!check.passed);
    }

    #[test]
    fn response_match_summarizes_the_audible_band() {
        let result = balance(vec![-60.0; 120], vec![-58.0; 120]);
        let matched = result.response_match().expect("full spectra compare");
        assert!((matched.average_abs_db - 2.0).abs() < 1e-9);
        assert!((matched.worst_abs_db - 2.0).abs() < 1e-9);
        assert!((100.0..=10_000.0).contains(&matched.worst_frequency_hz));
    }

    #[test]
    fn response_match_ignores_bands_outside_the_summary_range() {
        let mut left = vec![-60.0; 120];
        let mut right = vec![-60.0; 120];
        // Huge differences at the extremes must not dominate the match score.
        left[0] = -20.0;
        right[0] = -80.0;
        left[119] = -20.0;
        right[119] = -80.0;
        let matched = balance(left, right)
            .response_match()
            .expect("full spectra compare");
        assert!(matched.average_abs_db < 1e-9);
        assert!(matched.worst_abs_db < 1e-9);
    }

    #[test]
    fn response_match_needs_spectra() {
        assert!(balance(Vec::new(), Vec::new()).response_match().is_none());
    }

    #[test]
    fn preparing_an_automatic_run_configures_the_oscillator_without_starting_it() {
        use wing_controller::mock::MockTransport;

        let transport = MockTransport::standard();
        let mute = transport.node_id("/io/in/OSC/1/mute").expect("mute node");
        let mut controller = WingController::new(transport);
        controller.set_writes_enabled(true);
        controller
            .set_oscillator_muted(2, true)
            .expect("the unused oscillator is muted");
        let oscillator = OscillatorConfig {
            index: 1,
            mode: "PINK".into(),
            frequency_hz: 1_000.0,
            level_db: -20.0,
        };
        let mut isolation = None;
        prepare_auto(
            &mut controller,
            2,
            InsertPoint::Post,
            1,
            &oscillator,
            Destination::new(wing_controller::StripKind::Bus, 1),
            &mut isolation,
        )
        .expect("prepare the automatic run");

        assert!(
            isolation.is_some(),
            "the console is isolated before the signal-off floor"
        );
        let started = controller
            .transport_mut()
            .writes
            .iter()
            .any(|(id, _)| *id == mute);
        assert!(
            !started,
            "the automatic prepare must not unmute the test oscillator: the floor comes first"
        );
    }

    #[test]
    fn preparing_a_measurement_configures_the_oscillator_without_starting_it() {
        use wing_controller::mock::MockTransport;

        let transport = MockTransport::standard();
        let mute = transport.node_id("/io/in/OSC/1/mute").expect("mute node");
        let mut controller = WingController::new(transport);
        controller.set_writes_enabled(true);
        controller
            .set_oscillator_muted(2, true)
            .expect("the unused oscillator is muted");
        let destination = Destination::new(wing_controller::StripKind::Bus, 1);
        let expected = controller
            .read_geq_at(2, destination)
            .expect("read the GEQ on the bus insert");
        let oscillator = OscillatorConfig {
            index: 1,
            mode: "PINK".into(),
            frequency_hz: 1_000.0,
            level_db: -20.0,
        };
        let mut isolation = None;
        prepare_measurement(
            &mut controller,
            2,
            &expected,
            destination,
            InsertPoint::Post,
            &oscillator,
            None,
            1,
            &mut isolation,
        )
        .expect("prepare the measurement");

        assert!(
            isolation.is_some(),
            "the console is isolated before the signal-off floor"
        );
        let started = controller
            .transport_mut()
            .writes
            .iter()
            .any(|(id, _)| *id == mute);
        assert!(
            !started,
            "the prepare step must not unmute the test oscillator: the floor comes first"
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

/// The app drives one oscillator. Any other live oscillator sums into the same
/// PA feed and corrupts a room measurement, so refuse before starting.
fn ensure_other_oscillator_muted<T: WingTransport>(
    controller: &mut WingController<T>,
    in_use: u8,
) -> Result<(), String> {
    for index in [1u8, 2] {
        if index == in_use {
            continue;
        }
        let state = controller.read_oscillator(index).map_err(err)?;
        if !state.muted {
            return Err(format!(
                "OSC{index} is still unmuted ({} at {:+.1} dB). Mute it on the WING before \
                 measuring; its signal would be included in the tonal correction.",
                state.mode, state.level_db
            ));
        }
    }
    Ok(())
}

fn run(commands: Receiver<WingCommand>, events: Sender<WingEvent>, cancel: Arc<AtomicBool>) {
    let mut controller = WingController::new(LibwingTransport::new());
    let mut rta_error_reported = false;
    let mut prepared_rta_previous: Option<RtaConfig> = None;
    // Mute states captured when a measurement isolated the speaker under test.
    // The worker owns the snapshot so a disconnect, a cancelled run or a quit
    // always puts the console mutes back, even if the UI misses an event.
    let mut isolation: Option<IsolationSnapshot> = None;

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
                controller.set_writes_enabled(true);
                if let Some(snapshot) = isolation.take() {
                    if let Err(e) = controller.restore_strip_mutes(&snapshot) {
                        // There is no UI left to warn after ShutdownComplete,
                        // but never discard the failure silently in a support
                        // log.
                        eprintln!("shutdown cleanup warning: could not restore channel mutes: {e}");
                    }
                }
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
            WingCommand::Connect(host) => {
                // A previous session may have ended without a clean disconnect.
                // Never carry its mute snapshot into a different console.
                isolation = None;
                match controller.connect(&host) {
                    Ok(identity) => {
                        let _ = events.send(WingEvent::Connected(identity));
                    }
                    Err(e) => {
                        let _ = events.send(WingEvent::Error(err(e)));
                    }
                }
            }
            WingCommand::Disconnect { rta, input_gain } => {
                // Mute first, then restore every state the app may have changed
                // while the session was open. A disconnect is not a cleanup
                // shortcut: it must leave the console as it was found.
                let _ = controller.stop_oscillator(1);
                let _ = controller.stop_oscillator(2);
                controller.set_writes_enabled(true);
                let mut restore_error: Option<String> = None;
                if let Some((channel, gain_db)) = input_gain {
                    if let Err(e) = controller.set_input_gain(channel, gain_db) {
                        restore_error = Some(format!("could not restore the mic preamp: {e}"));
                    }
                }
                let restore = match rta {
                    Some(config) => {
                        prepared_rta_previous = None;
                        Some(config)
                    }
                    None => prepared_rta_previous.take(),
                };
                if let Some(config) = restore {
                    if let Err(e) = controller.restore_rta_config(&config) {
                        let message = format!("could not restore the WING RTA settings: {e}");
                        restore_error.get_or_insert(message);
                    }
                }
                if let Some(snapshot) = isolation.take() {
                    if let Err(e) = controller.restore_strip_mutes(&snapshot) {
                        restore_error
                            .get_or_insert_with(|| format!("could not restore channel mutes: {e}"));
                    }
                }
                controller.set_writes_enabled(false);
                if let Some(message) = restore_error {
                    let _ = events.send(WingEvent::DisconnectWarning(message));
                }
                controller.disconnect();
                let _ = events.send(WingEvent::Disconnected);
            }
            WingCommand::CheckConnection => {
                if let Err(e) = controller.ping() {
                    let _ = controller.stop_oscillator(1);
                    let _ = controller.stop_oscillator(2);
                    // The connection is gone; there is nothing left to restore
                    // on this session. Forget the snapshot rather than trying
                    // it against a future console.
                    isolation = None;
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
            WingCommand::ReadGeq { slot, destination } => {
                let result = controller.read_geq_at(slot, destination).map_err(err);
                let _ = events.send(WingEvent::GeqRead {
                    slot,
                    destination,
                    result,
                });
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
            WingCommand::RestoreAutoState {
                token,
                index,
                rta,
                input_gain,
                oscillator,
            } => {
                // Mute before any restore. The command is one transaction from
                // the app's point of view, so it returns one correlated ack.
                let _ = controller.stop_oscillator(index);
                controller.set_writes_enabled(true);
                let mut errors = Vec::new();
                if let Some((channel, gain_db)) = input_gain {
                    if let Err(e) = controller.set_input_gain(channel, gain_db) {
                        errors.push(format!("could not restore the mic preamp: {e}"));
                    }
                }
                if let Some(config) = oscillator {
                    if let Err(e) = controller.configure_oscillator(
                        config.index,
                        &config.mode,
                        config.frequency_hz,
                        config.level_db,
                    ) {
                        errors.push(format!("could not restore the oscillator: {e}"));
                    }
                }
                let _ = controller.stop_oscillator(index);
                if let Some(config) = rta {
                    if let Err(e) = controller.restore_rta_config(&config) {
                        errors.push(format!("could not restore the WING RTA: {e}"));
                    } else {
                        prepared_rta_previous = None;
                    }
                }
                if let Some(snapshot) = isolation.take() {
                    if let Err(e) = controller.restore_strip_mutes(&snapshot) {
                        errors.push(format!("could not restore channel mutes: {e}"));
                    }
                }
                controller.set_writes_enabled(false);
                let _ = events.send(WingEvent::AutoStateRestored { token, errors });
            }
            WingCommand::PrepareAuto {
                run_id,
                slot,
                point,
                rta_channel,
                oscillator,
                destination,
            } => {
                let result = prepare_auto(
                    &mut controller,
                    slot,
                    point,
                    rta_channel,
                    &oscillator,
                    destination,
                    &mut isolation,
                );
                if let Ok((previous, _, _, _)) = &result {
                    prepared_rta_previous = Some(previous.clone());
                }
                let _ = events.send(WingEvent::AutoPrepared { run_id, result });
            }
            WingCommand::RunBalance {
                channels,
                oscillator,
                seconds,
                left_binding,
                right_binding,
                input_channel,
                expected_input_gain,
                rta_channel,
            } => {
                let result = run_balance(
                    &mut controller,
                    &channels,
                    &oscillator,
                    seconds,
                    &cancel,
                    left_binding,
                    right_binding,
                    input_channel,
                    expected_input_gain,
                    rta_channel,
                    &events,
                );
                let _ = events.send(WingEvent::BalanceMeasured(result.map(Box::new)));
            }
            WingCommand::SetGeqTrim {
                side,
                slot,
                expected,
                trim_db,
                destination,
                point,
            } => {
                let result = controller
                    .set_geq_trim_verified(slot, &expected, trim_db, destination, point)
                    .map(|receipt| receipt.after)
                    .map_err(err);
                let _ = events.send(WingEvent::GeqTrimApplied { side, result });
            }
            WingCommand::RestoreIsolation => {
                controller.set_writes_enabled(true);
                let result = match isolation.take() {
                    Some(snapshot) => controller.restore_strip_mutes(&snapshot).map_err(err),
                    None => Ok(()),
                };
                controller.set_writes_enabled(false);
                let _ = events.send(WingEvent::IsolationRestored(result));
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
                input_channel,
            } => {
                let result = prepare_measurement(
                    &mut controller,
                    slot,
                    &expected,
                    destination,
                    point,
                    &oscillator,
                    rta_channel,
                    input_channel,
                    &mut isolation,
                );
                match result {
                    Ok((geq, state, routed, rta_previous, rta_measurement, input_gain)) => {
                        if let Some(previous) = &rta_previous {
                            prepared_rta_previous = Some(previous.clone());
                        }
                        let _ = events.send(WingEvent::MeasurementPrepared {
                            slot,
                            geq: Box::new(geq),
                            oscillator: state,
                            routed_channels: routed,
                            rta_previous,
                            rta_measurement,
                            input_gain,
                        });
                    }
                    Err(e) => {
                        let _ = controller.stop_oscillator(oscillator.index);
                        // A failure after isolation must not leave the console
                        // muted; put the captured states back before reporting.
                        if let Some(snapshot) = isolation.take() {
                            controller.set_writes_enabled(true);
                            let _ = controller.restore_strip_mutes(&snapshot);
                        }
                        // begin_measurement opened the write gate before this
                        // command. Close it in the worker too, so a failed
                        // preparation cannot leave writes enabled even if the
                        // app misses or delays the error event.
                        controller.set_writes_enabled(false);
                        let _ = events.send(WingEvent::Error(e));
                    }
                }
            }
            WingCommand::PrepareNoiseFloor {
                rta_channel,
                input_channel,
            } => {
                let result = prepare_noise_floor(&mut controller, rta_channel, input_channel);
                if let Ok((Some(previous), _, _)) = &result {
                    prepared_rta_previous = Some(previous.clone());
                }
                let _ = events.send(WingEvent::NoiseFloorPrepared { result });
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

/// Mute every other console input and output strip for `destination`, keeping
/// the reference mic, the oscillator feed and the target live. An isolation for
/// the same target is kept: re-snapshotting would record our own mutes as the
/// "original" state and fail to restore them. Automatic runs reuse the opening
/// isolation for every pass, so the first floor and the measurements see the
/// same console conditions.
fn isolate_for_target<T: WingTransport>(
    controller: &mut WingController<T>,
    destination: Destination,
    input_channel: u8,
    routed: &[u8],
    isolation: &mut Option<IsolationSnapshot>,
) -> Result<(), String> {
    if isolation.as_ref().map(|snapshot| snapshot.target) == Some(destination) {
        return Ok(());
    }
    if let Some(previous) = isolation.take() {
        controller.restore_strip_mutes(&previous).map_err(err)?;
    }
    match controller.isolate_for_measurement(destination, input_channel, routed) {
        Ok(snapshot) => {
            *isolation = Some(snapshot);
            Ok(())
        }
        Err(e) => Err(format!(
            "could not mute the other console channels: {}",
            err(e)
        )),
    }
}

/// Point the RTA at the measurement input, verify and isolate the target, read
/// the preamp and configure the oscillator for an automatic run. The oscillator
/// is only configured: the run's opening signal-off floor is captured before any
/// tone exists.
#[allow(clippy::too_many_arguments)]
fn prepare_auto<T: WingTransport>(
    controller: &mut WingController<T>,
    slot: u8,
    point: InsertPoint,
    rta_channel: u8,
    oscillator: &OscillatorConfig,
    destination: Destination,
    isolation: &mut Option<IsolationSnapshot>,
) -> Result<(RtaConfig, RtaConfig, f64, OscillatorState), String> {
    let mut previous: Option<RtaConfig> = None;
    let mut previous_oscillator: Option<OscillatorState> = None;
    let result = (|| {
        ensure_other_oscillator_muted(controller, oscillator.index)?;
        // Verify the insert before silencing the room: a GEQ changed on the
        // console since Setup must not leave the PA muted for the gain phase.
        controller
            .verify_destination(destination, point, slot)
            .map_err(err)?;
        let routed = controller.oscillator_routed_channels().map_err(err)?;
        if routed.is_empty() {
            return Err(
                "no console channel is fed by the oscillator. Route OSC to a channel feeding \
                 the PA on the WING, then try again."
                    .into(),
            );
        }
        // The opening floor is stored before the tone, so the isolation has to
        // be in place before that floor — not only when the first measurement
        // is prepared.
        isolate_for_target(controller, destination, rta_channel, &routed, isolation)?;
        previous = Some(
            controller
                .configure_rta_measurement(rta_channel)
                .map_err(err)?,
        );
        let measurement = controller.read_rta_config().map_err(err)?;
        let gain = controller.read_input_gain(rta_channel).map_err(err)?;
        // Capture the selected oscillator before changing its mode, frequency
        // or level, so a stopped or failed run restores the whole state.
        let prior = controller.read_oscillator(oscillator.index).map_err(err)?;
        previous_oscillator = Some(prior.clone());
        controller
            .configure_oscillator(
                oscillator.index,
                &oscillator.mode,
                oscillator.frequency_hz,
                oscillator.level_db,
            )
            .map_err(err)?;
        Ok((previous.clone().unwrap(), measurement, gain, prior))
    })();
    if result.is_err() {
        // A failure after isolating must not leave the console muted: the app
        // has no snapshot to restore because the prepare never succeeded.
        if let Some(snapshot) = isolation.take() {
            let _ = controller.restore_strip_mutes(&snapshot);
        }
        let _ = controller.stop_oscillator(oscillator.index);
        if let Some(prior) = previous_oscillator {
            let _ = controller.configure_oscillator(
                prior.index,
                &prior.mode,
                prior.frequency_hz,
                prior.level_db,
            );
            let _ = controller.stop_oscillator(prior.index);
        }
        if let Some(config) = previous {
            let _ = controller.restore_rta_config(&config);
        }
    }
    result
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn prepare_measurement<T: WingTransport>(
    controller: &mut WingController<T>,
    slot: u8,
    expected: &GeqState,
    destination: Destination,
    point: InsertPoint,
    oscillator: &OscillatorConfig,
    rta_channel: Option<u8>,
    input_channel: u8,
    isolation: &mut Option<IsolationSnapshot>,
) -> Result<
    (
        GeqState,
        OscillatorState,
        Vec<u8>,
        Option<RtaConfig>,
        Option<RtaConfig>,
        f64,
    ),
    String,
> {
    if !controller.writes_enabled() {
        return Err("writes were not enabled for this action".into());
    }
    ensure_other_oscillator_muted(controller, oscillator.index)?;
    controller
        .verify_destination(destination, point, slot)
        .map_err(err)?;
    let current = controller.read_geq_at(slot, destination).map_err(err)?;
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
    // Isolate the speaker under test before the test signal becomes audible.
    isolate_for_target(controller, destination, input_channel, &routed, isolation)?;
    // Keep both the previous configuration (for restoration) and the one the
    // console actually holds after the verified writes. The latter is what the
    // app records as the measurement path for this position.
    let mut rta_previous = None;
    let mut rta_measurement = None;
    if let Some(channel) = rta_channel {
        rta_previous = Some(controller.configure_rta_measurement(channel).map_err(err)?);
        match controller.read_rta_config() {
            Ok(config) => rta_measurement = Some(config),
            Err(e) => {
                if let Some(previous) = &rta_previous {
                    let _ = controller.restore_rta_config(previous);
                }
                return Err(err(e));
            }
        }
    }
    // A measurement with an unknown preamp cannot be compared with a saved
    // floor or another spatial position. Refuse it instead of silently reusing
    // a stale gain from an earlier read.
    let input_gain = match controller.read_input_gain(input_channel) {
        Ok(gain) => gain,
        Err(e) => {
            if let Some(previous) = &rta_previous {
                let _ = controller.restore_rta_config(previous);
            }
            return Err(format!(
                "could not read the reference-mic preamp gain: {}",
                err(e)
            ));
        }
    };
    // Configure only. The capture opens with a signal-off noise floor, so
    // starting the oscillator here would make the operator hear the test
    // signal, then silence, then the floor — and the floor would include the
    // room's decay from that burst. `start_signal_after_floor` starts the
    // oscillator once the floor is stored.
    let prepared = controller
        .configure_oscillator(
            oscillator.index,
            &oscillator.mode,
            oscillator.frequency_hz,
            oscillator.level_db,
        )
        .map_err(err);
    match prepared {
        Ok(state) => Ok((
            current,
            state,
            routed,
            rta_previous,
            rta_measurement,
            input_gain,
        )),
        Err(e) => {
            // Defensive: this function configures the oscillator without
            // starting it, so the stop only clears a leftover from elsewhere.
            let _ = controller.stop_oscillator(oscillator.index);
            // The RTA was already repointed at the measurement input. Put it
            // back before reporting the failure so a later attempt or an
            // unrelated measurement is not left with the wrong source.
            if let Some(previous) = &rta_previous {
                let _ = controller.restore_rta_config(previous);
            }
            Err(e)
        }
    }
}

/// Prepare a signal-off capture: verify both oscillators are muted, point the
/// RTA at the measurement input and read the preamp so the floor is comparable
/// with the measurement it will be checked against. The oscillator is never
/// started here.
fn prepare_noise_floor(
    controller: &mut WingController<LibwingTransport>,
    rta_channel: Option<u8>,
    input_channel: u8,
) -> Result<NoiseFloorPrepared, String> {
    if !controller.writes_enabled() {
        return Err("writes were not enabled for this action".into());
    }
    for index in 1..=2u8 {
        let state = controller.read_oscillator(index).map_err(err)?;
        if !state.muted {
            return Err(format!(
                "OSC{index} is still running ({}). Mute the test signal before capturing a \
                 signal-off noise floor.",
                state.mode
            ));
        }
    }
    let mut rta_previous = None;
    let mut rta_measurement = None;
    if let Some(channel) = rta_channel {
        let previous = controller.configure_rta_measurement(channel).map_err(err)?;
        rta_previous = Some(previous);
        match controller.read_rta_config() {
            Ok(config) => rta_measurement = Some(config),
            Err(e) => {
                if let Some(previous) = &rta_previous {
                    let _ = controller.restore_rta_config(previous);
                }
                return Err(err(e));
            }
        }
    }
    // The floor is only meaningful when the preamp it was captured at is known.
    // Refuse the capture rather than labelling it with a stale gain.
    let input_gain = match controller.read_input_gain(input_channel) {
        Ok(gain) => gain,
        Err(e) => {
            if let Some(previous) = &rta_previous {
                let _ = controller.restore_rta_config(previous);
            }
            return Err(format!(
                "could not read the reference-mic preamp gain: {}",
                err(e)
            ));
        }
    };
    Ok((rta_previous, rta_measurement, input_gain))
}

/// Change the preamp with the test noise muted so a large correction cannot
/// produce a transient through the PA. The oscillator is restarted immediately
/// and the sweep waits for the detector to settle again.
fn set_input_gain_safely(
    controller: &mut WingController<LibwingTransport>,
    oscillator: &OscillatorConfig,
    channel: u8,
    gain_db: f64,
) -> Result<f64, String> {
    controller.stop_oscillator(oscillator.index).map_err(err)?;
    let gain = controller.set_input_gain(channel, gain_db).map_err(err)?;
    std::thread::sleep(Duration::from_millis(250));
    controller.start_oscillator(oscillator.index).map_err(err)?;
    std::thread::sleep(Duration::from_millis(700));
    Ok(gain)
}

#[allow(clippy::too_many_arguments)]
fn run_balance(
    controller: &mut WingController<LibwingTransport>,
    channels: &[u8],
    oscillator: &OscillatorConfig,
    seconds: f64,
    cancel: &AtomicBool,
    left_binding: Option<SideBinding>,
    right_binding: Option<SideBinding>,
    input_channel: u8,
    expected_input_gain: Option<f64>,
    rta_channel: Option<u8>,
    events: &Sender<WingEvent>,
) -> Result<BalanceResult, String> {
    if !controller.writes_enabled() {
        return Err("writes were not enabled for the balance check".into());
    }
    ensure_other_oscillator_muted(controller, oscillator.index)?;
    if channels.is_empty() {
        return Err(
            "the WING oscillator is not routed to any channel. Check oscillator routing in Setup"
                .into(),
        );
    }
    let currently_routed = controller.oscillator_routed_channels().map_err(err)?;
    let mut expected_routing = channels.to_vec();
    expected_routing.sort_unstable();
    expected_routing.dedup();
    let mut actual_routing = currently_routed.clone();
    actual_routing.sort_unstable();
    actual_routing.dedup();
    if actual_routing != expected_routing {
        return Err(
            "the WING oscillator routing changed after the app read it; check routing in Setup \
             and measure again"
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
    let left_before = left_binding.and_then(|binding| {
        controller
            .read_geq_at(binding.slot, binding.destination)
            .ok()
    });
    let right_before = right_binding.and_then(|binding| {
        controller
            .read_geq_at(binding.slot, binding.destination)
            .ok()
    });
    let rta_previous = match rta_channel {
        Some(channel) => {
            // Tell the app what to restore before changing the console. If the
            // connection drops between the write and the reply, the app still
            // has a usable configuration to queue on reconnect.
            let known = controller.read_rta_config().ok();
            let _ = events.send(WingEvent::BalancePrepared {
                previous_rta: known.clone(),
            });
            let previous = controller.configure_rta_measurement(channel).map_err(err)?;
            if known.as_ref() != Some(&previous) {
                let _ = events.send(WingEvent::BalancePrepared {
                    previous_rta: Some(previous.clone()),
                });
            }
            Some(previous)
        }
        None => None,
    };
    let seconds = seconds.clamp(1.0, 4.0);
    let mut gain_before: Option<f64> = None;
    let mut gain_touched = false;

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

        // The reference-mic preamp is part of the measurement setup. A
        // confirmation must use exactly the baseline gain; a baseline sweep may
        // normalize it once when both sides are outside the healthy window.
        // This runs before the tone starts, so the write needs no oscillator
        // stop/start and the floor below is captured at the sweep's gain.
        let mut input_gain = controller.read_input_gain(input_channel).map_err(err)?;
        gain_before = Some(input_gain);
        let _ = events.send(WingEvent::BalanceGainPrepared {
            previous_gain: gain_before,
        });
        if let Some(expected) = expected_input_gain {
            // A console step of slack: the stored gain is already the right one
            // when the request differs only by the console's own quantization.
            if (input_gain - expected).abs() > INPUT_GAIN_TOLERANCE_DB {
                gain_touched = true;
                input_gain = controller
                    .set_input_gain(input_channel, expected)
                    .map_err(err)?;
                std::thread::sleep(Duration::from_millis(250));
                let _ = events.send(WingEvent::InputGain(Ok(input_gain)));
            }
        }

        // The app only verifies that the *other* oscillator is muted. If this
        // one was left live on the console, silence it and let the RTA fall
        // before capturing a floor that must be signal-off.
        if controller
            .read_oscillator(oscillator.index)
            .map(|state| !state.muted)
            .unwrap_or(false)
        {
            controller.stop_oscillator(oscillator.index).map_err(err)?;
            std::thread::sleep(Duration::from_millis(600));
        }

        // The room's own noise through exactly this input, preamp and RTA
        // setup, captured before the test tone exists so no meter decay can
        // leak into it. A failed floor is reported as “not measured” and the
        // comparison falls back to the raw levels instead of inventing one.
        let floor_gain_db = input_gain;
        let noise_floor = average_wing_side(controller, 1.0, cancel, rta_channel).ok();
        controller.start_oscillator(oscillator.index).map_err(err)?;

        let mut final_captures = None;
        for attempt in 0..4 {
            let mut captures = Vec::new();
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
                captures.push(average_wing_side(controller, seconds, cancel, rta_channel)?);
            }
            let right = captures.pop().ok_or("the right side was not captured")?;
            let left = captures.pop().ok_or("the left side was not captured")?;
            final_captures = Some((left, right));
            if expected_input_gain.is_some() || attempt == 3 {
                break;
            }
            let (left, right) = final_captures.as_ref().expect("captures were just stored");
            let Some(desired) = desired_input_gain(
                input_gain,
                left.level_db.min(right.level_db),
                left.level_db.max(right.level_db),
            ) else {
                break;
            };
            gain_touched = true;
            input_gain = set_input_gain_safely(controller, oscillator, input_channel, desired)?;
            let _ = events.send(WingEvent::InputGain(Ok(input_gain)));
        }
        let (left, right) = final_captures.ok_or("the center sweep captured no sides")?;
        validate_side_level(left.level_db, left.spread_db).map_err(|error| {
            format!("the left side is not usable for the center match: {error}")
        })?;
        validate_side_level(right.level_db, right.spread_db).map_err(|error| {
            format!("the right side is not usable for the center match: {error}")
        })?;
        let gain_after = controller.read_input_gain(input_channel).map_err(err)?;
        if (gain_after - input_gain).abs() > 0.26 {
            return Err(
                "the reference-mic preamp gain changed during the center sweep; measure both \
                 sides again"
                    .into(),
            );
        }
        input_gain = gain_after;

        // The preamp sits ahead of the console RTA, so a gain change moves the
        // floor by exactly the same number of decibels as the signal. Reference
        // the floor to the gain the sweep actually ended on.
        let gain_delta = input_gain - floor_gain_db;
        let noise_floor_db = noise_floor
            .as_ref()
            .map(|floor| floor.level_db + gain_delta);
        let left_snr_db = noise_floor_db.and_then(|floor| signal_to_noise_db(left.level_db, floor));
        let right_snr_db =
            noise_floor_db.and_then(|floor| signal_to_noise_db(right.level_db, floor));
        if noise_floor_db.is_some() {
            validate_side_snr("left", left_snr_db)?;
            validate_side_snr("right", right_snr_db)?;
        }

        let main_balance_db = controller.read_main_balance().map_err(err)?;
        // A side GEQ edit during the sweep would make the level comparison
        // describe two different signal paths. Read both effects before and
        // after; a mismatch refuses the result instead of planning a trim
        // from an unknown state.
        let left_after = left_binding.and_then(|binding| {
            controller
                .read_geq_at(binding.slot, binding.destination)
                .ok()
        });
        let right_after = right_binding.and_then(|binding| {
            controller
                .read_geq_at(binding.slot, binding.destination)
                .ok()
        });
        let left_geq = match (left_before.as_ref(), left_after) {
            (Some(before), Some(after)) => {
                if !before.approx_eq(&after, 0.13) {
                    return Err(
                        "the left speaker GEQ changed during the center sweep; measure both sides \
                         again"
                            .into(),
                    );
                }
                Some(after)
            }
            _ => None,
        };
        let right_geq = match (right_before.as_ref(), right_after) {
            (Some(before), Some(after)) => {
                if !before.approx_eq(&after, 0.13) {
                    return Err(
                        "the right speaker GEQ changed during the center sweep; measure both \
                         sides again"
                            .into(),
                    );
                }
                Some(after)
            }
            _ => None,
        };
        let routed_after = controller.oscillator_routed_channels().map_err(err)?;
        let mut routed_after = routed_after;
        routed_after.sort_unstable();
        routed_after.dedup();
        if routed_after != expected_routing {
            return Err(
                "the WING oscillator routing changed during the center sweep; measure both sides \
                 again"
                    .into(),
            );
        }
        let (left_dba_db, left_dbc_db) = weighted_side_levels(left.level_db, &left.bands_db);
        let (right_dba_db, right_dbc_db) = weighted_side_levels(right.level_db, &right.bands_db);
        Ok(BalanceResult {
            noise_floor_db,
            left_snr_db,
            right_snr_db,
            left_db: left.level_db,
            right_db: right.level_db,
            channels: channels.to_vec(),
            main_balance_db,
            left_bands_db: left.bands_db,
            right_bands_db: right.bands_db,
            left_dba_db,
            left_dbc_db,
            right_dba_db,
            right_dbc_db,
            left_geq,
            right_geq,
            left_binding,
            right_binding,
            rta_channel,
            input_gain_db: Some(input_gain),
        })
    })();

    let _ = controller.stop_oscillator(oscillator.index);
    let mut restore_error = None;
    for (channel, pan) in &original {
        if let Err(e) = controller.set_channel_pan(*channel, *pan) {
            restore_error = Some(err(e));
        }
    }
    let mut rta_restored = true;
    if let Some(previous) = rta_previous {
        if let Err(e) = controller.restore_rta_config(&previous) {
            rta_restored = false;
            let message = err(e);
            restore_error = Some(match restore_error {
                Some(previous) => {
                    format!("{previous}; restoring the RTA configuration failed: {message}")
                }
                None => format!("restoring the RTA configuration failed: {message}"),
            });
        }
    }
    let _ = events.send(WingEvent::BalanceRtaRestored(rta_restored));
    let failed = result.is_err() || restore_error.is_some();
    let mut gain_restored = !failed || !gain_touched;
    if failed && gain_touched {
        if let Some(previous) = gain_before {
            match controller.set_input_gain(input_channel, previous) {
                Ok(gain) => {
                    gain_restored = true;
                    let _ = events.send(WingEvent::InputGain(Ok(gain)));
                }
                Err(e) => {
                    gain_restored = false;
                    let message = err(e);
                    restore_error = Some(match restore_error {
                        Some(previous) => {
                            format!("{previous}; restoring the preamp gain failed: {message}")
                        }
                        None => format!("restoring the preamp gain failed: {message}"),
                    });
                }
            }
        }
    }
    let _ = events.send(WingEvent::BalanceGainRestored(gain_restored));
    match (result, restore_error) {
        (Ok(mut balance), None) => {
            balance.main_balance_db = controller
                .read_main_balance()
                .unwrap_or(balance.main_balance_db);
            Ok(balance)
        }
        (Ok(_), Some(e)) => Err(format!(
            "the center match was measured but the console could not be restored: {e}"
        )),
        (Err(e), None) => Err(e),
        (Err(e), Some(restore)) => Err(format!("{e}; restoring the console failed: {restore}")),
    }
}

struct SideCapture {
    level_db: f64,
    spread_db: f64,
    bands_db: Vec<f64>,
}

/// A confirmation is only meaningful if each side actually produced a stable,
/// audible signal. These are deliberately looser than a full room measurement
/// but reject a disconnected or noise-floor-only microphone whose two sides can
/// look accidentally equal.
fn validate_side_level(level_db: f64, spread_db: f64) -> Result<(), String> {
    if !level_db.is_finite() || !spread_db.is_finite() {
        return Err("the measured side did not produce a valid level".into());
    }
    if level_db < MIN_CENTER_LEVEL_DBFS {
        return Err(format!(
            "the measured side is too quiet ({level_db:.1} dBFS; need at least \
             {MIN_CENTER_LEVEL_DBFS:.1} dBFS)"
        ));
    }
    if spread_db > MAX_CENTER_LEVEL_SPREAD_DB {
        return Err(format!(
            "the measured side moved by {spread_db:.1} dB during the sweep (limit \
             {MAX_CENTER_LEVEL_SPREAD_DB:.1} dB)"
        ));
    }
    Ok(())
}

/// A- and C-weighted level for one measured side, referenced to the same
/// broadband level the pair comparison uses, so all three readings share a
/// scale and the dBA/dBC gap is a weighting difference rather than a
/// band-sum artefact.
fn weighted_side_levels(level_db: f64, bands_db: &[f64]) -> (Option<f64>, Option<f64>) {
    let weighted =
        |weighting| weighted_band_offset_db(bands_db, weighting).map(|offset| level_db + offset);
    (weighted(Weighting::A), weighted(Weighting::C))
}

/// Signal-to-noise ratio of one averaged side against a signal-off floor.
/// The side's level is signal plus noise, so the noise power is removed before
/// the ratio is taken; a plain subtraction would overstate a quiet signal by up
/// to 3 dB.
pub fn signal_to_noise_db(level_db: f64, floor_db: f64) -> Option<f64> {
    if !level_db.is_finite() || !floor_db.is_finite() || floor_db >= level_db {
        return None;
    }
    let signal_power = 10f64.powf(level_db / 10.0) - 10f64.powf(floor_db / 10.0);
    (signal_power > 0.0).then(|| 10.0 * signal_power.log10() - floor_db)
}

/// A side that barely clears the room noise cannot decide a level trim: the
/// noise flattens the difference and the suggested trim would be too small.
/// The threshold is the same one the room measurement uses to block a
/// correction.
fn validate_side_snr(side: &str, snr_db: Option<f64>) -> Result<(), String> {
    match snr_db {
        Some(snr) if snr >= measurement::SNR_BLOCK_DB => Ok(()),
        Some(snr) => Err(format!(
            "the {side} speaker is only {snr:.1} dB above the room noise (need at least \
             {:.0} dB); raise the test noise at the console and measure both sides again",
            measurement::SNR_BLOCK_DB
        )),
        None => Err(format!(
            "the {side} speaker did not rise above the room noise; the level difference \
             cannot be measured"
        )),
    }
}

fn rta_frame_channel_matches(frame_channel: u8, expected: Option<u8>) -> bool {
    expected.is_none_or(|expected| frame_channel == expected)
}

fn average_wing_side(
    controller: &mut WingController<LibwingTransport>,
    seconds: f64,
    cancel: &AtomicBool,
    rta_channel: Option<u8>,
) -> Result<SideCapture, String> {
    let deadline = Instant::now() + Duration::from_secs_f64(seconds);
    let mut last_seq = 0u64;
    let mut power = 0.0;
    let mut count = 0usize;
    let mut min_level = f64::INFINITY;
    let mut max_level = f64::NEG_INFINITY;
    let mut band_power = vec![0.0; 120];
    let mut band_count = 0usize;
    while Instant::now() < deadline {
        if cancel.load(Ordering::Relaxed) {
            return Err("the balance check was cancelled".into());
        }
        match controller.read_rta() {
            Ok(frame) if frame.seq != last_seq && frame.input_db.is_finite() => {
                if !rta_frame_channel_matches(frame.channel, rta_channel) {
                    continue;
                }
                last_seq = frame.seq;
                power += 10f64.powf(frame.input_db / 10.0);
                count += 1;
                min_level = min_level.min(frame.input_db);
                max_level = max_level.max(frame.input_db);
                if frame.bands_db.len() == band_power.len()
                    && frame.bands_db.iter().all(|db| db.is_finite())
                {
                    for (sum, db) in band_power.iter_mut().zip(&frame.bands_db) {
                        *sum += 10f64.powf(db / 10.0);
                    }
                    band_count += 1;
                }
            }
            Ok(_) => {}
            Err(_) => {}
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if count < 5 {
        return Err(
            "the WING RTA did not deliver enough level frames for the left/right check".into(),
        );
    }
    if band_count < 5 {
        return Err(
            "the WING RTA did not deliver enough spectrum frames for the left/right response \
             comparison"
                .into(),
        );
    }
    let level_db = 10.0 * (power / count as f64).max(1e-12).log10();
    let bands_db = band_power
        .into_iter()
        .map(|p| 10.0 * (p / band_count as f64).max(1e-12).log10())
        .collect();
    Ok(SideCapture {
        level_db,
        spread_db: max_level - min_level,
        bands_db,
    })
}
