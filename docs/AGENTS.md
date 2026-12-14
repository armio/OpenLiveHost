# Agent control

Anything a person can do in OpenLiveHost, an AI agent or a script can do
too: build a show from nothing, add and set plugins, patch inputs and
outputs, store and recall snapshots, write and fire cues, set up MIDI routes
and controllers, read levels and the DSP load, open windows, and take a
picture of the app to see what the person at the computer sees.

There is a command for each thing the app lets a person do, and commands
that read the whole show. Each is a small piece of JSON, answered with
JSON:

```json
{"command": "set_chain", "chain": "Vox", "output_gain_db": -3, "mute": false}
```

The same commands reach the show three ways:

| Way | For | Acts on |
| --- | --- | --- |
| `olh mcp` | Claude and other AI agents, as MCP tools | the running app or `olh run`; or a show file with `--session` |
| `olh do` | scripts and the terminal | the running app or `olh run` |
| `olh edit` | scripts and the terminal | a show file, without audio |

## Connecting Claude

`olh` ships inside the app. Add it to Claude Code as an MCP server:

```bash
claude mcp add openlivehost -- /Applications/OpenLiveHost.app/Contents/MacOS/olh mcp
```

For Claude Desktop, add the same command to its configuration file under
`mcpServers`:

```json
{
  "mcpServers": {
    "openlivehost": {
      "command": "/Applications/OpenLiveHost.app/Contents/MacOS/olh",
      "args": ["mcp"]
    }
  }
}
```

With the app open (or a show running in `olh run`), every command is a
tool of the same name, with its arguments described for the agent. Ask in
plain words: "make a vocal chain with a compressor and a reverb, patch it
from input 1 to outputs 1–2, and store a snapshot called Verse".

To let an agent prepare a show without touching the one that is running,
give it a file instead; nothing is heard, and `save_session` writes it:

```bash
claude mcp add openlivehost-file -- /Applications/OpenLiveHost.app/Contents/MacOS/olh mcp --session ~/Shows/tour.olh
```

Built from source, `olh` is `target/release/olh` (`cargo build --release -p olh-cli`).

## From the command line

`olh do` sends a command to the running show; arguments are `key=value`.
Values are read as JSON where they can be (numbers, `true`, objects), as
text otherwise:

```bash
olh do get_show
```

```bash
olh do add_chain name=Vox inputs=1 outputs=2
```

```bash
olh do add_plugin chain=Vox plugin="Pro-Q 3"
```

```bash
olh do set_param slot=Vox/Pro-Q\ 3 param="Band 1 Gain" text="-3 dB"
```

```bash
olh do recall_snapshot snapshot=Chorus
```

```bash
olh do go
```

A whole command can be given as JSON instead, and `--script` runs a file
of them, one per line (or a JSON list; `-` reads standard input), stopping
at the first that fails unless `--keep-going`:

```bash
olh do '{"command": "add_route", "from": {"type": "hardware", "channel": 2}, "to": {"type": "chain", "chain": 1, "channel": 0}}'
```

```bash
olh do --script soundcheck.jsonl
```

`olh edit` does the same to a show file, with no audio, and saves the file
afterwards if the commands changed it. A file that does not exist yet is a
new show:

```bash
olh edit tour.olh add_chain name=Keys
```

`olh commands` lists every command; `olh commands set_param` says what one
does and what it takes.

## What the person at the computer sees

- Agents connect through a local socket that only the logged-in user can
  open: `~/Library/Application Support/OpenLiveHost/control.sock`
  (`OLH_CONTROL_SOCKET` sets another). Nothing on the network can connect.
- *Setup → Agent control* turns it off and on; it is on unless turned off,
  and remembered on this computer. Only the person at the computer can turn
  it on: an agent cannot.
- What an agent changes is shown in the status line ("Agent: Added Pro-Q 3"),
  and `olh run` prints it.
- A show with unsaved changes is not thrown away by `new_session`,
  `open_session` or `quit` unless the command says `"discard_changes": true`.
