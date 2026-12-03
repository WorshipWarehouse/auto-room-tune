# Testing and hardware validation

## Automated tests

```bash
cd wing-autoeq
cargo test --workspace
```

Current result: **103 passed, 0 failed**.

| Area | Tests | What is covered |
|---|---:|---|
| `app` | 18 | measurement routing binding; apply-versus-restore completion semantics; WING USB device detection; permission-state mapping; capture-error classification; WING RTA-to-spectrum conversion; automatic-tune preparation, phase transitions, completion rules and pass bounds |
| `audio-engine` unit | 5 | weighting, IEC bands, FFT analyser, calibration |
| `audio-engine` parity | 3 | 31 bands, 240 hires points, A/B/C/Z vs C++ |
| `geq` | 10 | centres, quantisation, flatness, cascade, influence matrix, TRU |
| `measurement` | 16 | calibration, quality, averaging, normalisation, sessions |
| `optimizer` | 13 | error metrics, smoothing, limits, nulls, prediction |
| `storage` | 11 | settings, curves, measurements, snapshots, atomic files, IDs |
| `target-curves` | 8 | interpolation, CSV, validation, editing |
| `wing-controller` | 19 | mock discovery, inventory, GEQ mapping, read-only gate, stale-state refusal for apply/restore, verified writes, rollback, oscillator, RTA decoding |

The mock console is compiled only under `#[cfg(test)]`; it cannot appear in the
running application. There is no demo mode and no synthetic "live" data.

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
- The GUI was launched and all five pages (**Room tune**, **Connect**, **Measure**,
  **Review**, **History**) were visually inspected at 1120×720 and 1460×960
  content sizes. The larger pass used a temporary 1680×1050 display mode and
  auto-hidden Dock; both were restored. The console rail, numbered sidebar,
  automatic-tune hero, status tiles, three-step setup wizard and empty states
  were checked. Populated
  result states, dialogs, scrolling, target editing and target dragging remain
  unverified.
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
- [ ] Measure on one destination, then change the destination or insert point;
  confirm generation/apply is refused.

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
- [ ] Confirm the macOS notification arrives and the app state shows the final
  result when the operator is in another room.

### 8. Speaker balance pass

- [ ] Confirm oscillator-fed channels are panned hard left, then hard right, and
  the original pan values are restored even after a failure.
- [ ] Confirm the reported louder side matches an SPL meter or trusted reference.
- [ ] Confirm a difference under 1 dB does not suggest a write.
- [ ] Apply a suggested Main 1 balance; verify the sign and amount on the console.
