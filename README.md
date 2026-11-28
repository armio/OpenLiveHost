# OpenLiveHost

An open-source plugin host for live sound, written in Rust. Run Audio Unit
and VST3 plugins as inserts, buses and effect returns on your Mac, recall
them with snapshots and a cue list, and drive it all from a MIDI controller —
in the spirit of LiveProfessor, with a codebase anyone can read and extend.

![OpenLiveHost](docs/screenshot.png)

> **Status: early.** The engine, Audio Unit hosting and CoreAudio I/O are
> working and covered by tests that run on macOS in CI, against the Audio
> Units Apple ships. VST3 hosting is newer: it is tested against a purpose-built
> test plugin, not yet against the commercial plugins you own, and its editor
> windows have not been tried with a real plugin interface. Nothing here has
> been used on a show. Treat it as something to try in rehearsal, not
> something to put between the band and the PA tonight.

## What it does

- **Chains** — a row of plugins with a gain before them and a gain after
  them, a level meter at each end, a mute, and a bypass that takes every
  plugin out at once (each keeps its own bypass for when the chain goes back
  in). Mono, stereo, mono in and stereo out, or up to 64 channels wide.
  Each chain has a colour to know it by, a band across the top of its
  strip: one of eight muted hues (never the green, amber or red that mean
  live or trouble), or none.