- Everything happens at once on a running show: a gain, a mute, a recall or
  GO is heard straight away. The MCP server tells agents so, and asks them
  to say what they are about to do when an audience may be listening.

## Naming things

Chains, plugins, snapshots, snapshot folders, cue lists, cues, controllers,
controls, controller maps and OSC destinations are named by their id or by
their name: `"chain": 3` or `"chain": "Vox"`. Names match exactly first,
then in any case.

- A plugin is named by its own name, its plugin's name, or `"Chain/Plugin"`
  where the same plugin is on several chains: `"Vox/Pro-Q 3"`. A name that
  fits several is refused, and the error lists them.
- A cue is named by its number (`"12"`) or name, in the armed list first, or
  as `"List/Number"`.
- A control is named by its name or `"Controller/Control"`.
- A parameter is named by its id or its name; part of a name works when only
  one parameter has it.
- MIDI routes have no names: they are named by id.
- Ids inside larger values (routes, targets, cues) are numbers: `get_show`
  and the other `get_` commands give them.

Hardware channels are counted from 0: `"first": 0` is input 1.

## Plugins and parameters

`list_plugins` lists what is installed; `add_plugin` takes a name from it
(Audio Units first when several formats have the same name; `format` picks
one). An instrument added is given a MIDI route from every MIDI input, as in
the app.

`set_param` sets a parameter normalized (`"value": 0.25`) or as the plugin
shows it (`"text": "-6 dB"`, `"2.5 s"`, `"1.2 kHz"`, `"On"`, `"Hall"`). The
value for a text is found by asking the plugin what it shows along the
range, so it works for any plugin whose display follows its value; a text
the plugin never shows is refused with what it does show. `get_params`
lists every parameter with its value both ways.

`send_midi` plays MIDI into the show as if from an input (`"90 3C 64"` is
middle C), to try an instrument or a controller mapping.

## Cues

At the top of a cue list each step is a group, as in the app. `add_cue`
puts a cue that is not a group into a group of its own, which takes its
number, name and OSC trigger; the cue keeps its waits and fade. A cue is
written as `get_cue_list` shows one, without an id:

```json
{"command": "add_cue", "cue": {"type": "gain", "chain": 3, "output_gain_db": -10, "fade": 2, "number": "4", "name": "Keys down"}}
```

Its types: `group` (with `mode`: `fire_all` or `step_into`, and `cues`),
`snapshot`, `plugin_snapshot`, `gain`, `state`, `midi_mute`, `midi_routes`,
`tempo`, `audio_route`, `controller_map`, `send_osc`, `send_midi` and
`note`. Every cue also takes `number`, `name`, `pre_wait`, `fade`,
`post_wait` and `osc_trigger`.

## Changing something with many fields

`update_cue`, `update_midi_route`, `update_mapping`, `update_controller`,
`update_assignment` and `update_osc_destination` take only the fields to
change, merged into what is there:

```json
{"command": "update_midi_route", "route": 7, "changes": {"filter": {"notes": [48, 72]}, "transform": {"transpose": 12}}}
```

The answer is the thing as it is now. A field that did not take (not a field
of it, or put right on the way in) is listed under `not_applied`.

A MIDI route's `filter` has `channels` (a list, 0–15), `kinds` (`notes`,
`aftertouch`, `controllers`, `program_changes`, `pitch_bend`), `notes` and
`velocities` (`[low, high]`), and `controllers` (a list); its `transform` has
`transpose`, `velocities`, `controller_values`, `controller` and `channel`.
Left out, a filter lets everything through and a transform changes nothing.

The `transform` of a MIDI learn mapping (and of a controller's control or
assignment) has `reverse`, `toggle`, `relative` (`twos_complement`,
`signed_bit` or `binary_offset`, for an encoder that sends how far it was
turned), `input_min` and `input_max` (the part of what the hardware sends
that is used, 0–1), `output_min` and `output_max` (the part of what it drives
it moves through, 0–1) and `logarithmic`. A learned key, pad or program change
starts as a `toggle`; without it, it is held. A sustain pedal with `toggle`
switches what it drives each time it is pushed down:

