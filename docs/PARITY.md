# Everything LiveProfessor does: the plan

OpenLiveHost is meant to do everything LiveProfessor does. This page lists
LiveProfessor's features, says which OpenLiveHost has, and the order the
rest will come in. Each phase is one pull request, or a few; tick a line off
when it is merged.

The inventory comes from LiveProfessor's help center (all 49 articles),
its change log up to 2026.3.0, its PDF manual (July 2026), and the Bitfocus
Companion module. Where only older release notes describe a feature, the
line says so. LiveProfessor's own documentation leaves some features
unexplained (ISO mode, plugin snapshots, MIDI modifiers); for those, the
plan does what the feature's name and the release notes describe.

**Status:** ✅ has it · ◐ has part of it · ⬜ not yet · ➕ OpenLiveHost goes
further

## What OpenLiveHost has already

| Area | Feature | Status |
|---|---|---|
| Plugins | Audio Units (v2 and v3) and VST3 | ✅ |
| | Scanning in separate processes: a crashing plugin takes down only its scanner | ✅ |
| | A missing plugin keeps its place and settings in the session | ✅ |
| | The latency each plugin adds | ✅ |
| | Sidechains, fed from inputs or other chains | ✅ |
| Routing | Any input sums any sources, any output splits to any destinations | ✅ |
| | Routing matrix | ✅ |
| | Chains: plugins in series, reordered and moved by dragging, duplicated, bypassed, muted | ✅ |
| | Mono, stereo and wider chains; mono in, stereo out | ✅ |
| | Input and output devices chosen separately (and combined into one) | ✅ |
| | Input and output gain per chain, ramped | ✅ |
| Snapshots | Store, update, rename, delete and recall global snapshots | ✅ |
| | Recall by parameters (can't click) or by the plugin's full state | ✅ |
| | Chains and plugins kept out of recall (snapshot-safe, LiveProfessor's ISO) | ✅ |
| | Recall from MIDI | ✅ |
| Cue lists | Several numbered lists, one armed; GO, Back, step, go to top, stop all | ✅ |
| | Groups fired whole or stepped into; pre-wait, fade, post-wait | ✅ |
| | Cues: snapshot, gain, processing state, MIDI mute, MIDI routes, tempo, audio patch, send MIDI, note | ✅ |
| MIDI | MIDI learn for gains, mutes, bypasses, parameters, snapshots, cues, tap tempo | ✅ |
| | Controllers plugged in while running are picked up | ✅ |
| | MIDI routes to plugins: split, layer, filter, transpose, scale, rechannel | ✅ |
| | MIDI outputs and MIDI thru; MIDI from plugins; MIDI mute; named devices | ✅ |
| | Stop all notes (MIDI panic) | ✅ |
| Tempo | Tap tempo (how many taps, wait for them); tempo passed to plugins | ✅ |
| | Transport (play, stop, return to zero, position) and time signature, passed to plugins | ✅ |
| | Follow a MIDI clock: source, offset, averaging, tempo only | ✅ |
| Show | Processing time in milliseconds, dropouts counted | ✅ |
| | Chains processed on several performance cores, Audio Workgroups | ✅ |
| | Opens the last session on start (hold Shift for an empty one) | ✅ |
| | Atomic saves: a crash never leaves half a show file | ✅ |
| Extras | Latency compensation where signals meet | ➕ |
| | CPU timeline over twelve hours with dropouts, recalls and cues marked | ➕ |
| | A plugin's garbage (NaN) output silences its chain for the block instead of the PA | ➕ |
| | Built-in trim, alignment delay, ducker, tone and noise generator | ➕ |
| | `olh` on the command line: devices, plugins, check a session, run without the interface | ➕ |
| | Session files are plain JSON, readable and diffable | ➕ |
| | Plugin thumbnails: a picture of each plugin's editor in its row | ➕ |

## Still to do, in order

### Phase 1 · MIDI routing

- [x] Routes from one input, or all of them, to any plugin that takes MIDI
- [x] Filter per route: channels, kinds of message, key zone, velocity zone, controllers
- [x] Modifiers per route: transpose, velocity range, controller value range (upside down too), controller renumbering, output channel
- [x] Held notes stop where they started however a route changes; changes never leave a note hanging
- [x] MIDI assigned to a control plays no plugin
- [x] Stop all notes
- [x] VST3: controllers, pitch bend, aftertouch and program changes through the plugin's MIDI mapping
- [x] The MIDI routing window, a plugin's own MIDI menu, and activity lights
- [x] A built-in Test Synth, to check a keyboard gets through

### Phase 2 · MIDI, the rest

- [x] MIDI outputs: routes to hardware ports, MIDI thru
- [x] MIDI from plugins (arpeggiators, sequencers) to other plugins and to outputs
- [x] MIDI mute per plugin and per chain: new notes stop, held ones sound on
- [x] Named MIDI ports (user labels), and moving a missing device's routes to another device
- [x] MIDI routing in snapshots

### Phase 3 · Cue lists

- [x] Several cue lists, numbered; one armed
- [x] Cue groups: fire everything in the group, or step into it
- [x] Pre-wait, post-wait and fade time on every cue
- [x] Cue numbers, set as next, step up and down, go to top, stop all
- [x] Cue types: global snapshot (with fade), gain (with fade), processing state, tempo change (with fade), MIDI mute, MIDI patch (routes on and off), send MIDI, audio route, note
- [x] Plugin snapshot cues (phase 5)
- [x] OSC send cues (phase 6)
- [x] Controller map cues (phase 7)
- [ ] Cue types that come with later phases: audio cue, stop and fade (9), view set and workspace (12)
- [x] Keyboard control: fire next and previous, step up and down, go to top, stop all
- [x] MIDI controls for the same, and for firing any cue
- [ ] Dragging cues between lists, an edit lock, the cue list as a full-window view

### Phase 4 · Snapshots

- [x] A recall filter on every snapshot (bypass and mute, plugin settings, plugin full state, gains, audio routing, MIDI routes, MIDI mute, chain names, order, tempo), and per chain and plugin; a default filter for new snapshots
- [x] Controller map in snapshots (phase 7)
- [ ] Filter items that come with later phases: view set and workspace (12)
- [x] Snapshots store routing, MIDI routes, chain names and order, and tempo too
- [x] What happens to plugins added after a snapshot: left as they are or bypassed; filtered in old snapshots or not
- [x] Fades between snapshots (parameters, gains, tempo), from cues, keeping to the filter
- [x] Reorder, folders, recall next and previous, update the last recalled (buttons, keyboard and MIDI)
- [x] The active snapshot's name in the header

### Phase 5 · Plugin snapshots, presets and settings

- [x] Snapshots of one plugin: create, update, rename, recall, reorder, delete; a plugin snapshot cue with its own parameter filter and fade
- [x] Presets: those an Audio Unit or VST3 plugin comes with, and `.aupreset` and `.vstpreset` files in the usual folders; save as preset
- [x] Copy a plugin's settings to another of the same kind; save and load them as files; settings across kinds as an option
- [x] Replace a plugin (and a missing one) with another
- [x] Per plugin: processing off, audio mute (as well as bypass), a name of its own; MIDI learn and state cues for both
- [ ] Input and output gain per plugin (LiveProfessor's gain cue sets them on plugins too) — with phase 10

### Phase 6 · OSC

- [x] OSC control on a port, with the commands LiveProfessor documents: snapshots (recall by number or name, add, update, next, previous, refresh), cues (recall by list and number, fire next and previous, step, go to top, stop all), tempo tap, MIDI panic, status poll, `/Init`, and the application commands this program has (project, chains, views, the selected plugin's switches and snapshots, plugin windows, selecting chains and plugins)
- [x] Feedback: snapshots added, removed, renamed, moved, cleared, recalled and named; next and active cue; tempo; DSP meter
- [x] Per-cue OSC triggers, with "triggers only when armed" (for MIDI triggers too); the send-OSC cue and OSC destinations
- [x] Works with Bitfocus Companion and Stream Deck, and from QLab: the same addresses and port; `olh run` answers too
- [x] Transport commands (start/stop, return to zero, MIDI clock sync on/off) and `/Transport/Tempo` (8)
- [ ] Commands for features that come later: view sets and workspaces (12)

### Phase 7 · Hardware controllers

- [x] Controllers defined once (buttons, knobs, faders with their MIDI or OSC messages, learned) and saved as files
- [x] Controller maps: as many as needed, switched by snapshots (a filter part) and cues
- [x] Quick Assign (move a plugin control and a hardware control together) and Touch'n turn (a knob follows the last parameter clicked)
- [x] Transformations, on the control and in the map: reverse, toggle, relative encoders (three encodings), input and output limits, logarithmic curve
- [x] Feedback to controllers (motor faders, lit buttons, OSC controls); Mackie Control with its controls ready made and scribble strips
- [x] Copy a plugin's mapping to every plugin of the same kind
- [ ] Companion's generic buttons and rotaries with names and feedback, OSC ping for controllers that need one; OSC controllers on ports of their own

### Phase 8 · Tempo and transport

- [x] Transport: play, stop, return to zero, a time display (bar, beat, sixteenth); time signature. Plugins are told the position, the bar, whether it plays (VST3 process context; Audio Unit beat, musical time and transport callbacks)
- [x] MIDI clock in: source, offset, averaging, ignoring transport messages; start, stop, continue and song position; drift put right
- [x] Tap tempo options: how many taps, wait for them before applying
- [x] Tempo and time signature in snapshots, and in tempo cues with fades
- [x] MIDI learn, controller maps and OSC for start/stop, stop, return to zero and clock sync; Space plays and stops

### Phase 9 · Audio cues

- [ ] Play audio files from cues on sixteen cue outputs, routed like any source
- [ ] Stop and fade audio cues

### Phase 10 · Listening and chains

- [ ] A listen bus: PFL from any chain or plugin to headphone outputs, or solo in place
- [ ] Chain colours; save a chain to a file and load it again
- [ ] Templates: save as template, start from one

### Phase 11 · Inputs and outputs

- [ ] Name, enable and disable hardware channels; virtual channels
- [ ] Offline mode: a session whose device is missing opens on virtual channels
- [ ] A default audio and MIDI patch for new sessions

### Phase 12 · The interface

- [ ] Navigator: every chain and plugin with its state buttons and editor button
- [ ] Wire view: audio and MIDI routing as nodes and wires
- [ ] View sets (which plugin windows are open, and where) and workspaces (panels and their layout)
- [ ] Plugin manager: active, disabled and failed plugins; hide plugins; rescan one; forget missing ones
- [ ] Plugin windows: stay on top, open when added; keyboard shortcuts editor; full screen
- [ ] Dropouts the engine caused told apart from those the device reported

### Phase 13 · Show safety

- [ ] Auto save every few minutes, keeping a number of copies
- [ ] Program options: open last session, no messages when opening (unattended rooms), reset the device after loading

### Phase 14 · Timecode and show control

- [ ] LTC timecode from an audio input triggers cues
- [ ] MIDI Show Control: GO, standby, open cue list

### Phase 15 · Redundancy

- [ ] A backup machine on the network that mirrors the primary's session and runs in parallel, ready for a switch at the console

## Not planned, or your call

- **VST2.** Steinberg no longer licenses the VST2 SDK, and its terms don't
  fit a GPL program. Most plugins also ship as VST3 or Audio Units.
- **Windows.** On the roadmap in the README; it needs an ASIO driver
  layer, which has licensing questions of its own.
- **Licences, activation, downloaded plugin images.** LiveProfessor's
  shop and servers; nothing to copy in a free program.
- **Waves SoundGrid.** Works through SoundGrid's own Core Audio driver,
  like any interface.
