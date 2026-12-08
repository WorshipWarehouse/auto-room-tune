# WING 31-band GEQ model

The app also supports the WING's built-in **PIA 560** ten-band EQ on bus,
matrix and main strips. It is not an FX slot: it can stand in for one on a
single target or on either side of the left/right pair. See
[wing-integration.md](wing-integration.md#built-in-pia-560-eq-no-fx-slot).

## Protocol facts used by the app

- **31 bands**, one third of an octave apart, 20 Hz to 20 kHz:

  `20, 25, 31.5, 40, 50, 63, 80, 100, 125, 160, 200, 250, 315, 400, 500, 630,
  800, 1000, 1250, 1600, 2000, 2500, 3150, 4000, 5000, 6300, 8000, 10000,
  12500, 16000, 20000 Hz`

- Each band is a signed level in **−15 … +15 dB** with **0.25 dB** steps
  (121 values). The app quantises every proposed gain before writing.
- The GEQ type is `STD` (Standard) or `TRU` (True Curve). AutoEQ never changes
  the type; it reads the current type and refuses to write a proposal with a
  different one.
- The effect also has an output **trim** (−15…+15 dB, 0.25 dB steps). The room-
  correction path reads and preserves it. The stereo center-match step can write
  one side's trim after a separate confirmation; a trim changes level, not
  response shape. Trim is part of the GEQ snapshot and is restored with the bands.
- **No band ids are hard-coded.** libwing's bundled property map was captured
  without a GEQ model loaded and contains no GEQ band nodes. At runtime the app
  reads `/fx/{slot}/mdl`, confirms the model is GEQ, requests the slot's node
  definitions (read-only), finds the GEQ child group and maps the band parameter
  names (`20`, `1k`, `1k25`, …) to node ids. Missing parameters produce a clear
  error; ids are never guessed.

This was checked against the WING Remote Protocols document and libwing 1.0.6's
property map. It has not yet been re-checked against a physical console.

## Response model

The PIA 560 model uses ten one-octave peaking filters at 31, 63, 125, 250,
500, 1k, 2k, 4k, 8k and 16 kHz with a fixed Q of 1.414. The real API 560 uses
proportional Q (wider for small moves, narrower near full boost/cut); that
dependence is not modelled because API does not publish the curve. Treat PIA
predictions as approximate and verify with a second measurement, exactly like
the 31-band model.

### STD — constant-Q peaking cascade

Each band is an RBJ peaking biquad at its centre frequency with the same Q,
evaluated at the WING GEQ domain rate (48 kHz):

```text
A     = 10^(gain_dB / 40)
w0    = 2*pi*f0 / fs
alpha = sin(w0) / (2Q)
b     = [1 + alpha*A, -2*cos(w0), 1 - alpha*A]
a     = [1 + alpha/A, -2*cos(w0), 1 - alpha/A]
```

The combined response is the complex product of all 31 band responses. Adjacent
bands therefore interact physically instead of being treated as independent
points. A flat GEQ is exactly 0 dB at every frequency by construction.

`Q = 4.318` is the constant-Q value whose −3 dB bandwidth is approximately one
third of an octave. It is a **design assumption**, not a coefficient set published
by Behringer.

### TRU — nodal log-frequency interpolation

TRUE CURVE is documented by Behringer as compensating for adjacent-band
interaction so the resulting response follows the sliders. The smallest model
consistent with that description is linear interpolation of the 31 slider values
in log-frequency, with the band centres as nodes. At a band centre the response
equals that band's slider exactly; between centres it blends the two neighbours.
This is also an assumption.

### Influence matrix

The optimizer asks `GeqModel::influence_matrix` for dB of response per dB of
slider gain at each optimization frequency:

- `STD`: evaluate one band at +1 dB and measure its response;
- `TRU`: use the interpolation weights directly.

The solver optimizes all bands together against the measured response. It does
not invert RTA bins or assign each bin to the nearest band.

## Tests

`crates/geq/src/lib.rs` covers:

- exactly 31 bands and the expected centre frequencies;
- 0.25 dB quantisation and ±15 dB clamping;
- flat response at 0 dB;
- superposition/additivity of the biquad cascade;
- influence matrix shape and TRU node behaviour;
- per-band response sanity (peak at centre, no response when gain is zero).

Run with:

```bash
cargo test -p geq
```

## Experimental validation procedure (required on hardware)

1. Connect to a WING, load a GEQ into an unused FX slot and assign it to an
   unused output/insert. Do **not** use a live PA for the first test.
2. Measure the GEQ's electrical or acoustic response with a flat analyzer and all
   bands at 0 dB. Confirm 0 dB.
3. Set one band (for example 1 kHz) to +12 dB and measure. Compare the measured
   −3 dB bandwidth with Q = 4.318 and fit Q if necessary.
4. Repeat with two adjacent bands at +12 dB. A cascade predicts a specific
   interaction; an independent-band model does not. Record the difference.
5. Repeat in `TRU` mode. Confirm whether the measured curve follows the slider
   nodes or still shows STD-like interaction.
6. Repeat at 20 Hz, 100 Hz, 1 kHz, 10 kHz and 20 kHz to check whether the WING
   uses a different Q or additional shelving at the extremes.
7. Record the results here and, if needed, replace the model constants or add a
   measured correction table. Do not tune the optimizer around an unvalidated
   filter model.

Until this procedure is completed, predicted response must be labelled as a
model prediction, not as measured console behaviour.
