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
callback. It owns exactly one compiled `Graph` at a time; it and the helper
threads it starts are the only things that touch audio buffers.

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

1. The mutable part of a cell is only touched by the thread processing it
   in the current block — and only one graph is processed at a time. A
   chain's cells (its own, its plugins', the history of its output) belong
   to whichever thread claimed the chain this block (see *Several cores*).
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
bypass crossfade blends two signals that line up.

A fully bypassed plugin is fed silence instead of the signal, and what it
gives back is thrown away: a delay's echoes and a reverb's tail die away
where nobody hears them, and it comes back empty, hearing only what comes
after it is engaged, like a pedal. Once it has given back five seconds of
silence in a row (longer than the gap between a long delay's echoes) it is
not processed at all, so a long bypass costs no CPU; parameter changes,
MIDI and edits in its editor still reach it. Coming back, it is fed for as
long as its latency before it is faded in, so what it held for its latency
is not heard either.

A gain runs from silence (−60 dB and below) to +24 dB. Sessions written
before chains had two gains open with their one level as the output gain.

### Several cores

Chains that do not feed each other do not have to wait for each other, so
a block can be spread over several cores (`olh_core::parallel`). The thread
the device calls processes chains itself, and is joined for each block by
*helper* threads that sleep in between (`RtProcessor::start_helpers`).

Each graph carries a `Schedule`, worked out when the graph is compiled: for
each chain, how many chains it reads from (its inputs and its plugins'
sidechains) and which chains read from it. A block goes like this:

1. The device's thread writes the hardware inputs' histories, resets the
   schedule, opens the block and wakes as many helpers as can be useful:
   one fewer than the most chains that can run at once. A single chain, or
   a line of chains each feeding the next, wakes none.
2. Every thread claims a chain whose sources are done (a compare-and-swap
   on its counter), processes it, and counts down the chains that read it.
   A chain's last write happens before the count-down (release), and the
   claim reads it (acquire), so a chain only ever reads finished chains.
3. Once every chain is claimed, the device's thread waits for the last ones,
   closes the block, and waits until every helper has left it; then it
   mixes the hardware outputs and passes on what the plugins reported.

Nothing locks or allocates: counters, spinning while a source finishes,
and a park token to wake a helper. A helper only touches a graph while it
is inside an open block, and the device's thread never ends a block, swaps
or retires a graph while a helper is inside (a `SeqCst` store of *closed*
then load of *inside*, against the helper's increment of *inside* then load
of *open*: one of the two always sees the other). Each chain does the same
sums in the same order whichever thread does them, so the output is bit for
bit what one thread would produce; `tests/engine.rs` checks exactly that,
with every kind of dependency, and that a chain waits for what it reads.

On macOS each helper is made a real-time thread with the device's cycle
and joins the device's **audio workgroup** (`olh_audio::cores`). CoreAudio's
own I/O thread is already both. That is what lets the scheduler keep the
work on **performance cores** of Apple silicon and raise their clock before
a deadline is missed; an application cannot pin a thread to a core.
Automatically there are as many audio threads as performance cores, capped
by what the workgroup says can usefully run at once, so each can have a
performance core to itself. Audio Units rendered on any of these threads
learn the workgroup from the system, so their own worker threads can join
it too. The application also holds a *latency critical* activity while it
runs (`ShowActivity`): macOS never naps it (a napped app has its threads
held to efficiency cores and its timers coalesced) and the Mac does not
sleep while idle.

To check, every block records which kind of core it ran on: the device's
thread, and each helper after each chain, ask the core number they are on
(`pthread_cpu_number_np`) and look it up in a table read once from the
device tree (each core's `logical-cpu-id` and its cluster's `cluster-type`,
P or E). A block that touched an efficiency core at all counts as one. The
load timeline keeps the share per bucket.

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

### MIDI routing

A MIDI route (`midi_route::MidiRoute`) goes from one input port, or all of
them, to a plugin that takes MIDI (`PluginInstance::accepts_midi`: an Audio
Unit instrument or music effect, a VST3 plugin with an event input, the
built-in Test Synth). Its filter decides what gets through and its
transform what is changed; both are plain data, saved with the session.

**MIDI never waits for the interface.** Each port's callback (on its own
thread) splits what arrives into messages and pushes each, with the port's
number, into one lock-free queue (`MidiInput`). Only the MIDI threads take
the lock in front of the queue's writing end; the audio thread reads the
other end without waiting, at the start of every block, and runs the
routes there, before any chain is processed, so no helper thread is
running yet. What a route lets through is given to its plugin with the
block's other events. While no audio runs the queue is closed, so MIDI
played meanwhile does not all arrive at once when audio starts. The same
messages also go to the control thread, as before, for MIDI learn and the
controls assigned with it; a message assigned to a control plays no plugin
(the graph has a copy of the assignments).

