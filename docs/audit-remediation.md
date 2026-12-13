# Audit remediation matrix

This document maps the independent Fresh-Eyes Audit to the implementation. It is
deliberately conservative: **code written is not the same as tested, and tested
is not the same as hardware-verified.** Statuses use the audit's model:

`NOT STARTED` · `INVESTIGATING` · `IMPLEMENTING` · `IMPLEMENTED` · `TESTED` ·
`HARDWARE VERIFIED` · `INDEPENDENTLY VALIDATED` · `CLOSED`

Baseline: `7e39a9e` (`Make speaker solo optional and accept PIA EQs without output
gain`). The repository was clean at the start of this pass.

Re-audited 2026-12-12 at `5132b4f` (`Let a correction use the GEQ's whole band
range`), clean tree. That pass re-ran every gate (`fmt`, strict Clippy, 233
workspace tests, `--selftest`, release build, macOS packaging) and changed the
rows marked *2026-12-12* below.

## What this build is

A **magnitude-response tonal-balance assistant** for the Behringer WING. It
measures one-twelfth-octave magnitude at one microphone position, or averages a
deliberate multi-position set in the power domain, and writes a constrained
GEQ/PIA correction. It does **not** measure phase, impulse response, coherence,
propagation delay, polarity, crossover alignment or a phase-aligned spatial
average, and the README/UI do not claim room correction or system alignment.

## High-priority findings