```json
{"command": "update_mapping", "target": {"type": "param", "slot": 3, "param": 0}, "changes": {"transform": {"reverse": true, "output_min": 0.2, "output_max": 0.8}}}
```

## The socket, for other programs

One JSON request per line, one JSON answer per line. An `id` is given back
as it came:

```text
→ {"id": 1, "command": "get_transport"}
← {"id": 1, "ok": true, "result": {"tempo": 120.0, "playing": false, ...}}
→ {"id": 2, "command": "get_chain", "chain": "Bass"}
← {"id": 2, "ok": false, "error": "There is no chain called “Bass”; there are: Vox (1), Keys (4)"}
```

## Every command

### The show

| Command | Arguments | What it does |
| --- | --- | --- |
| `get_show` | — | The whole show at a glance: its chains with their plugins, the snapshots, the cue lists, tempo and transport, and the ids the other commands take. Start here. |
| `get_status` | — | How the show is running: audio device, sample rate, buffer, DSP load, processing time and dropouts. |
| `get_meters` | `chain?` | Peak levels since they were last read, in dBFS: into and out of each chain and each of its plugins. Silence is null. |
| `get_session` | `include_state?` | The show exactly as its file would hold it. |
| `new_session` | `discard_changes?` | Start a new, empty show. |
| `open_session` | `path`, `discard_changes?` | Open a show file (`.olh`). |
| `save_session` | `path?` | Save the show: to its own file, or to `path` (which it then is). |
| `rename_session` | `name` | Give the show a name. |

### Chains

| Command | Arguments | What it does |
| --- | --- | --- |
| `get_chain` | `chain` | One chain in full: its shape, gains, switches, patch, the chains feeding it, its latency and its plugins. |
| `add_chain` | `name?`, `color?`, `outputs?`, `inputs?`, `index?` | Add a chain. It starts patched to nothing: set_chain_input and set_chain_output connect it. |
| `remove_chain` | `chain` | Remove a chain and its plugins. |
| `rename_chain` | `chain`, `name` | Rename a chain. |
| `duplicate_chain` | `chain` | Make a copy of a chain, with its plugins and their settings, right after it. The copy is muted until it is unmuted. |
| `move_chain` | `chain`, `index?`, `by?` | Move a chain to another place among the chains. |
| `set_chain` | `chain`, `input_gain_db?`, `output_gain_db?`, `mute?`, `bypass?`, `midi_mute?`, `snapshot_safe?`, `color?`, `pinned?` | Set any of a chain's gains and switches. `pinned` keeps its output in view beside the strips (one chain at a time, kept with the session). Returns the chain as it is then. |
| `set_chain_shape` | `chain`, `outputs`, `inputs?` | Make a chain this many channels wide, in and out. |
| `set_stereo_from` | `chain`, `slot?` | Where a mono-in chain turns stereo: at this plugin (which takes mono in and gives stereo out), or at the chain's output. |
| `set_chain_input` | `chain`, `first?` | Patch a chain's inputs to consecutive hardware inputs, or to nothing. |
| `set_chain_output` | `chain`, `first?` | Patch a chain's outputs to consecutive hardware outputs, or to nothing. |
| `set_chain_feed` | `into`, `from`, `on` | Feed one chain's input from another chain's output, or stop. |
| `set_latency_compensation` | `on` | Line up signals that meet after different amounts of plugin latency, or not. |

### Audio routing

| Command | Arguments | What it does |
| --- | --- | --- |
| `get_routes` | — | The audio patch: every route, and how each chain's input and output are patched. |
| `add_route` | `from`, `to`, `gain_db?` | Connect one channel to another in the patch matrix. Routes into the same place are summed. |
| `remove_route` | `from`, `to` | Disconnect one route of the patch matrix. |

### Plugins

