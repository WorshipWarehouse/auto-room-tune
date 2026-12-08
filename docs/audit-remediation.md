# Audit remediation matrix

This document maps the independent Fresh-Eyes Audit to the implementation. It is
deliberately conservative: **code written is not the same as tested, and tested
is not the same as hardware-verified.** Statuses use the audit's model:

`NOT STARTED` · `INVESTIGATING` · `IMPLEMENTING` · `IMPLEMENTED` · `TESTED` ·
`HARDWARE VERIFIED` · `INDEPENDENTLY VALIDATED` · `CLOSED`

Baseline: `7e39a9e` (`Make speaker solo optional and accept PIA EQs without output
gain`). The repository was clean at the start of this pass.

## What this build is

A **magnitude-response tonal-balance assistant** for the Behringer WING. It
measures one-twelfth-octave magnitude at one microphone position and writes a
constrained GEQ/PIA correction. It does **not** measure phase, impulse response,
coherence, propagation delay, polarity, crossover alignment or a spatial
average, and the README/UI no longer claim room correction or system alignment.

## High-priority findings

| ID | Finding | Status | Evidence / remaining work |
|---|---|---|---|
| P0-1 | WING RTA contract unverified on hardware | **NOT STARTED / BLOCKED** | No physical WING or firmware capture is available. Calibration is applied on the native grid and clipping is detected, but payload scaling, band mapping, meter offsets and frame cadence still need a versioned hardware profile. Do not call the path verified. |
| P0-2 | No console-side dead-man / validated watchdog | **NOT STARTED / BLOCKED** | A software journal and Stop guard exist, but a console-side lease or validated external watchdog requires hardware/protocol work. Unattended operation is not claimed. |
| P0-3 | Per-pass limit defect | **TESTED** | `optimizer::limits` intersects the absolute range with the per-pass window. The apply gate now derives movement from current/proposed (never from a separately supplied delta), allows an inherited out-of-range band to move toward the range by one pass, and rejects an unquantized gain or a newly worse adjacency. Tests: `band_outside_the_absolute_range_moves_only_one_pass`, `out_of_range_band_can_move_toward_the_limit_through_the_gate`, `constraints_satisfied_rejects_a_delta_that_disagrees_with_the_states`, `constraints_satisfied_rejects_unquantized_gain`. |
| P0-4 | WING path ignored calibration and clipping | **IMPLEMENTED / TESTED (software)** | `rta_spectrum_frame` applies `MicCalibration` on the native 120-band grid before interpolation and records the calibration name. Full-scale input is marked clipped. The clipping ceiling is provisional until G1 confirms the meter scale. Tests: `wing_rta_frame_applies_mic_calibration_on_the_native_grid`, `wing_rta_frame_marks_a_full_scale_input_as_clipped`. |
| P1-1 | No durable transaction journal / crash recovery | **IMPLEMENTED / TESTED (core)** | `PendingApply` is fsynced before every apply/restore. A new write is refused while an unresolved journal exists, so a retry cannot overwrite the only before-state. On startup it becomes a History recovery snapshot and a persistent Start-page warning; recovery never writes automatically. Tests: `pending_apply_round_trips_and_clears`, `pending_journal_becomes_a_reviewed_recovery_snapshot`. A failed in-session apply surfaces the journal in the Start recovery card, which can save the reviewed snapshot and clear the journal without restarting. The snapshot note includes the journal id, so retrying a failed clear does not duplicate it; a clear failure stays visible. The journal covers GEQ apply/restore, not the trim or pan/main-balance writes; those remain separate gated operations and are a documented gap. End-to-end process-kill test still required. |
| P1-2 | Stop during Apply claimed safety while writes continued | **IMPLEMENTED** | Stop during Apply mutes the oscillator immediately but keeps the RTA/preamp and the transaction open until the verified write event. The run is marked cancelled only after verification. Needs a fault-injection test with a delayed mock console. |
| P1-3 | Fixed 30 s Apply timeout could report failure while writes continued | **IMPLEMENTED / PARTIAL** | Automatic and manual applies now use a 90 s response window, report “outcome unknown”, keep the journal, and do not restore/declare success while the worker may be writing. There is still no per-band progress channel, so this is a truthful timeout, not progress-based cancellation. |
| P1-4 | Verification failure could leave the applied correction live | **PARTIAL** | The controller already rolls back written bands and trim and reports rollback failure; the app now keeps a journal and a recovery snapshot if the outcome is unknown. A forced rollback-failure test and an app-level automatic restore are still missing. |
| P1-5 | Oscillator mode/frequency not restored | **IMPLEMENTED / PARTIAL TEST** | `PrepareAuto` captures the full `OscillatorState`; the normal exit path and the cancelled-prepare path restore mode, frequency and level, then mute. Unit test: `accepted_preparation_enters_gain_setup`. A mock-console test of the cancelled path is still missing. |
| P1-6 | Measurement confidence insufficient | **PARTIAL** | Added calibration provenance, clipping, source-specific phantom/USB preflight, native-grid calibration, actual inter-frame timing, and existing stability/level/loopback checks. The preflight flags reset on every launch, on console reconnect, and on source/device/channel changes; USB capture must report the selected device and channel before measuring. Still missing: signal-off noise floor, per-band SNR, run-to-run repeatability, spatial coverage and a confidence score. Do not claim coherence. |
| P1-7 | Product claimed room correction/system alignment | **FIXED (claims)** | README/UI say tonal balance and magnitude response; a “What this measures — and what it does not” section names the missing phase/IR/coherence/alignment capabilities. The stale screenshot and “leave the room” claims were removed, not merely relabelled. Remaining “room” words describe the physical space, not a correction promise. |
| P1-8 | `app` god-crate; workflow not headless | **NOT STARTED** | No extraction yet. The auto state machine remains in `auto_tune.rs` and the app layer. |
| P1-9 | Review is not the complete trust centerpiece | **NOT STARTED** | Review still lacks per-band explanation, confidence, snapshot summary and explicit tradeoffs. |
| P1-10 | Three competing navigation models | **PARTIAL** | Labels were aligned to “Tonal tune”, but the step rail, tabs and workflow shortcuts still coexist. |
| P1-11 | Storage had no schema version and failed the whole list on one bad file | **TESTED** | Atomic writes fsync file and parent directory; corrupt or newer-schema records are skipped without hiding good history; records carry `schema_version`; a newer settings file is refused, the app uses defaults read-only, and `Drop` does not overwrite it. Tests: `writes_are_atomic_and_overwrite`, `corrupt_file_is_skipped_without_hiding_good_files`, `future_schema_is_refused_instead_of_misread`, `future_schema_record_does_not_hide_good_history`. |
| P1-12 | No PR CI or lint gate | **IMPLEMENTED** | `.github/workflows/ci.yml` runs fmt, clippy with `-D warnings`, workspace tests, selftest and a release build on macOS. It has not run on GitHub yet. |
| P1-13 | Auto-tune changed the mic preamp and never restored it | **IMPLEMENTED** | `AutoRun.gain_before` is restored on success, Stop and failure through `auto_stop_noise_restore`. Needs a mock-console end-to-end test. |
| P1-14 | Manual Disconnect could leave RTA/preamp changed | **IMPLEMENTED / PARTIAL TEST** | `WingCommand::Disconnect` carries the RTA/preamp snapshots; the worker mutes first, restores preamp/RTA/solo pans, then disconnects. Restore failures are sent as a `DisconnectWarning` and shown after `Disconnected`, so the success toast cannot overwrite them. A stale warning is cleared on the next `Connected`; Shutdown pan failures are logged. The UI disables Disconnect during an active run. Needs a mock-console failure test. |
| P1-15 | Withdrawn: processed-channel corruption claim | **WITHDRAWN** | `rtatap=IN` is the raw source before channel processing. The live residual is P2-21. |

