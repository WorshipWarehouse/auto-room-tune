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
fn repeated_passes_reduce_the_error_then_stop_changing_bands() {
    // The room response the solver sees is the same hump plus the modelled
    // console GEQ, so a second pass measures what the first pass predicted.
    let model = GeqModel::default();
    let freqs = log_grid(20.0, 20_000.0, 260);
    let room: Vec<f64> = freqs
        .iter()
        .map(|f| bump(*f, 100.0, 9.0, 0.5) - bump(*f, 2_500.0, 4.0, 0.6))
        .collect();
    let measured = |extra: &[f64]| {
        FrequencyResponse::new(
            freqs
                .iter()
                .zip(extra.iter())
                .zip(room.iter())
                .map(|((f, geq), base)| ResponsePoint {
                    frequency_hz: *f,
                    gain_db: base + geq,
                })
                .collect(),
        )
        .unwrap()
    };
    let cfg = OptimizerConfig {
        max_change_per_pass_db: 4.0,
        ..OptimizerConfig::default()
    };

    let pass1 = run(
        &measured(&vec![0.0; freqs.len()]),
        &TargetCurve::flat(),
        &GeqState::default(),
        &cfg,
    );
    assert!(pass1.bands_changed > 0);
    assert!(pass1.rms_error_after_db < pass1.rms_error_before_db);

    let applied = model.response_db(&pass1.proposed, &freqs);
    let pass2 = run(
        &measured(&applied),
        &TargetCurve::flat(),
        &pass1.proposed,
        &cfg,
    );
    // The prediction from pass 1 is what the next measurement actually sees.
    assert!(
        (pass2.rms_error_before_db - pass1.rms_error_after_db).abs() < 0.5,
        "predicted {:.2} dB, measured {:.2} dB",
        pass1.rms_error_after_db,
        pass2.rms_error_before_db
    );
    assert!(
        pass2.rms_error_after_db <= pass2.rms_error_before_db + 1e-9,
        "a second pass must not make the error worse"
    );
    assert!(
        pass2.bands_changed < pass1.bands_changed,
        "pass 1 moved {} bands, pass 2 moved {}",
        pass1.bands_changed,
        pass2.bands_changed
    );
}

#[test]
fn the_default_pass_can_move_past_the_old_six_decibel_ceiling() {
    let measured = response(|f| bump(f, 1000.0, 20.0, 0.7));
    let cfg = OptimizerConfig::default();
    let p = run(&measured, &TargetCurve::flat(), &GeqState::default(), &cfg);
    for d in p.delta_db {
        assert!(d.abs() <= cfg.max_change_per_pass_db + 1e-9, "delta {d}");
    }
    assert!(
        p.proposed.gains_db.iter().any(|g| *g < -6.0),
        "a large hump should be cut harder than the old 6 dB ceiling: {:?}",
        p.proposed.gains_db
    );
}

#[test]
fn a_band_at_the_cut_limit_does_not_promise_another_pass() {
    let measured = response(|f| bump(f, 1000.0, 20.0, 0.7));
    let cfg = OptimizerConfig {
        max_cut_db: -6.0,
        max_change_per_pass_db: 6.0,
        ..OptimizerConfig::default()
    };
    let p = run(&measured, &TargetCurve::flat(), &GeqState::default(), &cfg);
    // 1 kHz is band 17 and needs more cut than the limit allows.
    assert!((p.proposed.gains_db[17] - cfg.max_cut_db).abs() < 1e-9);
    assert!(!p.needs_second_pass);
}