| ID | Finding | Status | Evidence / remaining work |
|---|---|---|---|
| P0-1 | WING RTA contract unverified on hardware | **NOT STARTED / BLOCKED** | No physical WING or firmware capture is available. Calibration is applied on the native grid and clipping is detected, but payload scaling, band mapping, meter offsets and frame cadence still need a versioned hardware profile. Do not call the path verified. |
| P0-2 | No console-side dead-man / validated watchdog | **NOT STARTED / BLOCKED** | A software journal and Stop guard exist, but a console-side lease or validated external watchdog requires hardware/protocol work. Unattended operation is not claimed. |
| P0-3 | Per-pass limit defect | **TESTED** | `optimizer::limits` intersects the absolute range with the per-pass window. The apply gate now derives movement from current/proposed (never from a separately supplied delta), allows an inherited out-of-range band to move toward the range by one pass, and rejects an unquantized gain or a newly worse adjacency. Tests: `band_outside_the_absolute_range_moves_only_one_pass`, `out_of_range_band_can_move_toward_the_limit_through_the_gate`, `constraints_satisfied_rejects_a_delta_that_disagrees_with_the_states`, `constraints_satisfied_rejects_unquantized_gain`. |
| P0-4 | WING path ignored calibration and clipping | **IMPLEMENTED / TESTED (software)** | `rta_spectrum_frame` applies `MicCalibration` on the native 120-band grid before interpolation and records the calibration name. Full-scale input is marked clipped. The clipping ceiling is provisional until G1 confirms the meter scale. Tests: `wing_rta_frame_applies_mic_calibration_on_the_native_grid`, `wing_rta_frame_marks_a_full_scale_input_as_clipped`. |
| P1-1 | No durable transaction journal / crash recovery | **IMPLEMENTED / TESTED (core; trim added 2026-12-12)** | `PendingApply` is fsynced before every apply/restore. A new write is refused while an unresolved journal exists, so a retry cannot overwrite the only before-state. On startup it becomes a History recovery snapshot and a persistent Start-page warning; recovery never writes automatically. Tests: `pending_apply_round_trips_and_clears`, `pending_journal_becomes_a_reviewed_recovery_snapshot`. A failed in-session apply surfaces the journal in the Start recovery card, which can save the reviewed snapshot and clear the journal without restarting. The snapshot note includes the journal id, so retrying a failed clear does not duplicate it; a clear failure stays visible. **The journal now also covers the stereo center-match output-trim write**, because a trim is part of the GEQ state the recovery snapshot stores; it is cleared on the verified trim event and kept visible on failure. It still does not cover the temporary pans (restored by the worker as part of the sweep) or the Main 1 balance write, which is gated and read back but has no stored before-state; its confirmation dialog now shows the current value and says the app cannot undo it. Restart is now covered in-process: `restart_with_a_pending_journal_saves_one_snapshot_and_writes_nothing` builds a fresh app over a storage root that holds a journal, checks one recovery snapshot, an empty journal, no console command and no duplicate on a second restart. A real process-kill test is still required. |
| P1-2 | Stop during Apply claimed safety while writes continued | **FIXED / TESTED (2026-12-12)** | Stop during Apply mutes the oscillator immediately but keeps the RTA/preamp and the transaction open until the verified write event. The run is marked cancelled only after verification. The shared status-bar **Stop** used to call the auto stop and then *fall through* to the manual cleanup, restoring the RTA and preamp while an apply was still open; it now returns immediately and lets the run own its cleanup. Test `the_shared_stop_button_does_not_restore_the_console_during_a_write` asserts only the oscillator mute is sent while the write is unconfirmed. Still needs a delayed-response fault-injection test at the worker level. |
| P1-3 | Fixed 30 s Apply timeout could report failure while writes continued | **IMPLEMENTED / PARTIAL** | Automatic and manual applies now use a 90 s response window, report “outcome unknown”, keep the journal, and do not restore/declare success while the worker may be writing. There is still no per-band progress channel, so this is a truthful timeout, not progress-based cancellation. |
| P1-4 | Verification failure could leave the applied correction live | **PARTIAL (rollback-failure drill added 2026-12-12)** | The controller rolls back written bands and trim and reports rollback failure; the app keeps a journal and a recovery snapshot if the outcome is unknown. The mock console can now reject writes to a chosen node (`fail_writes_for`), and `rollback_failure_is_reported_instead_of_a_clean_restore` proves the receipt says `FAILED` instead of claiming a clean restore. An app-level automatic restore and a real console drill are still missing. |
| P1-5 | Oscillator mode/frequency not restored | **IMPLEMENTED / TESTED (2026-12-12)** | `PrepareAuto` captures the full `OscillatorState`; the normal exit path and the cancelled-prepare path restore mode, frequency and level, then mute. App tests: `an_automatic_run_captures_the_noise_floor_before_the_test_tone` and `stopping_during_preparation_still_restores_the_console`, which drives Stop in the Preparing phase and then delivers the late preparation reply, asserting `RestoreRta`, `RestoreIsolation`, `StopOscillator` and the closed write gate. |
| P1-6 | Measurement confidence insufficient | **PARTIAL** | Added calibration provenance, clipping, source-specific phantom/USB preflight, native-grid calibration, actual inter-frame timing, existing stability/level/loopback checks, and a multi-position spatial workflow. A spatial set accepts 2–32 positions, rejects any unusable position, saves each position individually, requires a matching GEQ/destination/insert binding, and combines accepted positions in the power domain only when the operator finishes. The set also records the console RTA configuration the worker wrote and verified, so a position whose source, tap, detector, auto-gain or decay changed is refused. An optional two-second signal-off floor, captured through the same input, preamp, calibration and RTA path before the set, adds worst-band and median SNR to each measurement and the average; low SNR warns and very low SNR blocks. `QualityReport` records `position_count`, RMS `spatial_spread_db`, floor level and SNR values; a partial set never marks the measurement usable. An app-level in-process test covers start → capture → partial set → remove-last → average → Review, and another covers RTA-context rejection. Still missing: run-to-run repeatability outside the spatial set and a calibrated confidence score. Do not claim coherence. |
| P1-7 | Product claimed room correction/system alignment | **FIXED (claims)** | README/UI say tonal balance and magnitude response; a “What this measures — and what it does not” section names the missing phase/IR/coherence/alignment capabilities. The stale screenshot and “leave the room” claims were removed, not merely relabelled. Remaining “room” words describe the physical space, not a correction promise. |
| P1-8 | `app` god-crate; workflow not headless | **NOT STARTED** | No extraction yet. The auto state machine remains in `auto_tune.rs` and the app layer. |
| P1-9 | Review is not the complete trust centerpiece | **NOT STARTED** | Review still lacks per-band explanation, confidence, snapshot summary and explicit tradeoffs. |
| P1-10 | Three competing navigation models | **PARTIAL** | Labels were aligned to “Tonal tune”, but the step rail, tabs and workflow shortcuts still coexist. |
| P1-11 | Storage had no schema version and failed the whole list on one bad file | **TESTED** | Atomic writes fsync file and parent directory; corrupt or newer-schema records are skipped without hiding good history; records carry `schema_version`; a newer settings file is refused, the app uses defaults read-only, and `Drop` does not overwrite it. Tests: `writes_are_atomic_and_overwrite`, `corrupt_file_is_skipped_without_hiding_good_files`, `future_schema_is_refused_instead_of_misread`, `future_schema_record_does_not_hide_good_history`. |
| P1-12 | No PR CI or lint gate | **IMPLEMENTED** | `.github/workflows/ci.yml` runs fmt, clippy with `-D warnings`, workspace tests, selftest and a release build on macOS. It has not run on GitHub yet. |
| P1-13 | Auto-tune changed the mic preamp and never restored it | **IMPLEMENTED** | `AutoRun.gain_before` is restored on success, Stop and failure through `auto_stop_noise_restore`. Needs a mock-console end-to-end test. |
| P1-14 | Manual Disconnect could leave RTA/preamp changed | **IMPLEMENTED / PARTIAL TEST** | `WingCommand::Disconnect` carries the RTA/preamp snapshots; the worker mutes first, restores preamp/RTA/channel mutes, then disconnects. Restore failures are sent as a `DisconnectWarning` and shown after `Disconnected`, so the success toast cannot overwrite them. A stale warning is cleared on the next `Connected`; Shutdown mute failures are logged. The UI disables Disconnect during an active run. Needs a mock-console failure test. |
| P1-15 | Withdrawn: processed-channel corruption claim | **WITHDRAWN** | `rtatap=IN` is the raw source before channel processing. The live residual is P2-21. |

