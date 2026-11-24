# Bug hunting

OpenLiveHost is meant to be used on stage. A bug there is not an
inconvenience: it is silence, a blast of noise through the PA, a wrong
song's settings, or a show file that will not open at soundcheck. This is
how the repository is hunted for bugs, and the record of what has been
found.

## How bad is it

| | On stage it means | Examples |
|---|---|---|
| **S0** | The show stops: a crash or hang, silence, garbage or full-scale noise to the PA, or a show file lost or unopenable | a panic on the audio thread; a saved session that will not open again |
| **S1** | The show goes on, wrong: the wrong settings recalled, a control doing the wrong thing, a cue firing twice | a fade dragging a gain back after a newer cue; a NaN from a tablet throwing a chain to +24 dB |
| **S2** | Wrong in an edge case, or degraded: needs a restart, leaks over hours, exposed only when an option is on | GO doing nothing after a cue was moved |
| **S3** | Cosmetic, or only in debug builds, or needs a deliberately broken file | an overflow building an error message |

## The protocol

Every hunt goes through these steps, in this order. A short one (before a
release, after a big merge) can stop after step 2; a full one goes
through all of them.

### 0. Start clean

Branch from `main`. `cargo test --workspace` must pass before anything is
changed, so that anything failing later is the hunt's.

### 1. Fuzz

`crates/olh-core/tests/fuzz.rs` throws mutated input at a running engine
with a realistic show loaded: two chains of built-in plugins, a synth on a
MIDI route, a MIDI-learned fader, a MIDI fader box and an OSC tablet in a
controller map, two snapshots, and a cue list with fades. After every step
it processes audio and checks for **panics** and for **output that is not
finite or is absurdly loud**. A few targets also check a property of their
own, such as "a NaN fader value must not move a gain" or "a saved show
opens again".

| Target | What it mutates | Reaches |
|---|---|---|
| `fuzz_osc` | OSC packets: byte mutations, and well-formed messages to real addresses with hostile arguments | decode → commands → cue triggers → OSC controllers → feedback |
| `fuzz_osc_text` | text typed into send-OSC cues and triggers | parse → encode → decode |
| `fuzz_midi` | MIDI byte streams from any port, clock bytes with timestamps | MIDI learn, controllers, MIDI clock, the routes that play plugins on the audio thread |
| `fuzz_session` | session files, mostly with edits that keep the JSON valid | open with audio running, recall every snapshot, fire cues, save, reopen |
| `fuzz_settings_and_controller_files` | plugin settings and controller files | apply, import, move the controls |
| `fuzz_control` | commands agents send over the control socket: valid ones for every part of the show, then wrong types, odd names and ids, huge numbers, missing and extra fields | parse → resolve names → every engine operation, with audio after each |

They are ignored in the ordinary test run. To run them:

```bash
# quick (CI runs this, 5000 cases, with overflow checks)
cargo test -p olh-core --test fuzz -- --ignored

# deep: a release build, more cases, several seeds
OLH_FUZZ_ITERS=200000 OLH_FUZZ_SEED=11 cargo test -p olh-core --release --test fuzz -- --ignored --nocapture
```

Run the deep pass on a few seeds, and once in a debug build (`cargo test`
without `--release`). Debug builds check integer overflow, and release
builds silently wrap where debug builds panic.

Reading the results:
- Each target prints `N cases, M reached the engine (P%)`. Below about 25%,
  the mutations are too blunt (most input is rejected before the engine
  sees it), and the target needs smarter edits.
- A failure prints the seed, the iteration and the problem, and writes the
  input to `target/bughunt/crashes/`. The same seed and number of cases
  replay it. The stateful targets (OSC, MIDI) build up state over a run,
  so the failing input alone may not reproduce the problem; the seed does.
- `OLH_FUZZ_BACKTRACE=1` prints full panic backtraces.

When a bug is found that a fuzzer should have caught, extend the fuzzer
first (the show, the seeds or a property), check it catches the bug with
the fix taken out, then fix.

### 2. Review by area

Fuzzing cannot reach the audio thread's timing, the plugin formats'
unsafe code, or logic that needs a sequence of user actions. Those are
read, one area at a time. Reviewers can work in parallel (one per area).
What they find is a lead, not a finding, until step 3.

