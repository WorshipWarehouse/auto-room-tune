use super::*;
use crate::mock::MockTransport;

fn controller() -> WingController<MockTransport> {
    let mut c = WingController::new(MockTransport::standard());
    c.connect("192.0.2.10").unwrap();
    c
}

#[test]
fn a_quantized_preamp_write_is_not_a_failed_write() {
    // The WING stores a whole-decibel gain grid at high gain: ask for 39.5 dB
    // and it holds 40.0 dB. That is a correct write, not a verification error.
    let mut c = WingController::new(MockTransport::standard());
    c.connect("192.0.2.10").unwrap();
    c.transport_mut().quantize_input_gain(1.0);
    c.set_writes_enabled(true);

    let gain = c
        .set_input_gain(1, 39.5)
        .expect("a one-step quantization must verify");
    assert_eq!(gain, 40.0, "the read-back value is the real gain");
}

#[test]
fn a_preamp_write_the_console_ignores_still_fails() {
    let mut c = WingController::new(MockTransport::standard());
    c.connect("192.0.2.10").unwrap();
    let id = c
        .transport_mut()
        .node_id("/ch/1/in/set/$g")
        .expect("the preamp gain node");
    c.transport_mut().fail_readback_after_write(id);
    c.set_writes_enabled(true);

    assert!(
        c.set_input_gain(1, 30.0).is_err(),
        "a read-back outside one console step is still a failed write"
    );
}

fn proposal(changes: &[(usize, f64)]) -> GeqState {
    let mut state = GeqState::default();
    for &(band, gain) in changes {
        state.gains_db[band] = gain;
    }
    state
}

#[test]
fn connects_and_reads_identity() {
    let c = controller();
    let identity = c.identity().unwrap();
    assert_eq!(identity.name, "FOH WING");
    assert_eq!(identity.firmware, "3.0.5");
    assert_eq!(identity.serial, "TEST-0001");
}

#[test]
fn inventory_has_names_and_insert_assignments() {
    let mut c = controller();
    let strips = c.inventory().unwrap();
    let ch1 = strips
        .iter()
        .find(|s| s.destination == Destination::new(StripKind::Channel, 1))
        .unwrap();
    assert_eq!(ch1.name, "Lead Vocal");
    assert_eq!(ch1.post.fx, Some(1));
    assert!(ch1.post.on);
    assert_eq!(ch1.pre.fx, None);

    let ch2 = strips
        .iter()
        .find(|s| s.destination == Destination::new(StripKind::Channel, 2))
        .unwrap();
    assert!(!ch2.post.on);

    let bus1 = strips
        .iter()
        .find(|s| s.destination == Destination::new(StripKind::Bus, 1))
        .unwrap();
    assert_eq!(bus1.post.fx, Some(2));
    assert!(bus1.post.is_active_on(2));
}

#[test]
fn finds_geq_slots_and_reads_bands_through_discovery() {
    let mut c = controller();
    let slots = c.list_geq_slots().unwrap();
    assert_eq!(slots.iter().map(|s| s.slot).collect::<Vec<_>>(), vec![1, 2]);

    let state = c.read_geq(1).unwrap();
    assert_eq!(state.kind, GeqType::Standard);
    assert!(state.is_flat());

    let id = c.transport_mut().band_id(1, 4);
    c.transport_mut().write_float(id, 3.25).unwrap();
    assert_eq!(c.read_geq(1).unwrap().gains_db[4], 3.25);
}

#[test]
fn trim_write_changes_only_the_trim() {
    let mut c = controller();
    c.set_writes_enabled(true);
    let before = c.read_geq(1).unwrap();
    let receipt = c
        .set_geq_trim_verified(
            1,
            &before,
            -3.25,
            Destination::new(StripKind::Channel, 1),
            InsertPoint::Post,
        )
        .unwrap();
    assert!((receipt.after.trim_db + 3.25).abs() < 1e-9);
    assert_eq!(receipt.after.gains_db, before.gains_db);
    assert!(receipt.bands_written.is_empty());
}

#[test]
fn pia_trim_write_changes_only_the_built_in_output_gain() {
    let mut c = controller();
    c.set_writes_enabled(true);
    let dest = Destination::new(StripKind::Bus, 1);
    let before = c.read_geq_at(0, dest).unwrap();
    assert_eq!(before.kind, GeqType::Pia560);

    let receipt = c
        .set_geq_trim_verified(0, &before, -2.5, dest, InsertPoint::Post)
        .unwrap();
    assert!((receipt.after.trim_db + 2.5).abs() < 1e-9);
    assert_eq!(receipt.after.gains_db, before.gains_db);
    assert!(receipt.bands_written.is_empty());
    assert!((c.read_geq_at(0, dest).unwrap().trim_db + 2.5).abs() < 1e-9);
}