## P2 findings addressed in this pass

| ID | Finding | Status | Evidence |
|---|---|---|---|
| P2-1 | Regularization penalized absolute gain, not movement | **TESTED** | Objective and gradient now use `g - current`; test `existing_band_gain_is_not_pulled_to_zero_by_regularization`. |
| P2-2 | `max_boost_used_db` reported absolute value | **TESTED** | Now reports maximum positive delta; test `max_boost_reports_movement_not_absolute_band_value`. |
| P2-4 | Adjacency could be violated after quantization | **PARTIAL** | `EqProposal::constraints_satisfied` validates absolute, per-pass, quantization and adjacency, and `begin_apply` refuses an invalid proposal. The solver still does not re-project adjacency after quantization; it refuses rather than silently writing. |
| P2-5 | RTA drift check ignored auto-gain/decay and stopped between auto passes | **TESTED** | The measurement preparation returns the RTA configuration the worker wrote and verified; the periodic poll compares the console against that exact configuration, including during automatic gaps. The spatial and noise-floor contexts record the same configuration. Tests `rta_drift_check_includes_auto_gain_and_decay`, `spatial_context_rejects_incomparable_positions`, `a_spatial_position_from_a_changed_rta_setup_is_refused`, `rta_configuration_drift_during_a_capture_aborts_it`, `wing_noise_floor_records_the_verified_rta_configuration` and `a_refused_start_keeps_the_open_spatial_set_context`. |
| P2-22 | Spatial average re-checked live routing after the worker's normal oscillator mute, refusing every real set | **TESTED** | The position context is now captured when the worker confirms measurement preparation and consumed when the position finishes, before cleanup changes live fields. The two contexts are compared at capture, and the average checks only the selected GEQ/destination/insert binding. The USB and RTA helpers simulate the worker's muted-oscillator reply (which clears `routed_channels`) before building the average. Test `spatial_workflow_captures_partial_positions_and_only_averages_on_request`. |
| P2-23 | A failed noise-floor frame left the console RTA pointed at the floor configuration | **TESTED** | The frame-handler error path now restores the previous RTA and closes the write gate, matching normal completion and abort. A recording `WingService` asserts the `RestoreRta` and `EnableWrites(false)` commands. Tests `a_failed_floor_frame_restores_the_previous_rta` and `wing_noise_floor_records_the_verified_rta_configuration`. |
| P2-24 | A saved noise floor was comparable across consoles that reused the same IP | **TESTED** | `NoiseFloorContext` stores the console host and serial, not just the host, and refuses a floor when either differs. Test `noise_floor_context_rejects_an_incomparable_path` includes a same-host/different-serial case. |
| P2-25 | A failed preamp read silently reused the previous gain when preparing a measurement or floor | **FIXED (NO FAULT-INJECTION TEST)** | Both preparation paths now fail with a readable error and restore any RTA they had already repointed, instead of recording a stale gain. The mock console has no read-failure injector, so this branch is not executed by an automated test. |
| P2-26 | The spatial average copied contradictory per-position SNR warnings | **TESTED** | Per-position `SignalToNoise` issues are dropped and one warning is recomputed from the aggregate worst band and its frequency. Tests `spatial_average_keeps_the_worst_snr_band_across_positions` (one warning at the aggregate 9 dB / 63 Hz, not the per-position 18/7 dB copies) and `a_spatial_average_with_a_very_low_worst_snr_is_blocked`. |
| P2-27 | A failed measurement preparation left the console write gate enabled | **TESTED** | `begin_measurement` opens the gate before sending `PrepareMeasurement`; the app's `WingEvent::Error` handler now closes it when the state is `Starting`, and the worker also closes it in the preparation error arm. Test `a_failed_preparation_closes_the_write_gate` uses the recording `WingService` to assert `EnableWrites(false)`. |
| P2-28 | A noise floor could be captured between spatial positions, silently giving the earlier positions no SNR | **TESTED** | `begin_noise_floor` refuses while a spatial set is open, the Measure button is disabled, and the hint says to finish or discard the set first. Test `a_noise_floor_is_refused_while_a_spatial_set_is_open`. |
| P2-29 | “Per-band SNR” overstated what is stored and shown | **FIXED** | Only worst-band and median SNR (plus the worst frequency) are stored and displayed; UI, README and the remediation matrix now say so. The per-band curve remains internal to the SNR calculation. |
| P2-13 | Measurement averaging assumed 20 fps | **FIXED** | Accepted WING frames now supply the actual inter-frame interval, clamped to 1 ms–1 s, instead of a fixed 50 ms. |
| P2-18 | “SAFE WRITES” status was not tied to the real write gate | **FIXED (2026-12-12)** | The unsupported status chip is gone. The shared status bar now shows the selected destination and EQ, the live/idle RTA state next to the measured mic level, and a Stop button for a running automatic tune, so the visible state is one the app can actually prove. |
| P2-21 | Phantom/input identity not verified | **MITIGATED (source-specific confirmation)** | The verified property map has no phantom node, so the wireless path requires “Phantom power is on and CHn is the reference microphone”, and the USB path has its own device/channel confirmation. Changing source, device or channel clears the relevant flag. Hardware read remains the stronger fix. |
| P2-17 | Withdrawn: “center match” called alignment | **WITHDRAWN** | README and UI use center match. |