| Command | Arguments | What it does |
| --- | --- | --- |
| `list_plugins` | `filter?`, `format?`, `instruments?` | The plugins installed on this computer, to add with add_plugin. |
| `get_plugin` | `slot`, `params?` | One plugin in full: its switches, latency, sidechain and plugin snapshots; with params, its parameters and their values too. |
| `add_plugin` | `chain`, `plugin`, `format?`, `index?` | Add a plugin to a chain. An instrument is given a MIDI route from every MIDI input, so it plays straight away. |
| `remove_plugin` | `slot` | Remove a plugin. |
| `move_plugin` | `slot`, `chain`, `index` | Move a plugin to a place in a chain (its own or another). |
| `copy_plugin` | `slot`, `chain`, `index?` | Put a copy of a plugin, with its settings, at a place in a chain. |
| `set_plugin` | `slot`, `bypass?`, `off?`, `mute?`, `midi_mute?`, `snapshot_safe?` | Set any of a plugin's switches. Returns the plugin as it is then. |
| `rename_plugin` | `slot`, `name?` | Give a plugin a name of its own, or go back to the plugin's. |
| `replace_plugin` | `slot`, `plugin`, `format?` | Put another plugin in a plugin's place. Its routes, MIDI routes and cues stay; settings carry over only to a plugin of the same kind. |
| `restart_plugin` | `slot` | Load a plugin again, keeping its settings: the way out when one has stopped working. |
| `set_sidechain` | `slot`, `source?` | Feed a plugin's sidechain (key) input, or nothing. |
| `copy_plugin_settings` | `from`, `to` | Put one plugin's settings on another of the same kind. |
| `save_plugin_settings` | `slot`, `path` | Save a plugin's settings to a file of their own (`.olhplugin`). |
| `load_plugin_settings` | `slot`, `path` | Load settings saved from a plugin of the same kind. |
| `set_settings_across_kinds` | `allow` | Let settings, plugin snapshots and presets go onto a plugin of another kind, or not. |
| `open_editor` | `slot` | Open a plugin's own editor window (in the app). |
| `close_editor` | `slot` | Close a plugin's editor window (in the app). |
| `open_params` | `slot` | Open the window that lists a plugin's parameters as sliders (in the app). |
| `take_thumbnail` | `slot` | Take a new picture of a plugin's open editor, for the thumbnail of its kind in the chains (in the app). |
| `remove_thumbnail` | `slot` | Forget the thumbnail of a plugin's kind (in the app). |

### Parameters

| Command | Arguments | What it does |
| --- | --- | --- |
| `get_params` | `slot`, `filter?`, `include_hidden?` | A plugin's parameters: id, name, unit, group, normalized value (0–1), the value as the plugin shows it, steps, and whether snapshots recall it. |
| `get_param` | `slot`, `param` | One parameter's value, normalized and as the plugin shows it. |
| `param_text` | `slot`, `param`, `value` | What a plugin shows for a value of a parameter, without setting it. |
| `set_param` | `slot`, `param`, `value?`, `text?` | Set a parameter: to a normalized value, or to a value as the plugin shows it ("-6 dB", "2.5 s", "On", "Hall"), found by asking the plugin. Returns the value it got. |

### Presets

| Command | Arguments | What it does |
| --- | --- | --- |
| `list_presets` | `slot` | A plugin's presets: its factory presets, and preset files on disk. |
| `load_preset` | `slot`, `name?`, `index?`, `path?` | Load a preset onto a plugin: a factory preset by name or number, or a preset file (by its name in list_presets, or its path). |
| `save_preset` | `slot`, `name` | Save a plugin's settings as a preset file of its format, where the plugin's other presets are. |

### Plugin snapshots

| Command | Arguments | What it does |
| --- | --- | --- |
| `add_plugin_snapshot` | `slot`, `name?` | Store a plugin's settings now as one of its own snapshots. |
| `update_plugin_snapshot` | `slot`, `snapshot` | Store a plugin's settings now in one of its snapshots. |
| `recall_plugin_snapshot` | `slot`, `snapshot` | Recall one of a plugin's snapshots. |
| `rename_plugin_snapshot` | `slot`, `snapshot`, `name` | Rename one of a plugin's snapshots. |
| `delete_plugin_snapshot` | `slot`, `snapshot` | Delete one of a plugin's snapshots. |
| `move_plugin_snapshot` | `slot`, `snapshot`, `index` | Move one of a plugin's snapshots to another place in its list. |
| `add_plugin_snapshot_cue` | `slot`, `snapshot`, `name?` | Add a cue recalling one of a plugin's snapshots to the armed cue list. |

