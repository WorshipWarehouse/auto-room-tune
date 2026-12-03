# WING AutoEQ

A native macOS Rust application that tunes a sound system through the WING's own
network RTA. The measurement microphone plugs into a WING input; the console
streams its 120-band RTA over Ethernet or Wi-Fi, so the Mac does not need a USB
cable or microphone permission. The app compares that RTA with Flat or a target
curve and writes a safe, constrained correction to a Behringer WING 31-band
Graphic EQ.

The WING is both the source and the input: its pink-noise oscillator feeds the
PA and its RTA measures the microphone. The app never changes console routing.
It temporarily points the RTA at the mic input, adjusts preamp gain and
oscillator level, measures, writes the GEQ, verifies the result, and restores
the RTA settings. USB audio remains available as a fallback measurement path.

## Signal path

```text
measurement mic → WING input → WING RTA (TCP 2222) → this app
WING pink-noise oscillator ───────────────────────→ PA / room
this app → WING 31-band GEQ, preamp gain, channel pans, main balance
```

Measure, apply, then measure again. Repeat until the response matches the goal.

> **Hardware status:** the complete measurement, automatic-tune, balance and
> write-verification paths are implemented and covered by software tests, but
> this build has **not been validated on a physical WING or with a real
> microphone**. The RTA stream format and meter scaling follow the WING protocol
> and libwing, but the acoustic loop is unverified. The mock console is compiled
> only for tests; the application never displays mock data as live console data.
> See [DEVELOPMENT.md](DEVELOPMENT.md#known-issues-and-limitations) and
> [docs/testing.md](docs/testing.md).

## What is implemented

- **Audio engine** — CPAL input capture from the WING USB audio interface (or
  another CoreAudio input), device/channel enumeration, RustFFT analysis,
  1/3-octave and 1/24-octave spectra, A/B/C/Z weighting, exponential averaging,
  peak hold, clipping detection, microphone calibration.
- **Wireless measurement** — the WING's native 120-band RTA over the network,
  temporary mic-input RTA routing, automatic preamp gain and noise-level setup,
  signal/stability quality checks, electrical loopback rejection and saved
  history. USB capture remains a fallback.
- **Automatic room tune** — one confirmed arm runs gain setup, measurement,
  solve, snapshot, apply, verification and up to five passes, restores the RTA
  and oscillator, and posts a macOS notification when finished. It can run while
  the user is in another room.
- **Speaker balance** — temporarily pans the oscillator-fed channels hard left
  and right, measures the microphone level on each side, restores the pans, and
  optionally writes a confirmed Main 1 balance correction.
- **WING control** — discovery and manual IP connection through libwing 1.0.6,
  identity, strip/insert inventory, runtime GEQ discovery, oscillator control and
  read-only routing checks.
- **GEQ model** — all 31 bands, 20 Hz–20 kHz, `STD` biquad cascade and `TRU`
  log-frequency interpolation, influence matrix for the optimizer.
- **AutoEQ** — weighted, smoothed, regularised solver with boost/cut/per-pass/
  adjacent-band limits, null protection and configurable range and smoothing.
- **Target curves** — flat built-in curve, numeric and draggable point editing,
  CSV import/export, persistence.
- **Storage** — settings, curves, measurements, GEQ snapshots and correction
  history under `~/Library/Application Support/WingAutoEQ`.
- **Safety** — read-only by default, explicit confirmations, mandatory snapshot,
  destination verification, per-band write verification and rollback.

The original ProdMesh Remote RTA C++ application is untouched. The Rust analyzer
is validated against its `src/dsp.h` with golden fixtures (< 1e-6 dB delta).

## Build

Requirements: macOS, Rust stable (1.85+), Xcode command-line tools, a measurement
microphone connected to a WING input, and network access to the WING. USB audio
is only needed for the fallback measurement path.

```bash
cd wing-autoeq
cargo build --workspace
```

Build a signed app bundle and zip:

```bash
./scripts/package_macos.sh
```

Without a signing identity this uses the ad-hoc fallback. See
[docs/release.md](docs/release.md) for Developer ID signing and notarization.

Run the app:

```bash
cargo run -p wing-autoeq
```

Run the built-in DSP/optimizer selftest:

```bash
cargo run -p wing-autoeq -- --selftest
# audio DSP: OK; optimizer: 1.47 dB improvement
# PASS
```

For a terminal microphone/capture diagnostic, launch the bundled executable so
macOS attributes microphone permission to the application:

```bash
"outputs/WING AutoEQ.app/Contents/MacOS/wing-autoeq" --audio-diagnostic
```

The command prints the AVFoundation authorization state, discovered inputs, the
capture result and any device errors. It exits non-zero unless actual samples
arrive. The Setup page exposes the same test interactively.

Run the test suite:

```bash
cargo test --workspace
```

A prebuilt macOS arm64 bundle is available at
`outputs/WING AutoEQ.app`. The checked-in copy is ad-hoc signed, not notarised:
the local copy launches directly, but a copy downloaded from GitHub may need
right-click → Open (or removal of `com.apple.quarantine`) before Gatekeeper
allows it. The release workflow in
[docs/release.md](docs/release.md) builds a Developer ID-signed and notarized
artifact when the repository signing secrets are configured, with an explicit
ad-hoc fallback for local development.

## Guided workflow

![WING AutoEQ start screen](docs/screenshots/start-1120.png)

Start leads with the hands-free automatic tune and three live status tiles. Setup
is a three-step console / mic / target wizard; advanced test-noise, routing and
measurement controls stay collapsed until they are needed.

![WING AutoEQ setup target step](docs/screenshots/setup-target-1120.png)

## First run and setup

1. Put `WING AutoEQ.app` in `/Applications` and open it. If Gatekeeper blocks a
   downloaded copy, use right-click → Open; a Developer ID + notarized release
   does not require that workaround.
2. **Room tune** opens with a three-step console rail and one automatic action.
   Open **Connect** and use its **1 Console / 2 Mic / 3 Target** sub-steps to
   connect the WING by IP address or discovery. Writes stay gated until you
   confirm a GEQ change.
3. In **Connect → Point the app at the room mic**, leave **WING network · wireless**
   selected and choose the WING input channel that carries the mic. The app
   points the console RTA at that input only during a measurement. No USB cable
   or macOS microphone permission is needed. **USB audio** remains available as
   a fallback; it exposes the usual permission and device diagnostics.
4. Still in **Connect**, choose the EQ destination, insert point and GEQ FX slot,
   then read the GEQ. Choose **Flat response** or a saved target curve as the
   goal. Use **Edit target…** only if you want to change a curve.

## Using it

1. Open **Connect**, scan or enter the WING's IP address, and connect. Keep
   **WING network · wireless** selected and choose the mic's WING input channel.
   The app starts the RTA stream when the console connects. Add a calibration CSV
   under **Calibration (optional)** if the microphone has one.
2. Choose the EQ destination, insert point and GEQ FX slot and read the GEQ.
   Choose Flat response or a saved target curve as the goal. The oscillator
   controls live under **Test noise & measurement (advanced)**; the guided and
   automatic paths set them up for you.
3. For a hands-off run, open **Room tune** and press **Start automatic tune**.
   One confirmation arms it; it then sets mic gain and pink-noise
   level, measures, solves, snapshots and applies the GEQ, re-measures to verify,
   and repeats up to the chosen number of passes. It stops early when the response
   is within 1 dB RMS of the goal or stops improving, restores the RTA and
   oscillator, and posts a macOS notification. You can leave the room.
4. **Measure** also carries the advanced single measurement and the left/right
   speaker check. For a manual run, open **Measure → Manual measurement** and
   click **Start measurement**. The app verifies the insert, reads the GEQ,
   checks that the WING oscillator feeds a
   console channel, asks for confirmation, unmutes the oscillator and waits for a
   clean signal. The measurement is bound to that FX slot, destination and insert
   point.
5. Review the measured/goal/predicted graph in **Review** and generate a
   correction. Inspect the bar strip, warnings and optional per-band detail.
6. Apply with confirmation. A snapshot is saved before the first write; the GEQ
   is re-read immediately before writing, only changed bands are written, and all
   31 bands plus trim are verified afterwards. The previous values are restored on
   failure. Measure again and repeat until the room matches the goal.
7. **History** contains measurements, snapshots, correction history, undo of the
   last write, and snapshot restore. Restore also snapshots the current state and
   refuses if the console changed first.

**Stop Measurement** stops the oscillator immediately. The window close path and
the WING heartbeat also request an oscillator stop.

**Speaker balance** lives on **Measure**. It temporarily pans every channel the
oscillator feeds hard left, measures the mic level, pans hard right, measures
again, restores the original pans and reports which side is louder. If the
difference is at least 1 dB it offers a confirmed Main 1 balance write. This is
a relative level check at one microphone position, not an SPL calibration; verify
the balance direction on the console before relying on it.

## Workspace

| Crate | Responsibility |
|---|---|
| `app` | egui/eframe interface, workflows, worker threads |
| `audio-engine` | CPAL capture, FFT, RTA, weighting, calibration |
| `measurement` | sessions, quality checks, response normalisation |
| `target-curves` | targets, interpolation, CSV, validation |
| `geq` | 31-band WING GEQ model, quantisation, response |
| `optimizer` | constrained AutoEQ solver and safety limits |
| `wing-controller` | libwing transport, discovery, GEQ/oscillator access |
| `storage` | atomic local persistence |

The UI never performs console or audio I/O directly. Audio and WING work run on
dedicated worker threads so a silent console or stalled device cannot freeze the
interface.

## Documentation

- [DEVELOPMENT.md](DEVELOPMENT.md) — milestones, verified results, remaining
  work, known issues.
- [docs/migration.md](docs/migration.md) — what moved from the C++ RTA, what was
  redesigned, and what was deliberately left out.
- [docs/geq-model.md](docs/geq-model.md) — GEQ protocol facts, filter model and
  experimental validation procedure.
- [docs/wing-integration.md](docs/wing-integration.md) — libwing usage, node
  paths, write transaction, safety gates.
- [docs/testing.md](docs/testing.md) — automated tests, fixture generation and
  the physical-console acceptance plan.
- [docs/release.md](docs/release.md) — Developer ID signing, notarization,
  Gatekeeper verification and ad-hoc fallback.

## License

Copyright (C) 2026 Auto Room Tune contributors.

This project is licensed under the **GNU General Public License, version 3 only**
(`GPL-3.0-only`). See [LICENSE](LICENSE). libwing remains under its own upstream
MIT/Apache-2.0 terms as an unmodified dependency.