**No hanging notes.** Each route's state lives in a cell shared by the
graphs that have the route (`MidiRouteShared`), touched only by the audio
thread outside chain processing. It remembers, for each key held, the note
and channel it was sent on: a note off is not filtered but sent where its
note started, so a route changed while a key is down still stops the
note. When a new graph arrives, the routes of the old one that it no longer
has, has switched off, or sends to another plugin release what they left
sounding (note offs, and the sustain pedal lifted) through the new graph.
*Stop all notes* does the same for every route and also sends *all notes
off* and pedal up on every channel to each plugin a route plays.

**Outputs and plugins.** A route can also send to a MIDI output port. The
audio thread never calls the MIDI system: it queues what goes out (a
second lock-free queue, `MidiOutput`) and a thread of `MidiOutputs` sends
it to the ports about every millisecond. A route can take its MIDI from a
plugin that sends MIDI (`PluginInstance::produces_midi`): what the plugin
puts in its block's events goes through the routes after every chain is
done, and reaches the plugins it plays in their next block. Routes that
would bring a plugin's MIDI back to it are refused, and so are routes from
an input to the output of the same name; a route from every input to an
output skips the input named like it, so an IAC bus cannot feed itself.

**MIDI mute.** A plugin or a chain can be MIDI muted. Its routes are then
compiled as muted: they let through only what releases a note they started
(note offs, and the sustain pedal let up), so held notes ring on and
nothing new starts. Snapshots store MIDI mute, and the routes themselves,
recalling each route that still exists unless the plugin it plays is kept
out of recall.

VST3 has events only for notes and polyphonic aftertouch. Controllers,
channel aftertouch, pitch bend and program changes go through
`IMidiMapping`: when the plugin is activated, it is asked which parameter
each of them sets on each channel, and the processor turns them into
changes of those parameters. What a VST3 plugin sends comes from its
output event bus; an Audio Unit's from its MIDI output callback, which the
unit calls while it renders and which collects into a buffer the
processor owns, so nothing is allocated on the audio thread.

## The plugin abstraction

Every format is adapted to two traits in `olh_core::plugin`:

- `PluginInstance` — main thread. Parameters, state, editor, activation.
- `PluginProcessor` — audio thread. `process` one block, in place.

`activate` hands out the processor; `deactivate` takes it back. Parameters
crossing this boundary are always normalized (0..1).

### Chain widths

A plugin runs at the width of its chain or not at all: its main input and
output are both the chain's width (only its output, for an instrument or
generator). Nothing is summed, spread or passed around a plugin, so a stereo
plugin never sits on an 8-channel chain processing two channels of eight,
and a mono plugin never turns a stereo chain into mono. `PortBuffers` only
copies channels one to one; an adapter that cannot set the plugin up at the
chain's width refuses to activate.

`Widths` is the set of widths from 1 to 64 a plugin can run at.
`PluginInstance::channel_widths` works it out before activating: an Audio
Unit from its published channel list (`SupportedNumChannels`), or by trying
each width on the unit when it publishes none; a VST3 plugin by asking for
each arrangement while inactive and checking it really took it. The engine
asks once, when a slot gets its plugin, and refuses with a plain message
(`EngineError::Width`) to add a plugin to a chain it cannot run on, move or
copy it onto one, or change a chain to a width one of its plugins cannot
take. A session that already has a plugin on a chain of the wrong width
still opens: the plugin stays, keeping its state, not running, and says why.

