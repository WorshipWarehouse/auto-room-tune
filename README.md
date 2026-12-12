# WING AutoEQ

**Wireless, automated tonal balance for Behringer WING consoles.**

[![Platform: macOS 11+](https://img.shields.io/badge/platform-macOS%2011%2B-lightgrey.svg)](#requirements)
[![Rust 1.100.0](https://img.shields.io/badge/rust-1.100.0-orange.svg)](#build-from-source)
[![License: GPL-3.0-only](https://img.shields.io/badge/license-GPL--3.0--only-blue.svg)](LICENSE)

WING AutoEQ turns a Behringer WING and a measurement microphone into a guided
tonal-balance assistant. The console plays pink noise, streams its own 120-band
RTA to a Mac over Ethernet or Wi-Fi, and the app writes a constrained 31-band
FX GEQ or ten-band built-in PIA 560 correction — with a snapshot, a single
confirmation for the automatic run, and a read-back of every band.

The microphone plugs into the WING, not the Mac. The default path needs no USB
cable, no audio interface, and no macOS microphone permission. The app never
changes console routing. An automatic run still requires an operator at the
console: there is no console-side dead-man switch or validated watchdog yet, so
do not leave a write unattended.

> Screenshots in `docs/screenshots/` predate both the tonal-balance remediation
> and the WING-inspired gold/graphite re-theme; they still show the earlier teal
> interface. Regenerate them before using screenshots as release evidence.

> **Project status:** the measurement, automatic-tune, speaker-balance, write and
> verification paths are implemented and covered by software tests, but this
> build has **not been validated on a physical WING or with a real microphone**.
> See [Validation status](#validation-status) before relying on it for a service.

## Contents

- [What it does](#what-it-does)
- [How it works](#how-it-works)
- [Screenshots](#screenshots)
- [Requirements](#requirements)
- [Install](#install)
- [Before you start](#before-you-start)
- [First tune](#first-tune)
- [Safety model](#safety-model)
- [Measurement sources](#measurement-sources)
- [Architecture](#architecture)
- [Build from source](#build-from-source)
- [Validation status](#validation-status)
- [Documentation](#documentation)
- [License](#license)

## What it does

- **Automatic tonal tune.** One confirmation arms a complete run: set the mic
  preamp gain and test-noise level, measure the system's magnitude response,
  solve a correction,
  snapshot the GEQ, write it, and re-measure to verify. The run ends when the
  response is within 1 dB RMS of the target, when it stops improving, or at the
  pass limit. It restores the console RTA and oscillator settings, leaves the
  oscillator muted, and posts a macOS notification.
- **Wireless measurement.** The WING's native 120-band RTA is streamed over the
  network while the app temporarily points the RTA at the reference-mic input.
  Signal level, stability and electrical-loopback checks run before a
  measurement is accepted.
- **Multi-position spatial average.** For a speaker or coverage zone, capture
  as many microphone positions as the room needs (three to five is a practical
  start), then combine them in the power domain. Every position must pass the
  same quality checks. The result reports the position count and RMS spatial
  spread so a seat-dependent null is visible, not averaged away silently. A
  spread above 6 dB RMS raises a review warning but does not silently block a
  wide room. A partial set cannot generate a correction. The set is bound to the
  source, input channel, preamp, oscillator setup, measurement configuration,
  calibration, GEQ state and — on the wireless path — the console RTA
  configuration the worker wrote and verified. A position from a different path
  is refused instead of averaged in.
- **Automatic speaker isolation.** No solo is needed, and none is offered. Before
  the test noise starts, the app mutes every other input channel, aux, bus,
  matrix and main on the WING, leaving the reference mic, the oscillator-fed
  channel(s) and the selected target live. It re-reads every mute it changed and
  puts them back on completion, Stop, failure, disconnect or quit. Matrix-fed
  speakers are isolated by muting their outputs, so a console that cannot solo a
  speaker works the same way.
- **Signal-off noise floor and worst-band/median SNR.** Every capture starts with
  a two-second signal-off floor through the same input, preamp, calibration and
  console RTA path, then restarts the test noise and continues without an extra
  click. Each measurement, and the spatial average, then stores the worst-band
  and median SNR and warns when the worst band is low; a very low worst band
  blocks a correction. A separate **Capture noise floor** button remains for
  inspecting the room before tuning. Without a floor the UI reports “not
  measured” rather than inventing a value. The warning and block thresholds are
  provisional until they are checked against a real room.
- **Reviewable corrections.** Measured, target and predicted responses are
  plotted together, with a 31-band correction strip and warnings. Only bands
  that actually change are written; every band and the output trim are read back
  afterwards.
- **Stereo center match.** With the speaker-pair workflow on, the app pans the
  oscillator-fed channels left and right and measures level and response at the
  center seat. Before the tone starts it captures a second of signal-off room
  noise through the same input, preamp and RTA; that floor is removed from both
  sides, so the difference it plans a trim from is the signal the microphone
  actually picked up from each speaker, and a side that does not clear the floor
  by the measurement block threshold is refused rather than trimmed. It then
  proposes one per-side GEQ output trim: lower the louder speaker (recommended,
  no added headroom) or raise the quieter one. The trim is
  written only after confirmation and a snapshot, then both sides are measured
  again to confirm level and response match. The confirmation only passes when
  both sweeps used the same RTA input, oscillator routing, FX slot, destination
  and insert, the applied trim is still on the console, and neither GEQ's band
  shape changed. In single-speaker mode the same sweep still offers the Main 1
  balance check.
  If both sides are outside the healthy input window, the baseline sweep may
  adjust the WING reference-mic preamp gain (verified readback) before
  measuring; the confirmation restores and holds that same gain.
- **Targets and history.** Flat response or a saved custom curve with draggable
  points and CSV import/export. Measurements, corrections and GEQ snapshots are
  kept locally, with undo for the last write and guarded snapshot restore.
- **Safe by default.** Console writes stay gated until a change is confirmed. A
  snapshot is mandatory before the first write, and a failed verification
  attempts to roll back every written band and reports any failure.

## What this measures — and what it does not

This is a **magnitude-response tonal-balance assistant**. It measures the
one-twelfth-octave magnitude response at one microphone position, or averages a
deliberate multi-position set, compares the result with a target, and proposes a
conservative GEQ/PIA correction.

The spatial average is a power average of accepted positions with an RMS spread
indicator. It is not a phase-aligned spatial average and does not measure phase,
impulse response, coherence, propagation delay, polarity or crossover alignment.
The optional SNR check compares a measurement with a signal-off floor captured
through the same path; it is a per-band confidence indicator, not a calibrated
SPL or noise measurement, and its thresholds are provisional.
It is not a complete
room-correction or system-alignment tool, and a flatter magnitude curve is not
proof of a better-sounding room. Those capabilities require a dual-channel
transfer-function engine and independent acoustic validation.

## How it works

```text
reference mic ──▶ WING input ──▶ WING RTA ──▶ Ethernet / Wi-Fi ──▶ WING AutoEQ
WING pink-noise oscillator ────────────────▶ PA and room
WING AutoEQ ──▶ 31-band GEQ or PIA 560 · mic preamp gain · channel pans · Main 1 balance
```

1. **Connect.** The app discovers the console or connects to an IP address
   through libwing 1.0.6. It reads the console identity, strip and insert
   inventory, and the available GEQ slots. The session is read-only until a
   change is explicitly confirmed.
2. **Prepare.** On the wireless path the app temporarily points the WING RTA at
   the chosen mic input. The automatic run also adjusts the mic preamp gain and
   test-noise level once, before the first pass, and checks that the signal is
   present, stable and not an electrical loopback. Console routing is never
   modified; a manual USB measurement can trim the console preamp when the mic
   input is outside the healthy window.
3. **Measure.** Pink noise plays through the PA while the console streams its
   120-band RTA over TCP. The app averages the response for a clean, repeatable
   curve. For a spatial set, the operator moves the microphone between captures;
   accepted positions are saved individually and combined only when the set is
   finished.
4. **Solve.** The response is normalized, smoothed and fitted against the target
   with a weighted, regularized solver. Boost, cut, per-pass and adjacent-band
   limits — plus null protection — keep the correction inside the GEQ's safe
   range. The 31-band model covers 20 Hz–20 kHz and models both WING `STD` and
   `TRU` filter modes.
5. **Snapshot and write.** Nothing is written without confirmation. The current
   GEQ state is saved first, re-read immediately before writing, and only
   changed bands (and, for a confirmed center-match trim, the output trim) are
   sent. Every active band (31 or 10) and the trim are verified afterwards; on failure the app
   attempts to roll back every written value and reports any rollback failure.
6. **Verify and repeat.** The room is measured again on the corrected response.
   The automatic run repeats until it reaches the goal, stops improving, or
   exhausts its pass limit (3 by default, 5 maximum). The RTA and oscillator are
   then returned to their original state.

## Screenshots

The guided workflow keeps one decision per screen. The images below show the
previous teal theme and the disconnected first-run state; the current build uses
the WING-inspired gold/graphite theme, and live data appears once a console is
connected.

| Connect: console | Connect: reference mic |
|:---:|:---:|
| ![Connect step: WING IP address and discovery](docs/screenshots/connect-1120.png) | ![Connect step: wireless reference microphone input](docs/screenshots/mic-1120.png) |
| **1 · Console** — join the console's network by IP or discovery. Writes are gated until a GEQ change is confirmed. | **2 · Reference mic** — the wireless path is the default. The mic stays in the WING input; no USB device is opened. |

| Connect: target | Measure: automatic tune |
|:---:|:---:|
| ![Connect step: speaker bus, GEQ slot and target curve](docs/screenshots/setup-target-1120.png) | ![Measure screen: automatic tune card and readiness checks](docs/screenshots/measure-1120.png) |
| **3 · Target** — choose the speaker bus, insert point, GEQ slot and flat or custom goal. The correction is written only to that GEQ. | **Measure** — one confirmation starts the hands-free run. The card lists the readiness checks that must pass before the first automatic pass. |

## Requirements

- macOS 11 or later. The included prebuilt bundle targets Apple silicon.
- A Behringer WING on the same Ethernet or Wi-Fi network as the Mac.
- A measurement microphone connected to a WING input (channel 1 by default).
- For the fallback USB measurement path only: the WING USB audio interface and
  macOS microphone permission.
- To build: Rust 1.100.0 (pinned by `rust-toolchain.toml`) and the Xcode
  command-line tools.

## Install

A prebuilt Apple silicon bundle is included at `outputs/WING AutoEQ.app`. Copy it
to `/Applications` and open it.

The checked-in bundle is ad-hoc signed, not notarized. A copy downloaded from
GitHub may be blocked by Gatekeeper: right-click the app and choose **Open**, or
remove the `com.apple.quarantine` attribute. The release workflow in
[docs/release.md](docs/release.md) produces a Developer ID-signed and notarized
build when the repository signing secrets are configured.

## Before you start

The app applies a tonal correction to an existing WING GEQ; it does not create
one. Prepare the
console once before the first run:

- **Standard path:** load a 31-band GEQ into an FX slot and insert it on the
  speaker bus or output you want to correct.
- **No-FX-slot path (PIA 560):** on a bus, matrix or main strip, select the
  built-in **PIA 560** EQ model and enable that EQ, with mix at 100%. The app
  reads and writes its ten octave bands (31 Hz–16 kHz) directly, so no FX slot
  or insert is used. In **Setup → Which EQ may the app adjust?**, choose
  **Use the console's built-in EQ (PIA 560)** instead of an FX slot. This is
  intended for subs and other broad corrections, and also works for each side
  of the left/right speaker pair, so a console with only two FX GEQs can still
  tune a third output such as the subs. Ten bands are coarser than a 31-band
  GEQ; the stereo center match can still compare the two sides, but a level
  trim needs the strip's output gain (Main 2 has none, so its trim cannot be
  written).
- Route the WING pink-noise oscillator to at least one channel that feeds the PA.
  The app verifies this and refuses to measure if no oscillator-fed channel is
  found.
- Connect the reference microphone to the chosen WING input and enable phantom
  power on the console if the microphone needs it.
- Put the Mac and the WING on the same network, turn the PA on at a normal
  operating level, and keep the room quiet while measuring.
- Warn anyone in the room: the tune plays audible pink noise.

## First tune

1. **Connect the console.** Open **Connect → Console**, enter the WING's address
   or use **Discover**, then connect. The app begins reading the console RTA as
   soon as the session is up.
2. **Confirm the mic input.** On **Connect → Mic**, leave **WING network ·
   wireless** selected and choose the WING input carrying the reference mic.
   Add a calibration CSV under **Calibration (optional)** if the microphone has
   one.
3. **Choose the destination.** On **Connect → Target**, select the speaker bus
   and either an FX-slot GEQ (with its insert point) or the console's built-in
   **PIA 560** EQ, then **Read EQ**. Pick **Flat response** or a saved curve as
   the goal. **Edit target…** opens the curve editor.
4. **Place the microphone** where people sit, then press **Start automatic
   tune** on **Tonal tune** or **Measure** and confirm. The app handles gain,
   noise, measurement, correction and verification.
   For a coverage area rather than one seat, use **Measure → Multi-position
   average → Start spatial set**. Capture the center position first, then move
   the mic at least 30 cm (1 ft) between positions at the same listening
   height. Three to five positions is a starting point; a wide or asymmetric
   room may need more. Stay inside the speaker's coverage and do not mix left
   and right speakers in one set. After at least two accepted positions, choose
   **Build spatial average** and review the correction. Discard the set if the
   signal path or microphone placement changes.
   Every capture — an automatic pass, a manual measurement or each spatial
   position — begins with its own two-second signal-off floor, so SNR needs no
   extra step. The separate **Capture noise floor (2 s)** button is still there
   for checking the room before tuning; it is refused while a set is open so the
   positions stay comparable.
   For a manual wireless measurement, the app trims the WING reference-mic
   preamp in 3 dB steps toward the healthy input window (raising a quiet mic,
   lowering a hot one) and restores the previous gain if the run is stopped or
   fails; the automatic run normalizes gain the same way.
5. **Stay with the console.** A macOS notification is posted when the run
   finishes, but there is no console-side dead-man switch or validated watchdog
   yet; do not leave an automatic write unattended. Stop it at any time with
   **Stop automatic tune** on **Tonal tune** or **Measure**. The test noise stops
   immediately. If a GEQ write is in progress, the RTA and preamp are restored
   only after the verified write completes, so Stop cannot claim safety while
   bands are still being written.
   **Review** then shows the measured, goal and predicted responses and exactly
   what was written.
6. **Check or undo.** **History** holds every measurement, correction and
   snapshot. **Undo last write** restores the previous GEQ; snapshot restore
   refuses if the console changed since the snapshot was taken.

**Stop measurement** mutes the oscillator immediately. Closing the window stops
the oscillator and restores the RTA source. If the connection drops during a
measurement, the app requests an oscillator stop and reports the loss; the RTA
source is restored when the console reconnects.

## Safety model

| Gate | Behavior |
|---|---|
| Read-only session | The console is readable as soon as it connects, but writes stay disabled until a change is armed. |
| Explicit confirmation | The automatic run needs one confirmation. Manual actions — starting the oscillator, a single measurement, the center-match sweep, a per-side trim, applying a correction and restoring a snapshot — each ask separately. |
| Mandatory snapshot | The GEQ state is saved before the first write of a run and is available for undo. |
| Destination verification | The selected bus, insert point and EQ (FX slot or built-in PIA 560) are checked before a measurement is bound to them. |
| Per-band verification | All active bands (31 for a GEQ, 10 for PIA 560) and the output gain/trim are read back after the write. If a value does not verify, the app attempts to roll back every band and trim value it wrote and reports any failure. |
| Stale-state protection | A restore re-reads the console and aborts if the GEQ no longer matches the expected state. The center-match trim uses the same check. |
| Durable journal | A GEQ apply, restore or center-match trim is recorded before the first write. If the outcome is unknown, the app offers the before-state as a reviewed recovery snapshot and refuses a new write until it is settled. It never writes on its own. The Main 1 balance has no stored before-state; its dialog shows the current value. |
| Mute isolation | Before each measurement the app snapshots every input, aux, bus, matrix and main mute it will change, verifies the writes, and restores exactly those states on completion, Stop, failure, disconnect or quit. The reference mic, the oscillator-fed channel(s) and the selected target are never muted. A force-quit during a capture is the one case the app cannot undo; check the WING mutes before the next service. |

## Measurement sources

| Path | Signal chain | Use it for |
|---|---|---|
| **WING network** (default) | Reference mic → WING input → WING 120-band RTA → Ethernet or Wi-Fi | Automatic tune and normal measurements. No USB cable or microphone permission. |
| **USB audio** (fallback) | Reference mic → WING USB audio interface → CoreAudio → CPAL | Manual measurement and verification when the network RTA is unavailable. Requires microphone permission. |

Automatic tune requires the wireless RTA. It cannot run over the USB fallback;
USB is there for a manual measurement path and for diagnosing input problems.
The app never presents mock console data as live data — the mock console is
compiled only for tests.

## Architecture

| Crate | Responsibility |
|---|---|
| `app` | egui/eframe interface, guided workflows, worker threads |
| `audio-engine` | CPAL capture, FFT, RTA, weighting, calibration |
| `measurement` | Sessions, quality checks, response normalization |
| `target-curves` | Targets, interpolation, CSV, validation |
| `geq` | 31-band WING GEQ model, quantization, response |
| `optimizer` | Constrained AutoEQ solver and safety limits |
| `wing-controller` | libwing transport, discovery, GEQ and oscillator access |
| `storage` | Atomic local persistence |

The UI never performs console or audio I/O directly. Audio and WING work run on
dedicated worker threads, so a silent console or a stalled device cannot freeze
the interface. Settings, curves, measurements, snapshots and correction history
live under `~/Library/Application Support/WingAutoEQ`.

The Rust analyzer is validated against the original ProdMesh Remote RTA
`src/dsp.h` with golden fixtures (under 1e-6 dB delta). The C++ application
itself is unchanged.

## Build from source

```bash
cargo build --workspace
cargo run -p wing-autoeq
```

Build a signed `.app` bundle and zip:

```bash
./scripts/package_macos.sh
```

Run the built-in DSP and optimizer selftest:

```bash
cargo run -p wing-autoeq -- --selftest
```

Capture the console RTA for protocol/scale diagnosis (read-only; no writes are
enabled):

```bash
cargo run -p wing-autoeq -- --wing-rta-probe 192.168.1.10 --channel 1 --seconds 15 > rta.jsonl
```

Each line is one JSON frame with elapsed time, sequence, input level and all 120
band levels, so it can be compared with the console meter and an independent
analyzer. The probe never changes the show file. Its transport read has no
separate timeout, so interrupt it if a console stops delivering frames.

Run the complete test suite:

```bash
cargo test --workspace
```

For a terminal microphone diagnostic, launch the bundled executable so macOS
attributes microphone permission to the application:

```bash
"outputs/WING AutoEQ.app/Contents/MacOS/wing-autoeq" --audio-diagnostic
```

It prints the AVFoundation authorization state, discovered inputs, capture
result and any device errors, and exits non-zero unless samples arrive. The
Connect page exposes the same check interactively.

## Validation status

**Implemented and tested in software:** the DSP pipeline and C++ parity fixtures,
GEQ response model, optimizer limits and repeated-pass behaviour, storage,
protocol parsing, power-domain multi-position averaging with strict path/RTA
context checks, signal-off noise-floor capture with worst-band and median SNR,
an app-level spatial workflow test (start → capture → partial set → remove last
→ average → Review), and the measurement, apply, verify, rollback, forced
rollback-failure and restore flows. The pre-write journal covers the GEQ apply,
restore and the stereo center-match trim.

**Not yet validated on hardware:** the acoustic loop from console to room and
back, RTA metering and scaling on a real WING, gain staging with a physical
microphone, write timing, the exact GEQ filter behavior (`STD` Q and `TRU`
interpolation are design assumptions), and the automatic tune running end to end
against a console. Phantom power and the selected input identity are not yet
verified by the app, and the input-meter clipping ceiling is provisional until
the WING protocol profile is characterized. Speaker balance is a relative level
check at one microphone position, not an SPL calibration. The noise-floor/SNR
warning and block thresholds, floor repeatability and the quiet-room workflow
have not been checked acoustically; the SNR values are software-tested only.

The physical-console acceptance plan, including read-only, oscillator,
measurement, GEQ, write and acoustic passes, is in
[docs/testing.md](docs/testing.md). Known issues and remaining work are tracked
in [DEVELOPMENT.md](DEVELOPMENT.md).

## Documentation

- [DEVELOPMENT.md](DEVELOPMENT.md) — milestones, verified results, remaining
  work and known issues.
- [docs/testing.md](docs/testing.md) — automated tests, fixtures and the
  physical-console acceptance plan.
- [docs/wing-integration.md](docs/wing-integration.md) — libwing usage, node
  paths, the write transaction and safety gates.
- [docs/geq-model.md](docs/geq-model.md) — GEQ protocol facts, filter model and
  validation procedure.
- [docs/migration.md](docs/migration.md) — what moved from the C++ RTA and what
  was redesigned.
- [docs/release.md](docs/release.md) — Developer ID signing, notarisation and
  Gatekeeper verification.
- [docs/audit-remediation.md](docs/audit-remediation.md) — audit-to-code
  traceability, gate status and remaining hardware work.

## License

Copyright (C) 2026 Auto Room Tune contributors.

This project is licensed under the **GNU General Public License, version 3 only**
(`GPL-3.0-only`). See [LICENSE](LICENSE). libwing remains under its own upstream
MIT/Apache-2.0 terms as an unmodified dependency.