## P2 findings addressed in this pass

| ID | Finding | Status | Evidence |
|---|---|---|---|
| P2-1 | Regularization penalized absolute gain, not movement | **TESTED** | Objective and gradient now use `g - current`; test `existing_band_gain_is_not_pulled_to_zero_by_regularization`. |
| P2-2 | `max_boost_used_db` reported absolute value | **TESTED** | Now reports maximum positive delta; test `max_boost_reports_movement_not_absolute_band_value`. |
| P2-4 | Adjacency could be violated after quantization | **PARTIAL** | `EqProposal::constraints_satisfied` validates absolute, per-pass, quantization and adjacency, and `begin_apply` refuses an invalid proposal. The solver still does not re-project adjacency after quantization; it refuses rather than silently writing. |
| P2-5 | RTA drift check ignored auto-gain/decay and stopped between auto passes | **TESTED** | `rta_measurement_config_matches` checks source, IN tap, AVG detector, auto-gain and SLOW decay; the periodic check runs during auto gaps. Test `rta_drift_check_includes_auto_gain_and_decay`. |
| P2-13 | Measurement averaging assumed 20 fps | **FIXED** | Accepted WING frames now supply the actual inter-frame interval, clamped to 1 ms–1 s, instead of a fixed 50 ms. |
| P2-18 | “SAFE WRITES” status was not tied to the real write gate | **NOT STARTED** | Still a UI approximation. |
| P2-21 | Phantom/input identity not verified | **MITIGATED (source-specific confirmation)** | The verified property map has no phantom node, so the wireless path requires “Phantom power is on and CHn is the reference microphone”, and the USB path has its own device/channel confirmation. Changing source, device or channel clears the relevant flag. Hardware read remains the stronger fix. |
| P2-17 | Withdrawn: “center match” called alignment | **WITHDRAWN** | README and UI use center match. |

