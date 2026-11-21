# Architecture

OpenLiveHost is a small number of crates with one hard rule between them:
**nothing the audio thread does may wait on anything else.** Everything
below follows from that.

```
            main thread                         audio thread
  ┌───────────────────────────────┐      ┌────────────────────────┐
  │ olh-app / olh-cli             │      │ device callback        │
  │   UI, files, MIDI in          │      │  (CoreAudio IOProc)    │
  │              │                │      │           │            │
  │        olh_core::Engine       │      │  olh_core::RtProcessor │
  │   session model, plugins,     │─────▶│   owns one Graph       │
  │   snapshots, cues, mappings   │ ring │   processes chains     │
  │              │                │◀─────│                        │
  │   PluginInstance (per plugin) │ ring │ PluginProcessor (each) │
  └───────────────────────────────┘      └────────────────────────┘
```

## Two halves of the engine

`Engine` lives on the main thread and is not `Send`. It owns the session
(chains, routes, snapshots, cues, MIDI mappings) and every plugin instance.

`RtProcessor` is created by `Engine::start` and moved into the audio
callback. It owns exactly one compiled `Graph` at a time and is the only
thing that touches audio buffers.

They talk through two lock-free ring buffers and a handful of atomics:

- **Structural edits** (add/remove/move a plugin, change a route) never
  modify the running graph. The engine compiles a new immutable `Graph` and
  sends it over; the audio thread swaps a pointer at the start of a block and
  sends the old graph back so it is freed on the main thread.