## Known residual gaps (not closed by this pass)

- No single-instance lock; two app processes can still race the journal.
- The journal covers GEQ apply/restore and the stereo center-match trim. The
  temporary pans are restored by the worker but not journaled, and the Main 1
  balance write is gated and read back with no stored before-state; its dialog
  shows the current value and says so.
- Automatic runs use one correlated `RestoreAutoState` transaction for the
  preamp, oscillator and RTA, with a 10 s acknowledgement deadline. A late ack
  is ignored, and a new run is blocked until cleanup is acknowledged or the
  deadline reports that it is unknown.
- No process-kill, delayed-reply or duplicate-reply fault-injection harness.
- A read-only `--wing-rta-probe` capture exists, but no versioned WING protocol
  profile or hardware characterization yet.
- No calibrated confidence score or run-to-run repeatability outside the
  spatial set. Signal-off noise floor and worst-band/median SNR are implemented
  as an optional warning/blocking check, but their 15 dB/6 dB thresholds and the
  quiet-room workflow have not been acoustically validated. Spatial spread is
  an averaging indicator, not independent validation.
- The current UI was not visually inspected after the latest changes. The old
  screenshots are explicitly marked as stale in the README.
- No signed/notarized release, hardware-in-the-loop run, acoustic validation or
  real-user usability test.