#[test]
fn trim_write_refuses_a_stale_geq_state() {
    let mut c = controller();
    c.set_writes_enabled(true);
    let before = c.read_geq(1).unwrap();
    c.set_geq_trim_verified(
        1,
        &before,
        -2.0,
        Destination::new(StripKind::Channel, 1),
        InsertPoint::Post,
    )
    .unwrap();
    let err = c
        .set_geq_trim_verified(
            1,
            &before,
            -4.0,
            Destination::new(StripKind::Channel, 1),
            InsertPoint::Post,
        )
        .unwrap_err();
    assert!(matches!(err, WingError::StateChanged));
}

#[test]
fn trim_write_uses_the_hardware_range_and_step() {
    let mut c = controller();
    c.set_writes_enabled(true);
    let before = c.read_geq(1).unwrap();
    let receipt = c
        .set_geq_trim_verified(
            1,
            &before,
            20.0,
            Destination::new(StripKind::Channel, 1),
            InsertPoint::Post,
        )
        .unwrap();
    assert!((receipt.after.trim_db - 15.0).abs() < 1e-9);
}

#[test]
fn a_snapshot_restore_can_return_the_trim() {
    let mut c = controller();
    c.set_writes_enabled(true);
    let before = c.read_geq(1).unwrap();
    c.set_geq_trim_verified(
        1,
        &before,
        -3.0,
        Destination::new(StripKind::Channel, 1),
        InsertPoint::Post,
    )
    .unwrap();
    let restored = c
        .restore_geq(
            1,
            &before,
            Destination::new(StripKind::Channel, 1),
            InsertPoint::Post,
        )
        .unwrap();
    assert!((restored.after.trim_db - before.trim_db).abs() < 1e-9);
}

#[test]
fn only_a_real_geq_model_is_listed() {
    let mut c = controller();
    c.transport_mut()
        .set("/fx/2/mdl", NodeValue::Text("PIA".into()));
    let slots = c.list_geq_slots().unwrap();
    assert_eq!(slots.iter().map(|s| s.slot).collect::<Vec<_>>(), vec![1]);
}

#[test]
fn reads_and_writes_the_built_in_pia_560() {
    let mut c = controller();
    let dest = Destination::new(StripKind::Bus, 1);
    let before = c.read_geq_at(0, dest).unwrap();
    assert_eq!(before.kind, GeqType::Pia560);
    assert!(before.is_flat());

    c.set_writes_enabled(true);
    let mut proposed = before.clone();
    proposed.gains_db[2] = 3.0;
    proposed.gains_db[17] = -1.5;
    proposed.trim_db = -0.5;
    let receipt = c
        .apply_geq_verified(0, &before, &proposed, dest, InsertPoint::Post)
        .unwrap();
    assert_eq!(receipt.slot, 0);
    assert_eq!(receipt.bands_written, vec![2, 17]);
    assert!((receipt.after.gains_db[2] - 3.0).abs() < 1e-9);
    assert!((receipt.after.trim_db + 0.5).abs() < 1e-9);
    let band_id = c.transport_mut().pia_band_id(0);
    assert!(c
        .transport_mut()
        .writes
        .iter()
        .any(|(id, _)| *id == band_id));
    let restored = c
        .restore_geq_verified(0, &receipt.after, &before, dest, InsertPoint::Post)
        .unwrap();
    assert!(restored.after.is_flat());
    assert!(restored.after.trim_db.abs() < 1e-9);
}

#[test]
fn pia_is_refused_on_a_channel_strip() {
    let mut c = controller();
    assert!(matches!(
        c.read_geq_at(0, Destination::new(StripKind::Channel, 1))
            .unwrap_err(),
        WingError::PiaUnavailable { .. }
    ));
}

#[test]
fn pia_without_output_gain_still_reads_and_writes_bands() {
    let mut c = controller();
    c.transport_mut().add_pia_without_gain("/main/2/eq");
    let dest = Destination::new(StripKind::Main, 2);
    let before = c.read_geq_at(0, dest).unwrap();
    assert_eq!(before.kind, GeqType::Pia560);
    assert!(before.is_flat());
    assert_eq!(before.trim_db, 0.0);

    c.set_writes_enabled(true);
    let mut proposed = before.clone();
    proposed.gains_db[2] = 2.0;
    let receipt = c
        .apply_geq_verified(0, &before, &proposed, dest, InsertPoint::Post)
        .unwrap();
    assert_eq!(receipt.bands_written, vec![2]);
    assert!((receipt.after.gains_db[2] - 2.0).abs() < 1e-9);
    assert_eq!(receipt.after.trim_db, 0.0);

    let mut trim_change = before.clone();
    trim_change.trim_db = 1.0;
    assert!(matches!(
        c.apply_geq_verified(0, &receipt.after, &trim_change, dest, InsertPoint::Post)
            .unwrap_err(),
        WingError::PiaUnavailable { .. }
    ));
}