### Snapshots

| Command | Arguments | What it does |
| --- | --- | --- |
| `get_snapshots` | — | The snapshots in their order, with their folders and filters, the one recalled last, and how recalls work. |
| `get_snapshot` | `snapshot`, `include_state?` | Everything one snapshot stores. |
| `capture_snapshot` | `name?` | Store everything set now as a new snapshot. |
| `update_snapshot` | `snapshot?` | Store everything set now in a snapshot. |
| `recall_snapshot` | `snapshot` | Recall a snapshot. |
| `recall_next_snapshot` | — | Recall the snapshot after the one recalled last. |
| `recall_previous_snapshot` | — | Recall the snapshot before the one recalled last. |
| `rename_snapshot` | `snapshot`, `name` | Rename a snapshot. |
| `delete_snapshot` | `snapshot` | Delete a snapshot. Cues that recall it then recall nothing. |
| `move_snapshot` | `snapshot`, `folder?`, `index` | Move a snapshot to a place in the list, or in a folder. |
| `set_snapshot_filter` | `snapshot`, `filter` | Set what a snapshot's recall leaves alone. |
| `set_default_snapshot_filter` | `filter` | Set the filter new snapshots start with. |
| `set_snapshot_options` | `options` | Set what snapshots do with plugins added after they were taken. |
| `set_recall_mode` | `mode` | Recall plugins by their parameters (fast, glitch-free, can fade) or by their complete state (covers everything, may interrupt audio). |
| `add_snapshot_folder` | `name?`, `snapshot?` | Add a snapshot folder; with a snapshot, that snapshot goes into it. |
| `rename_snapshot_folder` | `folder`, `name` | Rename a snapshot folder. |
| `set_snapshot_folder_collapsed` | `folder`, `collapsed` | Show a snapshot folder closed or open. |
| `remove_snapshot_folder` | `folder` | Remove a snapshot folder; its snapshots stay, outside folders. |
| `move_snapshot_folder` | `folder`, `index` | Move a snapshot folder to another place in the list. |

### Cue lists and cues

| Command | Arguments | What it does |
| --- | --- | --- |
| `get_cue_lists` | — | Every cue list with its cues, which is armed, and for each what GO fires next and what fired last. |
| `get_cue_list` | `list?` | One cue list with its cues. |
| `add_cue_list` | `name?` | Add a cue list. |
| `rename_cue_list` | `list`, `name` | Rename a cue list. |
| `set_cue_list_number` | `list`, `number` | Give a cue list its number, for OSC and MIDI Show Control. |
| `remove_cue_list` | `list` | Remove a cue list and its cues. |
| `move_cue_list` | `list`, `index` | Move a cue list to another place among the lists. |
| `arm_cue_list` | `list` | Arm a cue list: the one GO, Back and the cue controls act on. |
| `set_triggers_when_armed` | `list`, `on` | Let a list's cues fire from their own MIDI and OSC triggers only while it is armed, or always. |
| `add_cue` | `list?`, `parent?`, `index?`, `cue` | Add a cue. `cue` is a cue as get_cue_list shows one, without its id: {"type": "gain", "chain": 3, "output_gain_db": -6, "fade": 2}. Its types: group, snapshot, gain, plugin_snapshot, state, midi_mute, midi_routes, tempo, audio_route, controller_map, send_osc, send_midi, note; every cue also takes number, name, pre_wait, fade, post_wait and osc_trigger. At the top of a list, a cue that is not a group is put in a group of its own: each step of a list is a group. |
| `add_snapshot_cue` | `snapshot?`, `name?` | Add a cue recalling a snapshot to the end of the armed list. |
| `update_cue` | `cue`, `changes` | Change a cue: `changes` holds the fields to set, as get_cue_list shows them ({"fade": 2, "output_gain_db": -3}). A group's cues are under "cues". |
| `remove_cue` | `cue` | Remove a cue, and the cues in it. |
| `move_cue` | `cue`, `list?`, `parent?`, `index` | Move a cue to a place in a list or a group. |
| `copy_cue` | `cue`, `list?`, `parent?`, `index?` | Put a copy of a cue at a place in a list or a group. |
| `go` | — | GO: fire the armed list's next step. |
| `go_back` | — | Back: fire the step before the one fired last. |
| `fire_cue` | `cue` | Fire one cue. |
| `set_next_cue` | `cue` | Make a step the one GO fires next, without firing. |
| `step_cue` | `by` | Move what GO fires next by steps, without firing. |
| `go_to_top` | — | GO fires the first step next. |
| `stop_all_cues` | — | Stop every wait and fade cues have going. |

