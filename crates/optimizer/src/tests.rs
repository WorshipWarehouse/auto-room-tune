use super::*;
use geq::{GeqModel, GeqState, GeqType, BAND_CENTERS_HZ};
use measurement::{FrequencyResponse, ResponsePoint};
use target_curves::{TargetCurve, TargetPoint};

fn response(shape: impl Fn(f64) -> f64) -> FrequencyResponse {
    let freqs = log_grid(20.0, 20_000.0, 260);
    FrequencyResponse::new(
        freqs
            .iter()
            .map(|&frequency_hz| ResponsePoint {
                frequency_hz,
                gain_db: shape(frequency_hz),
            })
            .collect(),
    )
    .unwrap()
}

fn target(shape: impl Fn(f64) -> f64) -> TargetCurve {
    let points = (0..80)
        .map(|i| {
            let f = 20.0 * 1000f64.powf(i as f64 / 79.0);
            TargetPoint::new(f, shape(f))
        })
        .collect();
    TargetCurve::new("test", points).unwrap()
}

fn bump(f: f64, center: f64, db: f64, width_octaves: f64) -> f64 {
    let d = (f / center).log2() / width_octaves;
    db * (-0.5 * d * d).exp()
}

fn run(
    measured: &FrequencyResponse,
    target: &TargetCurve,
    current: &GeqState,
    cfg: &OptimizerConfig,
) -> EqProposal {
    optimize(measured, target, current, &GeqModel::default(), cfg).unwrap()
}

#[test]
fn flat_input_produces_no_change() {
    let measured = response(|_| 0.0);
    let p = run(
        &measured,
        &TargetCurve::flat(),
        &GeqState::default(),
        &OptimizerConfig::default(),
    );
    assert_eq!(p.bands_changed, 0);
    assert!(p.proposed.is_flat());
    assert!(p.rms_error_before_db < 1e-9);
    assert!(!p.needs_second_pass);
    assert!(p.warnings.is_empty(), "{:?}", p.warnings);
}

#[test]
fn pia_560_correction_only_moves_its_ten_bands() {
    let measured = response(|f| bump(f, 63.0, 6.0, 0.5));
    let cfg = OptimizerConfig {
        max_change_per_pass_db: 8.0,
        max_cut_db: -8.0,
        ..OptimizerConfig::default()
    };
    let p = run(
        &measured,
        &TargetCurve::flat(),
        &GeqState::flat(GeqType::Pia560),
        &cfg,
    );
    assert!(p.improvement_db() > 0.5, "{}", p.improvement_db());
    assert!(
        p.proposed.gains_db[5] < -1.0,
        "{:?}",
        p.proposed.gains_db[5]
    );
    for (i, gain) in p.proposed.gains_db.iter().enumerate() {
        if !geq::PIA_BAND_INDICES.contains(&i) {
            assert_eq!(*gain, 0.0, "inactive band {i} was changed");
        }
    }
}

#[test]
fn removes_a_broad_hump_and_improves_the_error() {
    let measured = response(|f| bump(f, 100.0, 6.0, 0.5));
    let cfg = OptimizerConfig {
        max_change_per_pass_db: 8.0,
        max_cut_db: -8.0,
        ..OptimizerConfig::default()
    };
    let p = run(&measured, &TargetCurve::flat(), &GeqState::default(), &cfg);
    assert!(
        p.improvement_db() > 1.0,
        "improvement {}",
        p.improvement_db()
    );
    assert!(p.rms_error_after_db < p.rms_error_before_db);
    // 100 Hz band index 7.
    assert!(p.proposed.gains_db[7] < -1.0, "{:?}", p.proposed.gains_db);
    assert!(p.proposed.gains_db[7] >= cfg.max_cut_db - 1e-9);
    assert!(p.is_worthwhile());
}

#[test]
fn default_per_pass_limit_is_never_exceeded() {
    let measured = response(|f| bump(f, 1000.0, 8.0, 0.7));
    let cfg = OptimizerConfig::default();
    let p = run(&measured, &TargetCurve::flat(), &GeqState::default(), &cfg);
    for d in p.delta_db {
        assert!(d.abs() <= cfg.max_change_per_pass_db + 1e-9, "delta {d}");
    }
    assert!(
        p.needs_second_pass,
        "a large correction should ask for another pass"
    );
}

#[test]
fn boost_limit_caps_the_proposal() {
    let measured = response(|f| -bump(f, 2000.0, 9.0, 0.8));
    let cfg = OptimizerConfig {
        max_change_per_pass_db: 9.0,
        ..OptimizerConfig::default()
    };
    let p = run(&measured, &TargetCurve::flat(), &GeqState::default(), &cfg);
    let b = BAND_CENTERS_HZ
        .iter()
        .position(|&f| (f - 2000.0).abs() < 1.0)
        .unwrap();
    assert!(p.proposed.gains_db[b] <= 3.0 + 1e-9);
    assert!(p.proposed.gains_db[b] > 1.0);
    assert!(p.warnings.iter().any(|w| w.contains("boost limit")));
}

#[test]
fn deep_null_is_detected_and_not_boosted() {
    let measured = response(|f| -bump(f, 1000.0, 25.0, 0.06));
    let cfg = OptimizerConfig {
        max_change_per_pass_db: 9.0,
        ..OptimizerConfig::default()
    };
    let p = run(&measured, &TargetCurve::flat(), &GeqState::default(), &cfg);
    let k = BAND_CENTERS_HZ
        .iter()
        .position(|&f| (f - 1000.0).abs() < 1.0)
        .unwrap();
    assert!(p.blocked_bands.contains(&k), "{:?}", p.blocked_bands);
    assert!(
        p.proposed.gains_db[k] <= 0.0 + 1e-9,
        "{}",
        p.proposed.gains_db[k]
    );
    assert!(p.warnings.iter().any(|w| w.contains("null")));
}