#[test]
fn isolation_mutes_other_inputs_and_outputs_then_restores_them() {
    let mut c = controller();
    c.set_writes_enabled(true);
    let target = Destination::new(StripKind::Bus, 1);
    let snapshot = c.isolate_for_measurement(target, 1, &[3]).unwrap();
    assert!(!snapshot.is_empty());
    let mute = |c: &mut WingController<MockTransport>, kind, index| {
        c.read_strip_mute(Destination::new(kind, index)).unwrap()
    };
    // Reference mic and the oscillator feed stay live; another input is muted.
    assert_eq!(mute(&mut c, StripKind::Channel, 1), Some(false));
    assert_eq!(mute(&mut c, StripKind::Channel, 2), Some(true));
    assert_eq!(mute(&mut c, StripKind::Channel, 3), Some(false));
    // The target output stays live; every other output is muted.
    assert_eq!(mute(&mut c, StripKind::Bus, 1), Some(false));
    assert_eq!(mute(&mut c, StripKind::Aux, 1), Some(true));
    assert_eq!(mute(&mut c, StripKind::Main, 1), Some(true));
    assert_eq!(mute(&mut c, StripKind::Matrix, 1), Some(true));

    c.restore_strip_mutes(&snapshot).unwrap();
    for kind in StripKind::all() {
        for index in 1..=kind.max_index() {
            if let Some(muted) = mute(&mut c, kind, index) {
                assert!(!muted, "{} {index} should be restored", kind.label());
            }
        }
    }
}

#[test]
fn isolation_leaves_already_muted_strips_alone() {
    let mut c = controller();
    c.set_writes_enabled(true);
    let muted_input = Destination::new(StripKind::Channel, 1);
    c.set_strip_mute_verified(muted_input, true).unwrap();
    let target = Destination::new(StripKind::Main, 1);
    let snapshot = c.isolate_for_measurement(target, 2, &[]).unwrap();
    assert!(!snapshot
        .changed
        .iter()
        .any(|(destination, _)| *destination == muted_input));
    c.restore_strip_mutes(&snapshot).unwrap();
    assert_eq!(c.read_strip_mute(muted_input).unwrap(), Some(true));
}

#[test]
fn a_second_isolation_pass_records_no_new_changes() {
    let mut c = controller();
    c.set_writes_enabled(true);
    let target = Destination::new(StripKind::Bus, 1);
    let first = c.isolate_for_measurement(target, 1, &[3]).unwrap();
    let second = c.isolate_for_measurement(target, 1, &[3]).unwrap();
    assert!(second.is_empty());
    c.restore_strip_mutes(&first).unwrap();
}

#[test]
fn writes_are_disabled_by_default() {
    let mut c = controller();
    let err = c
        .write_geq_verified(
            1,
            &proposal(&[(0, 2.0)]),
            Destination::new(StripKind::Channel, 1),
            InsertPoint::Post,
        )
        .unwrap_err();
    assert!(matches!(err, WingError::WritesDisabled));
    assert!(c.transport_mut().writes.is_empty());
}

#[test]
fn verifies_destination_before_writing() {
    let mut c = controller();
    c.set_writes_enabled(true);
    let err = c
        .write_geq_verified(
            1,
            &proposal(&[(0, 2.0)]),
            Destination::new(StripKind::Channel, 2),
            InsertPoint::Post,
        )
        .unwrap_err();
    assert!(matches!(err, WingError::InsertNotAssigned { .. }));
    assert!(c.transport_mut().writes.is_empty());
}

#[test]
fn refuses_bypassed_insert() {
    let mut c = controller();
    c.set_writes_enabled(true);
    c.transport_mut()
        .set("/ch/1/postins/on", NodeValue::Integer(0));
    let err = c
        .write_geq_verified(
            1,
            &proposal(&[(0, 2.0)]),
            Destination::new(StripKind::Channel, 1),
            InsertPoint::Post,
        )
        .unwrap_err();
    assert!(matches!(err, WingError::InsertBypassed { .. }));
    assert!(c.transport_mut().writes.is_empty());
}