| Area | Files | Look for |
|---|---|---|
| Audio thread | `olh-core/src/graph.rs`, `parallel.rs`, `delay.rs`, `buffer.rs`, `builtin.rs`, process side of `olh-plugins` | panics, allocation, locks, logging, NaN or huge values reaching the outputs, stale buffers on bypass or graph swap, events dropped by fixed-size tables |
| Plugin hosting (unsafe) | `olh-plugins/src/vst3/*`, `au/*`, `olh-audio/src/coreaudio.rs`, `cores.rs`, `olh-app/src/editor_window.rs` | callbacks outliving what they point to, refcounts, sizes passed to C, plugin-supplied counts trusted, main-thread rules, teardown order, panics crossing into C |
| Engine state | `olh-core/src/engine.rs`, `engine/*`, `session.rs`, `snapshots.rs`, `cues.rs`, `controllers.rs` | ids left pointing at removed things, sessions with duplicate or absurd values, what a save does not keep, fades and recalls racing, GO after edits |
| Network and files | `olh-core/src/osc.rs`, `remote.rs`, `olh-audio/src/osc.rs`, `olh-plugins/src/presets.rs`, every `from_json` | parsers trusting lengths, paths built from names, what an unauthenticated sender can make the show do |
| Agent control | `olh-core/src/control.rs`, `control/*`, `olh-app/src/agent.rs`, `olh-cli/src/agent.rs`, `mcp.rs` | who can open the socket, a command that does more (or less) than the same action in the app, names resolving to the wrong thing, unsaved work thrown away, a slow command holding up the interface |
| Interface | `olh-app/src/*` | actions applied to the wrong thing after a list changed, windows and state lost on hide or focus changes |

### 3. Triage

For each lead, answer in order. One "no" ends it, written down as such.

1. **Is it real?** Point at the lines, and write a test that fails because of it.
2. **Can it happen?** In ordinary use, from a controller, plugin or file a
   user could have, or from someone on the network when OSC is on. A
   deliberately broken file still counts, as S3 at most, unless the app
   itself could write one.
3. **What does the audience hear, or the operator see?** That is its severity.
4. **Is it ours?** A plugin's own bug is not, but what the host does with
   it is: a plugin reporting nonsense must not take the show down.

### 4. Fix

- The failing test first, then the smallest fix that makes it pass.
- An existing test may change only if what it asserted was the bug; say so
  in the test.
- Then `cargo fmt --all`, clippy on Linux and on `aarch64-apple-darwin`,
  and `cargo test --workspace`.
- Commit in batches with one line per bug in the message, and record each
  one below.

### 5. On a Mac, with real plugins

CI's Mac runs Apple's Audio Units, not third-party plugins, a real
interface, or a long show. Before using a build on stage, a rehearsal run
checks what only that can show:
- the session opens, plays and saves with the show's own plugins;
- every snapshot is recalled, and every cue fired, start to finish;
- an editor is open while snapshots are recalled;
- a bypassed plugin is tweaked in its editor, then engaged;
- the interface is unplugged and plugged back in;
- the computer runs for the length of a show without dropouts creeping up.

## Log

What was found, how, and what happened to it. *Fuzz* means a fuzzer
found it; *review* means a reviewer reported it and it was confirmed with
a failing test before it was fixed.

### Fixed