## Gate status

| Gate | Status | Basis |
|---|---|---|
| G0 Claims and scope | **PARTIAL** | README/UI narrowed; all remaining strings and marketing claims still need a complete audit. |
| G1 WING protocol verification | **PARTIAL / BLOCKED** | Read-only `--wing-rta-probe` now emits sequence, input level and 120-band JSON frames for comparison with the console and an analyzer. No hardware capture, versioned profile or confirmed scale yet; clipping threshold remains provisional. |
| G2 Measurement integrity | **PARTIAL** | Native-grid calibration, clipping, preflight identity, binding-checked multi-position capture with a prepared-time path/RTA context that survives normal cleanup, optional signal-off noise-floor/SNR capture with silent and stalled floors refused, console host+serial matching, a required preamp read, failed-capture RTA restore, and app-level spatial/RTA-context/noise-floor tests; no phantom read or hardware noise-floor/rejected-session tests. |
| G3 DSP/optimizer correctness | **PARTIAL** | Limit, cap, regularization, delta and proposal validation fixed; GEQ models still need electrical/hardware validation. |
| G4 Transaction safety/recovery | **PARTIAL** | Journal, startup recovery snapshot, Stop guard, 90 s unknown-state timeout, preamp/RTA/oscillator restore; no dead-man, process-kill fault injection or rollback-failure drill. |
| G5 Measurement confidence | **PARTIAL** | Provenance, calibration, clipping, timing, stability, multi-position coverage, RMS spatial spread, strict path/RTA context, and an optional signal-off floor with worst-band/median SNR (warn below 15 dB, block below 6 dB) whose averaged warning is recomputed from the aggregate worst band; no calibrated confidence score or run-to-run repeatability test, and the SNR thresholds still need acoustic validation. |
| G6 Architecture/UX | **NOT STARTED** | No headless workflow extraction or Review redesign. |
| G7 Independent acoustic validation | **BLOCKED** | Multi-position capture works in software, but no WING, microphone, loudspeaker or independent analyzer; no acoustic validation yet. |
| G8 Release engineering | **PARTIAL** | CI, fmt, clippy, tests, selftest, release build; no HIL, UI regression, performance budget, soak/crash suite or signed/notarized release verification. |

## Verification evidence

Verified working tree: branch `audit/wing-autoeq-reliability`, based on
`5132b4f` (2026-12-12). Earlier evidence was uncommitted changes on top of
`d6ca4c4` (2026-12-08) and `66c6ff5` (2026-12-07).

```text
cargo fmt --all -- --check                         clean
cargo clippy --locked --workspace --all-targets -- -D warnings
                                                   exit 0
cargo test --locked --workspace --all-targets      233 passed, 0 failed
cargo run -p wing-autoeq -- --selftest             PASS (1.47 dB)
cargo build --locked --workspace --release         exit 0
scripts/package_macos.sh                           success (ad-hoc)
```

The macOS bundle was rebuilt and `codesign --verify --deep --strict` passed. On
2026-12-12 the packaged app (build from commit `9753977`) was brought to the
front and Start, Connect, Measure, Fix it and History were captured and reviewed
at 1440×781 and 1120×752 with no console connected. Step highlights, the
footer summary (`Matrix 1 · FX9`, `no signal`), volunteer copy, empty-state cards
and the History list laid out without overlap at both sizes; the History list
scrolls at the compact size. No live console or audio stream was present.

A saved measurement was then opened through History → Review at both sizes and
the plot was checked with a generated correction: measured is the solid white
line, goal is the long-dashed yellow line (8 pt dash, 5 pt gap) and predicted
is the finely broken green line (2 pt dash, 4 pt gap). At 1120×752 the three
legend entries (`measured`, `goal`, `predicted (model)`) still fit inside the
plot title bar without overlap. The predicted line reads as a fine dash rather
than round dots at a 1.5 pt width; it stays distinguishable from the goal's
long dash, but “dotted” in the docs is stronger than what the screen shows.
Evidence: `docs/screenshots/review-1440.png`, `docs/screenshots/review-1120.png`.
Two limits of that capture: a correction is generated only when the saved
measurement's recorded FX slot, destination and insert point match the saved
selection, so the newest saved measurement (recorded on FX10/Matrix 2 while the
settings held FX9/Matrix 1) was refused with the binding error; the capture ran
against a copy of the data directory whose selection matched, so the recorded
files were not edited. History timestamps render in UTC (`fmt_date`), which on
this Mac (EST) reads 5 hours ahead of the local clock.