#[test]
fn refuses_to_change_geq_type() {
    let mut c = controller();
    c.set_writes_enabled(true);
    let mut p = proposal(&[(0, 2.0)]);
    p.kind = GeqType::TrueCurve;
    let err = c
        .write_geq_verified(
            1,
            &p,
            Destination::new(StripKind::Channel, 1),
            InsertPoint::Post,
        )
        .unwrap_err();
    assert!(matches!(err, WingError::KindChangeUnsupported));
}

#[test]
fn verified_write_returns_snapshot_and_can_be_restored() {
    let mut c = controller();
    c.set_writes_enabled(true);
    let p = proposal(&[(0, 2.0), (17, -1.5)]);
    let receipt = c
        .write_geq_verified(
            1,
            &p,
            Destination::new(StripKind::Channel, 1),
            InsertPoint::Post,
        )
        .unwrap();
    assert_eq!(receipt.bands_written, vec![0, 17]);
    assert!(receipt.before.is_flat());
    assert_eq!(receipt.after.gains_db[0], 2.0);
    assert_eq!(receipt.after.gains_db[17], -1.5);

    let restored = c
        .restore_geq(
            1,
            &receipt.before,
            Destination::new(StripKind::Channel, 1),
            InsertPoint::Post,
        )
        .unwrap();
    assert!(restored.after.is_flat());
    assert_eq!(restored.bands_written, vec![0, 17]);
}

#[test]
fn apply_refuses_stale_expected_state_without_writing() {
    let mut c = controller();
    c.set_writes_enabled(true);
    let expected = c.read_geq(1).unwrap();

    // Simulate someone changing the console after the proposal was reviewed.
    let band = c.transport_mut().band_id(1, 0);
    c.transport_mut().write_float(band, 4.0).unwrap();
    let writes_before = c.transport_mut().writes.len();

    let err = c
        .apply_geq_verified(
            1,
            &expected,
            &proposal(&[(0, 2.0)]),
            Destination::new(StripKind::Channel, 1),
            InsertPoint::Post,
        )
        .unwrap_err();
    assert!(matches!(err, WingError::StateChanged));
    assert_eq!(c.transport_mut().writes.len(), writes_before);
}

#[test]
fn apply_writes_when_expected_state_still_matches() {
    let mut c = controller();
    c.set_writes_enabled(true);
    let expected = c.read_geq(1).unwrap();
    let receipt = c
        .apply_geq_verified(
            1,
            &expected,
            &proposal(&[(0, 2.0)]),
            Destination::new(StripKind::Channel, 1),
            InsertPoint::Post,
        )
        .unwrap();
    assert_eq!(receipt.bands_written, vec![0]);
    assert_eq!(c.read_geq(1).unwrap().gains_db[0], 2.0);
}

#[test]
fn failed_readback_rolls_back_earlier_bands() {
    let mut c = controller();
    c.set_writes_enabled(true);
    let bad = c.transport_mut().band_id(1, 7);
    c.transport_mut().fail_readback_after_write(bad);
    let err = c
        .write_geq_verified(
            1,
            &proposal(&[(0, 1.0), (7, 1.0)]),
            Destination::new(StripKind::Channel, 1),
            InsertPoint::Post,
        )
        .unwrap_err();
    match err {
        WingError::WriteFailed { rollback, .. } => {
            assert!(rollback.contains("restored"), "{rollback}")
        }
        other => panic!("unexpected {other:?}"),
    }
    let state = c.read_geq(1).unwrap();
    assert!(state.is_flat(), "rollback failed: {:?}", state.gains_db);
}

#[test]
fn rollback_failure_is_reported_instead_of_a_clean_restore() {
    let mut c = controller();
    c.set_writes_enabled(true);
    let bad = c.transport_mut().band_id(1, 7);
    // The console rejects the band's read-back and then refuses the rollback
    // write to the same node. The operator must be told the console is not
    // restored, not given a generic failure.
    c.transport_mut().fail_readback_after_write(bad);
    c.transport_mut().fail_writes_for(bad);
    let err = c
        .write_geq_verified(
            1,
            &proposal(&[(0, 1.0), (7, 1.0)]),
            Destination::new(StripKind::Channel, 1),
            InsertPoint::Post,
        )
        .unwrap_err();
    match err {
        WingError::WriteFailed { rollback, .. } => {
            assert!(rollback.contains("FAILED"), "{rollback}");
            assert!(
                rollback.contains("could not restore"),
                "the failure is described, not reported as a clean restore: {rollback}"
            );
        }
        other => panic!("unexpected {other:?}"),
    }
    // Bands that could still be restored were restored.
    assert_eq!(c.read_geq(1).unwrap().gains_db[0], 0.0);
}

