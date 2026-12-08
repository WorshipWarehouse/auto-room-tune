# Testing and hardware validation

## Automated tests

```bash
cd wing-autoeq
cargo test --workspace
```

Current result: **225 passed, 0 failed**.

| Area | Tests | What is covered |
|---|---:|---|
| `app` | 82 | the signal-off floor before every capture and before an automatic run's opening tone, reuse of that floor when the measurement path is unchanged, and the capture continuing after it; target isolation before the opening floor; preparation that configures the oscillator without starting it; measurement routing binding; prepared-time spatial context (including the verified console RTA configuration) consumed by each position, so the worker's normal oscillator mute cannot invalidate the average; noise-floor context keyed by console host and serial; in-process spatial workflow start → capture → partial set → remove-last → average → Review, including the Review gate on a partial set and successful generation after the average; RTA-context position rejection; RTA drift abort during a capture; a refused start preserving the open set; WING noise-floor success with the verified RTA; failed floor frame restoring the previous RTA with a recording WingService asserting the ordered restore commands; a failed preparation closing the write gate; a floor refused while a spatial set is open; center-match state transitions, trim plans and self-validating confirmation; the center match's signal-off floor, noise-removed level difference and low-SNR refusal; reference-mic gain normalization (manual and center match); apply-versus-restore completion semantics; WING USB device detection; PIA destination validation; permission-state mapping; capture-error classification; WING RTA-to-spectrum conversion; automatic-tune preparation, phase transitions, completion rules and pass bounds; using the built-in PIA 560 as either side's EQ in the left/right workflow, including the switch from an FX slot, the pair-binding rules for two built-in EQs and restoring a built-in-EQ snapshot regardless of insert point |
| `audio-engine` unit | 7 | weighting and weighted band offsets, IEC bands, FFT analyser, calibration |
| `audio-engine` parity | 3 | 31 bands, 240 hires points, A/B/C/Z vs C++ |
| `geq` | 11 | centres, quantisation, flatness, cascade, influence matrix, TRU, PIA 560 ten-band mapping |
| `measurement` | 37 | calibration, quality, A/C-weighted capture levels, averaging, normalisation, sessions, power-domain spatial average with spread and one aggregate SNR warning (not per-position copies), signal-off noise-floor capture, silent/stalled floor refusal, worst-band SNR warning/block thresholds and mismatch refusal |
| `optimizer` | 25 | error metrics, smoothing, full-range limits, nulls, prediction, PIA active-band constraint |
| `storage` | 20 | settings, curves, measurements, snapshots, pair profiles, atomic files, IDs, schema compatibility |
| `target-curves` | 8 | interpolation, CSV, validation, editing |
| `wing-controller` | 32 | mock discovery, inventory, GEQ mapping, built-in PIA 560 read/write, PIA without an output gain, read-only gate, stale-state refusal for apply/restore, verified writes, trim writes (including the built-in PIA 560 output gain), rollback, oscillator, RTA decoding, measurement mute isolation and exact restore |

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
- The GUI was **not** visually inspected after the tonal-balance, USB-preflight,
  recovery-card and disconnect-warning changes. Older screenshots in
  `docs/screenshots/` predate them and are not current validation evidence.
  Populated result states, dialogs, scrolling, target editing, target dragging
  and the new recovery controls remain unverified.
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