- **Plugin thumbnails** — each plugin's row in a chain shows a picture of
  the top of its editor, so a chain reads at a glance. The picture is taken
  when the editor opens and every 20 seconds while it stays open (or by
  *Thumbnail → Take a new picture* in the plugin's menu), and every copy of
  that plugin shows it, in this session and the next. Hovering shows the
  whole picture; pressing it opens the editor and dragging it moves the
  plugin. *Setup → Plugin thumbnails* hides them. macOS only, since editors
  open only there; on macOS 14.4 and later no screen-recording permission
  is asked for.
- **Plugins only where they fit** — a plugin runs at the width of its chain
  or not at all: nothing is summed to mono, spread or passed around it. The
  *Add plugin* list greys out what a chain cannot take and says why
  (*Stereo only*); moving, copying or dragging a plugin onto such a chain,
  or changing a chain to a width one of its plugins cannot take, is refused
  with the reason in the status bar. A session that already has a plugin on
  the wrong width opens with that plugin not running, saying why. Widths are
  found by *Rescan* (each plugin is loaded once) or when a plugin is first
  loaded, and remembered.
- **Mono in, stereo out** — a chain can take one channel (a vocal, a
  guitar) and play in stereo. The plugins before its stereo point run
  mono, those from it on stereo; a line in the plugin list shows where it
  is, and any plugin's menu moves it (*Stereo from here*). A plugin that
  takes mono in and gives stereo out, like a mono-to-stereo reverb or an amp
  simulator, widens the signal itself; otherwise the signal is copied to
  both sides there. A plugin that only runs in stereo, added where the chain
  is still mono, becomes the stereo point by itself.
- **Every plugin, at a glance** — a power button that bypasses it, meters
  for the level going in and the level coming out, and the latency it adds
  in milliseconds. Under the plugins, the chain's total plugin latency and
  how late its output is after the inputs. A bypassed plugin keeps its
  latency (what it passes on is delayed by as much), so bypassing never
  shifts the timing.
- **Latency compensation** — where chains meet (a bus, a hardware output, a
  plugin's sidechain), the signals that went through less plugin latency
  are held back so they arrive together with the slowest: parallel chains
  sum without comb filtering. The slowest path is never made later, a
  change crossfades rather than clicks, and the routing matrix shows how
  much each route is held back. On by default; *Setup → Latency
  compensation* turns it off.
- **Sidechains** — a plugin with a sidechain input (a compressor's key, a
  ducker, a gate) can be fed from any other chain or straight from hardware
  inputs. It is one choice in the plugin's menu; a connection that would
  feed a chain back into itself is not offered.
- **Routing** — patch any hardware input or chain output to any chain input
  or hardware output. Chains can feed other chains, so buses, parallel
  processing and effect returns are just routes. Feedback loops are refused.
- **Audio Units** — every effect, instrument and generator installed on the
  Mac (v2 and v3), with their own editor windows. Plugins that publish no
  editor get the system's generic one.
- **VST3** — press *Rescan* in the plugin list to find them. Each new plugin
  is loaded once to see what it contains and the result is cached.
- **One plugin at a time** — a bypassed plugin is heard dry and fed
  silence, so its tail dies away unheard and it comes back empty, like a
  pedal switched on: no echoes of the last song. Its processing can also be
  switched **off** (taken out of the signal path and stopped, so it uses
  nothing) and its output **muted** (it keeps running). A plugin can be given
  a name of its own, keep **snapshots of its own** (recalled from its menu
  or from a cue, all of it or only some parameters, with a fade), load the
  **presets** it comes with and the `.aupreset` and `.vstpreset` files in the
  usual folders, save its own, copy its settings to another plugin of the
  same kind, keep them in a file, and be **replaced** by another plugin (a
  missing one too) without losing its place, routing and snapshot filters.
- **Rescans that can't hurt the show** — a rescan never loads a plugin into
  the host. New plugins are looked at by separate scanner processes, a few
  at a time, while the audio and the interface carry on; the plugin list
  shows how far it has got. A plugin that crashes or hangs while being
  looked at only takes its scanner down: it is reported by name, the rest
  are looked at by a fresh scanner, and what was found is saved as it comes
  in.
- **Snapshots** — store everything: the settings of every plugin, gains,
  mutes, bypasses, MIDI mutes, the audio patch, the MIDI routes, chain names,
  the order of chains and plugins, and the tempo. Each snapshot has a
  **recall filter** that says what of that it puts back: parts of the show
  (bypass and mute, plugin settings, plugin full state, gains, audio
  routing, MIDI routes, MIDI mute, chain names, order, tempo), and chains
  and plugins one by one. New snapshots start with a default filter. Recall
  is by parameter (glitch-free, the default) or by full plugin state; any
  chain or plugin can be made snapshot-safe, which no recall touches.
  Plugins added after a snapshot was taken can be left as they are or
  bypassed when it is recalled, and filtered in the snapshots there are or
  not. Snapshots can be dragged into order and into folders; **‹** and
  **›** (⌘[ and ⌘]) recall the one before and after, ⌘U updates the one
  recalled last, all of it MIDI-learnable too, and the header says which
  snapshot the show is on.
- **Cue lists** — the show as a running order, theatre style, with a big
  GO button. As many lists as needed, one armed. A cue is usually a group:
  firing it fires the cues in it, each after its own wait, and a cue with a
  hold makes the ones after it wait their turn; a group can also be stepped
  into, cue by cue. Cues recall snapshots (with a fade, parameters and
  gains glide there), set or fade gains, set bypasses, mutes and MIDI
  mutes, switch MIDI routes, set or fade the tempo, patch a chain, send
  MIDI (SysEx too) or hold a note for whoever runs the show. GO, Back, step
  up and down, go to top and stop all are on the keyboard (⌥↩, ⌥←, ⌥↑, ⌥↓,
  ⌥ Home, ⌘⎋) and can be assigned to MIDI controls.
- **MIDI routing** — play instruments and MIDI-controlled effects from any
  keyboard or controller. Each route goes from one MIDI input, all of them,
  or a plugin that sends MIDI (an arpeggiator, a sequencer), to a plugin or
  a MIDI output (MIDI thru, gear outside the computer), and decides what
  gets through (channels, kinds of message, a key zone for a split, a
  velocity zone for a layer, which controllers) and what is changed on the
  way (transposed, velocities and controller values scaled into a range or
  turned upside down, controllers renumbered, everything moved to another
  channel). MIDI goes straight to the audio thread, never through the
  interface; changing a route while a key is down never leaves a note
  hanging; *Stop all notes* is one press (or a MIDI control) away.
  Snapshots store the routes, so each song can play its own instruments.
  An instrument added to a chain plays from every input until its route is
  changed.
- **MIDI mute** — a plugin or a whole chain starts no new notes, while the
  notes already sounding ring on until their keys are let go. Saved,
  recalled by snapshots and assignable to a control.
- **MIDI devices by name** — give a device a name of your own (*Keys* for
  a long port name); when one is missing, hand its routes to the device
  that replaces it.
- **Tempo and transport** — a tempo, a time signature, and a transport
  that plays and stops (Space, or *Play* in the header), returns to zero
  and shows where it is as bar, beat and sixteenth. Plugins are told all
  of it, so arpeggiators, drum machines and loopers start and stop with
  it. Pressing the position in the header (or *Setup → Tempo and
  transport*) follows a MIDI beat clock from a chosen input, listed by the
  names given to MIDI devices (its tempo, and its start, stop and song
  position unless told to take the tempo only), with an offset and how many
  ticks to average; the window also sets how many taps tap tempo averages
  and whether it waits for them all. MIDI's song position reaches bar 1024
  (in 4/4) at most: a sequencer started further on sends bar 1, still on
  the beat; played through bar 1024, the count goes on. Snapshots keep the time signature with the tempo, and a
  tempo cue can set it.
- **MIDI control** — MIDI learn for gains, mutes, bypasses, plugin
  parameters, snapshot recall, cues, tap tempo, the transport and stop all
  notes. Each learned control can be reversed, limited to part of its
  travel (*Input*) and of what it drives (*Output*), put on a curve, read as
  a relative encoder, or made a toggle: a pad or pedal that switches what it
  drives each press, or holds it while down. MIDI assigned to a control
  plays no plugin. Controllers plugged in mid-session are picked up
  automatically.
- **Hardware controllers** — *Setup → Controllers* defines each piece of
  hardware once: a MIDI controller (its input, and an output for feedback),
  a Mackie Control surface (its faders, V-pots, buttons and scribble strips
  ready made), an OSC controller or Companion with a Stream Deck. Each
  button, knob and fader is learned by moving it. **Controller maps** say
  what the controls drive (gains, mutes, bypasses, a plugin's on/off and
  mute, parameters, snapshots, cues, tap tempo, the transport); there can
  be as many as
  needed, and snapshots and cues switch them, so the same hardware does
  something else in every song. Transforms on a control and in a map:
  reverse, toggle, relative encoders, input and output limits, a level
  curve. Motor faders, lit buttons and OSC controls are shown where things
  are. **Quick Assign** (⌘⇧A) links a plugin control and a hardware control
  moved together; **Touch'n turn** makes a knob drive whichever parameter
  was clicked last; a mapping can be copied to every plugin of the same
  kind; a controller can be saved to a file for the next show.
- **OSC control** — *Setup → OSC* listens on a UDP port (50055, as
  LiveProfessor) for the commands LiveProfessor documents: recall a snapshot
  by number or name, the next and previous, add and update; fire a cue by
  list and number, GO, Back, step, go to top, stop all; tap tempo, set the
  tempo, start and stop the transport, return to zero, MIDI clock sync on
  and off; stop all notes, save, open, the selected plugin's switches and
  snapshots. So
  Bitfocus Companion's LiveProfessor module (and a Stream Deck through it),
  QLab network cues and TouchOSC work as they are. Controllers are told
  what changes: snapshots added, renamed, moved and recalled, the next and
  the active cue, the tempo, whether the transport plays, the DSP meter on
  request. Any cue can fire from
  an OSC address of its own, and a send-OSC cue sends a message to a
  lighting desk, QLab or another computer. `olh run` answers OSC too.
- **Agent control** — anything you can do in the app, an AI agent or a
  script can do: build a show, add and set plugins (parameters by name, set
  to "-6 dB" as the plugin shows it), patch, store and recall snapshots,
  write and fire cues, set up MIDI and controllers, read levels, take a
  picture of the window. `olh mcp` gives Claude every command as a tool;
  `olh do` sends them from a script; `olh edit` changes a show file without
  audio. Only this computer's user can connect, what an agent does shows in
  the status line, and *Setup → Agent control* turns it off. See
  [docs/AGENTS.md](docs/AGENTS.md).
- **Low latency** — input and output run in a single CoreAudio callback with
  nothing buffered in between, so the round trip is whatever your interface
  and buffer size give you. That holds with two devices too: they are
  combined into one for the callback. Each plugin shows the latency it adds, and each
  chain the total and how late it is after the inputs.
- **Interface latency, reported** — the header shows the audio interface's
  round trip as its driver reports it. *Setup → Audio device* breaks it down
  each way (converters, device, safety offset, buffer) and works out what
  another buffer size would give before you apply it. Each chain's tooltip
  adds it all up, from the microphone to the speaker. `olh devices` prints
  the same breakdown.
- **Several cores, performance cores first** — chains that do not feed each
  other are processed at the same time, each on a core of its own; a chain
  that reads others waits only for those. The output is bit for bit what one
  core would give. On Apple silicon the extra audio threads are real-time
  threads in the audio device's workgroup, like CoreAudio's own, which is
  what keeps them on performance cores; automatically there is one per
  performance core. *Setup → Audio device → Cores* sets another number (1
  processes one chain at a time). The CPU timeline says how much audio ran
  on an efficiency core, if any, and marks where.
- **CPU timeline** — DSP load is recorded for the whole session, not just
  shown as a number: the average and the worst single block of every 100 ms,
  measured on the audio thread and kept for up to twelve hours. Dropouts,
  snapshot recalls and cues are marked on it, so a spike can be matched to
  what happened. Drag to look back, scroll to zoom, export as CSV.
- **Processing time** — the status bar shows how long the engine takes over
  one buffer, in milliseconds, next to the slowest recent buffer and how long
  a buffer lasts: the headroom as a time, not just a percentage.
- **Built for a show** — the audio thread never waits on the interface:
  edits are compiled off to the side and swapped in. Bypass crossfades, gain
  changes ramp, and a plugin that outputs garbage (NaN) has its chain silenced
  for that block instead of reaching the PA. Sessions are saved atomically; a
  session opened on a machine missing a plugin keeps that plugin's settings.
- **Made for a touch screen** — everything that is pressed is at least a
  fingertip (44 points) high, with room around it. Nothing needs a hover, a
  right-click or a double-click: each of those is a shortcut for something
  that also has a button or a menu. A mouse and a keyboard work as before.
- **Utilities included** — trim/polarity, an alignment delay, a ducker, a
  tone/pink noise generator, and a test synth that plays whatever MIDI
  reaches it, to check a keyboard gets through.

## Running it

**Downloading it.** Each release on the
[Releases page](https://github.com/armio/OpenLiveHost/releases) has a disk
image for macOS 11 or later, on Apple silicon and Intel Macs: open it and
drag OpenLiveHost to Applications. It is not signed by a registered Apple
developer, so the first time, macOS stops it and you open it once with
*Open Anyway* (the release notes say where).
[docs/RELEASING.md](docs/RELEASING.md) says how a release is made.

**Building it.** You need a Mac and a recent Rust toolchain, 1.100 or later
([rustup.rs](https://rustup.rs); `rustup update` brings an older one up to
date).

```bash
git clone https://github.com/armio/OpenLiveHost.git
```

```bash
cd OpenLiveHost
```

```bash
packaging/macos/build-app.sh --install
```

That builds **OpenLiveHost.app** and puts it in your Applications folder
(your own, `~/Applications`, if the shared one is not writable). From then
on it is an app like any other: open it from the Finder, Launchpad, Spotlight
or the Dock. The first build takes a few minutes; run the same command again
to update after pulling new changes. Without `--install` the app is left in
`target/release/OpenLiveHost.app`.

The app reopens the last session on launch. If that ever goes wrong (a
plugin that misbehaves while loading, say), **hold Shift while it opens** to
start with an empty session instead; *Session → Open* still finds the last
one.

To look around without touching your audio setup, start with an example
session and no device:

```bash
open -a OpenLiveHost --args --demo --null-audio
```

For working on the code, `cargo run --release` still starts it straight from
the terminal.

Notes for macOS:

- **Microphone permission.** macOS only delivers audio input to apps you
  have approved. The first time audio comes in, it asks whether OpenLiveHost
  may use the microphone; say yes, or inputs will be silent (*System
  Settings → Privacy & Security → Microphone* changes it later). An app you
  build is signed for your Mac only, so after building a new version macOS
  may ask again; `build-app.sh --developer-id` signs it with your Developer
  ID instead, and the permission stays. Started from a terminal with `cargo run`, the question names your
  terminal app instead.
- **The log.** *Setup → Show log file* shows it in the Finder:
  `~/Library/Logs/OpenLiveHost/OpenLiveHost.log`, with the run before beside
  it. Console opens it too. Plugins that could not be loaded, devices that
  went away and any crash are in it.
- **An input device and an output device.** Pick them under *Setup → Audio
  device*: the same interface for both, two different devices (say, the
  built-in microphone and speakers), or *None* for one of them. Two devices
  are combined for as long as audio runs, clocked by the output, with the
  input kept in step; no Aggregate Device to set up. One interface for both
  is still best for a show.
- New chains are patched to **no input and no output**: opening a
  microphone and putting a new sound on the PA are always deliberate
  choices. Press *IN* and *OUT* on the chain to patch it.

## Using it

1. **Chain → Add stereo chain** (or mono). The block at the top of the strip
   is its input and the one at the bottom its output: each shows what it is
   patched to, its gain, and the level there. Press *IN* or *OUT* to patch
   it to the hardware. The *IN* menu also lists the other chains: tick one
   to feed this chain from its output (tick several for a bus). A chain
   that this one already feeds is greyed, since that would be a loop.
2. **Set a gain** by dragging sideways anywhere on its block (hold Shift for
   fine steps), or press the figure for buttons that step by 1 dB or 0.1 dB
   and return to 0 dB.
3. Press **Add plugin** on the chain and pick one from the list that opens
   (type to search). The plugin list on the left does the same for the
   selected chain: press the `+` beside a plugin. Press a plugin's name to
   open its editor; its power button bypasses it (so does *Bypass* in its
   `⋯` menu, which also reorders and removes it). Under its name are its IN
   and OUT meters and the latency it adds; under the plugins, the chain's
   total, and how late its output is after the hardware inputs.
   **Drag a plugin by its name** to move it: up or down its chain, or onto
   another chain; hold **Option** (Alt) as you let go to copy it there
   instead (*Duplicate* in its `⋯` menu copies it too). A chain's plugin
   latency turns amber at 10 ms or more. **Drag a chain by its name** to put it somewhere else in
   the row. A bar shows where it will land; let go anywhere else, or press
   Escape, and nothing moves. On a touch screen, rest your finger on the
   name for a moment before dragging, so a swipe meant to scroll never moves
   anything.
4. **Key a plugin from somewhere else** with *Sidechain* in its `⋯` menu:
   pick a chain or a hardware input. The plugin then shows where its key
   comes from under its name. Not connected, it listens to its own chain.
5. **Bypass a whole chain** with **Bypass** at the foot of the strip (or
   *Bypass chain* in its `⋯` menu, or a MIDI control). Every plugin is
   taken out, crossfaded like a plugin's own bypass; the gains and the mute
   still apply. Snapshots store it.
6. **Duplicate a chain** with *Duplicate* in its `⋯` menu (or *Chain →
   Duplicate selected chain*). The copy appears right after it with the same
   plugins in the same state, the same gains, inputs, outputs and keys, and
   starts **muted**, so making one never changes what is heard. A plugin
   elsewhere that the original keys keeps its one key, and snapshots and MIDI
   controls leave the copy alone until they are told about it.
7. Set things up for a song, type a name under *Snapshots* and press
   **Store**. Select a snapshot and press **Recall**; a green light marks the
   one recalled last, and the header names it. *Recall filter…* in its `⋯`
   menu chooses what it puts back; *Move to folder* (or a drag onto a folder)
   files it.
8. Open a snapshot's `⋯` menu → *Add to cue list*, then step through the show
   with **GO**. The button says which cue it is about to fire.
9. Most controls have *MIDI learn* in their menu (the `⋯` of a chain, plugin,
   parameter, snapshot or the cue list, and the panel of a gain): choose it
   and move a control. *Setup → MIDI control* lists what is learned, and
   under each one how it is changed on the way: *Reverse*, *Toggle*,
   *Curve*, the *Encoder* kind, and the *Input* and *Output* ranges.
10. Add an instrument (or the built-in *Test Synth*) to a chain: it plays
    from every MIDI input straight away. *Setup → MIDI routing* (or the
    instrument's `⋯` menu) lists the routes. Add more from one keyboard to
    split it (a key zone each, *Learn* sets an end from the next key
    played) or to layer plugins, send MIDI on to an output, or take it from
    a plugin that sends MIDI, and choose what each lets through and
    changes. A route's light flickers while MIDI gets through it. *Devices*
    in the same window names devices and replaces a missing one.

For buses and sends, open *Setup → Routing matrix*. A plugin's sidechain is a
destination there too, for anything the menu does not offer.

The header shows the state of the rig at a glance: the audio device, the
interface's round-trip latency, the processor load, dropouts, MIDI inputs,
the transport and the tempo with its time signature. Each can be clicked: for the audio settings, the CPU
timeline, to reset the dropout count, for the MIDI assignments.

Removing a chain or a plugin, deleting a snapshot and replacing a session
with unsaved changes ask first: none of them can be undone.

The menu bar has the session's commands (New ⌘N, Open ⌘O, Save ⌘S, Save
as ⇧⌘S), an Edit menu for the text fields, and the Window menu: Minimize
⌘M, Zoom, and full screen (⌃⌘F, or the window's green button). In full
screen the menu bar comes down when the pointer reaches the top of the
screen. The app looks for a new version as it opens, never during a show,
and offers to install it; *OpenLiveHost → Check for Updates…* looks at any
time ([docs/RELEASING.md](docs/RELEASING.md#updates)). A gain whose figure has the keyboard moves with the arrow keys
(Shift for tenths, Home for 0 dB). [docs/DESIGN.md](docs/DESIGN.md)
describes how the interface is put together.

### The CPU timeline

![The CPU timeline](docs/cpu-timeline.png)

The strip along the bottom is a recording of DSP load. The bright bars are
the average; the dimmer bars above them are the worst single block in that
stretch of time, which is what causes a dropout. They stay plain while there
is headroom and turn amber, then red, as a block gets close to its limit.
White markers are snapshot recalls and cues, red ones are dropouts reported
by the audio device. On Apple silicon, amber marks along the floor show
where audio ran on an efficiency core, and the figures above the graph say
how much of the time (*Performance cores only* when none did).

- **Drag** the graph to look back in time; double-click or press *Live* to
  return to the present. The light beside *Live* is lit while the graph
  follows the present.
- **Scroll** over it to zoom, or pick a range: 1 m, 5 m, 30 m, 2 h, All.
- *Fit* scales the vertical axis to what is on screen instead of 0–100 %.
- The figures above the graph (average, peak and when it happened) describe
  what is currently in view.
- *Export…* saves the whole recording as a CSV file.
- Drag the top edge of the strip to make it taller or shorter; double-click
  the edge to put it back. The plugin list and the cues and snapshots column
  are made wider the same way, by the edge they share with the chains. The
  sizes are kept for the next time the app opens.

Click *CPU* in the header to hide or show it. Recording continues either
way, and survives audio device restarts.

### Processing time

![The processing-time readout](docs/processing-time.png)

The status bar shows how long the engine takes to process one buffer of
audio: the typical time, the slowest buffer of the last few seconds, and how
long one buffer lasts at the current buffer size and sample rate. The small
meter fills as the typical time approaches the buffer's duration; the line
across it is the slowest recent buffer.

A buffer that takes longer than it lasts is a dropout, so the figure to watch
is the slowest one against the buffer's duration. Milliseconds also make the
cost of a plugin plain: add one and see what it adds to every buffer. Hover
for the details; click to show or hide the timeline.

`olh run` prints the same figures every few seconds.

## Command line

`olh` inspects a machine and runs sessions without the interface — handy for
checking a rig before a show, or for a headless rack computer.

```bash
cargo run --release -p olh-cli -- plugins
```

```bash
cargo run --release -p olh-cli -- devices
```

```bash
cargo run --release -p olh-cli -- plugins --rescan
```

`olh plugins` lists the widths each plugin can run at (*Stereo only*,
*Any width*), or *not checked* until a rescan or the plugin's first load.

```bash
cargo run --release -p olh-cli -- describe au aufx:dely:appl
```

```bash
cargo run --release -p olh-cli -- check examples/line-check.olh
```

```bash
cargo run --release -p olh-cli -- run examples/line-check.olh
```

`olh run --cores 2` processes on two cores instead of one per performance
core; `--cores 1` processes one chain at a time.

Every command the app takes from agents, `olh` sends from the terminal: to
the running app or `olh run` with `olh do`, to a show file with `olh edit`,
and to Claude as MCP tools with `olh mcp`
([docs/AGENTS.md](docs/AGENTS.md)):

```bash
cargo run --release -p olh-cli -- do set_chain chain=Vox mute=true
```

```bash
cargo run --release -p olh-cli -- edit tour.olh add_chain name=Keys
```

```bash
claude mcp add openlivehost -- /Applications/OpenLiveHost.app/Contents/MacOS/olh mcp
```

## Session files

Sessions (`.olh`) are plain JSON: chains, routes, MIDI routes, snapshots, cue lists and MIDI
assignments, with plugin state embedded as base64. They can be diffed, kept
in version control and fixed by hand. See
[`examples/line-check.olh`](examples/line-check.olh).

## How it is built

| Crate | What it is |
| --- | --- |
| [`olh-core`](crates/olh-core) | The real-time engine: chains, routing, MIDI routing, snapshots, cues, MIDI mappings, sessions, the plugin abstraction, and the commands agents send. No platform dependencies. |
| [`olh-plugins`](crates/olh-plugins) | Plugin formats: Audio Units and VST3. |
| [`olh-audio`](crates/olh-audio) | CoreAudio device I/O, a null driver, MIDI input. |
| [`olh-app`](crates/olh-app) | The desktop application (`openlivehost`), drawn with [GPUI](https://www.gpui.rs) and the GPUI Kit components. |
| [`olh-cli`](crates/olh-cli) | The command line tool (`olh`), and the MCP server for agents. |
| [`olh-test-vst3`](crates/olh-test-vst3) | A small VST3 plugin the host is tested against. |

[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) explains the threading model
and how to add a plugin format; [docs/DESIGN.md](docs/DESIGN.md) the look of
the interface and the rules it follows.

```bash
cargo test --workspace
```

The engine's tests run anywhere, and so do the VST3 tests, which host the
bundled test plugin. The Audio Unit and CoreAudio tests run on macOS against
the Audio Units Apple ships with the system, so CI exercises real plugins on
a real Mac — and launches the application there, too.

## Roadmap

Roughly in order:

- VST3 hardening against commercial plugins; scanning in a separate process
- CLAP hosting
- Spreading chains across CPU cores
- Per-route send levels in the interface
- Cue lists with groups, waits and fades, OSC control, hardware
  controller maps: see [docs/PARITY.md](docs/PARITY.md) for everything
  still to come, in order
- Undo, session autosave and backups
- Windows and Linux audio backends (the engine already builds there)

## License

OpenLiveHost is free software under the
[GNU General Public License, version 3 or later](LICENSE).

Audio Units is a trademark of Apple Inc. LiveProfessor is a product of
Audioström; OpenLiveHost is an independent project and not affiliated with
either.
