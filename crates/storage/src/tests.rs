use std::sync::atomic::{AtomicU64, Ordering};

use super::*;
use geq::{GeqState, GeqType};
use measurement::{FrequencyResponse, MeasurementConfig, QualityReport, ResponsePoint};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        // Tests run in parallel inside one process. A timestamp alone can be
        // identical for two tests starting in the same clock tick, which makes
        // them share a directory and corrupt each other's assertions.
        let unique = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "wing-autoeq-storage-{}-{}-{}",
            std::process::id(),
            OffsetDateTime::now_utc().unix_timestamp_nanos(),
            unique
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn older_quality_records_default_the_spatial_fields() {
    let mut value = serde_json::to_value(QualityReport::default()).unwrap();
    let object = value.as_object_mut().unwrap();
    object.remove("position_count");
    object.remove("spatial_spread_db");
    let quality: QualityReport = serde_json::from_value(value).unwrap();
    assert_eq!(quality.position_count, 0);
    assert_eq!(quality.spatial_spread_db, 0.0);
}

fn storage() -> (TempDir, Storage) {
    let dir = TempDir::new();
    let storage = Storage::open(&dir.0).unwrap();
    (dir, storage)
}

fn flat_response() -> FrequencyResponse {
    FrequencyResponse::new(vec![
        ResponsePoint {
            frequency_hz: 20.0,
            gain_db: 0.0,
        },
        ResponsePoint {
            frequency_hz: 20_000.0,
            gain_db: 0.0,
        },
    ])
    .unwrap()
}

fn measurement() -> MeasurementResult {
    MeasurementResult {
        response: flat_response(),
        absolute: flat_response(),
        quality: QualityReport::default(),
        duration_s: 8.0,
        sample_rate: 48_000,
        fft_size: 16_384,
        config: MeasurementConfig::default(),
        captured_epoch_s: 1_700_000_000,
        calibration: None,
    }
}

#[test]
fn settings_default_when_missing_and_round_trip() {
    let (_dir, s) = storage();
    let defaults = s.load_settings().unwrap();
    assert_eq!(defaults.averaging_seconds, 8.0);

    let mut settings = defaults.clone();
    settings.wing_host = "192.0.2.55".into();
    settings.optimization.max_boost_db = 2.5;
    settings.destination = Some(Destination::new(wing_controller::StripKind::Bus, 3));
    s.save_settings(&settings).unwrap();

    let loaded = s.load_settings().unwrap();
    assert_eq!(loaded.wing_host, "192.0.2.55");
    assert_eq!(loaded.optimization.max_boost_db, 2.5);
    assert_eq!(loaded.destination.unwrap().index, 3);
}

#[test]
fn a_settings_file_at_the_old_correction_limits_is_raised_on_load() {
    let (_dir, s) = storage();
    let mut settings = AppSettings::default();
    // What every install that never edited the limits still carries.
    settings.optimization.max_boost_db = 3.0;
    settings.optimization.max_cut_db = -6.0;
    settings.optimization.max_change_per_pass_db = 2.0;
    s.save_settings(&settings).unwrap();

    let loaded = s.load_settings().unwrap();

    assert_eq!(loaded.optimization.max_boost_db, 15.0);
    assert_eq!(loaded.optimization.max_cut_db, -15.0);
    assert_eq!(loaded.optimization.max_change_per_pass_db, 15.0);
}

#[test]
fn the_intermediate_correction_limits_are_also_raised_on_load() {
    let (_dir, s) = storage();
    let mut settings = AppSettings::default();
    // The +6 / −12 dB set that shipped before the console range was opened up.
    settings.optimization.max_boost_db = 6.0;
    settings.optimization.max_cut_db = -12.0;
    settings.optimization.max_change_per_pass_db = 6.0;
    s.save_settings(&settings).unwrap();

    let loaded = s.load_settings().unwrap();

    assert_eq!(loaded.optimization.max_boost_db, 15.0);
    assert_eq!(loaded.optimization.max_cut_db, -15.0);
    assert_eq!(loaded.optimization.max_change_per_pass_db, 15.0);
}

#[test]
fn a_customised_correction_limit_survives_the_legacy_upgrade() {
    let (_dir, s) = storage();
    let mut settings = AppSettings::default();
    settings.optimization.max_boost_db = 3.0;
    settings.optimization.max_cut_db = -8.0;
    settings.optimization.max_change_per_pass_db = 2.0;
    s.save_settings(&settings).unwrap();

    let loaded = s.load_settings().unwrap();

    assert_eq!(loaded.optimization.max_cut_db, -8.0);
    assert_eq!(loaded.optimization.max_boost_db, 3.0);
}

#[test]
fn partial_settings_file_keeps_safe_defaults() {
    let (_dir, s) = storage();
    fs::write(
        s.root().join("settings.json"),
        br#"{"wing_host":"10.0.0.9"}"#,
    )
    .unwrap();
    let loaded = s.load_settings().unwrap();
    assert_eq!(loaded.wing_host, "10.0.0.9");
    assert_eq!(loaded.insert_point, InsertPoint::Post);
    assert_eq!(loaded.optimization.max_cut_db, -15.0);
    assert!(!loaded.stereo_pair);
    assert!(loaded.left_speaker.destination.is_none());
    assert_eq!(loaded.pair_side, PairSide::Left);
}

