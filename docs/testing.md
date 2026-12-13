# Testing and hardware validation

## Automated tests

```bash
cd wing-autoeq
cargo test --workspace
```

Current result: **233 passed, 0 failed** (2026-12-12, branch
`audit/wing-autoeq-reliability`).

The 2026-12-12 pass added: `the_shared_stop_button_does_not_restore_the_console_during_a_write`
(the shared Stop must not restore the RTA/preamp while an apply is open),
`stopping_during_preparation_still_restores_the_console` (late preparation reply
after Stop still restores RTA, mutes, isolation and closes the write gate),
`rollback_failure_is_reported_instead_of_a_clean_restore` (mock console rejects
the rollback write and the receipt says `FAILED`), and
`repeated_passes_reduce_the_error_then_stop_changing_bands` (a second pass sees
the first pass's predicted response and moves fewer bands).
`restart_with_a_pending_journal_saves_one_snapshot_and_writes_nothing` (a
fresh app over a storage root with an unresolved journal saves exactly one
recovery snapshot, clears the journal, sends no console command, and does not
duplicate the snapshot on a second restart);
`an_apply_with_no_reply_is_reported_as_unknown_and_stays_open` (the 90-second
manual-apply watchdog reports the unknown outcome and keeps the transaction
open); `a_delayed_write_reply_is_reported_and_the_band_is_restored` (mock
console stores the value but misses the transport window, and the write rolls
back); `a_disconnect_during_the_apply_is_reported_as_not_restored` (the link
drops after one band; read-back and rollback fail and the error says the
console is not restored).

| Area | Tests | What is covered |
|---|---:|---|
| `app` | 86 | the signal-off floor before every capture and before an automatic run's opening tone, reuse of that floor when the measurement path is unchanged, and the capture continuing after it; target isolation before the opening floor; preparation that configures the oscillator without starting it; measurement routing binding; prepared-time spatial context (including the verified console RTA configuration) consumed by each position, so the worker's normal oscillator mute cannot invalidate the average; noise-floor context keyed by console host and serial; in-process spatial workflow start → capture → partial set → remove-last → average → Review, including the Review gate on a partial set and successful generation after the average; RTA-context position rejection; RTA drift abort during a capture; a refused start preserving the open set; WING noise-floor success with the verified RTA; failed floor frame restoring the previous RTA with a recording WingService asserting the ordered restore commands; a failed preparation closing the write gate; a floor refused while a spatial set is open; center-match state transitions, trim plans and self-validating confirmation; the center match's signal-off floor, noise-removed level difference and low-SNR refusal; reference-mic gain normalization (manual and center match); apply-versus-restore completion semantics; WING USB device detection; PIA destination validation; permission-state mapping; capture-error classification; WING RTA-to-spectrum conversion; automatic-tune preparation, phase transitions, completion rules and pass bounds; using the built-in PIA 560 as either side's EQ in the left/right workflow, including the switch from an FX slot, the pair-binding rules for two built-in EQs and restoring a built-in-EQ snapshot regardless of insert point |
| `audio-engine` unit | 7 | weighting and weighted band offsets, IEC bands, FFT analyser, calibration |
| `audio-engine` parity | 3 | 31 bands, 240 hires points, A/B/C/Z vs C++ |
| `geq` | 11 | centres, quantisation, flatness, cascade, influence matrix, TRU, PIA 560 ten-band mapping |
| `measurement` | 37 | calibration, quality, A/C-weighted capture levels, averaging, normalisation, sessions, power-domain spatial average with spread and one aggregate SNR warning (not per-position copies), signal-off noise-floor capture, silent/stalled floor refusal, worst-band SNR warning/block thresholds and mismatch refusal |
| `optimizer` | 26 | error metrics, smoothing, full-range limits, nulls, prediction, PIA active-band constraint, repeated passes against the modelled GEQ response |
| `storage` | 20 | settings, curves, measurements, snapshots, pair profiles, atomic files, IDs, schema compatibility |
| `target-curves` | 8 | interpolation, CSV, validation, editing |
| `wing-controller` | 35 | mock discovery, inventory, GEQ mapping, built-in PIA 560 read/write, PIA without an output gain, read-only gate, stale-state refusal for apply/restore, verified writes, trim writes (including the built-in PIA 560 output gain), rollback and forced rollback failure, a delayed write reply, a disconnect during the apply, oscillator, RTA decoding, measurement mute isolation and exact restore |

The mock console is compiled under `#[cfg(test)]` or the `mock` feature, which
only dev-dependencies enable; the release app never turns it on, so it cannot
appear in the running application. There is no demo mode and no synthetic
"live" data.

### C++ parity fixtures

The Rust analyzer is checked against the production C++ `Analyzer`, not against a
second Rust implementation. Regenerate fixtures only if the C++ DSP changes:

```bash
cd wing-autoeq
clang++ -std=c++17 -O2 -I tools/reference/shim -I ../src \
    tools/reference/gen_reference.cpp -o /tmp/gen_reference
/tmp/gen_reference crates/audio-engine/tests/fixtures
cargo test -p audio-engine --test parity
```

The shim file is named `QtGlobal` (no extension) because `dsp.h` includes Qt's
global header. The fixture block is deterministic broadband noise, so band-edge
and bin-mapping errors cannot hide behind a single tone. Acceptance threshold is
`< 1e-6 dB`; current runs are below it.

### App selftest

```bash
cargo run -p wing-autoeq -- --selftest
```

This runs the audio-engine DSP selftest and a synthetic target-matching
optimization, asserting more than 0.5 dB improvement and that every proposed band
stays inside the configured absolute limits. It prints `PASS`.

The selftest does **not** touch a console and does **not** prove GUI behavior or
live connectivity.

## What has not been tested

- No physical WING was connected.
- No real microphone or loudspeaker measurement was taken.
- The packaged app was visually inspected on 2026-12-12 (build from commit
  `9753977`) with **no console connected**. Start, Connect, Measure, Fix it and
  History were captured at 1440×781 and at 1120×752. The sidebar step
  highlights, the footer (`Ready when you are · Matrix 1 · FX9 · no signal`),
  volunteer copy, empty-state cards and the History list all rendered without
  overlap or clipping in both sizes; the History list scrolls at the compact
  size. A saved measurement was opened in Review at both sizes with a generated
  correction, so the three line styles were seen: measured solid, goal
  long-dashed, predicted finely broken (see `docs/screenshots/review-*.png`).
  This does **not** verify the apply/trim/balance dialogs, the recovery card
  with a real journal, target editing or dragging, and nothing was checked with
  a live console or audio stream.
- Target-point dragging was compiled but not exercised.
- No Developer ID-signed or notarised `.app` has been produced or verified. The
  release workflow and packaging script exist, but the signing secrets are not
  configured on this machine.

These are limitations, not passing results. See `DEVELOPMENT.md`.

## Physical-console acceptance plan

Run this on an unused output/insert, not a live PA. Keep monitor levels low.

### 1. Read-only pass

- [ ] Discover the console; confirm name, firmware, serial.
- [ ] Connect by manual IP as well as discovery.
- [ ] Load inventory for every strip type used by the venue.
- [ ] Read pre and post inserts; confirm `NONE`/`FXn` and active state.
- [ ] Load a GEQ in an unused FX slot; confirm it is listed.
- [ ] Read all 31 bands, type and trim; compare with the console screen.
- [ ] On a bus, matrix or main strip, select PIA 560, enable the EQ and set mix
  to 100%; read the ten bands and output gain. Confirm PIA is refused on a
  channel strip and when the model, bypass or mix does not match.
- [ ] Confirm no write occurred while the session was read-only.

### 2. Oscillator pass

- [ ] Route OSC to an unused channel feeding the PA and confirm the app sees that
  channel.
- [ ] Start the oscillator from the app; confirm the console shows it unmuted.
- [ ] Set level/mode; confirm the console matches.
- [ ] Press Stop Measurement/Stop oscillator; confirm mute within one UI frame
  plus the worker round-trip.
- [ ] Force a write-gate failure, then press Stop; confirm the oscillator still mutes.
- [ ] Disconnect the network while the oscillator runs; confirm the app reports
  loss and the worker attempts to mute it.

### 3. Measurement pass

- [ ] Confirm the default source is **WING network · wireless** and no USB device
  or microphone permission is required.
- [ ] Confirm the console RTA source points at the selected mic input only during
  a measurement and is restored afterwards, including after Stop and after a
  failed measurement.
- [ ] Confirm `/cfg/rta/rtasrc` readback rejects a console that overrides the
  source mid-measurement.
- [ ] Confirm the app reads the mic preamp gain, adjusts it into the −26…−8 dB
  window, and raises oscillator level only when the preamp reaches an endpoint.
- [ ] Start a manual wireless measurement with the preamp low; confirm 3 dB
  preamp steps toward −26…−8 dB, then a usable signal starts the capture. Stop
  or fail the run and confirm the previous gain is restored.
- [ ] Select the WING USB input; confirm the app labels it and prefers it when no
  device is saved.
- [ ] Select the USB channel carrying the mic's WING input and confirm the app
  receives signal.
- [ ] Verify a flat electrical loopback is rejected.
- [ ] Measure through the WING-connected microphone and confirm
  level/clipping/stability checks.
- [ ] Repeat the same measurement three times; compare band levels.
- [ ] Confirm a rejected measurement cannot generate a correction.
- [ ] Start a measurement, stop delivering audio frames, and confirm the UI
  watchdog aborts and mutes after its timeout.
- [ ] Before the oscillator starts, confirm every other input channel, aux, bus,
  matrix and main is muted while the reference mic, the oscillator-fed
  channel(s) and the selected target stay live. Confirm the target speaker is
  still audible and the reference mic still feeds the RTA.
- [ ] Stop, fail or complete the measurement and confirm every mute returns to
  its previous state, including channels that were muted before the run. Repeat
  with a disconnect and an app quit.
- [ ] Change the console RTA source, tap, detector, auto-gain or decay during a
  position or single measurement; confirm the drift check discards it and the
  RTA/preamp are restored.
- [ ] Start a spatial set, capture two positions, remove the last, capture again
  and build the average; confirm a partial set cannot generate a correction and
  Review still requires an explicit **Generate correction**.
- [ ] Start a manual measurement and confirm it captures a two-second
  signal-off floor before the test noise starts, then continues without an
  extra click and reports worst/median SNR for that capture. Do the same in
  both passes of an automatic tune and in each spatial position.
- [ ] With the oscillator muted, capture the separate signal-off noise floor
  from the Measure page; confirm it reports a level and length, the console RTA
  is restored, and the next measurement shows worst/median SNR. While a spatial
  set is open, confirm the floor button is disabled and the hint says to finish
  or discard the set. Repeat with the signal left on and confirm the resulting
  worst-band SNR warns or blocks the measurement rather than being presented as
  a signal-off floor. Disconnect or mute the mic input during a floor capture
  and confirm the capture is refused as having no signal and the console RTA is
  restored.
- [ ] Raise room noise or lower the test level and confirm a low-SNR warning; at
  a very low SNR confirm the correction is blocked. Record the values for the
  threshold validation.
- [ ] Change the preamp gain after capturing a floor and confirm the app reports
  that the floor no longer matches instead of showing a stale SNR.

### 4. GEQ model pass

Follow the single-band, adjacent-band and `TRU` procedure in
[`geq-model.md`](geq-model.md). Record measured versus predicted response before
trusting AutoEQ output.

### 5. Write pass

- [ ] Generate a small correction and inspect every band.
- [ ] Apply with confirmation; confirm snapshot exists first.
- [ ] Verify every changed band on the console and in the app receipt.
- [ ] Change a GEQ band from the console between review and apply; confirm the
  apply is refused before any write.
- [ ] Force a verification failure (for example, change a band from the console
  during the write) and confirm rollback.
- [ ] Force a rollback failure (for example, unplug the console after the first
  band is written) and confirm the receipt says the restore failed instead of
  claiming a clean rollback.
- [ ] Start an apply, then kill the app before it finishes. Relaunch and confirm
  the Start page offers the unfinished write as a recovery snapshot, that a new
  apply is refused until the journal is settled, and that recovery never writes
  on its own.
- [ ] Undo the apply; confirm the original values return and verify.
- [ ] Restore an older snapshot through the verified path.
- [ ] Change the console after preparing a restore; confirm it is refused.

### 6. Acoustic verification

- [ ] Measure before correction.
- [ ] Apply a constrained correction.
- [ ] Measure again from the same microphone position.
- [ ] Compare measured improvement with the model prediction and the saved RMS
  numbers; do not present prediction as measured result.
- [ ] Move the microphone a small distance and repeat to check that the correction
  is not over-fitted to one point.

### 7. Automatic tune pass

- [ ] Arm **Start automatic tune** once and confirm no further prompts appear.
- [ ] Confirm gain setup, measurement, apply and verification run in order and the
  pass counter matches the setting.
- [ ] Confirm early stop when the response is within 1 dB RMS or stops improving.
- [ ] Confirm the RTA source/decay and oscillator mute are restored on success,
  on Stop, on a write failure and on a lost connection.
- [ ] During the Apply phase, switch to another page and press the shared
  status-bar Stop. Confirm the test noise stops at once but the RTA, preamp and
  channel mutes stay until the verified write event, then restore.
- [ ] Confirm the macOS notification arrives while the operator is at the
  console; there is no console-side dead-man switch yet, so do not leave the
  write unattended.

### 8. Center match and speaker balance

- [ ] Confirm oscillator-fed channels are panned hard left, then hard right, and
  the original pan values are restored even after a failure.
- [ ] Confirm the reported louder side matches an SPL meter or trusted reference.
- [ ] Confirm a difference at or below the workflow threshold does not suggest
  a write (0.75 dB in the stereo center match; 1.0 dB for the single-speaker
  Main 1 suggestion).
- [ ] In single-speaker mode, apply a suggested Main 1 balance; verify the sign
  and amount on the console.
- [ ] In stereo mode, bind both side GEQs, tune each side, then measure both from
  the center seat. Confirm the plan names the louder side and offers both lower
  and raise alternatives, with lower recommended unless it hits a trim stop.
- [ ] Confirm the trim dialog shows the exact FX slot, current and new trim, and
  saves a snapshot before writes are enabled.
- [ ] Apply the recommended trim; verify the GEQ output trim on the console and
  that all bands are unchanged. Confirm the app asks for a confirmation sweep.
- [ ] Rerun the center sweep and confirm it reports the before/after level and
  the response average/worst mismatch, with an explicit pass or review result.
- [ ] Confirm a confirmation only passes when both sides ran through the same
  FX slot/destination/insert, the applied side's trim is still on the console,
  and both GEQ band shapes are unchanged.
- [ ] Change the side GEQ between measurement and trim confirmation; confirm the
  stale-state check refuses the write and reports the mismatch.
- [ ] Confirm the center sweep temporarily configures the WING RTA input and
  restores the previous RTA source/tap/detector/decay and pans after success or
  failure.
- [ ] Confirm the sweep displays and uses the same RTA channel shown in Setup,
  and that frames tagged with another input channel are rejected.
- [ ] With both sides below the healthy window, confirm the baseline sweep raises
  the WING reference-mic preamp, verifies the readback, and shows the gain in
  the result; confirm the confirmation reuses and holds that gain.
- [ ] Change the mic preamp gain between a baseline and its confirmation; confirm
  the confirmation restores the baseline gain before comparing levels.
- [ ] Change a side GEQ while the center sweep is running; confirm the before/
  after state check discards the result instead of planning a trim.
- [ ] Disconnect or mute the measurement input during a sweep; confirm the app
  refuses the quiet/unstable capture (below −60 dBFS or more than 8 dB spread)
  rather than offering a trim.
- [ ] Disconnect during a sweep; on reconnect confirm the app restores the RTA
  configuration captured before the sweep.
- [ ] Make the second trim write fail (for example, unplug the console after the
  dialog); confirm the previous confirmed trim record is kept rather than
  silently discarded.
- [ ] Restore the pre-trim snapshot; confirm both bands and output trim return to
  their original values.

## Short bench checklist (one unused output)

Use this when a full acceptance pass is not possible. Each item maps to a
detailed step above; record the console and app values side by side.

1. **RTA mapping and scaling.** Feed pink noise through one unused bus. Compare
   the console RTA with the app at 63 Hz, 250 Hz, 1 kHz, 4 kHz and 16 kHz.
   Confirm the same band is the loudest on both, and that a known 6 dB level
   change moves both by 6 dB. Note any constant offset before trusting SNR.
2. **Real-mic repeatability.** Measure the same seat three times without moving
   the mic. Band levels should repeat within the quality-check stability limit;
   a moving low end usually means room noise or a draught, not a mic fault.
3. **EQ readback.** Write one band (+6 dB at 1 kHz) from the app and confirm the
   console shows the same value, the app's receipt names it, and Undo restores
   it. Repeat with a center-match trim if that workflow is used.
4. **Acoustic before/after.** Measure, apply a small correction, measure again
   from the same seat. Compare the app's measured RMS improvement with the
   plotted prediction; a large gap means the GEQ model needs the hardware fit in
   `geq-model.md`.
5. **Interrupted-run recovery.** Kill the app during an apply, relaunch, and
   confirm the Start page offers the unfinished write as a recovery snapshot and
   refuses a new write until it is settled. Then repeat with the network cable
   pulled and with Stop pressed during Apply.

Do not present any of this as validated until the console-side safeguard for
unattended operation exists.