- **Continuous values** (a chain's two gains, mute, bypass) are atomics the
  audio thread reads once per block and ramps towards.
- **Parameter changes** go through a small queue per plugin. If a snapshot
  recall produces more changes than fit, the rest wait on the main thread and
  are sent on the following ticks; nothing is dropped and nothing blocks.

### Who may touch what

Chains and plugin slots outlive individual graphs, so their real-time state
(buffers, the plugin's processor, ramp positions) lives in reference-counted
cells that successive graphs share. Two rules keep that sound without locks:

1. The mutable part of a cell is only touched by the thread processing a
   graph that contains it — and only one graph is processed at a time.
2. The main thread only touches it once it holds the *last* reference
   (`Arc::get_mut`), which proves no graph on the audio thread can reach it.

Rule 2 is what makes removing a plugin safe: the slot leaves the model, a
graph without it is sent, and the plugin is deactivated and destroyed only
after the audio thread has returned every graph that referenced it.
Restarting a plugin (for a latency or channel-count change) is the same dance
with re-activation at the end; audio keeps flowing around the plugin
meanwhile.

`crates/olh-core/src/graph.rs` holds the unsafe code this requires, with the
invariants spelled out at the top of the file. `tests/engine.rs` exercises
the hand-over under a real second thread.

### A chain, block by block

1. Its sources are mixed into its buffer: hardware inputs and the outputs of
   chains processed earlier.
2. The **input gain** is applied, and the level after it is metered.
3. Each plugin processes the buffer in place, metered on its way in and on
   its way out (after the bypass crossfade, so a bypassed plugin's output
   is its input). A plugin is bypassed if its own bypass is on or its
   chain's is: the audio thread combines the two every block, so a chain
   bypass crossfades each plugin the same way, and each plugin's own
   setting is untouched underneath.
4. The **output gain** and the mute are applied, and the level is metered
   again. This is what other chains and the hardware outputs receive.

Every meter is a peak per channel, kept in an atomic that the audio thread
raises and the interface reads and resets a few times a second
(`Engine::take_meters`, which returns the chain's and its plugins' at once).

A chain's latency is the sum of what its running plugins report. A
bypassed plugin keeps its latency: its dry signal is passed through a delay
line as long as that latency, so bypassing never shifts the timing and the
bypass crossfade blends two signals that line up. A plugin skipped while
fully bypassed still holds what it had; coming back, it is fed for as long
as its latency before it is faded in, so none of that is heard.

A gain runs from silence (−60 dB and below) to +24 dB. Sessions written
before chains had two gains open with their one level as the output gain.

### Latency compensation

Every point where signals meet (a chain's input, a hardware output, a
plugin's sidechain) is lined up. `Engine::timing` walks the chains in
processing order: a chain's input arrives at the latest of its sources, and
its output that much plus its plugins' latency. Each route into a point is
then delayed by the difference between the latest arrival there and its
own, so they meet together; the latest gets no delay, so nothing is made
later than it has to be. A sidechain key is lined up with the signal at
the plugin it keys, and only ever delayed: a key that arrives late does not
hold its chain up.

On the audio thread, a source that any route reads late keeps a
**history**: a delay line its signal is written to once a block (hardware
inputs at the start, a chain as soon as it is done), and each compensated
route reads it at its own delay. Histories are shared by successive graphs
like the other cells, so an edit elsewhere does not interrupt them. When an
edit changes a route's delay, the new graph crossfades that route from the
old delay to the new one over 10 ms instead of jumping.

Compensation can be switched off for a session (`set_latency_compensation`);
the timing is still worked out, so the interface can say how late each
chain is.

### Sidechains

A route's destination is a hardware output, a chain's input or a plugin's
sidechain (`Dest::Sidechain`). A keyed plugin gets a second buffer with its
block, mixed from its sidechain routes the same way a chain's input is.

Two things follow from treating a key as a route:

- **Order.** Feeding a plugin's sidechain makes its chain depend on the
  source chain, so the source is processed first, and a connection that
  would close a loop is refused like any other.
- **Buses are switched with the routes.** A plugin is activated with its
  sidechain bus on only while something feeds it. Unfed, the bus is off and
  the plugin does what it does without a host: it listens to its own input.
  Connecting or disconnecting therefore restarts that one plugin, with audio
  flowing around it meanwhile.

`Engine::set_sidechain` is the one-choice form the interface uses (a chain,
or consecutive hardware inputs); anything else can be patched route by route
in the matrix.

## The plugin abstraction

Every format is adapted to two traits in `olh_core::plugin`:

- `PluginInstance` — main thread. Parameters, state, editor, activation.
- `PluginProcessor` — audio thread. `process` one block, in place.

`activate` hands out the processor; `deactivate` takes it back. Parameters
crossing this boundary are always normalized (0..1). A plugin sits on a
chain of some width; the `PortBuffers` helper adapts when the plugin's
channel count differs (mono plugin on a stereo chain, and so on).

A plugin says how wide its sidechain is (`sidechain_channels`, zero for
none), is told at activation whether it will be fed
(`ActivateConfig::sidechain_channels`), and finds the key beside its audio in
`ProcessContext::sidechain`.

### Audio Units

`olh-plugins/src/au` hosts Audio Units through the AudioToolbox C API
(`AudioComponent` / `AudioUnit`), which reaches v2 units directly and v3
units through the system's bridge.

- **Scanning** reads the component registry; no plugin code is loaded.
- **Instantiation** is synchronous where allowed and goes through
  `AudioComponentInstantiate` (servicing the run loop while waiting) for
  units that require it.
- **Rendering** is pull-model: the host calls `AudioUnitRender` and the unit
  pulls its input through a callback that points it at the host's buffers.
- **Sidechain**: a unit's second input bus. It is given a render callback
  only while it is fed; a unit with nothing connected there keys from its
  main input.
- **Parameters** use Apple's own linear mapping
  (`AUParameterValueToLinear`), so a frequency parameter's 0..1 range feels
  the way it does in the unit's own interface. Host changes are made with
  `AUParameterSet`, which also updates the unit's open editor; changes made
  in the editor come back through a parameter listener.
- **State** is the unit's `ClassInfo` property list, stored in binary form.
- **Editors**: a v3 view controller, a v2 Cocoa view factory, or
  `AUGenericView` as a fallback, embedded in a window the app owns.

### VST3

`olh-plugins/src/vst3` hosts VST3 through the `vst3` crate's bindings.

- A VST3 plugin is two objects, a *component* (audio) and an *edit
  controller* (parameters and editor), which may or may not be the same
  object. The host keeps them in step: controller edits are queued to the
  component with the next block, and values the component reports are handed
  back to the controller on the main thread.
- VST3 is COM-style, so the host supplies objects too: state streams,
  per-block parameter queues and event lists (pre-allocated; nothing is
  allocated while processing), the component handler, and the message and
  attribute objects plugins use to talk between their two halves. They are
  in `com.rs`.
- **Channel layout**: the chain's width is requested first, then stereo,
  then mono; whatever the plugin ends up with, `PortBuffers` adapts.
- **Sidechain**: the plugin's first auxiliary input bus. It is activated,
  and included in the bus arrangement asked for, only while it is fed.
- **Scanning** has to load plugin code, so results are cached per bundle
  (keyed by modification time) and a marker file records which bundle is
  being loaded. If the host dies there, the next scan blocks that bundle.
- Modules are never unloaded while the host runs.

### Adding a format

1. Implement `PluginInstance` and `PluginProcessor` for it in `olh-plugins`.
2. Add a variant to `PluginFormat` and dispatch on it in `HostLoader`.
3. List its plugins from `olh_plugins::scan`.

The engine, sessions, snapshots and the interface need no changes.

## The load timeline

The audio thread times every block it processes. `LoadMeter` (in
`olh_core::load`) folds those timings into 100 ms buckets — total processing
time over total audio time, plus the worst single block — and pushes one
sample per bucket into a lock-free queue. `Engine::idle` drains the queue
into `LoadHistory`, which places the samples on the wall clock and keeps the
last twelve hours along with markers for audio starts, dropouts, snapshot
recalls and cues.

Recording on the audio thread rather than sampling from the interface is
deliberate: the interface is busy (a file dialog, a plugin scan) at exactly
the moments worth looking at later. If the queue fills because the control
thread is not draining it, the meter keeps accumulating into the current
bucket, so a stall costs time resolution but never hides a peak.

The same timings feed the live figures in `EngineStats`: the load, and the
processing time of one buffer in seconds next to the buffer's own duration.
Both are smoothed over a quarter of a second of audio rather than over a
number of buffers, so they settle the same way at 32 samples as at 2048.
The engine is started with a block size at least as large as the device's
buffer, so one device buffer is one engine block and the figure is the time
for a whole buffer. (Should a device deliver more than it was opened for, the
buffer is split and each part is timed against its own share.) The peaks are
the worst buffer since the figures were last read; holding them long enough
to be seen is the interface's job (`ui/processing.rs`).

## Audio I/O

`olh-audio` opens a device in two steps — `prepare` (configure the device,
learn the final sample rate, buffer size and channel counts) and `start`
(begin callbacks) — because the engine has to activate plugins with those
values in between.

The CoreAudio backend registers a single HAL IOProc on the device. Input and
output buffers of one I/O cycle arrive in the same call, are de-interleaved
straight into the engine's buffers and written straight back.

A stream has a device for its inputs and one for its outputs (or none for
either). When they are two devices, the backend creates a private aggregate
device of the two for as long as the stream runs: the input device first,
the output device as its clock, drift correction on the input. The IOProc
runs on the aggregate, which lists both devices' channels each way; a
`ChannelMap` says which of them are the engine's, so the input device's
inputs reach the engine and only the output device's outputs are written.
The aggregate is destroyed after the IOProc when the stream is dropped, and
its sub-devices are watched as well, so unplugging either ends the stream.
Each direction's latency is reported from its own device. The null
driver runs the same engine on a timer thread so that everything works on a
machine without an interface.

An interface's latency is reported each way as the driver gives it
(`Latency`): the stream latency (where converters are reported), the
device's own latency, its safety offset, and the buffer. Their sum is
Apple's own reckoning of how late a sample is between the converter and
the engine; the round trip is the two directions added. Each device in the
list carries its figures at its current buffer size, so the interface can
work out another buffer size before it is applied (`Latency::with_buffer`).

## The application

`olh-app` is an immediate-mode interface (egui). Each frame it takes a
read-only snapshot of the engine, the panels draw from it and emit actions,
and the actions are applied afterwards. Actions that cannot be undone are
held until a confirmation is answered. How it looks is decided in two files,
`ui/theme.rs` (colours, type, spacing, and the size of a fingertip) and
`ui/kit.rs` (the parts built from them); see [DESIGN.md](DESIGN.md). Plugin editors are native views and
get their own native windows. `Engine::idle` is called every frame; it
drains the queues from the audio thread, finishes pending plugin teardown
and gives plugins their main-thread time.

## Testing

- `olh-core` is tested everywhere, including the lock-free hand-over under
  a real audio thread and a probe plugin that checks lifecycle guarantees
  (never destroyed while the audio thread can still reach it).
- `olh-plugins` and `olh-audio` have macOS-only suites that run against
  Apple's built-in Audio Units and whatever device the machine has. CI runs
  them on a Mac for every pull request.
- The interface's rules are tested where they can be stated as numbers or
  words: contrast of every text colour on every surface, how panels share
  short windows, what confirmations say. How it looks is checked by eye, on
  screenshots CI takes of the running application.