#[test]
fn future_schema_is_refused_instead_of_misread() {
    let (_dir, s) = storage();
    fs::write(
        s.root().join("settings.json"),
        br#"{"schema_version":999,"wing_host":"10.0.0.9"}"#,
    )
    .unwrap();
    match s.load_settings().unwrap_err() {
        StorageError::UnsupportedSchema { found, .. } => assert_eq!(found, 999),
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn speaker_pair_settings_round_trip() {
    let (_dir, s) = storage();
    let mut settings = s.load_settings().unwrap();
    settings.stereo_pair = true;
    settings.pair_side = PairSide::Right;
    settings.left_speaker = SpeakerProfile {
        destination: Some(Destination::new(wing_controller::StripKind::Bus, 1)),
        insert_point: InsertPoint::Pre,
        fx_slot: Some(9),
    };
    settings.right_speaker = SpeakerProfile {
        destination: Some(Destination::new(wing_controller::StripKind::Bus, 2)),
        insert_point: InsertPoint::Post,
        fx_slot: Some(10),
    };
    s.save_settings(&settings).unwrap();

    let loaded = s.load_settings().unwrap();
    assert!(loaded.stereo_pair);
    assert_eq!(loaded.pair_side, PairSide::Right);
    assert_eq!(loaded.left_speaker.fx_slot, Some(9));
    assert_eq!(loaded.left_speaker.insert_point, InsertPoint::Pre);
    assert_eq!(loaded.right_speaker.fx_slot, Some(10));
    assert_eq!(loaded.right_speaker.destination.unwrap().index, 2);
}

#[test]
fn curves_save_list_and_delete() {
    let (_dir, s) = storage();
    let curve = TargetCurve::new(
        "House",
        vec![
            target_curves::TargetPoint::new(20.0, 4.0),
            target_curves::TargetPoint::new(1000.0, 0.0),
            target_curves::TargetPoint::new(20_000.0, -2.0),
        ],
    )
    .unwrap();
    let saved = SavedCurve::new(curve);
    let path = s.save_curve(&saved).unwrap();
    assert!(path.exists());

    let listed = s.list_curves().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].curve.name, "House");
    assert_eq!(listed[0].id, saved.id);

    s.delete_curve(&saved.id).unwrap();
    assert!(s.list_curves().unwrap().is_empty());
    assert!(matches!(
        s.delete_curve(&saved.id).unwrap_err(),
        StorageError::NotFound(_)
    ));
}

#[test]
fn curve_ids_are_unique_even_for_the_same_name() {
    let a = SavedCurve::new(TargetCurve::flat());
    let b = SavedCurve::new(TargetCurve::flat());
    assert_ne!(a.id, b.id);
}

#[test]
fn invalid_ids_cannot_escape_the_directory() {
    let (_dir, s) = storage();
    let mut curve = SavedCurve::new(TargetCurve::flat());
    curve.id = "../evil".into();
    assert!(matches!(
        s.save_curve(&curve).unwrap_err(),
        StorageError::InvalidId(_)
    ));
    assert!(matches!(
        s.delete_curve("../settings").unwrap_err(),
        StorageError::InvalidId(_)
    ));
}

#[test]
fn snapshots_round_trip() {
    let (_dir, s) = storage();
    let mut state = GeqState::flat(GeqType::TrueCurve);
    state.gains_db[17] = -2.25;
    state.trim_db = -1.0;
    let mut snap = GeqSnapshot::new(
        3,
        state.clone(),
        Some(Destination::new(wing_controller::StripKind::Channel, 7)),
        Some(InsertPoint::Post),
        "before AutoEQ",
    );
    snap.console = Some(ConsoleIdentity {
        host: "192.0.2.10".into(),
        name: "FOH".into(),
        firmware: "3.0.5".into(),
        serial: "X".into(),
        model: Some("WING Compact".into()),
    });
    s.save_snapshot(&snap).unwrap();

    let listed = s.list_snapshots().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].state, state);
    assert_eq!(listed[0].slot, 3);
    assert_eq!(listed[0].note, "before AutoEQ");
    assert_eq!(listed[0].console.as_ref().unwrap().name, "FOH");
}

#[test]
fn measurements_round_trip_with_target_and_geq() {
    let (_dir, s) = storage();
    let mut saved = SavedMeasurement::new("Pre-EQ", measurement());
    saved.target = Some(TargetCurve::flat());
    saved.slot = Some(2);
    saved.destination = Some(Destination::new(wing_controller::StripKind::Bus, 1));
    saved.geq = Some(GeqState::default());
    s.save_measurement(&saved).unwrap();

    let listed = s.list_measurements().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].label, "Pre-EQ");
    assert_eq!(listed[0].measurement.sample_rate, 48_000);
    assert_eq!(listed[0].slot, Some(2));
    assert!(listed[0].target.is_some());
}