| ID | | What | How found |
|---|---|---|---|
| BH-002 | S0 | A session with a chain or plugin id twice made recalls panic, and gains, mutes and cues act on the wrong copy. Repeats now get new ids. | fuzz |
| BH-003 | S0 | A number too big for its field became infinity, was saved as `null`, and the saved show would not open again. Numbers are kept finite on load, and saving refuses to write a file that would not reopen. | fuzz |
| BH-004 | S0 | A plugin that could not take back its saved state had its defaults saved over the show's settings at the next save; a plugin whose state could not be read was saved with none. | review |
| BH-019 | S0 | A failed Audio Unit activation left its render and MIDI callbacks pointing into freed memory. | review (macOS, compile-checked) |
| BH-005 | S1 | A NaN or infinite value from an OSC fader set the chain to +24 dB. | review; fuzz property added |
| BH-006 | S1 | A newer fade, direct recall or direct gain cue did not cancel an older fade, which dragged the value back when the newer one ended. | review |
| BH-007 | S1 | During a fade to a snapshot, the previous snapshot counted as "last recalled": Update during the fade stored into it. | review |
| BH-008 | S1 | After replacing a plugin with another kind, controller-map faders drove the new plugin's parameter of the same number. | review |
| BH-009 | S1 | VST3 took at most 512 parameter changes per block and dropped the rest, so a big recall applied in part while the editor showed all of it. Changes beyond a format's limit now wait for the next block. | review |
| BH-010 | S1 | Parameter changes sent just before or during a plugin restart (a recall that also changes a sidechain) were lost. | review |
| BH-011 | S1 | Edits made in a bypassed VST3 plugin's editor overflowed a queue and replayed stale values when it was engaged. | review |
| BH-012 | S1 | A pedal or fader on GO fired once per value above the middle (dozens of GOs per push); a press both MIDI-learned and controller-mapped to GO fired twice. | review |
| BH-025 | S1 | A fully bypassed plugin was not processed at all, so a delay or reverb played the previous song's tail when it was engaged again. Bypassed, a plugin is now fed silence (its tail dies away unheard) until it has been silent for five seconds, then rests. | review |
| BH-013 | S2 | GO did nothing after the next cue was moved away. | review |
| BH-014 | S2 | A cue waiting in a running group fired after it was deleted, and fired its old version after it was edited. | review |
| BH-015 | S2 | A cue id twice in a file made GO loop; an absurd id counter in a file wrapped round to ids in use. | review |
| BH-016 | S2 | A plugin reporting billions of samples of latency would have its chain delayed by hours, or gigabytes allocated. Capped at four seconds at 192 kHz. | review |
| BH-017 | S2 | Route gains from a file were not capped. | review |
| BH-018 | S2 | A panic on the audio thread unwound into CoreAudio. Now it silences the outputs and reopens the stream. | review (macOS, compile-checked) |
| BH-020 | S2 | Hiding the app (⌘H) closed every plugin editor. | review (macOS, compile-checked) |
| BH-021 | S2 | VST3 took 256 MIDI events a block and dropped the newest, note-offs included (stuck notes). Now 1024, as many as the host sends. | review |
| BH-022 | S3 | A NUL inside an OSC string corrupted the whole packet. | fuzz |
| BH-023 | S3 | Additions on channel numbers and ids from a file overflowed (a panic in debug builds). | fuzz (debug build) |
| BH-038 | S2 | A transport position beyond any show (seek to 10¹⁸ beats) overflowed the song-sample count on the audio thread: a panic in debug builds, a position jumping back to zero in release builds. Positions are held below ten million beats, and the count saturates. | fuzz (agent commands, debug build) |
| BH-039 | S3 | Stepping the next cue by a huge number of steps, and showing a position near the largest number, overflowed. | fuzz (agent commands, debug build) |

### Open

Leads still to confirm or fix, most serious first. Those marked *seen*
were confirmed in the code but not yet fixed; the others are reported
and not yet checked.

| ID | | What | Status |
|---|---|---|---|
| BH-024 | S0? | Audio Unit v3 instantiation and its view request spin the main run loop in its default mode inside the interface's event handler. A window-focus event arriving meanwhile makes winit panic, taking the app down; at best the interface freezes for up to 20 s. | reported; needs a Mac to reproduce |
| BH-026 | S1 | Bad-audio protection only catches non-finite samples, only at the end of a chain: a plugin blowing up to huge finite values reaches the PA, and a NaN can poison the plugins after it. Nothing limits what gains add up to either: a route at +20 dB into a chain at +24 dB in and +24 dB out reached +61 dBFS (found by `fuzz_control`, which now counts only non-finite output for that reason). | seen; per-plugin checks and an output safety limiter to decide |
| BH-001 | S2 | OSC control listens on every network interface with no authentication when it is on: anyone on the network can fire cues, recall snapshots or stop all notes, read the snapshot and cue names, and flood the show with "add snapshot" (which slows feedback down as snapshots pile up). | seen; off by default |
| BH-027 | S2 | Routing changes swap the graph without ramps (clicks), and two swaps before one block skip the latency-compensation crossfade. | reported |
| BH-028 | S2 | Stop all notes sends CC 123, which VST3 instruments rarely map: notes the routes do not track keep sounding. | reported |
| BH-029 | S2 | Firing a step-into group directly (by OSC or MIDI) fires all its steps at once. | reported; the intent needs deciding |
| BH-030 | S2 | A fader moved by hand during a fade on the same gain is overridden by the fade. | seen |
| BH-031 | S2 | Audio Unit details: the "transport changed" flag goes to whichever caller asks first; the input callback can return success with null buffers; a v2 Cocoa editor can outlive its unit. | reported |
| BH-032 | S2 | A plugin whose sidechain bus is wider than what was probed trips a debug assertion; in release builds, keying is one-sided without warning. | reported |
| BH-033 | S3 | Saving cannot report a plugin whose state was not saved: the interface says "Saved". | seen |
| BH-034 | S3 | Cue numbers sent as OSC floats (12.3) do not match the cue. | reported |
| BH-035 | S3 | VST3 details: `addParameterData` returns null past 512 output parameters; a pointer returned with an error code is released; plugin-controlled arithmetic in COM methods can overflow (an abort in debug builds); output buffers are not cleared for plugins that set silence flags without zeroing. | reported |
| BH-036 | S3 | Helper threads that failed to become real-time are still used, and the device thread spins waiting for them. | reported |
| BH-037 | S3 | "Settings across plugin kinds" is a preference of the computer, not saved with the show, yet it changes what snapshots recall. | seen |
