//! Local persistence.
//!
//! Everything lives under `~/Library/Application Support/WingAutoEQ`:
//! settings, target curves, measurements, AutoEQ results and complete GEQ
//! snapshots. Files are written atomically (temp file + rename) so a crash
//! cannot leave a half-written snapshot that the user might later restore.
//!
//! There is no cloud component and no automatic upload.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use geq::GeqState;
use measurement::{MeasurementResult, ResponsePoint};
use optimizer::OptimizerConfig;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use target_curves::TargetCurve;
use time::OffsetDateTime;
use wing_controller::{ConsoleIdentity, Destination, InsertPoint};

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("could not access {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("invalid JSON in {path}: {source}")]
    Json {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    #[error("no file at {0}")]
    NotFound(PathBuf),
    #[error("invalid identifier {0:?}")]
    InvalidId(String),
    #[error(
        "unsupported schema version {found} in {path} (this build supports up to {supported})"
    )]
    UnsupportedSchema {
        path: PathBuf,
        found: u32,
        supported: u32,
    },
    #[error("the home directory is not available")]
    NoHome,
}

/// Bump this when an on-disk record changes shape. Older files are accepted
/// because every new field has a serde default; newer files are refused rather
/// than silently misread.
pub const SCHEMA_VERSION: u32 = 2;

fn current_schema_version() -> u32 {
    SCHEMA_VERSION
}

pub type Result<T> = std::result::Result<T, StorageError>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MeasurementSource {
    /// WING RTA streamed over the native network protocol. No USB cable.
    #[default]
    WingNetwork,
    /// CoreAudio capture from the WING USB interface (fallback).
    UsbAudio,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PairSide {
    #[default]
    Left,
    Right,
}

impl PairSide {
    pub fn label(self) -> &'static str {
        match self {
            Self::Left => "Left",
            Self::Right => "Right",
        }
    }
}

/// One side of a stereo speaker pair. The GEQ binding is kept separately so
/// switching sides in Setup never writes (or reads) the other side's effect.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SpeakerProfile {
    pub destination: Option<Destination>,
    pub insert_point: InsertPoint,
    pub fx_slot: Option<u8>,
}