#[test]
fn results_round_trip() {
    let (_dir, s) = storage();
    let mut result = SavedResult::new(4, "Flat");
    result.before.gains_db[0] = 1.0;
    result.proposed.gains_db[0] = -2.0;
    result.measured.push(ResponsePoint {
        frequency_hz: 100.0,
        gain_db: 3.0,
    });
    result.target.push(ResponsePoint {
        frequency_hz: 100.0,
        gain_db: 0.0,
    });
    result.predicted.push(ResponsePoint {
        frequency_hz: 100.0,
        gain_db: 1.0,
    });
    result.rms_before_db = 2.0;
    result.rms_after_db = 0.5;
    result.applied = true;
    s.save_result(&result).unwrap();

    let listed = s.list_results().unwrap();
    assert_eq!(listed.len(), 1);
    assert!(listed[0].applied);
    assert_eq!(listed[0].slot, 4);
    assert_eq!(listed[0].proposed.gains_db[0], -2.0);
}

#[test]
fn pending_apply_round_trips_and_clears() {
    let (_dir, s) = storage();
    assert!(s.load_pending_apply().unwrap().is_none());

    let mut before = GeqState::flat(GeqType::Standard);
    before.gains_db[17] = -2.0;
    let mut proposed = before.clone();
    proposed.gains_db[17] = -4.0;
    let mut pending = PendingApply::new(
        4,
        before.clone(),
        proposed.clone(),
        Some(Destination::new(wing_controller::StripKind::Bus, 2)),
        InsertPoint::Post,
        "Before AutoEQ apply",
    );
    pending.console = Some(ConsoleIdentity {
        host: "192.0.2.10".into(),
        name: "FOH".into(),
        firmware: "3.0.5".into(),
        serial: "X".into(),
        model: Some("WING Compact".into()),
    });
    s.save_pending_apply(&pending).unwrap();

    let loaded = s.load_pending_apply().unwrap().unwrap();
    assert_eq!(loaded.before, before);
    assert_eq!(loaded.proposed, proposed);
    assert_eq!(loaded.slot, 4);
    assert_eq!(loaded.console.unwrap().name, "FOH");

    s.clear_pending_apply().unwrap();
    assert!(s.load_pending_apply().unwrap().is_none());
    // Clearing an already-clear journal is idempotent.
    s.clear_pending_apply().unwrap();
}

#[test]
fn corrupt_file_is_skipped_without_hiding_good_files() {
    let (_dir, s) = storage();
    let good = SavedCurve::new(TargetCurve::flat());
    s.save_curve(&good).unwrap();
    fs::write(s.root().join("curves").join("broken.json"), b"{not json").unwrap();

    let listed = s.list_curves().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, good.id);
}

#[test]
fn future_schema_record_does_not_hide_good_history() {
    let (_dir, s) = storage();
    let good = SavedCurve::new(TargetCurve::flat());
    s.save_curve(&good).unwrap();
    let mut future = SavedCurve::new(TargetCurve::flat());
    future.id = "curve-from-the-future".into();
    future.schema_version = SCHEMA_VERSION + 1;
    s.save_curve(&future).unwrap();

    let listed = s.list_curves().unwrap();
    assert_eq!(listed.len(), 1, "a newer record must be skipped, not fatal");
    assert_eq!(listed[0].id, good.id);
}

#[test]
fn pending_journal_becomes_a_reviewed_recovery_snapshot() {
    let before = GeqState::default();
    let proposed = GeqState::flat(GeqType::Standard);
    let pending = PendingApply::new(
        2,
        before.clone(),
        proposed.clone(),
        None,
        InsertPoint::Post,
        "test transaction",
    );
    let snapshot = pending.recovery_snapshot();
    assert_eq!(snapshot.slot, 2);
    assert_eq!(snapshot.state.gains_db, before.gains_db);
    assert!(snapshot.note.contains("test transaction"));
    assert!(snapshot.note.starts_with("Recovery:"));
}

#[test]
fn writes_are_atomic_and_overwrite() {
    let (_dir, s) = storage();
    let mut curve = SavedCurve::new(TargetCurve::flat());
    s.save_curve(&curve).unwrap();
    curve.curve = TargetCurve::new(
        "Changed",
        vec![
            target_curves::TargetPoint::new(20.0, 1.0),
            target_curves::TargetPoint::new(20_000.0, 1.0),
        ],
    )
    .unwrap();
    s.save_curve(&curve).unwrap();

    let listed = s.list_curves().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].curve.name, "Changed");
    let leftovers: Vec<_> = fs::read_dir(s.root().join("curves"))
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().and_then(|e| e.to_str()) == Some("tmp"))
        .collect();
    assert!(leftovers.is_empty());
}

#[test]
fn lists_are_newest_first() {
    let (_dir, s) = storage();
    for (name, created) in [("Old", 100), ("New", 200)] {
        let mut curve = SavedCurve::new(TargetCurve::flat());
        curve.id = format!("curve-{name}");
        curve.created_epoch_s = created;
        curve.curve.name = name.into();
        s.save_curve(&curve).unwrap();
    }
    let listed = s.list_curves().unwrap();
    assert_eq!(listed[0].curve.name, "New");
    assert_eq!(listed[1].curve.name, "Old");
}
