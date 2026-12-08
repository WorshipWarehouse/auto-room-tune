# WING integration

## Signal path

The intended rig uses the WING at both ends:

```text
measurement mic → WING input → WING RTA (TCP 2222) → app
WING pink-noise oscillator ───────────────────────→ PA / room
app → WING 31-band GEQ, preamp gain, channel pans, main balance
```

The app reads the console's native RTA over the network, starts and mutes the
WING oscillator for each measurement, analyzes the spectrum and writes the GEQ.
It does not generate audio and never changes console routing. USB audio capture
remains as a fallback source.

## Network RTA

libwing exposes the RTA through `Meter::Rta`; the app requests it together with
the selected input channel's meter group and reads the subscription in a
dedicated thread on its own console connection. The WING sends 120
one-twelfth-octave bands starting at 20 Hz, followed by one channel-meter group:

```text
RTA band word  -> value / 128  dB
input meter L/R at words 122/123 -> value / 256  dB
```

The app converts the 120 bands into the same `SpectrumFrame` the USB analyzer
produces, so quality checks, averaging and the optimizer are shared. The wireless
path opens no CoreAudio device and needs no macOS microphone permission.

The meter connection is separate from console control deliberately. In libwing
1.0.6 every `WingConsole` clone shares one TCP socket, and dropping any clone
shuts that socket down. A rejected meter subscription or a failed meter read
would therefore close the control session and surface later as a broken pipe.
Keeping metering on its own connection means an RTA failure only stops the RTA.

During a measurement the app points the console RTA at the mic input and verifies
the readback:

```text
/cfg/rta/rtasrc   -> IN / channel tap
/cfg/rta/rtatap   -> input tap
/cfg/rta/rtadet   -> AVG
/cfg/rta/rtaauto  -> off
/cfg/rta/rtadecay -> SLOW
```

The previous values are snapshotted first and restored on Stop, success, failure
and automatic-tune teardown. If the console changes the source mid-measurement,
the readback check fails and the app refuses to trust the stream.

Mic preamp gain is read and written at `/ch/{n}/in/set/$g` (−3…45.5 dB, 0.5 dB
steps). Automatic setup targets −26…−8 dB on the selected input meter, raising
the oscillator level only when the preamp reaches an endpoint. Channel pans use
`/ch/{n}/pan` (−100…100) and Main 1 balance uses `/main/1/in/set/bal` (−9…9).
The center-match baseline may also normalize the preamp into that window when
both sides are outside it; the verified gain is recorded with the sweep, and a
confirmation restores and holds the baseline gain so its level comparison is
valid. Center-match measurement pans every oscillator-fed channel hard left, then hard
right, averages the mic level and response, restores the original pans, and
offers a confirmed level write. In the speaker-pair workflow it reads both side
GEQs and proposes one output-trim change (lower the louder side, or raise the
quieter side); in single-speaker mode it offers the Main 1 balance write.

## Library

The app uses **libwing 1.0.6** from crates.io as its only WING protocol
implementation. It does not implement a second protocol.

- Discovery: `WingConsole::scan(true)` probes active IPv4 interfaces and returns
  after the first mixer replies (libwing 1.0.6 binds discovery sockets per
  interface on Apple platforms).
- Connection: `WingConsole::connect(Some(host))` for a manual IP, or libwing's
  automatic discovery when no host is supplied.
- Reads: `request_node_definition` / `request_node_data`; the reply stream is
  consumed by a reader thread with bounded `recv_timeout`, because libwing's
  `read()` blocks.
- Writes: `set_float` / `set_int` / `set_string`, then a read-back through the
  same transport.

**Licensing:** libwing 1.0.6's Cargo metadata says `MIT`, while its bundled
`LICENSE` file is Apache-2.0. Both are compatible with this workspace's
`GPL-3.0-only` license, but the inconsistency should be resolved with the
upstream project before distributing binaries.

## Identity and inventory

The console name, firmware and serial are read from:

```text
/$syscfg/consolename
/$syscfg/$firmware
/$syscfg/$serial
```

The protocol does not expose a reliable model node, so `ConsoleIdentity::model`
is `None` rather than guessed.

Strips are discovered for channels, auxes, buses, mains and matrices. Inserts are
read at:

```text
/{ch|aux|bus|main|mtx}/{n}/{pre|post}ins/ins   -> NONE | FX1..FX16
/{ch|aux|bus|main|mtx}/{n}/{pre|post}ins/on    -> insert active
```

Channel post-inserts additionally expose `mode` and `w`, which are read but never
modified. The app never assigns or moves an insert.

## GEQ discovery and access

FX slots 1–16 are checked at `/fx/{slot}/mdl`. A slot is usable only when the model
token is GEQ (`GEQ` or a documented variant). Because libwing's property map has
no GEQ band ids, the app:

1. reads the `/fx/{slot}/mdl` definition to obtain the slot node's parent id;
2. requests that slot's child definitions (read-only);
3. finds the GEQ child group, or uses the slot children directly;
4. maps the 31 band parameter names, `type` and `trim` to ids;
5. caches ids per slot and invalidates the cache if a later read reports an
   unknown path or missing node.

Connecting only lists those slots. The app does not read a GEQ until the user
chooses a target and presses **Read GEQ**; an FX insert may hold any effect, so
guessing a slot would produce a misleading read error.

No schema generation, model switch or write is involved in discovery.

## Built-in PIA 560 EQ (no FX slot)

On bus, matrix and main strips the app can use the strip's built-in EQ instead
of an inserted FX GEQ. Slot `0` is an app-level sentinel, never sent to
`/fx/0`: the controller routes it to `/{ch|bus|mtx|main}/{n}/eq`.