## Known residual gaps (not closed by this pass)

- No single-instance lock; two app processes can still race the journal.
- The journal covers GEQ apply/restore only; trim, pan and main-balance writes
  are gated and verified but not part of the same durable record.
- Automatic runs use one correlated `RestoreAutoState` transaction for the
  preamp, oscillator and RTA, with a 10 s acknowledgement deadline. A late ack
  is ignored, and a new run is blocked until cleanup is acknowledged or the
  deadline reports that it is unknown.
- No process-kill, delayed-reply or duplicate-reply fault-injection harness.
- No WING protocol profile, phantom read, signal-off noise floor, per-band SNR,
  repeatability or spatial coverage.
- The current UI was not visually inspected after the latest changes. The old
  screenshots are explicitly marked as stale in the README.
- No signed/notarized release, hardware-in-the-loop run, acoustic validation or
  real-user usability test.

## Gate status

| Gate | Status | Basis |
|---|---|---|
| G0 Claims and scope | **PARTIAL** | README/UI narrowed; all remaining strings and marketing claims still need a complete audit. |
| G1 WING protocol verification | **BLOCKED** | No hardware capture/profile. Clipping threshold is provisional. |
| G2 Measurement integrity | **PARTIAL** | Native-grid calibration, clipping, preflight identity; no phantom read, noise floor or rejected-session hardware tests. |
| G3 DSP/optimizer correctness | **PARTIAL** | Limit, cap, regularization, delta and proposal validation fixed; GEQ models still need electrical/hardware validation. |
| G4 Transaction safety/recovery | **PARTIAL** | Journal, startup recovery snapshot, Stop guard, 90 s unknown-state timeout, preamp/RTA/oscillator restore; no dead-man, process-kill fault injection or rollback-failure drill. |
| G5 Measurement confidence | **PARTIAL** | Provenance, calibration, clipping, timing, stability; no SNR/noise-floor/coverage/confidence score. |
| G6 Architecture/UX | **NOT STARTED** | No headless workflow extraction or Review redesign. |
| G7 Independent acoustic validation | **BLOCKED** | No WING, microphone, loudspeaker or independent analyzer. |
| G8 Release engineering | **PARTIAL** | CI, fmt, clippy, tests, selftest, release build; no HIL, UI regression, performance budget, soak/crash suite or signed/notarized release verification. |

## Verification evidence

Source remediation commit: `66c6ff5` (2026-12-07).

```text
cargo fmt --all -- --check                         clean
cargo clippy --workspace --all-targets -- -D warnings
                                                   clean
cargo test --workspace                             157 passed, 0 failed
cargo run -p wing-autoeq -- --selftest             PASS (1.47 dB)
cargo build --workspace --release                  success
scripts/package_macos.sh                           success (ad-hoc)
```

The packaged `outputs/WING AutoEQ.app` was rebuilt from the same source and its
usage string now says “measure magnitude response.” It is ad-hoc signed, not
notarized. Hardware, acoustic and real-user UI checks are explicitly **not**
evidence in this matrix; no WING, microphone, loudspeaker, analyzer or human
usability session was available.

## Next work, in dependency order

1. Build the read-only WING RTA capture/probe and a versioned protocol profile;
   refuse measurement on an unverified profile.
2. Add signal-off noise-floor capture, per-band SNR, repeatability and a
   confidence report; display “not measured” rather than inventing values.
3. Add fault injection for delayed/duplicate replies, stop-during-apply,
   process kill and rollback failure; run the recovery path end to end.
4. Extract the auto workflow into a headless state machine and make Review the
   single approval surface.
5. Hardware HIL + independent acoustic validation with Open Sound Meter/REW;
   document acceptance thresholds and blind listening.