#[test]
fn adjacent_slope_limit_is_enforced() {
    let measured = response(|f| -bump(f, 1000.0, 6.0, 0.55));
    let cfg = OptimizerConfig {
        max_change_per_pass_db: 8.0,
        max_adjacent_delta_db: 1.5,
        ..OptimizerConfig::default()
    };
    let p = run(&measured, &TargetCurve::flat(), &GeqState::default(), &cfg);
    for pair in p.proposed.gains_db.windows(2) {
        assert!(
            (pair[1] - pair[0]).abs() <= cfg.max_adjacent_delta_db + 1e-6,
            "slope {:?}",
            p.proposed.gains_db
        );
    }
}

#[test]
fn prediction_is_measured_plus_the_geq_delta() {
    let measured = response(|f| bump(f, 120.0, 4.0, 0.7) - bump(f, 5000.0, 5.0, 0.5));
    let cfg = OptimizerConfig {
        max_change_per_pass_db: 6.0,
        ..OptimizerConfig::default()
    };
    let current = GeqState::default();
    let model = GeqModel::default();
    let p = run(&measured, &TargetCurve::flat(), &current, &cfg);
    for (i, &f) in p.frequencies.iter().enumerate() {
        let base = interp_values(
            &p.measured
                .iter()
                .map(|p| p.frequency_hz)
                .collect::<Vec<_>>(),
            &p.measured.iter().map(|p| p.gain_db).collect::<Vec<_>>(),
            f,
        );
        let delta = model.response_db(&p.proposed, &[f])[0] - model.response_db(&current, &[f])[0];
        assert!((p.prediction[i].gain_db - (base + delta)).abs() < 1e-9);
    }
}

#[test]
fn every_candidate_respects_absolute_and_step_limits() {
    let cases = [
        (100.0, 6.0, 0.4),
        (1000.0, -5.0, 1.2),
        (8000.0, 4.0, 0.3),
        (63.0, -3.0, 0.6),
    ];
    for (center, db, width) in cases {
        let measured = response(|f| bump(f, center, db, width));
        let current = GeqState {
            gains_db: std::array::from_fn(|i| if i % 3 == 0 { 0.75 } else { -0.5 }),
            kind: GeqType::Standard,
            trim_db: 0.0,
        };
        let cfg = OptimizerConfig {
            max_change_per_pass_db: 5.0,
            ..OptimizerConfig::default()
        };
        let p = run(&measured, &TargetCurve::flat(), &current, &cfg);
        for i in 0..BAND_COUNT {
            let g = p.proposed.gains_db[i];
            assert!(g >= cfg.max_cut_db - 1e-9);
            assert!(g <= cfg.max_boost_db + 1e-9);
            assert!((p.delta_db[i]).abs() <= cfg.max_change_per_pass_db + 1e-9);
            assert!((g / 0.25 - (g / 0.25).round()).abs() < 1e-9);
        }
    }
}

#[test]
fn true_curve_kind_is_modelled_separately() {
    let measured = response(|f| bump(f, 500.0, 6.0, 0.6));
    let cfg = OptimizerConfig {
        max_change_per_pass_db: 8.0,
        ..OptimizerConfig::default()
    };
    let mut current = GeqState::default();
    current.kind = GeqType::TrueCurve;
    let p = run(&measured, &TargetCurve::flat(), &current, &cfg);
    assert_eq!(p.proposed.kind, GeqType::TrueCurve);
    assert!(p.improvement_db() > 0.5);
    let model = GeqModel::default();
    let before = model.response_db(&current, &p.frequencies);
    let after = model.response_db(&p.proposed, &p.frequencies);
    assert!(after.iter().any(|v| v.abs() > 0.5));
    assert!(before.iter().all(|v| v.abs() < 1e-9));
}

#[test]
fn target_offset_is_ignored() {
    let measured = response(|f| bump(f, 1000.0, 4.0, 0.8));
    let flat = TargetCurve::flat();
    let lifted = target(|_| 6.0);
    let cfg = OptimizerConfig {
        max_change_per_pass_db: 6.0,
        ..OptimizerConfig::default()
    };
    let a = run(&measured, &flat, &GeqState::default(), &cfg);
    let b = run(&measured, &lifted, &GeqState::default(), &cfg);
    for i in 0..BAND_COUNT {
        assert!((a.proposed.gains_db[i] - b.proposed.gains_db[i]).abs() < 0.26);
    }
}

#[test]
fn respects_a_known_console_state() {
    let measured = response(|f| bump(f, 250.0, 5.0, 0.5));
    let mut current = GeqState::default();
    current.gains_db[6] = 2.0; // 80 Hz
    current.gains_db[11] = -2.0; // 250 Hz
    let cfg = OptimizerConfig {
        max_change_per_pass_db: 6.0,
        ..OptimizerConfig::default()
    };
    let p = run(&measured, &TargetCurve::flat(), &current, &cfg);
    // A band already at the boost limit must not be boosted further.
    assert!(p.proposed.gains_db[6] <= 3.0 + 1e-9);
    // The cut at 250 Hz should deepen, not be forgotten.
    assert!(p.proposed.gains_db[11] < current.gains_db[11]);
    assert!((p.proposed.gains_db[11] - current.gains_db[11]).abs() <= 6.0 + 1e-9);
}