So that the plugin list can filter without loading plugins, widths are kept
between launches (`olh_plugins::widths`, keyed by format, id and version).
A *Rescan* asks every plugin not asked before, in a scanner process (see
*Rescanning* below); a plugin loaded onto a chain is asked anyway, and its
answer kept too. Until then a plugin's widths are not known
and it is offered everywhere; trying it decides.

### Mono in, stereo out

A chain can be one channel in and stereo out (`layout::Shape`). It changes
width once, at its *stereo point*: one of its plugins, or its output
(`Chain::stereo_from`, `None` for the output).

- Plugins before the stereo point run mono, one channel in and out.
- The plugin at the point is given the mono signal. If it can take one
  channel in and give two out (`PluginInstance::widens`: a mono-to-stereo
  reverb, an amp) it is activated so (`ActivateConfig::input_channels` is
  1) and widens the signal itself. Otherwise the host copies the mono
  signal to both sides first, and the plugin runs stereo.
- Plugins after it run stereo. With the point at the output, every plugin
  runs mono and the signal is copied to both sides after the last.

`layout::plan` works out where each plugin runs, or why it cannot run
there. `layout::check_insert` decides whether a plugin can go somewhere:
the engine refuses an add, move or copy that would leave it, or another
plugin whose width it changes, unable to run, and the interface asks the
same question before offering one. The point follows simple rules: a plugin
that cannot run mono put where the chain is still mono becomes the point;
one that widens, put at the end of a chain mono all the way, becomes the
point; removing the point passes it to the plugin after it. A plugin that
changes place is restarted at its new one (`Engine::settle_chain`).

In the graph a mono-in chain keeps a mono buffer beside its stereo one:
its inputs are mixed into it, the plugins before the point run on it, and
it is copied to both sides of the stereo buffer once, before the point.
Its input is one channel everywhere: the hardware patch, the routing
matrix, and feeds from other chains (a stereo chain feeding it is summed,
each side 6 dB down). Sessions keep the input width and the point;
whether a plugin widens is kept with its widths (`olh_plugins::widths`).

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
- **Channel layout**: the chain's width in and out (out only for an
  instrument), if the unit's channel list allows it, or not at all.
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
- **Channel layout**: the chain's width on the main input and output, and
  only that; a plugin that does not take it, or says yes and keeps another,
  is not activated.
- **Sidechain**: the plugin's first auxiliary input bus. It is activated,
  and included in the bus arrangement asked for, only while it is fed.
- **Scanning** has to load plugin code, so it is done by a rescan, in
  scanner processes, and the results are cached per bundle (keyed by
  modification time).
- Modules are never unloaded while the host runs.

### Rescanning

Finding out what a VST3 bundle contains, and which widths a plugin takes,
means loading the plugin's code. Plugins run code as they load (they start
threads, open files and sockets, check licences), some of that code is
broken, and a loaded plugin cannot be unloaded. A host that loaded every
installed plugin to look at it would carry hundreds of them for the rest of
the show, and could be taken down by any of them: macOS gives a program 256
open files by default, and a few hundred plugins use them up, at which point
the next one to need a file can crash.

So the host never loads a plugin just to look at it (`olh_plugins::scanner`).
A `Rescan` lists what is installed without loading anything (the Audio Unit
registry, the VST3 folders, the caches), then runs *scanner processes*: the
host's own program started again with `--olh-scan-worker`. The app and the
CLI call `scanner::serve_if_worker()` first thing in `main`, so nothing else
is set up in a scanner. Each scanner gets a batch of tasks on its standard
input (a bundle to describe and whose plugins to ask, or one plugin to ask),
reports on each as it goes, one JSON line each on a standard output kept for
the reports (what plugins print goes to the error output), and exits without
running the plugins' clean-up code.