impl Default for SpeakerProfile {
    fn default() -> Self {
        Self {
            destination: None,
            insert_point: InsertPoint::Post,
            fx_slot: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub wing_host: String,
    pub audio_device: Option<String>,
    pub input_channel: usize,
    pub measurement_source: MeasurementSource,
    /// WING input channel carrying the reference microphone (1-based).
    pub mic_channel: u8,
    /// The operator has confirmed phantom power and input identity. The
    /// controller's verified property map does not expose a phantom node, so
    /// this is an explicit preflight gate rather than a guessed read.
    pub mic_preflight_confirmed: bool,
    /// The USB path has its own identity confirmation. It is separate from the
    /// WING-network confirmation because the device and channel differ.
    pub usb_preflight_confirmed: bool,
    pub auto_passes: u8,
    pub oscillator_index: u8,
    pub oscillator_mode: String,
    pub oscillator_level_db: f64,
    pub averaging_seconds: f64,
    pub smoothing_octaves: f64,
    pub target_name: String,
    pub destination: Option<Destination>,
    pub insert_point: InsertPoint,
    pub fx_slot: Option<u8>,
    /// Opt-in stereo workflow. Off keeps the established single-target path.
    pub stereo_pair: bool,
    pub left_speaker: SpeakerProfile,
    pub right_speaker: SpeakerProfile,
    /// Last side selected in Setup; does not imply that side is soloed.
    pub pair_side: PairSide,
    pub optimization: OptimizerConfig,
    pub calibration_file: Option<String>,
    pub last_measurement_id: Option<String>,
    pub last_snapshot_id: Option<String>,
    #[serde(default = "current_schema_version")]
    pub schema_version: u32,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            wing_host: String::new(),
            audio_device: None,
            input_channel: 0,
            measurement_source: MeasurementSource::WingNetwork,
            mic_channel: 1,
            mic_preflight_confirmed: false,
            usb_preflight_confirmed: false,
            auto_passes: 3,
            oscillator_index: 1,
            oscillator_mode: "PINK".into(),
            oscillator_level_db: -20.0,
            averaging_seconds: 8.0,
            smoothing_octaves: 1.0 / 6.0,
            target_name: "Flat".into(),
            destination: None,
            insert_point: InsertPoint::Post,
            fx_slot: None,
            stereo_pair: false,
            left_speaker: SpeakerProfile::default(),
            right_speaker: SpeakerProfile::default(),
            pair_side: PairSide::Left,
            optimization: OptimizerConfig::default(),
            calibration_file: None,
            last_measurement_id: None,
            last_snapshot_id: None,
            schema_version: SCHEMA_VERSION,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SavedCurve {
    pub id: String,
    pub created_epoch_s: i64,
    pub modified_epoch_s: i64,
    pub curve: TargetCurve,
    #[serde(default = "current_schema_version")]
    pub schema_version: u32,
}

impl SavedCurve {
    pub fn new(curve: TargetCurve) -> Self {
        let now = now_s();
        Self {
            id: unique_id("curve", &curve.name),
            created_epoch_s: now,
            modified_epoch_s: now,
            curve,
            schema_version: SCHEMA_VERSION,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GeqSnapshot {
    pub id: String,
    pub created_epoch_s: i64,
    pub slot: u8,
    pub state: GeqState,
    pub destination: Option<Destination>,
    pub point: Option<InsertPoint>,
    pub note: String,
    pub console: Option<ConsoleIdentity>,
    #[serde(default = "current_schema_version")]
    pub schema_version: u32,
}

/// A write that was started but whose outcome was not durably confirmed. The
/// record is written before the console is touched; on startup it becomes a
/// recovery snapshot, never an automatic write.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PendingApply {
    pub id: String,
    pub created_epoch_s: i64,
    pub slot: u8,
    /// State read from the console immediately before the write.
    pub before: GeqState,
    /// State the app intended to write. Kept for diagnosis and comparison.
    pub proposed: GeqState,
    pub destination: Option<Destination>,
    pub point: InsertPoint,
    pub note: String,
    pub console: Option<ConsoleIdentity>,
    #[serde(default = "current_schema_version")]
    pub schema_version: u32,
}

impl PendingApply {
    /// The before-state as a normal snapshot. Recovery is a reviewed restore,
    /// never an automatic write.
    pub fn recovery_snapshot(&self) -> GeqSnapshot {
        let mut snapshot = GeqSnapshot::new(
            self.slot,
            self.before.clone(),
            self.destination,
            Some(self.point),
            format!("Recovery: {} ({})", self.note, self.id),
        );
        snapshot.console = self.console.clone();
        snapshot
    }

    pub fn new(
        slot: u8,
        before: GeqState,
        proposed: GeqState,
        destination: Option<Destination>,
        point: InsertPoint,
        note: impl Into<String>,
    ) -> Self {
        Self {
            id: unique_id("pending", &format!("fx{slot}")),
            created_epoch_s: now_s(),
            slot,
            before,
            proposed,
            destination,
            point,
            note: note.into(),
            console: None,
            schema_version: SCHEMA_VERSION,
        }
    }
}

impl GeqSnapshot {
    pub fn new(
        slot: u8,
        state: GeqState,
        destination: Option<Destination>,
        point: Option<InsertPoint>,
        note: impl Into<String>,
    ) -> Self {
        Self {
            id: unique_id("snapshot", &format!("fx{slot}")),
            created_epoch_s: now_s(),
            slot,
            state,
            destination,
            point,
            note: note.into(),
            console: None,
            schema_version: SCHEMA_VERSION,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SavedMeasurement {
    pub id: String,
    pub created_epoch_s: i64,
    pub label: String,
    pub measurement: MeasurementResult,
    pub target: Option<TargetCurve>,
    pub slot: Option<u8>,
    pub destination: Option<Destination>,
    /// Insert point used for the measurement; absent in files written before
    /// this field existed.
    #[serde(default)]
    pub point: Option<InsertPoint>,
    pub geq: Option<GeqState>,
    pub note: String,
    #[serde(default = "current_schema_version")]
    pub schema_version: u32,
}

impl SavedMeasurement {
    pub fn new(label: impl Into<String>, measurement: MeasurementResult) -> Self {
        let label = label.into();
        Self {
            id: unique_id("measurement", &label),
            created_epoch_s: now_s(),
            label,
            measurement,
            target: None,
            slot: None,
            destination: None,
            point: None,
            geq: None,
            note: String::new(),
            schema_version: SCHEMA_VERSION,
        }
    }
}

/// A compact record of one AutoEQ proposal/application, enough to review the
/// history without re-running the solver.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SavedResult {
    pub id: String,
    pub created_epoch_s: i64,
    pub measurement_id: Option<String>,
    pub slot: u8,
    pub destination: Option<Destination>,
    pub target_name: String,
    pub before: GeqState,
    pub proposed: GeqState,
    pub measured: Vec<ResponsePoint>,
    pub target: Vec<ResponsePoint>,
    pub predicted: Vec<ResponsePoint>,
    pub rms_before_db: f64,
    pub rms_after_db: f64,
    pub applied: bool,
    pub warnings: Vec<String>,
    #[serde(default = "current_schema_version")]
    pub schema_version: u32,
}

impl SavedResult {
    pub fn new(slot: u8, target_name: impl Into<String>) -> Self {
        Self {
            id: unique_id("result", &format!("fx{slot}")),
            created_epoch_s: now_s(),
            measurement_id: None,
            slot,
            destination: None,
            target_name: target_name.into(),
            before: GeqState::default(),
            proposed: GeqState::default(),
            measured: Vec::new(),
            target: Vec::new(),
            predicted: Vec::new(),
            rms_before_db: 0.0,
            rms_after_db: 0.0,
            applied: false,
            warnings: Vec::new(),
            schema_version: SCHEMA_VERSION,
        }
    }
}

pub struct Storage {
    root: PathBuf,
}

impl Storage {
    /// The production location: `~/Library/Application Support/WingAutoEQ`.
    pub fn open_default() -> Result<Self> {
        let home = std::env::var_os("HOME").ok_or(StorageError::NoHome)?;
        let root = PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join("WingAutoEQ");
        Self::open(root)
    }

    pub fn open(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        for sub in ["", "curves", "measurements", "snapshots", "results"] {
            let path = if sub.is_empty() {
                root.clone()
            } else {
                root.join(sub)
            };
            fs::create_dir_all(&path).map_err(|source| StorageError::Io { path, source })?;
        }
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Durable record of a console write that has not been confirmed. There is
    /// at most one; a new apply cannot start while an older journal is pending.
    pub fn load_pending_apply(&self) -> Result<Option<PendingApply>> {
        let path = self.root.join("pending-apply.json");
        if !path.exists() {
            return Ok(None);
        }
        read_json(&path).map(Some)
    }

    pub fn save_pending_apply(&self, pending: &PendingApply) -> Result<PathBuf> {
        validate_id(&pending.id)?;
        let path = self.root.join("pending-apply.json");
        write_json(&path, pending)?;
        Ok(path)
    }

    pub fn clear_pending_apply(&self) -> Result<()> {
        let path = self.root.join("pending-apply.json");
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(source) if source.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(source) => Err(StorageError::Io { path, source }),
        }
    }

    pub fn load_settings(&self) -> Result<AppSettings> {
        let path = self.root.join("settings.json");
        if !path.exists() {
            return Ok(AppSettings::default());
        }
        let mut settings: AppSettings = read_json(&path)?;
        // An install that never touched the correction limits still has the old
        // ±3/6 dB ceiling, which cannot match a curve that needs more. Raise it
        // once; a customised value is left exactly as the operator chose it.
        if settings.optimization.carries_legacy_defaults() {
            let defaults = OptimizerConfig::default();
            let optimization = &mut settings.optimization;
            optimization.max_boost_db = defaults.max_boost_db;
            optimization.max_cut_db = defaults.max_cut_db;
            optimization.max_change_per_pass_db = defaults.max_change_per_pass_db;
        }
        Ok(settings)
    }

    pub fn save_settings(&self, settings: &AppSettings) -> Result<()> {
        write_json(&self.root.join("settings.json"), settings)
    }

    pub fn list_curves(&self) -> Result<Vec<SavedCurve>> {
        list_json(&self.root.join("curves"))
    }

    pub fn save_curve(&self, curve: &SavedCurve) -> Result<PathBuf> {
        validate_id(&curve.id)?;
        write_json(
            &self.root.join("curves").join(format!("{}.json", curve.id)),
            curve,
        )?;
        Ok(self.root.join("curves").join(format!("{}.json", curve.id)))
    }

    pub fn delete_curve(&self, id: &str) -> Result<()> {
        delete_file(&self.root.join("curves"), id)
    }

    pub fn list_snapshots(&self) -> Result<Vec<GeqSnapshot>> {
        list_json(&self.root.join("snapshots"))
    }

    pub fn save_snapshot(&self, snapshot: &GeqSnapshot) -> Result<PathBuf> {
        validate_id(&snapshot.id)?;
        let path = self
            .root
            .join("snapshots")
            .join(format!("{}.json", snapshot.id));
        write_json(&path, snapshot)?;
        Ok(path)
    }

    pub fn delete_snapshot(&self, id: &str) -> Result<()> {
        delete_file(&self.root.join("snapshots"), id)
    }

    pub fn list_measurements(&self) -> Result<Vec<SavedMeasurement>> {
        list_json(&self.root.join("measurements"))
    }

    pub fn save_measurement(&self, measurement: &SavedMeasurement) -> Result<PathBuf> {
        validate_id(&measurement.id)?;
        let path = self
            .root
            .join("measurements")
            .join(format!("{}.json", measurement.id));
        write_json(&path, measurement)?;
        Ok(path)
    }

    pub fn list_results(&self) -> Result<Vec<SavedResult>> {
        list_json(&self.root.join("results"))
    }

    pub fn save_result(&self, result: &SavedResult) -> Result<PathBuf> {
        validate_id(&result.id)?;
        let path = self
            .root
            .join("results")
            .join(format!("{}.json", result.id));
        write_json(&path, result)?;
        Ok(path)
    }
}

fn now_s() -> i64 {
    OffsetDateTime::now_utc().unix_timestamp()
}

static UNIQUE: AtomicU64 = AtomicU64::new(0);

fn unique_id(prefix: &str, name: &str) -> String {
    let slug: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .chars()
        .take(32)
        .collect();
    let nanos = OffsetDateTime::now_utc().unix_timestamp_nanos();
    let counter = UNIQUE.fetch_add(1, Ordering::Relaxed);
    if slug.is_empty() {
        format!("{prefix}-{nanos}-{counter}")
    } else {
        format!("{prefix}-{slug}-{nanos}-{counter}")
    }
}

fn validate_id(id: &str) -> Result<()> {
    let ok = !id.is_empty()
        && id.len() <= 160
        && !id.contains('/')
        && !id.contains('\\')
        && id != "."
        && id != ".."
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if ok {
        Ok(())
    } else {
        Err(StorageError::InvalidId(id.to_string()))
    }
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|source| StorageError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let data = serde_json::to_vec_pretty(value).map_err(|source| StorageError::Json {
        path: path.to_path_buf(),
        source,
    })?;
    let tmp = path.with_extension("json.tmp");
    let mut file = fs::File::create(&tmp).map_err(|source| StorageError::Io {
        path: tmp.clone(),
        source,
    })?;
    file.write_all(&data).map_err(|source| StorageError::Io {
        path: tmp.clone(),
        source,
    })?;
    // Flush the file contents before the rename. Without this, a power loss
    // can leave a renamed but empty file even though the old file was valid.
    file.sync_all().map_err(|source| StorageError::Io {
        path: tmp.clone(),
        source,
    })?;
    drop(file);
    fs::rename(&tmp, path).map_err(|source| StorageError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    // Persist the directory entry too. This is a no-op on filesystems that do
    // not support directory fsync, and is available on the macOS target.
    #[cfg(unix)]
    if let Some(parent) = path.parent() {
        if let Ok(dir) = fs::File::open(parent) {
            let _ = dir.sync_all();
        }
    }
    Ok(())
}

fn read_json<T: DeserializeOwned + Versioned>(path: &Path) -> Result<T> {
    let data = fs::read(path).map_err(|source| {
        if source.kind() == std::io::ErrorKind::NotFound {
            StorageError::NotFound(path.to_path_buf())
        } else {
            StorageError::Io {
                path: path.to_path_buf(),
                source,
            }
        }
    })?;
    let value: T = serde_json::from_slice(&data).map_err(|source| StorageError::Json {
        path: path.to_path_buf(),
        source,
    })?;
    if value.schema_version() > SCHEMA_VERSION {
        return Err(StorageError::UnsupportedSchema {
            path: path.to_path_buf(),
            found: value.schema_version(),
            supported: SCHEMA_VERSION,
        });
    }
    Ok(value)
}

fn list_json<T: DeserializeOwned + HasCreated + Versioned>(dir: &Path) -> Result<Vec<T>> {
    let mut out = Vec::new();
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(source) => {
            return Err(StorageError::Io {
                path: dir.to_path_buf(),
                source,
            })
        }
    };
    for entry in entries {
        let entry = entry.map_err(|source| StorageError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        match read_json::<T>(&path) {
            Ok(value) => out.push(value),
            // A single interrupted or hand-edited file must not make every
            // other saved measurement, snapshot or result disappear from the
            // UI. Leave the bad file in place for diagnosis and keep loading.
            Err(StorageError::Json { .. }) | Err(StorageError::UnsupportedSchema { .. }) => {
                eprintln!("skipping unreadable session file {}", path.display());
            }
            Err(error) => return Err(error),
        }
    }
    out.sort_by_key(|a| std::cmp::Reverse(a.created_epoch_s()));
    Ok(out)
}

trait Versioned {
    fn schema_version(&self) -> u32;
}

impl Versioned for AppSettings {
    fn schema_version(&self) -> u32 {
        self.schema_version
    }
}

impl Versioned for PendingApply {
    fn schema_version(&self) -> u32 {
        self.schema_version
    }
}

trait HasCreated {
    fn created_epoch_s(&self) -> i64;
}

impl Versioned for SavedCurve {
    fn schema_version(&self) -> u32 {
        self.schema_version
    }
}

impl Versioned for GeqSnapshot {
    fn schema_version(&self) -> u32 {
        self.schema_version
    }
}

impl Versioned for SavedMeasurement {
    fn schema_version(&self) -> u32 {
        self.schema_version
    }
}

impl Versioned for SavedResult {
    fn schema_version(&self) -> u32 {
        self.schema_version
    }
}

impl HasCreated for SavedCurve {
    fn created_epoch_s(&self) -> i64 {
        self.created_epoch_s
    }
}

impl HasCreated for GeqSnapshot {
    fn created_epoch_s(&self) -> i64 {
        self.created_epoch_s
    }
}

impl HasCreated for SavedMeasurement {
    fn created_epoch_s(&self) -> i64 {
        self.created_epoch_s
    }
}

impl HasCreated for SavedResult {
    fn created_epoch_s(&self) -> i64 {
        self.created_epoch_s
    }
}

fn delete_file(dir: &Path, id: &str) -> Result<()> {
    validate_id(id)?;
    let path = dir.join(format!("{id}.json"));
    fs::remove_file(&path).map_err(|source| {
        if source.kind() == std::io::ErrorKind::NotFound {
            StorageError::NotFound(path)
        } else {
            StorageError::Io { path, source }
        }
    })
}

#[cfg(test)]
mod tests;