#[test]
fn boost_limit_caps_the_proposal() {
    let measured = response(|f| -bump(f, 2000.0, 9.0, 0.8));
    let cfg = OptimizerConfig {
        max_boost_db: 3.0,
        max_change_per_pass_db: 9.0,
        ..OptimizerConfig::default()
    };
    let p = run(&measured, &TargetCurve::flat(), &GeqState::default(), &cfg);
    let b = BAND_CENTERS_HZ
        .iter()
        .position(|&f| (f - 2000.0).abs() < 1.0)
        .unwrap();
    assert!(p.proposed.gains_db[b] <= cfg.max_boost_db + 1e-9);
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
    let current = GeqState {
        kind: GeqType::TrueCurve,
        ..GeqState::default()
    };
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

#[test]
fn band_outside_the_absolute_range_moves_only_one_pass() {
    let mut current = GeqState::default();
    current.gains_db[7] = -12.0; // 100 Hz is already below the -6 dB limit
    let cfg = OptimizerConfig {
        max_cut_db: -6.0,
        max_change_per_pass_db: 2.0,
        ..OptimizerConfig::default()
    };
    let (lo, hi) = limits(7, &current, &cfg);
    assert!((lo + 12.0).abs() < 1e-9, "lo={lo}");
    assert!((hi + 10.0).abs() < 1e-9, "hi={hi}");

    let mut state = current.clone();
    state.gains_db[7] = -6.0;
    let caps = [cfg.max_boost_db; BAND_COUNT];
    enforce_limits(&mut state, &current, &cfg, &caps);
    assert!(
        (state.gains_db[7] + 10.0).abs() < 1e-9,
        "a legal target must not be jumped to in one pass: {}",
        state.gains_db[7]
    );
}

#[test]
fn null_cap_never_forces_a_multi_pass_jump() {
    let mut current = GeqState::default();
    current.gains_db[17] = 5.0; // 1 kHz, above the +3 dB limit and a null cap
    let cfg = OptimizerConfig {
        max_change_per_pass_db: 2.0,
        ..OptimizerConfig::default()
    };
    let mut caps = [cfg.max_boost_db; BAND_COUNT];
    caps[17] = 0.0;
    let mut state = current.clone();
    state.gains_db[17] = 0.0;
    enforce_limits(&mut state, &current, &cfg, &caps);
    assert!(
        (state.gains_db[17] - 3.0).abs() < 1e-9,
        "moved {} dB in one pass",
        state.gains_db[17] - current.gains_db[17]
    );
}

#[test]
fn max_boost_reports_movement_not_absolute_band_value() {
    let measured = response(|f| -bump(f, 100.0, 5.0, 0.5));
    let cfg = OptimizerConfig::default();
    let mut current = GeqState::default();
    // Sit every band at the boost ceiling: no legal upward move exists, so the
    // reported boost must be the movement (zero), not the absolute +6 dB the
    // bands happen to carry.
    current.gains_db.fill(cfg.max_boost_db);
    let p = run(&measured, &TargetCurve::flat(), &current, &cfg);
    assert!(
        p.max_boost_used_db <= 1e-9,
        "reported absolute boost instead of movement: {}",
        p.max_boost_used_db
    );
}

#[test]
fn existing_band_gain_is_not_pulled_to_zero_by_regularization() {
    let measured = response(|_| 0.0);
    let mut current = GeqState::default();
    current.gains_db[7] = 3.0; // 100 Hz, already within the +3 dB limit
    let cfg = OptimizerConfig {
        max_change_per_pass_db: 6.0,
        ..OptimizerConfig::default()
    };
    let p = run(&measured, &TargetCurve::flat(), &current, &cfg);
    assert!(
        (p.proposed.gains_db[7] - 3.0).abs() <= 0.25 + 1e-9,
        "regularization pulled an existing correct band to {}",
        p.proposed.gains_db[7]
    );
}

#[test]
fn out_of_range_band_can_move_toward_the_limit_through_the_gate() {
    let measured = response(|_| 0.0);
    let mut current = GeqState::default();
    current.gains_db[7] = -12.0; // below the -6 dB absolute limit
    let cfg = OptimizerConfig {
        max_cut_db: -6.0,
        max_change_per_pass_db: 2.0,
        max_adjacent_delta_db: 2.5,
        ..OptimizerConfig::default()
    };
    let p = run(&measured, &TargetCurve::flat(), &current, &cfg);
    assert!(
        (p.proposed.gains_db[7] + 10.0).abs() < 1e-6,
        "expected one 2 dB step toward the range, got {}",
        p.proposed.gains_db[7]
    );
    assert!(
        p.constraints_satisfied(),
        "a one-pass recovery move must not be rejected by the apply gate"
    );
}

#[test]
fn constraints_satisfied_rejects_a_delta_that_disagrees_with_the_states() {
    let measured = response(|f| bump(f, 1000.0, 6.0, 0.6));
    let cfg = OptimizerConfig {
        max_change_per_pass_db: 6.0,
        max_boost_db: 6.0,
        max_cut_db: -6.0,
        max_adjacent_delta_db: 6.0,
        ..OptimizerConfig::default()
    };
    let mut p = run(&measured, &TargetCurve::flat(), &GeqState::default(), &cfg);
    p.proposed.gains_db.fill(0.0);
    p.delta_db.fill(0.0);
    p.proposed.gains_db[7] = 3.0;
    p.delta_db[7] = 0.0; // the states actually moved 3 dB
    assert!(!p.constraints_satisfied());
}

#[test]
fn constraints_satisfied_rejects_adjacency_even_when_the_step_is_legal() {
    let measured = response(|f| bump(f, 1000.0, 6.0, 0.6));
    let cfg = OptimizerConfig {
        max_change_per_pass_db: 6.0,
        max_boost_db: 6.0,
        max_cut_db: -6.0,
        max_adjacent_delta_db: 1.5,
        ..OptimizerConfig::default()
    };
    let mut p = run(&measured, &TargetCurve::flat(), &GeqState::default(), &cfg);
    assert!(p.constraints_satisfied());
    p.proposed.gains_db.fill(0.0);
    p.delta_db.fill(0.0);
    p.proposed.gains_db[7] = 3.0;
    p.delta_db[7] = 3.0; // legal absolute value and legal per-pass step
    p.proposed.gains_db[8] = 0.0;
    assert!(
        !p.constraints_satisfied(),
        "a 3 dB adjacent slope must be rejected by the 1.5 dB limit"
    );
}

#[test]
fn constraints_satisfied_rejects_unquantized_gain() {
    let measured = response(|f| bump(f, 1000.0, 6.0, 0.6));
    let cfg = OptimizerConfig {
        max_change_per_pass_db: 6.0,
        max_boost_db: 6.0,
        max_cut_db: -6.0,
        max_adjacent_delta_db: 6.0,
        ..OptimizerConfig::default()
    };
    let mut p = run(&measured, &TargetCurve::flat(), &GeqState::default(), &cfg);
    p.proposed.gains_db.fill(0.0);
    p.delta_db.fill(0.0);
    p.proposed.gains_db[7] = 1.1; // not a multiple of the 0.25 dB step
    p.delta_db[7] = 1.1;
    assert!(!p.constraints_satisfied());
}

#[test]
fn constraints_satisfied_rejects_a_manual_violation() {
    let measured = response(|f| bump(f, 1000.0, 6.0, 0.6));
    let cfg = OptimizerConfig {
        max_change_per_pass_db: 6.0,
        ..OptimizerConfig::default()
    };
    let mut p = run(&measured, &TargetCurve::flat(), &GeqState::default(), &cfg);
    assert!(
        p.constraints_satisfied(),
        "generated proposal should be legal"
    );
    p.proposed.gains_db[17] = 6.0;
    p.delta_db[17] = 6.0;
    assert!(!p.constraints_satisfied());
}