Up to four scanners run at once (half the cores), each on up to eight
tasks. The host reads their reports on background threads:

- A scanner that crashes, or reports nothing for a minute, is stopped. The
  task it was on is reported as failed, with the reason (*it crashed while
  being loaded: signal 6 (abort)*) and the end of its error output in the
  log; if it had already listed a bundle's plugins, the bundle is kept and
  only the plugin it was asking fails. The tasks it had not got to go to a
  fresh scanner. A scanner that exits without starting anything has its
  first task counted as failed, so a rescan always moves on.
- Each bundle found is written to the VST3 cache at once, widths at least
  every half second, each file written whole and then put in place.
  Failures are not cached: the next rescan tries them again, which costs a
  scanner process and nothing else.

The interface polls the rescan every frame for its progress and takes the
result when it is done. Both programs also raise the open-file limit at
start (`raise_open_file_limit`), since a show loads plugins too.

### Adding a format

1. Implement `PluginInstance` and `PluginProcessor` for it in `olh-plugins`.
2. Add a variant to `PluginFormat` and dispatch on it in `HostLoader`.
3. List its plugins from `olh_plugins::scan`.

The engine, sessions, snapshots and the interface need no changes.

## Snapshots

A snapshot (`session::Snapshot`) stores everything it can: every chain
and plugin (a plugin missing on this computer too, with the state it
keeps), the order of the chains, the audio patch, the MIDI routes and the
tempo. What a recall puts back is its filter's business
(`snapshots::SnapshotFilter`): parts of the show left out, and chains and
plugins left out one by one. A chain left out keeps its own settings and
the routing into and out of it; its plugins are filtered each on their
own, so a chain can be left alone while one of its plugins is recalled.
Snapshot-safe chains and plugins are left out of every recall, whatever
the filter.

One function puts a snapshot back (`Engine::apply_snapshot`, in
`engine/snapshot_runtime.rs`), for a recall and for a cue that fades one:
with a fade, gains, parameters and the tempo are handed back from and to
for the cue to move, and a plugin's full state is never loaded, since it
cannot move gradually. The whole recall is one batch, so the audio thread
gets one new graph however much changes. Order comes back around what the
snapshot does not know or leaves alone (`snapshots::restore_order`): a
plugin added since keeps its place, and a plugin that cannot run at a place
(the widths of a mono-in chain) stays where it is. Audio routing comes back
connection by connection, each checked as if it were made by hand, so a
connection that would now make a loop is dropped rather than recalled.

Snapshots taken by older versions stored less; what they did not store
(names, order, routing, tempo) is absent and left alone.

Folders are a property of each snapshot; the list keeps a folder's
snapshots next to each other (`snapshots::group_snapshots`, run on every
load), so the list as stored is the list as shown, and recalling the next
snapshot walks it in that order.

## One plugin at a time

A plugin switched **off** is not activated: it has no place in the graph,
so the signal passes it by and it costs nothing, and its latency stops
counting. Switching it off takes it out of the graph like a restart does;
on again, it is activated at its place. A plugin's **mute** is a flag the
audio thread reads, ramped like a bypass, after the plugin; the plugin keeps
running, so it comes back with its tails.