Dialogs and the recovery card were not visible in this pass, so their layout
remains unverified.

The packaged `outputs/WING AutoEQ.app` is rebuilt from the same source with the
new app icon, RTA-context and noise-floor changes, and relaunched; its usage
string says “measure magnitude response.” It is ad-hoc signed, not notarized. The spatial workflow is exercised in-process with disconnected service handles
and synthetic USB/RTA frames: start → capture → partial set → remove-last →
average → Review, including the worker's normal muted-oscillator reply before
the average, refusal of a position whose verified RTA configuration changed,
RTA drift abort, a refused start preserving the open set, and WING/failed-frame
noise-floor paths. The native UI has not been clicked through, and no physical
console, room or noise-floor repeatability run was available. Hardware, acoustic
and real-user UI checks are explicitly **not** evidence in this matrix.

## Options for the remaining nuanced blockers

These are the choices that need a product decision, not just more code. The
recommendation is the conservative path that keeps the current no-hardware
claims honest.

| Blocker | Option A (recommended) | Option B | Option C | Tradeoff / prerequisite |
|---|---|---|---|---|
| G5 confidence: SNR, noise floor, repeatability | **Implemented.** A 2 s signal-off snapshot is captured through the same path, worst-band and median SNR are stored, low SNR warns and very low SNR blocks. Values stay “not measured” when no snapshot exists. | Require a signal-off snapshot for every spatial set and block the set when it is missing. | Leave SNR out and rely on level, stability, loopback and spatial spread. | A needs a quiet-room workflow and one extra step, and its thresholds need acoustic validation; B adds friction and cannot be used in a noisy live room; C is superseded. |
| G1 WING protocol profile | Use `--wing-rta-probe` plus a console screenshot/independent analyzer to document a versioned profile (payload scale, band map, meter offset, frame cadence), then require the profile for measurements. | Build a read-only profile reader inside the app and show an “unverified profile” warning, but still allow manual measurements. | Keep the provisional profile and document every uncertainty. | A needs a physical WING and analyzer; B only needs a WING and is a useful intermediate; C is the current state and is not hardware verified. |
| G7 independent validation | Validate the multi-position workflow with a real mic, speaker and REW/Open Sound Meter, including repeatability at the same position and a deliberately asymmetric set. | Validate only one speaker/one room, documenting it as a case study rather than a general claim. | Treat software tests and spatial spread as sufficient. | A needs a rig and a trained operator; B is cheaper but does not establish a general result; C would overclaim. |
| G4/G8 unattended safety and release | Keep automatic writes attended, add a single-instance lock, and ship ad-hoc builds with explicit Gatekeeper limitations. | Add a console-side lease/dead-man before allowing any unattended run, which requires WING protocol work. | Sign/notarize with Developer ID and run HIL fault injection. | A is shippable now; B is the real unattended fix but blocked on G1; C needs certificates, a hardware rig and a release budget. |

G5 Option A is implemented; the sequence is B then A for G1, A for G7 after the
rig is available, and A for G4/G8 now. B becomes worthwhile only when unattended
operation is a stated goal.

## Next work, in dependency order

1. Use the read-only `--wing-rta-probe` against a real WING to build and version
   the protocol profile; refuse measurement on an unverified profile.
2. Add run-to-run repeatability and a calibrated confidence report on top of the
   signal-off noise-floor/SNR check, and validate the SNR thresholds and
   quiet-room workflow with a real rig.
3. Add fault injection for delayed/duplicate replies, stop-during-apply,
   process kill and rollback failure; run the recovery path end to end.
4. Extract the auto workflow into a headless state machine and make Review the
   single approval surface.
5. Hardware HIL + independent acoustic validation with Open Sound Meter/REW;
   document acceptance thresholds and blind listening.
