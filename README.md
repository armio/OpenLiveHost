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

- **Chains** — a row of plugins with a fader, mute and meters. Mono, stereo
  or up to 64 channels wide.
- **Routing** — patch any hardware input or chain output to any chain input
  or hardware output. Chains can feed other chains, so buses, parallel
  processing and effect returns are just routes. Feedback loops are refused.
- **Audio Units** — every effect, instrument and generator installed on the
  Mac (v2 and v3), with their own editor windows. Plugins that publish no
  editor get the system's generic one.
- **VST3** — press *Rescan* in the plugin list to find them. Each new plugin
  is loaded once to see what it contains and the result is cached; a plugin
  that crashes the scan is skipped from then on instead of taking the host
  down at every launch.
- **Snapshots** — store and recall the parameters of every plugin plus
  faders, mutes and bypasses. Recall is by parameter (glitch-free, the
  default) or by full plugin state. Any chain or plugin can be made
  snapshot-safe.
- **Cue list** — a running order of snapshots with a big GO button.
- **MIDI control** — MIDI learn for faders, mutes, bypasses, plugin
  parameters, snapshot recall, cues and tap tempo. Controllers plugged in
  mid-session are picked up automatically.
- **Low latency** — input and output run in a single CoreAudio callback with
  nothing buffered in between, so the round trip is whatever your interface
  and buffer size give you. Plugin latency is shown per chain.
- **CPU timeline** — DSP load is recorded for the whole session, not just
  shown as a number: the average and the worst single block of every 100 ms,
  measured on the audio thread and kept for up to twelve hours. Dropouts,
  snapshot recalls and cues are marked on it, so a spike can be matched to
  what happened. Drag to look back, scroll to zoom, export as CSV.
- **Processing time** — the status bar shows how long the engine takes over
  one buffer, in milliseconds, next to the slowest recent buffer and how long
  a buffer lasts: the headroom as a time, not just a percentage.
- **Built for a show** — the audio thread never waits on the interface:
  edits are compiled off to the side and swapped in. Bypass crossfades, fader
  moves ramp, and a plugin that outputs garbage (NaN) has its chain silenced
  for that block instead of reaching the PA. Sessions are saved atomically; a
  session opened on a machine missing a plugin keeps that plugin's settings.
- **Utilities included** — trim/polarity, an alignment delay and a tone/pink
  noise generator.

## Running it

You need a Mac and the Rust toolchain ([rustup.rs](https://rustup.rs)).

```bash
git clone https://github.com/armio/OpenLiveHost.git
```

```bash
cd OpenLiveHost
```

```bash
cargo run --release
```

The first build takes a few minutes. To look around without touching your
audio setup, start with an example session and no device:

```bash
cargo run --release -- --demo --null-audio
```

The app reopens the last session on launch. If that ever goes wrong (a
plugin that misbehaves while loading, say), `--new` starts empty instead.

Notes for macOS:

- **Microphone permission.** macOS only delivers audio input to apps the user
  has approved. When started from a terminal, the prompt names your terminal
  app; approve it, or inputs will be silent. A proper `.app` bundle is on the
  roadmap.
- **One device for input and output.** Pick your interface under
  *Setup → Audio device*. To combine two devices (say, the built-in
  microphone and speakers), create an Aggregate Device in *Audio MIDI Setup*
  and select that.
- New chains are patched to outputs 1–2 but to **no input**; opening a
  microphone is always a deliberate choice.

## Using it

1. **Chain → Add stereo chain** (or mono). Pick its input and output at the
   top and bottom of the strip.
2. Press **Add plugin** on the chain and pick one from the list that opens
   (type to search). The browser on the left does the same for the selected
   chain: double-click a plugin there. Click a plugin's name to open its
   editor; its light bypasses it; its `⋯` menu reorders or removes it.
3. Set things up for a song, type a name under *Snapshots* and press
   **Store**. Double-click a snapshot to recall it; a green light marks the
   one recalled last.
4. Open a snapshot's `⋯` menu → *Add to cue list*, then step through the show
   with **GO**. The button says which cue it is about to fire.
5. Most controls have *MIDI learn* in their menu (the `⋯` of a chain, plugin,
   snapshot or cue; right-click a parameter, GO or Tap): choose it and move
   a control.

For buses and sends, open *Setup → Routing matrix*.

The header shows the state of the rig at a glance: the audio device, the
processor load, dropouts, MIDI inputs and the tempo. Each is a light with a
word beside it, and each can be clicked: for the audio settings, the CPU
timeline, to reset the dropout count, for the MIDI assignments.

Removing a chain or a plugin, deleting a snapshot and replacing a session
with unsaved changes ask first: none of them can be undone.

Everything can be reached with Tab; a fader that has been clicked moves with
the arrow keys. ⌘+ and ⌘− zoom the whole window, for a screen that is further
away. [docs/DESIGN.md](docs/DESIGN.md) describes how the interface is put
together.

### The CPU timeline

![The CPU timeline](docs/cpu-timeline.png)

The strip along the bottom is a recording of DSP load. The bright bars are
the average; the dimmer bars above them are the worst single block in that
stretch of time, which is what causes a dropout. They stay plain while there
is headroom and turn amber, then red, as a block gets close to its limit.
White markers are snapshot recalls and cues, red ones are dropouts reported
by the audio device.

- **Drag** the graph to look back in time; double-click or press *Live* to
  return to the present. The light beside *Live* is lit while the graph
  follows the present.
- **Scroll** over it to zoom, or pick a range: 1 m, 5 m, 30 m, 2 h, All.
- *Fit* scales the vertical axis to what is on screen instead of 0–100 %.
- The figures above the graph (average, peak and when it happened) describe
  what is currently in view.
- *Export…* saves the whole recording as a CSV file.
- Drag the top edge of the strip to make it taller.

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

```bash
cargo run --release -p olh-cli -- describe au aufx:dely:appl
```

```bash
cargo run --release -p olh-cli -- check examples/line-check.olh
```

```bash
cargo run --release -p olh-cli -- run examples/line-check.olh
```

## Session files

Sessions (`.olh`) are plain JSON: chains, routes, snapshots, cues and MIDI
assignments, with plugin state embedded as base64. They can be diffed, kept
in version control and fixed by hand. See
[`examples/line-check.olh`](examples/line-check.olh).

## How it is built

| Crate | What it is |
| --- | --- |
| [`olh-core`](crates/olh-core) | The real-time engine: chains, routing, snapshots, cues, MIDI mappings, sessions, and the plugin abstraction. No platform dependencies. |
| [`olh-plugins`](crates/olh-plugins) | Plugin formats: Audio Units and VST3. |
| [`olh-audio`](crates/olh-audio) | CoreAudio device I/O, a null driver, MIDI input. |
| [`olh-app`](crates/olh-app) | The desktop application (`openlivehost`). |
| [`olh-cli`](crates/olh-cli) | The command line tool (`olh`). |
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
- MIDI routed to instrument plugins (today MIDI only drives controls)
- Latency compensation between parallel chains
- Spreading chains across CPU cores
- A signed `.app` bundle
- Separate input and output devices without a manual Aggregate Device
- Sidechain inputs, per-route send levels in the interface
- MIDI output and OSC control
- Undo, session autosave and backups
- Windows and Linux audio backends (the engine already builds there)

## License

OpenLiveHost is free software under the
[GNU General Public License, version 3 or later](LICENSE).

Audio Units is a trademark of Apple Inc. LiveProfessor is a product of
Audioström; OpenLiveHost is an independent project and not affiliated with
either.