- The model must already be `PIA`, the EQ must be enabled, and mix must be
  100%. The app reads `mdl`, `on`, `mix`, `gain` and the ten band parameters
  `31, 63, 125, 250, 500, 1k, 2k, 4k, 8k, 16k` through discovered node ids.
- `gain` is the PIA output gain, mapped to the app's `trim_db`. Some strips
  (for example Main 2) have no `gain` node; the app then treats the trim as a
  fixed 0 dB and still reads and writes all ten bands.
- The app writes only the ten PIA bands and, where the strip has one, that
  gain; it never changes the model, bypass or mix. An explicit trim change on
  a strip without a gain node is refused before anything is written.
- Writes use the same verified path as a GEQ: re-read the target, compare it
  with the reviewed state, write changed bands in 0.1 dB steps, read back all
  ten bands (and the gain where present), and restore what this operation
  changed if verification fails. Snapshots use slot `0`.
- PIA works for a single target and for each side of the left/right pair. Two
  sides may both use PIA when they are different destinations; two FX sides
  still need separate slots. The stereo center match reads and trims each side
  through the same slot sentinel, so it needs no FX slot either. A strip with
  no output-gain node (for example Main 2) can still take the ten-band
  correction, but a center-match trim on that side is refused before any write.

## Measurement isolation (mutes, not solos)

A measurement must hear only the speaker under test. Soloing a channel is not
available on every routing, so the app isolates with mutes instead:

- Every input channel in `1..=48` with a `/ch/{n}/mute` node is muted, except
  the reference-mic input and every channel the oscillator is routed to.
- Every aux, bus, main and matrix strip in the inventory is muted, except the
  selected destination strip.
- The pre-change state of each strip the app changes is snapshotted first. Only
  strips that were live are touched, so a channel the operator had already
  muted stays muted on restore. Every write is read back.
- The snapshot is restored on completion, Stop, a failed preparation or
  measurement, an automatic-run cleanup, disconnect and quit. A second
  automatic pass keeps the existing snapshot rather than re-capturing the
  app's own mutes.

Each measurement also starts with a two-second signal-off floor captured after
the console is isolated and before the test noise starts, so the SNR it reports
uses the same input, preamp, calibration and RTA configuration as the capture.

## Oscillator

The guided measurement uses the WING oscillator:

```text
/io/in/OSC/{1|2}/osc/mode   PINK | WHITE | SINE
/io/in/OSC/{1|2}/osc/f      frequency (used for SINE)
/io/in/OSC/{1|2}/osc/lvl    level, −40 … −6 dB
/io/in/OSC/{1|2}/mute       mute flag
```

Routing is verified read-only by scanning channel input connections for `OSC`.
The app refuses to start a measurement when no channel is fed by the oscillator.
Mute polarity is assumed to be `1 = muted`, consistent with the protocol/library;
this is one of the items that must be confirmed on hardware.

## Measurement preparation

Before unmuting the oscillator the worker:

1. requires that writes were enabled for this confirmed action;
2. verifies the selected destination insert points at the chosen FX slot and is
   active;
3. reads the GEQ and refuses if it no longer matches what the UI showed;
4. verifies oscillator routing;
5. configures and starts the oscillator;
6. aborts and mutes the oscillator on any failure.

The app then waits for a non-clipped signal above −50 dBFS before starting the
measurement session. A timeout or clipped input aborts and mutes the oscillator.
Emergency mute is allowed even when the write gate is closed, so Stop works after
a gate failure or disconnect path. The UI also aborts a stalled capture if no
audio frames arrive (12 s awaiting signal, averaging time + 15 s while capturing).

The measurement records its FX slot, destination, insert point and starting GEQ.
Generation and apply refuse if the current selections differ, so a correction
measured through one insert cannot be written through another.

## Apply transaction

`ApplyGeq` is not a blind write:

1. require the write gate;
2. verify destination insert assignment and active state;
3. read the GEQ and compare it with the state the proposal was generated from
   atomically, immediately before the first write (0.13 dB tolerance, including
   trim); refuse if the console changed;
4. refuse a type change;
5. quantise each target band and the trim to 0.25 dB and skip unchanged values;
6. write each changed value and read it back within tolerance;
7. on any failure, attempt to restore every band and the trim already written,
   including the failing value, and report aggregate rollback failures;
8. re-read the whole GEQ and verify all 31 bands and trim;
9. return a receipt containing before/after state and the changed band list.

The UI saves a full snapshot **before** enabling writes, and offers undo of the
last write plus restore from any snapshot. Restore requires a fresh read of the
current slot, snapshots that pre-restore state, sends it as the expected state,
and uses the same verified write path. Insert assignments are never touched by
AutoEQ. The tonal-correction apply preserves trim; only the explicitly confirmed
stereo center-match step writes a side's trim, and that write uses the same
snapshot, stale-state and read-back path.

## Connection monitoring

While connected, the UI sends a lightweight liveness read every five seconds.
If it fails, the worker attempts to mute both oscillators, disables writes,
disconnects, and reports the loss. The UI clears console state and discards any
active measurement. There is no automatic reconnect yet; the user reconnects from
the Setup page.

## Hardware-unverified behavior

No physical WING was available. The following require real-console confirmation:

- discovery on the target network/firmware;
- GEQ model names and band node names;
- oscillator mute polarity, level units and routing property;
- exact GEQ filter behavior;
- insert path behavior on every strip type;
- read-back timing and tolerance;
- behavior during console reboot/network loss;
- native RTA word scaling, 120-band frequency mapping and channel-meter indexing;
- RTA source/tap/detector write and restore, including console-side overrides;
- preamp-gain write limits and the −26…−8 dB target window;
- channel-pan write/restore and Main 1 balance sign;
- automatic-tune pass timing and the completion notification.