### Transport and tempo

| Command | Arguments | What it does |
| --- | --- | --- |
| `get_transport` | — | Tempo, time signature, playing, position, MIDI clock and tap settings. |
| `set_tempo` | `bpm` | Set the tempo. |
| `tap_tempo` | — | One tap of tap tempo. |
| `play` | — | Start the transport. |
| `stop_transport` | — | Stop the transport. |
| `toggle_transport` | — | Start the transport, or stop it if it plays. |
| `return_to_zero` | — | Put the transport back to the start. |
| `seek` | `beats` | Put the transport at a position. |
| `set_time_signature` | `num`, `den` | Set the time signature. |
| `set_midi_clock` | `source?`, `sync?`, `offset_ms?`, `averaging?`, `ignore_transport?` | Set how the transport follows an incoming MIDI beat clock. |
| `set_tap_settings` | `average?`, `wait?` | Set how tap tempo turns taps into a tempo. |

### MIDI

| Command | Arguments | What it does |
| --- | --- | --- |
| `get_midi` | — | MIDI routes (with their filters and modifiers), named MIDI ports, MIDI-learned mappings, and what MIDI learn is waiting for. |
| `list_midi_ports` | — | The MIDI inputs and outputs connected to this computer. |
| `add_midi_route` | `from`, `to` | Add a MIDI route: from every input, one input or a plugin, to a plugin or a MIDI output. Returns its id. |
| `update_midi_route` | `route`, `changes` | Change a MIDI route: `changes` holds the fields to set, as get_midi shows them: from, to, enabled, filter, transform. |
| `set_midi_route_enabled` | `route`, `on` | Switch a MIDI route on or off; it keeps its settings. |
| `remove_midi_route` | `route` | Remove a MIDI route. |
| `move_midi_route` | `route`, `index` | Move a MIDI route to another place in the list. |
| `learn_key` | `route`, `end?` | Set the lowest or highest key of a route's key zone from the next key played (in the app), or stop waiting. |
| `send_midi` | `data`, `port?` | Play MIDI into the show as if it came from an input: notes reach the plugins the routes lead to, and controls and mappings respond. |
| `stop_all_notes` | — | Stop every note the MIDI routes are playing. |
| `set_midi_port_label` | `port`, `label` | Give a MIDI device (by port name) a name of its own; "" removes it. |
| `move_midi_port` | `from`, `to` | Hand the MIDI routes of one device to another (a spare keyboard). |
| `midi_learn` | `target` | MIDI learn: the next MIDI control message that arrives drives this. |
| `cancel_midi_learn` | — | Stop waiting for a MIDI learn message. |
| `set_mapping` | `trigger`, `target` | Make a MIDI message drive something, without learning it. |
| `update_mapping` | `target`, `changes` | Change a MIDI learn mapping: `changes` holds the fields to set, as get_midi shows them (trigger, target, transform). The transform scales, reverses, limits and curves the value, or makes a knob a relative encoder or a key, pad or pedal a toggle, as for a controller's control. |
| `remove_mapping` | `target` | Forget what drives something by MIDI learn. |

### Hardware controllers