A plugin's **own snapshots** (`session::PluginSnapshot`) hold its
parameters and complete state. Recalling one, from its menu or a cue, uses
the same code as a global snapshot (`Engine::apply_settings`, in
`engine/plugin_runtime.rs`): the complete state when snapshots recall full
state, the parameters otherwise, only some of them for a cue that names
them, moving them for a cue that fades. Global snapshots store the kind of
each plugin (its descriptor's id) and put settings back only on the same
kind, so a plugin replaced by another is not given settings meant for the
old one.

**Presets** are the formats' own. An Audio Unit's are its factory presets
(`kAudioUnitProperty_FactoryPresets`, chosen with
`kAudioUnitProperty_PresentPreset`) and `.aupreset` files, which are its
class info as a property list. A VST3 plugin's are the programs its root
unit lists (chosen with its program-change parameter, which the engine
sends like any parameter change) and `.vstpreset` files
(`olh_plugins::vst3::preset`, holding the component's and the
controller's states). Preset files are looked for, and saved, in the
folders other hosts use (`olh_plugins::presets`).

**Replacing** a plugin puts a new slot with the same id in its place, so
routes, MIDI routes, mappings of its switches and snapshot filters stay
pointed at it; what the new plugin cannot take (a sidechain it does not
have, MIDI it cannot play) is dropped and said.

## Cue lists

A cue list (`cues::CueList`) is plain data: cues, most of them groups of
cues, each with a pre-wait, a fade and a post-wait. Two pure functions do
the thinking, and are tested on their own:

- `cues::steps` lays a list out as what GO goes through: every cue at the
  top, except that a group set to *step into* gives way to its own steps.
- `cues::schedule` says when each cue a step fires goes off: a cue's
  pre-wait counts from when the cue before it let the group go on, which is
  at once, or, if that cue has a post-wait, once its pre-wait, fade and
  post-wait are over.

The engine keeps, for each list, the step GO fires next and the one fired
last, and runs what a step fires (`engine/cue_runtime.rs`): what is due at
once happens there and then, the rest waits in a queue, and fades move a
little further each time `Engine::idle` runs, on the control thread. The
gains and parameters a fade sets glide between those steps on the audio
thread as any change does. A snapshot that fades moves its parameters and
gains; what only a plugin's full state holds cannot move gradually, and
bypasses, mutes and MIDI change at once. The clock is replaceable
(`Engine::set_clock`), so the tests step through minutes of waits in no
time.

The single cue list of format 2 sessions is read and turned into a list of
groups, each recalling its snapshot; a group keeps the old cue's id, so a
MIDI control that fired it still does.

## The load timeline

The audio thread times every block it processes. `LoadMeter` (in
`olh_core::load`) folds those timings into 100 ms buckets — total processing
time over total audio time, plus the worst single block — and pushes one
sample per bucket into a lock-free queue. `Engine::idle` drains the queue
into `LoadHistory`, which places the samples on the wall clock and keeps the
last twelve hours along with markers for audio starts, dropouts, snapshot
recalls and cues. Where the processor has two kinds of core, each bucket
also says how much of its audio was processed, in part or entirely, on an
efficiency core.

Recording on the audio thread rather than sampling from the interface is
deliberate: the interface is busy (a file dialog, a session loading) at exactly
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

## Hardware controllers

A controller (`controllers::Controller`) is the hardware: its kind (MIDI,
Mackie Control, OSC, Companion), where its messages come from and where
feedback goes, and its controls, each a button, knob or fader with the
message it sends. A map (`controllers::ControllerMap`) is what the controls
drive, as assignments of a control to a `ControlTarget`, the same targets
MIDI learn uses. One map is active; snapshots store it and cues switch it.

A control's value goes through the control's transform and then the
assignment's (`controllers::Transform`): input limits, reverse, a curve,
output limits for knobs and faders; reverse, toggle and output limits for
buttons. A relative encoder's steps move a target from where it is. Buttons
switch switches (momentarily, or toggling) and fire actions on the press.

Feedback is worked out once per `idle`: for each control, where the first
thing it drives is, back through both transforms, sent only when it
changed (a control just moved is not sent back where it was moved to, so a
motor fader does not fight the hand). Parameter values come from a cache
refreshed there, as asking a plugin needs it mutable. A Mackie surface's
scribble strips name what its eight faders drive.

Quick Assign pairs the last control moved with the last parameter changed
by hand (in a plugin's editor or the parameter window) when they are less
than two seconds apart; Touch'n turn sends a knob's moves to the
parameter changed by hand last.

## OSC

OSC is in three layers. `olh_core::osc` reads and writes packets
(messages and bundles; a bundle's time tag is ignored and its messages
handled at once, as a show controller expects) and the text form cues hold
messages in. `olh_core::remote` says what a message asks for: an engine
command, a reply (the snapshot names, everything for `/Init`, the DSP
meter), or an application command for the interface, named as
LiveProfessor names it; addresses are matched without regard to case,
since controllers write them both ways. It also works out what a
controller is told: `ShowState` is what a controller shows, and
`changes_since` is the messages that bring one up to date, so feedback is a
comparison made once a frame rather than calls scattered through the
engine.

`olh_audio::osc` listens on the UDP port on a thread of its own and hands
messages to the control thread, which carries them out on the engine
(`Engine::run_remote`) and fires the cues whose own OSC trigger is the
message's address. Replies and feedback go to each controller that has
sent something, at its address, on the output port. Send-OSC cues leave
their messages with the engine (`Engine::take_osc_out`), which never
touches the network itself; the same `OscControl` serves the app and
`olh run`.

## Tempo and transport

The transport lives in `EngineShared` as atomics the control thread sets
and the audio thread reads at the start of every block: whether it plays,
a position to jump to (NaN when there is none, taken with a swap so a jump
asked for meanwhile is never lost), the time signature packed into one
word, and how far ahead plugins are told it is (a MIDI clock's offset, in
beats). The audio thread keeps the position: while playing it adds each
block's length in beats at the block's tempo, and publishes where it is
for the interface. Every plugin's `Transport` carries the tempo, the time
signature, whether it plays, the samples and quarter notes since zero and
where the bar began; the VST3 host fills its process context from it (with
the playing, musical time, bar position and continuous time flags), and the
Audio Unit host answers the beat-and-tempo, musical-time and
transport-state callbacks from atomics updated every block.

A MIDI clock is followed on the control thread. MIDI inputs pass its
ticks, start, continue, stop and song position on with the time they
arrived (the MIDI system's stamp, in microseconds); ticks do not wake the
interface, which looks often enough. `ClockFollower` turns the stamps into
a tempo, averaged over a chosen number of ticks and started afresh after a
gap; start and song position say where the next tick is, and once the
ticks that arrived together have been handled (`Engine::idle`), a
transport more than a sixteenth away from the clock is put back where the
clock says. Tap tempo keeps the last taps the settings ask for and starts
afresh after three seconds without one.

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

A stream is asked for a number of threads (`StreamRequest::threads`, `None`
for automatic) and says how many it runs on (`StreamInfo::threads`). The
CoreAudio backend reads the device's I/O workgroup
(`kAudioDevicePropertyIOThreadOSWorkgroup`, the aggregate's for two
devices) when it prepares the stream, and starts the helpers in it.

An interface's latency is reported each way as the driver gives it
(`Latency`): the stream latency (where converters are reported), the
device's own latency, its safety offset, and the buffer. Their sum is
Apple's own reckoning of how late a sample is between the converter and
the engine; the round trip is the two directions added. Each device in the
list carries its figures at its current buffer size, so the interface can
work out another buffer size before it is applied (`Latency::with_buffer`).

## The application

`olh-app` is drawn with GPUI, the GPU-rendered interface framework of the
Zed editor, with the GPUI Kit components (text fields, menus, popovers) on
top. The app is the window's root view. A tick every 33 ms does what does
not wait for the user (MIDI, OSC, agent commands, engine events, plugin
housekeeping) and asks for a new frame; each frame takes a read-only
snapshot of the engine and the panels build the window's elements from it.
What the user does arrives in event handlers, which change the interface's
own state and ask for actions through an `Act` (`ui/act.rs`); the app
carries them out at once and draws again. Actions that cannot be undone are
held until a confirmation is answered. The windows of the app (audio
settings, routing, cue lists, controllers…) are floating panels inside the
main window (`kit::Panel`), moved by their title bars. On macOS GPUI draws
with Metal; its shaders are compiled when the app starts
(`runtime_shaders`), so building needs no Metal toolchain. How it looks is decided in two files,
`ui/theme.rs` (colours, type, spacing, and the size of a fingertip) and
`ui/kit.rs` (the parts built from them); see [DESIGN.md](DESIGN.md). Plugin editors are native views and
get their own native windows. `Engine::idle` is called every frame; it
drains the queues from the audio thread, finishes pending plugin teardown
and gives plugins their main-thread time.

GPUI puts up no menu bar of its own, so `menus.rs` gives the app the one a
Mac app has: the application menu, the session's commands, Edit for the
text fields, and the Window menu with full screen. Its items are GPUI
actions handled by the app (a global points them at it), so they work
while a plugin's editor is in front, and their shortcuts work where there
is no menu bar (Ctrl for ⌘). Quit closes the window, which tidies up as
closing it by hand does. The full-screen item is put up again as Enter or
Exit when the window goes in or out of full screen.

Updates come through Sparkle (`updates.rs`). The framework is not linked:
the app loads `Contents/Frameworks/Sparkle.framework` with `NSBundle` when
it starts, only if its Info.plist has the feed and the public key, and
talks to `SPUStandardUpdaterController` through the Objective-C runtime. A
build without it has no updater, and *Check for Updates…* is left out of
the menu. Sparkle's scheduled checks are off, and so is its asking about
them (`SUEnableAutomaticChecks` false), and it may not install unasked
(`SUAllowsAutomaticUpdates` false): the app asks for one quiet check as it
opens, unless turned off or quitting by itself, so an update window never
appears in the middle of a show. See
[RELEASING.md](RELEASING.md#updates) for the keys and the feed.

### Plugin thumbnails

A chain row can show a picture of the plugin's editor. `capture` (macOS)
takes it from the editor's window: through ScreenCaptureKit on macOS 14.4
and later, asking only for this program's own windows
(`SCShareableContent.currentProcess`, which needs no screen-recording
permission); before that from the window server
(`CGWindowListCreateImage`); and failing both by having the editor view draw
itself into a bitmap. ScreenCaptureKit is weakly linked (`build.rs`) so the
app still starts on macOS 11, and is looked for before it is used. Pictures
of the whole window lose the title bar, are averaged down to 400 pixels wide
and are dropped if they are blank (what a view drawn on the graphics card
gives the last way).

`EditorWindow` takes a picture 1.5 s after an editor opens and every 20 s
while it stays open; ScreenCaptureKit answers on a queue of its own, so the
picture waits in a `Pending` for the next frame. `thumbnails::Thumbnails`
keeps one picture per kind of plugin (format and id) as a texture and as a
PNG in the application's data folder, written on a thread of its own and put
in place whole. Pictures belong to the computer, not the session. A row
shows the top of the picture, the whole width; the tooltip shows all of it.

### The app bundle

`packaging/macos/build-app.sh` makes `OpenLiveHost.app` from the release
build: the executable, `Info.plist` (from `packaging/macos/Info.plist`, with
the workspace version filled in) and the icon (`OpenLiveHost.icns`, drawn
by `make_icon.py`, which also writes the window icon the executable embeds).
The plist says what the app needs from macOS: why it uses the microphone
(without that, macOS stops an app that opens an input), that it is a music
app, and that only one copy runs, since two would fight over the audio
interface. Built locally, the bundle is signed ad hoc, for the Mac it was
built on, without the hardened runtime. A release (the Release workflow)
is one binary for both architectures (`--universal`, joined with `lipo`),
signed the same way, in a disk image (`make-dmg.sh`); people open it once
with *Open Anyway*. With Developer ID secrets the workflow signs it with
the Developer ID instead (`--sign`), under the hardened runtime with a
plugin host's exceptions (`OpenLiveHost.entitlements`: other makers' code,
JIT, audio input), and `notarize.sh` notarizes and staples the app, then
the disk image. See [RELEASING.md](RELEASING.md).

An app opened from the Finder has no terminal, so the log is also written
to `~/Library/Logs/OpenLiveHost/OpenLiveHost.log` (`logging.rs`), each record
as it is written, panics included; the run before is kept beside it.
Scanner processes are the same executable (see *Rescanning*); they keep out
of the Dock by setting their activation policy before any plugin loads. CI
builds the bundle and opens it through LaunchServices, as the Finder does.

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