#[test]
fn a_delayed_write_reply_is_reported_and_the_band_is_restored() {
    let mut c = controller();
    c.set_writes_enabled(true);
    let expected = c.read_geq(1).unwrap();
    let late = c.transport_mut().band_id(1, 4);
    // The console stores the value but the acknowledgement misses the
    // transport window. The transaction must not be reported as a success,
    // and the band that was already written must be put back.
    c.transport_mut().delay_write_reply_for(late);
    let err = c
        .apply_geq_verified(
            1,
            &expected,
            &proposal(&[(4, 3.0)]),
            Destination::new(StripKind::Channel, 1),
            InsertPoint::Post,
        )
        .unwrap_err();
    match err {
        WingError::WriteFailed {
            message, rollback, ..
        } => {
            assert!(message.contains("did not answer in time"), "{message}");
            assert!(rollback.contains("restored"), "{rollback}");
        }
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(c.read_geq(1).unwrap().gains_db[4], 0.0);
}

#[test]
fn a_disconnect_during_the_apply_is_reported_as_not_restored() {
    let mut c = controller();
    c.set_writes_enabled(true);
    let expected = c.read_geq(1).unwrap();
    // One band is written, then the link drops. The read-back and the
    // rollback cannot reach the console, so the operator must be told the
    // console is not restored.
    c.transport_mut().disconnect_after_writes(1);
    let err = c
        .apply_geq_verified(
            1,
            &expected,
            &proposal(&[(2, 2.0), (3, 2.0)]),
            Destination::new(StripKind::Channel, 1),
            InsertPoint::Post,
        )
        .unwrap_err();
    match err {
        WingError::WriteFailed {
            message, rollback, ..
        } => {
            assert!(message.contains("disconnected"), "{message}");
            assert!(rollback.contains("FAILED"), "{rollback}");
            assert!(
                rollback.contains("could not restore"),
                "the failure is described, not reported as a clean restore: {rollback}"
            );
        }
        other => panic!("unexpected {other:?}"),
    }
    assert!(c.read_geq(1).is_err(), "the link stays down");
}

#[test]
fn a_geq_model_without_band_nodes_is_refused() {
    let mut c = controller();
    c.set_writes_enabled(true);
    c.transport_mut()
        .set("/fx/3/mdl", NodeValue::Text("GEQ".into()));
    let err = c.read_geq(3).unwrap_err();
    assert!(matches!(
        err,
        WingError::GeqUnavailable { .. } | WingError::UnknownPath(_)
    ));
}

#[test]
fn oscillator_read_stop_and_start() {
    let mut c = controller();
    let state = c.read_oscillator(1).unwrap();
    assert_eq!(state.mode, "PINK");
    assert!(!state.muted);
    assert_eq!(state.frequency_hz, 1000.0);

    // Emergency mute must work even without an enabled write session; only
    // unmuting requires the confirmed gate.
    assert!(c.stop_oscillator(1).unwrap().muted);
    assert!(matches!(
        c.start_oscillator(1).unwrap_err(),
        WingError::WritesDisabled
    ));
    c.set_writes_enabled(true);
    assert!(!c.start_oscillator(1).unwrap().muted);
}

#[test]
fn oscillator_configuration_validates_and_verifies() {
    let mut c = controller();
    c.set_writes_enabled(true);
    assert!(matches!(
        c.configure_oscillator(1, "NOISE", 1000.0, -20.0)
            .unwrap_err(),
        WingError::InvalidValue(_)
    ));
    assert!(matches!(
        c.configure_oscillator(1, "PINK", 5.0, -20.0).unwrap_err(),
        WingError::InvalidValue(_)
    ));
    let state = c.configure_oscillator(1, "pink", 500.0, -18.0).unwrap();
    assert_eq!(state.mode, "PINK");
    assert_eq!(state.frequency_hz, 500.0);
    assert_eq!(state.level_db, -18.0);
}

#[test]
fn oscillator_routing_is_read_only_and_reported() {
    let mut c = controller();
    assert_eq!(c.oscillator_routed_channels().unwrap(), vec![3]);
}

#[test]
fn parses_fx_insert_tokens() {
    assert_eq!(parse_fx_token("FX1"), Some(1));
    assert_eq!(parse_fx_token(" fx16 "), Some(16));
    assert_eq!(parse_fx_token("NONE"), None);
    assert_eq!(parse_fx_token("FX0"), None);
    assert_eq!(parse_fx_token("FX17"), None);
}
