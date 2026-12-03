# WING AutoEQ

A native macOS Rust application that measures a sound system with a measurement
microphone, compares the result with a target curve, and generates a safe,
constrained correction for a Behringer WING 31-band Graphic EQ.

This is a measurement and console-control tool, not a preset generator. It uses
the WING's own oscillator as the test source and the WING's own GEQ parameters as
the correction, with every write gated, snapshotted and read back.

> **Hardware status:** the complete measurement, modelling and write-verification
> paths are implemented and covered by software tests, but this build has **not
> been validated on a physical WING or with a real microphone**. The mock console
> is compiled only for tests; the application never displays mock data as live
> console data. See [DEVELOPMENT.md](DEVELOPMENT.md#known-issues-and-limitations) and
> [docs/testing.md](docs/testing.md).

## What is implemented

- **Audio engine** — CPAL input capture, device/channel enumeration, RustFFT
  analysis, 1/3-octave and 1/24-octave spectra, A/B/C/Z weighting, exponential
  averaging, peak hold, clipping detection, microphone calibration.
- **Measurement** — guided sessions, signal/stability quality checks, electrical
  loopback rejection, log-frequency response normalisation, saved history.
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

Requirements: macOS, Rust stable (1.85+), Xcode command-line tools, a microphone
the system can access.

```bash
cd wing-autoeq
cargo build --workspace
```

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

Run the test suite:

```bash
cargo test --workspace
```

A prebuilt macOS arm64 bundle is available at
`outputs/WING AutoEQ.app`. It is ad-hoc signed, not notarised: the local copy
launches directly, but a copy downloaded from GitHub may need right-click →
Open (or removal of `com.apple.quarantine`) before Gatekeeper allows it.

## Using it

1. Open **Connection**, scan or enter the WING's IP address, and connect. The
   session starts read-only.
2. In **Setup**, choose the audio input device/channel, oscillator source, EQ
   destination, insert point and GEQ FX slot. Read the GEQ.
3. Select or edit a target in **Target Curve**.
4. Start audio capture in **Setup**, then **Start guided measurement**. The app
   verifies the insert, reads the GEQ, checks that the oscillator is routed to a
   console input, asks for confirmation, unmutes the oscillator and waits for a
   clean signal. The measurement is bound to that FX slot, destination and insert
   point.
5. Review the measured/target/predicted graph in **AutoEQ** and generate a
   correction. Inspect the per-band changes and warnings.
6. Apply with confirmation. A snapshot is saved before the first write; the GEQ
   is re-read immediately before writing, only changed bands are written, and all
   31 bands plus trim are verified afterwards. The previous values are restored on
   failure.
7. **Results** contains measurements, snapshots, correction history, undo of the
   last write, and snapshot restore. Restore also snapshots the current state and
   refuses if the console changed first.

**Stop Measurement** stops the oscillator immediately. The window close path and
the WING heartbeat also request an oscillator stop.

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

## License

Copyright (C) 2026 Auto Room Tune contributors.

This project is licensed under the **GNU General Public License, version 3 only**
(`GPL-3.0-only`). See [LICENSE](LICENSE). libwing remains under its own upstream
MIT/Apache-2.0 terms as an unmodified dependency.