| Command | Arguments | What it does |
| --- | --- | --- |
| `get_controllers` | — | Hardware controllers and their controls, controller maps and their assignments, the active map, touch and turn and Quick Assign. |
| `add_controller` | `kind`, `name?` | Add a hardware controller. |
| `update_controller` | `controller`, `changes` | Change a controller: `changes` holds the fields to set, as get_controllers shows them (name, kind, controls). |
| `remove_controller` | `controller` | Remove a controller and its controls. |
| `load_controller` | `path` | Load a controller saved on its own (`.olhcontroller`). |
| `save_controller` | `controller`, `path` | Save a controller to a file of its own. |
| `add_control` | `controller`, `kind`, `name?`, `learn?` | Add a knob, fader or button to a controller. |
| `learn_control` | `control?` | Learn a control's message from the next one the hardware sends, or stop waiting. |
| `add_controller_map` | `name?` | Add a controller map, and make it the active one. |
| `duplicate_controller_map` | `map` | Copy a controller map, and make the copy the active one. |
| `rename_controller_map` | `map`, `name` | Rename a controller map. |
| `remove_controller_map` | `map` | Remove a controller map. |
| `activate_controller_map` | `map?` | Make a controller map the one the controls follow, or none. |
| `assign_control` | `map?`, `control`, `target` | Make a control drive something in a controller map. |
| `update_assignment` | `map`, `index`, `changes` | Change an assignment: `changes` holds the fields to set, as get_controllers shows them (control, target, transform). |
| `remove_assignment` | `map`, `index` | Remove an assignment from a controller map. |
| `copy_assignment` | `map`, `index` | Make an assignment to a plugin parameter drive the same parameter of every other plugin of that kind too. |
| `set_touch_turn` | `control?` | Touch and turn: this control drives whichever plugin parameter was touched last; none if left out. |
| `set_quick_assign` | `on` | Quick Assign: move a plugin parameter and a hardware control together to assign one to the other. |

### OSC

| Command | Arguments | What it does |
| --- | --- | --- |
| `get_osc` | — | OSC control: on or off, its ports, and the destinations send-OSC cues send to. |
| `set_osc` | `enabled?`, `input_port?`, `output_port?` | Turn OSC control on or off, and set its ports. |
| `add_osc_destination` | `name?`, `host?`, `port?` | Add somewhere send-OSC cues can send to. |
| `update_osc_destination` | `destination`, `changes` | Change an OSC destination: `changes` holds the fields to set (name, host, port). |
| `remove_osc_destination` | `destination` | Remove an OSC destination. |

### Audio and the program

| Command | Arguments | What it does |
| --- | --- | --- |
| `list_audio_devices` | — | The audio devices, with their channels, sample rates and buffer sizes. |
| `set_audio` | `input?`, `output?`, `sample_rate?`, `buffer_size?`, `threads?` | Restart audio with other settings. Left out, a setting stays as it is. |
| `rescan_plugins` | — | Look for newly installed plugins (each new one is loaded once, in a separate process). |
| `clear_load_history` | — | Forget the CPU timeline recorded so far. |
| `export_load_history` | `path` | Write the CPU timeline to a CSV file. |
| `reset_dropouts` | — | Start counting dropouts from zero again. |

### The app's windows

| Command | Arguments | What it does |
| --- | --- | --- |
| `show_log` | `reveal?` | Where the log file is; with reveal, show it in the Finder too. |
| `show_window` | `window`, `show?`, `slot?`, `cue?` | Show or hide one of the app's windows and panels. |
| `select` | `chain?`, `slot?` | Select a chain or a plugin in the app, as a click does: OSC app commands act on the selected plugin. |
| `screenshot` | `path?` | A picture of the app's window, saved as PNG; returns its path. Look at it to see what the person at the computer sees. |
| `quit` | `discard_changes?` | Quit the program. |

### About the commands

| Command | Arguments | What it does |
| --- | --- | --- |
| `list_commands` | `name?`, `group?` | The commands, with what they do and what they take. |
| `batch` | `commands`, `keep_going?` | Run several commands in order, as one request. Stops at the first that fails unless keep_going. |
