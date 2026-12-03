# Migration from ProdMesh Remote RTA

The C++ application remains the production reference and was not modified. The
Rust application is a new tool focused on WING measurement and AutoEQ, not a
line-by-line port of the RTA UI.

## What was inspected

- `src/dsp.h` — FFT, window, 1/3-octave band mapping, high-resolution spectrum,
  A/B/C/Z weighting, calibration and averaging.
- `src/audio.h` — Qt audio capture, channel selection and level tracking.
- `src/metrics.h` — Leq, percentiles, dose and BS.1770 loudness.
- `src/widgets.h`, `src/main.cpp`, `src/webui.h`, `src/api.h` — RTA views,
  spectrogram, settings, HTTP/WebSocket API and dashboard.

## Migrated and validated

| C++ behaviour | Rust implementation |
|---|---|
| FFT size/window/scaling | `audio-engine` analyzer, same 16,384-sample block at 48 kHz |
| 1/3-octave band levels | `THIRD_OCTAVE_CENTERS` + power summation, identical mapping |
| 1/24-octave high-resolution spectrum | 240-point log spectrum |
| A/B/C/Z weighting | broadband weighting filters |
| Exponential averaging | adjustable time constant; 0 disables averaging |
| Peak hold | `AudioCommand::SetDisplay` / analyzer peak state |
| Device/channel selection | CPAL enumeration and input-channel selection |
| Calibration | bin-wise microphone correction, kept separate from targets |

Parity is enforced by golden files generated from the C++ `Analyzer`:

```bash
clang++ -std=c++17 -O2 -I tools/reference/shim -I ../src \
    tools/reference/gen_reference.cpp -o /tmp/gen_reference
/tmp/gen_reference crates/audio-engine/tests/fixtures
cargo test -p audio-engine --test parity
```

The fixtures are a deterministic broadband block, deliberately noisy so band-edge
and bin-mapping mistakes cannot hide behind a single tone. Current worst-case
deltas are below `1e-6 dB` for all bands, high-resolution points and weightings.

## Redesigned for this application

- **Capture:** CPAL instead of Qt Multimedia; capture and analysis run on a worker
  thread and publish immutable frames.
- **Measurement:** explicit `MeasurementSession` with duration, stability, level,
  clipping and loopback checks. A bad measurement is saved for review but cannot
  generate a correction.
- **Targets:** a separate CSV/log-frequency domain, never represented as GEQ
  bands. Three frequency domains remain distinct: RTA bins, target points, GEQ
  centres.
- **GEQ:** a modelled 31-band effect with quantisation and an influence matrix,
  plus runtime node discovery for the loaded WING FX model.
- **Optimizer:** a constrained least-squares/iterative solver rather than
  per-bin inversion, with smoothing, regularisation, null protection and hard
  boost/cut/per-pass/adjacent limits.
- **Persistence:** atomic JSON files under Application Support instead of RTA
  settings/CSV history.
- **UI:** a guided five-section flow (Start, Setup, Measure, Tune, History) in
  egui, with the target editor as an optional dialog and the RTA and response
  plots given the main space.

## Deliberately not migrated yet

These C++ features are valuable but are not required for AutoEQ and are not in
the current Rust app:

- spectrogram;
- SPL metrics (Leq, percentiles, dose) and BS.1770 loudness;
- the HTTP/WebSocket API and self-contained web dashboard;
- CSV metric logging and the breakout window;
- the multi-mode Acoustic/Program tab system.

They can be added later without changing the measurement or GEQ foundations. No
working C++ measurement code was deleted or replaced in the original project.
