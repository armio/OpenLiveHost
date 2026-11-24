//! Mutation fuzzing of everything that takes input from outside: OSC
//! packets and the commands they carry, MIDI bytes from any port, session
//! files, plugin settings and controller files, and the commands agents
//! send over the control socket. Each case runs against a
//! running engine with a realistic show loaded, processing audio after
//! every step, and checks two things a live show cannot survive: a panic
//! (a crash on stage) and output that is not finite or is dangerously loud
//! (garbage to the PA).
//!
//! The tests are ignored in the ordinary run. To hunt:
//!
//! ```text
//! cargo test -p olh-core --release --test fuzz -- --ignored --nocapture
//! OLH_FUZZ_ITERS=200000 OLH_FUZZ_SEED=7 cargo test ...   # longer, another seed
//! ```
//!
//! A failure prints the seed and iteration, and writes the input to
//! `target/bughunt/crashes/`. The same seed and iteration count replay it.
//! See docs/BUGHUNT.md.

use std::cell::{Cell, RefCell};
use std::fmt::Write as _;
use std::panic::{self, AssertUnwindSafe};
use std::rc::Rc;
use std::time::{Duration, Instant};

use olh_core::builtin::{self, BuiltinLoader};
use olh_core::control::{self, BareHost};
use olh_core::controllers::{ControlKind, ControllerKind};
use olh_core::midi::{self, ControlTarget, MidiMessage};
use olh_core::midi_route::{MidiDest, MidiSource};
use olh_core::osc::{self, OscArg, OscMessage};
use olh_core::remote::{self, Remote};
use olh_core::session::PluginSettings;
use olh_core::{AudioConfig, ChainId, Cue, CueAction, CueId, Engine, RtProcessor, Session};

const BLOCK: usize = 64;
/// Louder than this at the output is runaway, not loud music: +60 dBFS.
/// (Above 1.0 the converter clips at full scale anyway; this catches the
/// instability, feedback or absurd gain that produces numbers this big.)
const LOUDEST: f32 = 1000.0;

// ---------------------------------------------------------------------
// The fuzzer itself: a seeded generator, byte mutations, panic capture.
// ---------------------------------------------------------------------

/// xorshift64*: small, fast and the same everywhere, so a seed replays.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next() % n as u64) as usize
        }
    }
    fn chance(&mut self, one_in: usize) -> bool {
        self.below(one_in) == 0
    }
    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

fn iterations() -> usize {
    std::env::var("OLH_FUZZ_ITERS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3000)
}

fn seed() -> u64 {
    std::env::var("OLH_FUZZ_SEED")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0x0b5e_55ed)
}

const INTERESTING: &[u8] = &[
    0x00, 0x01, 0x7F, 0x80, 0xFF, 0xF0, 0xF7, 0xF8, 0xFA, 0xFC, b'/', b',', b'#',
];

/// One to four random edits of `seed`: flipped bits, interesting bytes,
/// truncation, insertion, deletion, duplication, splicing in another seed.
fn mutate(rng: &mut Rng, seed: &[u8], others: &[Vec<u8>]) -> Vec<u8> {
    let mut data = seed.to_vec();
    for _ in 0..1 + rng.below(4) {
        let len = data.len();
        match rng.below(9) {
            0 if len > 0 => {
                let at = rng.below(len);
                data[at] ^= 1 << rng.below(8);
            }
            1 if len > 0 => {
                let at = rng.below(len);
                data[at] = *rng.pick(INTERESTING);
            }
            2 if len > 0 => {
                let at = rng.below(len);
                data[at] = rng.next() as u8;
            }
            3 => data.truncate(rng.below(len + 1)),
            4 => {
                let at = rng.below(len + 1);
                let count = 1 + rng.below(8);
                for i in 0..count {
                    data.insert(at + i, rng.next() as u8);
                }
            }
            5 if len > 1 => {
                let at = rng.below(len);
                let end = (at + 1 + rng.below(8)).min(len);
                data.drain(at..end);
            }
            6 if len > 0 => {
                let at = rng.below(len);
                let end = (at + 1 + rng.below(16)).min(len);
                let piece = data[at..end].to_vec();
                let to = rng.below(data.len() + 1);
                data.splice(to..to, piece);
            }
            7 if !others.is_empty() => {
                let other = rng.pick(others);
                let at = rng.below(len + 1);
                data.truncate(at);
                let from = rng.below(other.len() + 1);
                data.extend_from_slice(&other[from..]);
            }
            // Big-endian lengths and counts in OSC: make one huge or odd.
            _ if len >= 4 => {
                let at = rng.below(len - 3) & !3;
                let value: u32 = *rng.pick(&[0, 1, 3, 0x7FFF_FFFF, 0x8000_0000, 0xFFFF_FFFF]);
                data[at..at + 4].copy_from_slice(&value.to_be_bytes());
            }
            _ => {}
        }
    }
    data
}

thread_local! {
    static LAST_PANIC: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Panics are caught per case; this records where, without the noise of a
/// backtrace for every case.
fn install_hook() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let default = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            let message = info
                .payload()
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| info.payload().downcast_ref::<String>().cloned())
                .unwrap_or_default();
            let location = info
                .location()
                .map(|l| format!("{}:{}", l.file(), l.line()))
                .unwrap_or_default();
            if std::env::var("OLH_FUZZ_BACKTRACE").is_ok() {
                default(info);
            }
            LAST_PANIC.with(|p| *p.borrow_mut() = Some(format!("{message} at {location}")));
        }));
    });
}

/// What a fuzz target found.
#[derive(Default)]
struct Findings {
    target: &'static str,
    seed: u64,
    found: Vec<String>,
    /// Distinct problems by where they happened: each is reported once.
    seen: std::collections::BTreeSet<String>,
    /// Cases tried, and how many got past parsing into the engine: a
    /// fuzzer whose inputs never parse tests nothing.
    tried: usize,
    reached: usize,
}

impl Findings {
    fn new(target: &'static str) -> Self {
        install_hook();
        Self {
            target,
            seed: seed(),
            ..Self::default()
        }
    }

    /// Run one case; a panic or a bad sample becomes a finding, with the
    /// input written out for replay. Returns whether anything went wrong
    /// (the engine may then be half-way through something).
    fn case(
        &mut self,
        iter: usize,
        input: &str,
        body: impl FnOnce() -> Result<(), String>,
    ) -> bool {
        self.tried += 1;
        let outcome = panic::catch_unwind(AssertUnwindSafe(body));
        let problem = match outcome {
            Ok(Ok(())) => return false,
            Ok(Err(bad)) => bad,
            Err(_) => LAST_PANIC
                .with(|p| p.borrow_mut().take())
                .map(|p| format!("panic: {p}"))
                .unwrap_or_else(|| "panic".into()),
        };
        // One report per distinct problem (where a panic happened, or what
        // kind of bad output), not per input.
        let key: String = problem
            .split(" (")
            .next()
            .unwrap_or_default()
            .chars()
            .take(160)
            .collect();
        if !self.seen.insert(key) {
            return true;
        }
        let folder =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/bughunt/crashes");
        let _ = std::fs::create_dir_all(&folder);
        let file = folder.join(format!("{}-{}-{iter}.txt", self.target, self.seed));
        let _ = std::fs::write(&file, input);
        let line = format!(
            "{} seed {} iteration {iter}: {problem}\n    input: {}",
            self.target,
            self.seed,
            file.display()
        );
        eprintln!("FOUND {line}");
        self.found.push(line);
        true
    }

    fn finish(self) {
        eprintln!(
            "{}: {} cases, {} reached the engine ({}%), seed {}",
            self.target,
            self.tried,
            self.reached,
            self.reached * 100 / self.tried.max(1),
            self.seed
        );
        assert!(
            self.found.is_empty(),
            "{} problem(s) found by {}:\n{}",
            self.found.len(),
            self.target,
            self.found.join("\n")
        );
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 3);
    for b in bytes {
        let _ = write!(out, "{b:02x} ");
    }
    out
}

// ---------------------------------------------------------------------
// A show to throw things at.
// ---------------------------------------------------------------------

struct Show {
    // The audio side goes first: an engine dropped while its processor
    // lives keeps its plugins (on purpose), which over thousands of cases
    // is gigabytes.
    rt: RtProcessor,
    engine: Engine,
    now: Rc<Cell<Instant>>,
    vox: ChainId,
    keys: ChainId,
    /// The loudest sample that is not a finding.
    loudest: f32,
}

fn config() -> AudioConfig {
    AudioConfig {
        sample_rate: 48_000.0,
        max_block: BLOCK,
        inputs: 2,
        outputs: 4,
    }
}

impl Show {
    /// Two chains with built-in plugins, a synth on a MIDI route, a MIDI
    /// learned control, a hardware controller with a map, two snapshots,
    /// and a cue list with a fade, running.
    fn new() -> Self {
        let mut engine = Engine::new(Box::new(BuiltinLoader));
        let now = Rc::new(Cell::new(Instant::now()));
        let clock = now.clone();
        engine.set_clock(Box::new(move || clock.get()));
        let vox = engine.add_chain("Vox", 1);
        engine.set_chain_input(vox, Some(0)).unwrap();
        engine.set_chain_output(vox, Some(0)).unwrap();
        let gain = builtin::descriptor("gain").unwrap();
        let delay = builtin::descriptor("delay").unwrap();
        let synth = builtin::descriptor("synth").unwrap();
        engine.add_plugin(vox, None, &gain).unwrap();
        engine.add_plugin(vox, None, &delay).unwrap();
        let keys = engine.add_chain("Keys", 2);
        engine.set_chain_output(keys, Some(2)).unwrap();
        let synth_slot = engine.add_plugin(keys, None, &synth).unwrap();
        engine.add_plugin(keys, None, &gain).unwrap();
        engine
            .add_midi_route(MidiSource::AllInputs, MidiDest::Plugin { slot: synth_slot })
            .unwrap();

        // A MIDI-learned fader on the vocal's output gain, a relative
        // encoder on the synth's first parameter, and a pedal toggling the
        // keys' bypass.
        engine.start_midi_learn(ControlTarget::ChainOutputGain { chain: vox });
        engine.handle_midi(&[0xB0, 7, 64]);
        let encoder = ControlTarget::Param {
            slot: synth_slot,
            param: 0,
        };
        engine.start_midi_learn(encoder);
        engine.handle_midi(&[0xB0, 16, 1]);
        engine
            .set_mapping_transform(
                encoder,
                olh_core::controllers::Transform {
                    relative: Some(olh_core::controllers::Relative::SignedBit),
                    output_min: 0.1,
                    output_max: 0.9,
                    ..Default::default()
                },
            )
            .unwrap();
        let pedal = ControlTarget::ChainBypass { chain: keys };
        engine.start_midi_learn(pedal);
        engine.handle_midi(&[0xB0, 64, 127]);
        engine
            .set_mapping_transform(
                pedal,
                olh_core::controllers::Transform {
                    toggle: true,
                    reverse: true,
                    input_min: 0.9,
                    input_max: 0.1,
                    ..Default::default()
                },
            )
            .unwrap();

        // A controller with a learned fader and button, in a map.
        let controller = engine.add_controller(
            "Faders",
            ControllerKind::Midi {
                input: Some("Faders".into()),
                output: Some("Faders".into()),
            },
        );
        let map = engine.add_controller_map("Song 1");
        let fader = engine.add_control(controller, ControlKind::Fader).unwrap();
        engine.learn_control(Some(fader));
        engine.handle_midi_from("Faders", &[0xB1, 1, 0]);
        engine
            .assign_control(map, fader, ControlTarget::ChainOutputGain { chain: keys })
            .unwrap();
        let button = engine.add_control(controller, ControlKind::Button).unwrap();
        engine.learn_control(Some(button));
        engine.handle_midi_from("Faders", &[0x91, 60, 127]);
        engine
            .assign_control(map, button, ControlTarget::ChainMute { chain: vox })
            .unwrap();

        // A tablet over OSC: a fader on the keys, a button on GO.
        let tablet = engine.add_controller(
            "Tablet",
            ControllerKind::Osc {
                host: "127.0.0.1".into(),
                port: 9000,
            },
        );
        let tablet_fader = engine.add_control(tablet, ControlKind::Fader).unwrap();
        engine.learn_control(Some(tablet_fader));
        engine.handle_osc_control(&OscMessage::new("/1/fader1", vec![OscArg::Float(0.0)]));
        engine
            .assign_control(
                map,
                tablet_fader,
                ControlTarget::ChainOutputGain { chain: keys },
            )
            .unwrap();
        let tablet_go = engine.add_control(tablet, ControlKind::Button).unwrap();
        engine.learn_control(Some(tablet_go));
        engine.handle_osc_control(&OscMessage::new("/1/go", vec![OscArg::Float(1.0)]));
        engine
            .assign_control(map, tablet_go, ControlTarget::NextCue)
            .unwrap();

        let verse = engine.capture_snapshot("Verse");
        engine.set_chain_output_gain_db(keys, -12.0).unwrap();
        let chorus = engine.capture_snapshot("Chorus");

        let list = engine.add_cue_list("Show");
        let cue = |name: &str, action: CueAction, fade: f64| Cue {
            fade,
            ..Cue::new(CueId(0), name, action)
        };
        for c in [
            cue(
                "1 Verse",
                CueAction::Snapshot {
                    snapshot: Some(verse),
                },
                0.0,
            ),
            cue(
                "2 Chorus",
                CueAction::Snapshot {
                    snapshot: Some(chorus),
                },
                2.0,
            ),
            cue(
                "3 Faster",
                CueAction::Tempo {
                    bpm: 140.0,
                    time_signature: None,
                },
                1.0,
            ),
            cue(
                "4 Down",
                CueAction::Gain {
                    chain: keys,
                    input_gain_db: None,
                    output_gain_db: Some(-30.0),
                    mute: None,
                },
                3.0,
            ),
        ] {
            engine.add_cue(list, None, None, c).unwrap();
        }
        engine.set_osc_settings(true, 50055, 50056);

        let rt = engine.start(config()).unwrap();
        let mut show = Self {
            rt,
            engine,
            now,
            vox,
            keys,
            loudest: LOUDEST,
        };
        show.run(4).expect("the show plays cleanly before fuzzing");
        show
    }

    /// Process `blocks` blocks with signal on the inputs, then let the
    /// control thread catch up; any non-finite or too-loud sample is a
    /// finding.
    fn run(&mut self, blocks: usize) -> Result<(), String> {
        for _ in 0..blocks {
            let input = self.rt.begin_block(BLOCK);
            for ch in 0..2 {
                for (i, s) in input.channel_mut(ch).iter_mut().enumerate() {
                    *s = ((i as f32) * 0.37).sin() * 0.5;
                }
            }
            self.rt.process_block();
            let out = self.rt.output();
            for ch in 0..out.channels() {
                for (i, s) in out.channel(ch).iter().enumerate() {
                    if !s.is_finite() || s.abs() > self.loudest {
                        let kind = if s.is_finite() {
                            "runaway level"
                        } else {
                            "non-finite sample"
                        };
                        return Err(format!(
                            "{kind} at the output (output {ch} sample {i} is {s})"
                        ));
                    }
                }
            }
        }
        // Waits and fades move on.
        self.now
            .set(self.now.get() + Duration::from_millis(20 * blocks as u64));
        self.engine.idle();
        Ok(())
    }
}

/// OSC messages a controller sends: every address LiveProfessor documents
/// that this program knows, with plausible arguments.
/// A well-formed message to a real address with hostile arguments: wrong
/// types, negative and huge numbers, NaN, empty and odd strings. These get
/// past the decoder to the commands themselves.
fn hostile_message(rng: &mut Rng, addresses: &[String]) -> OscMessage {
    let mut address = rng.pick(addresses).clone();
    if rng.chance(3) {
        // Controllers write addresses in any case.
        address = address
            .chars()
            .map(|c| {
                if rng.chance(2) {
                    c.to_ascii_lowercase()
                } else {
                    c.to_ascii_uppercase()
                }
            })
            .collect();
    }
    let mut args = Vec::new();
    for _ in 0..rng.below(4) {
        args.push(match rng.below(8) {
            0 => OscArg::Int(*rng.pick(&[0, 1, 2, 3, -1, -2, 9999, i32::MAX, i32::MIN])),
            1 => OscArg::Float(*rng.pick(&[
                0.0,
                0.5,
                1.0,
                -1.0,
                f32::NAN,
                f32::INFINITY,
                f32::NEG_INFINITY,
                1e30,
                -1e30,
                f32::MIN_POSITIVE,
            ])),
            2 => OscArg::Double(*rng.pick(&[0.0, 2.5, -7.0, f64::NAN, f64::INFINITY, 1e300])),
            3 => OscArg::String(
                (*rng.pick(&[
                    "", "1", "2.5", "Verse", "Chorus", "-1", "99", "NaN", "A", " ",
                ]))
                .to_string(),
            ),
            4 => OscArg::Long(*rng.pick(&[0, -1, i64::MAX, i64::MIN])),
            5 => OscArg::Bool(rng.chance(2)),
            6 => OscArg::Nil,
            _ => OscArg::Blob(vec![0; rng.below(5)]),
        });
    }
    OscMessage::new(address, args)
}

fn osc_seeds() -> Vec<Vec<u8>> {
    let m = |address: &str, args: Vec<OscArg>| OscMessage::new(address, args);
    let messages = vec![
        m("/GlobalSnapshots/Recall", vec![OscArg::Int(0)]),
        m(
            "/GlobalSnapshots/Recall",
            vec![OscArg::String("Chorus".into())],
        ),
        m("/GlobalSnapshots/RecallByIndex", vec![OscArg::Int(1)]),
        m("/Command/GlobalSnapshots/AddNewGlobalSnapshot", vec![]),
        m(
            "/Command/GlobalSnapshots/UpdateCurrentGlobalSnapshot",
            vec![],
        ),
        m("/Command/GlobalSnapshots/RecallNextGlobalSnapshot", vec![]),
        m(
            "/Command/GlobalSnapshots/RecallPreviousGlobalSnapshot",
            vec![],
        ),
        m("/CueLists/RecallCue", vec![OscArg::String("2".into())]),
        m("/CueLists/RecallCue", vec![OscArg::Int(1), OscArg::Int(3)]),
        m("/Command/CueLists/FireNextCue", vec![]),
        m("/Command/CueLists/FirePreviousCue", vec![]),
        m("/Command/CueLists/StepUp", vec![]),
        m("/Command/CueLists/StepDown", vec![]),
        m("/Command/CueLists/GoToTop", vec![]),
        m("/Command/CueLists/StopAllCues", vec![]),
        m("/Command/Transport&Tempo/TempoTap", vec![]),
        m("/Command/Transport&Tempo/StartStopTransport", vec![]),
        m("/Command/Transport&Tempo/ReturnToZero", vec![]),
        m("/Command/Transport&Tempo/MidiClockSyncOnOff", vec![]),
        m("/Transport/Tempo", vec![OscArg::Float(98.5)]),
        m("/Tempo", vec![OscArg::Double(1e9)]),
        m("/Command/General/MidiPanic", vec![]),
        m("/Init", vec![]),
        m("/StatusPoll", vec![]),
        m("/RefreshGlobalSnapshots", vec![]),
        m("/1/fader1", vec![OscArg::Float(0.25)]),
        m("/1/go", vec![OscArg::Float(1.0)]),
        m(
            "/fader/1",
            vec![
                OscArg::Float(0.5),
                OscArg::Blob(vec![1, 2, 3]),
                OscArg::Bool(true),
            ],
        ),
    ];
    let mut seeds: Vec<Vec<u8>> = messages.iter().map(OscMessage::encode).collect();
    // And a bundle holding a few of them.
    let mut bundle = b"#bundle\0".to_vec();
    bundle.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 1]);
    for message in messages.iter().take(4) {
        let bytes = message.encode();
        bundle.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
        bundle.extend_from_slice(&bytes);
    }
    seeds.push(bundle);
    seeds
}

// ---------------------------------------------------------------------
// Targets.
// ---------------------------------------------------------------------

/// OSC from the network, end to end: decoded, understood, carried out on
/// the engine, cue triggers and OSC controllers too, with audio running.
#[test]
#[ignore = "fuzzing: run with --ignored"]
fn fuzz_osc() {
    let mut findings = Findings::new("osc");
    let seeds = osc_seeds();
    let addresses: Vec<String> = seeds
        .iter()
        .filter_map(|packet| osc::decode(packet).ok())
        .flatten()
        .map(|message| message.address)
        .collect();
    let mut rng = Rng::new(findings.seed);
    let mut show = Show::new();
    let reached = Cell::new(0usize);
    for iter in 0..iterations() {
        let packet = if rng.chance(2) {
            hostile_message(&mut rng, &addresses).encode()
        } else {
            let base = rng.pick(&seeds).clone();
            mutate(&mut rng, &base, &seeds)
        };
        let input = hex(&packet);
        // Commands like "add a snapshot" pile up over a long run: a fresh
        // show now and then keeps each case about as quick as the first.
        if iter > 0 && iter % 5000 == 0 {
            show = Show::new();
        }
        let went_wrong = findings.case(iter, &input, || {
            let messages = match osc::decode(&packet) {
                Ok(messages) => messages,
                Err(_) => return Ok(()),
            };
            reached.set(reached.get() + 1);
            // A packet whose only fader values are NaN or infinite says
            // nothing about where the fader is: its gain must not move.
            let fader_values: Vec<f64> = messages
                .iter()
                .filter(|m| m.is("/1/fader1"))
                .map(|m| m.number().unwrap_or(1.0))
                .collect();
            let only_garbage =
                !fader_values.is_empty() && fader_values.iter().all(|v| !v.is_finite());
            let keys_before = show.engine.chain(show.keys).unwrap().output_gain_db();
            for message in &messages {
                // What it asks for, as the app and `olh run` do.
                if let Remote::Engine(command) = remote::parse(message) {
                    let _ = show.engine.run_remote(&command);
                }
                show.engine.fire_osc_triggers(message);
                show.engine.handle_osc_control(message);
                // Feedback is worked out every frame.
                let before = show.engine.show_state();
                let _ = show.engine.show_state().changes_since(&before);
                // An encoded message decodes to itself.
                let again = osc::decode(&message.encode())
                    .map_err(|e| format!("a decoded message re-encoded does not decode: {e}"))?;
                if again.len() != 1 || again[0].address != message.address {
                    return Err("a decoded message re-encoded reads differently".into());
                }
            }
            let keys_after = show.engine.chain(show.keys).unwrap().output_gain_db();
            if !keys_after.is_finite() {
                return Err(format!("a chain gain is not finite ({keys_after})"));
            }
            // (Cues fired by the same packet may move it: only judge a
            // packet of fader messages alone.)
            if only_garbage
                && messages.iter().all(|m| m.is("/1/fader1"))
                && keys_after != keys_before
            {
                return Err(format!(
                    "a NaN or infinite OSC fader value moved a gain ({keys_before} to {keys_after} dB)"
                ));
            }
            show.run(2)
        });
        if went_wrong {
            // A panic may have left the engine half-way: start afresh.
            show = Show::new();
        }
    }
    findings.reached = reached.get();
    findings.finish();
}

/// Messages typed into send-OSC cues and OSC triggers.
#[test]
#[ignore = "fuzzing: run with --ignored"]
fn fuzz_osc_text() {
    let mut findings = Findings::new("osc-text");
    let seeds: Vec<Vec<u8>> = [
        r#"/eos/fader/1 0.5"#,
        r#"/cue/12/go "two words" true 3 -1.5"#,
        r#"/a "unterminated"#,
        "/x 1e309 -0 0x10 NaN inf",
    ]
    .iter()
    .map(|s| s.as_bytes().to_vec())
    .collect();
    let mut rng = Rng::new(findings.seed);
    let reached = Cell::new(0usize);
    for iter in 0..iterations() {
        let base = rng.pick(&seeds).clone();
        let bytes = mutate(&mut rng, &base, &seeds);
        let text = String::from_utf8_lossy(&bytes).into_owned();
        findings.case(iter, &text, || {
            if let Ok(message) = osc::parse_message(&text) {
                reached.set(reached.get() + 1);
                let decoded = osc::decode(&message.encode()).map_err(|e| {
                    format!("typed text parses but its packet does not decode: {e}")
                })?;
                if decoded.len() != 1 {
                    return Err(format!("typed text decodes to {} messages", decoded.len()));
                }
                let _ = message.to_string();
            }
            Ok(())
        });
    }
    findings.reached = reached.get();
    findings.finish();
}

/// MIDI from any port: learned controls, controllers, the beat clock, and
/// the routes that play plugins on the audio thread.
#[test]
#[ignore = "fuzzing: run with --ignored"]
fn fuzz_midi() {
    let mut findings = Findings::new("midi");
    let seeds: Vec<Vec<u8>> = vec![
        vec![0x90, 60, 100, 0x80, 60, 0],
        vec![0x90, 60, 100, 62, 100, 64, 100], // running status
        vec![0xB0, 7, 127],
        vec![0xB1, 1, 64],
        vec![0x91, 60, 127, 0x81, 60, 0],
        vec![0xE0, 0, 64, 0xE0, 0x7F, 0x7F],
        vec![0xC0, 5, 0xD0, 40, 0xA0, 60, 10],
        vec![0xB0, 64, 127, 0xB0, 64, 0, 0xB0, 123, 0],
        vec![0xF0, 0x7E, 0x7F, 0x06, 0x01, 0xF7],
        vec![0xF8, 0xF8, 0xFA, 0xF8, 0xFB, 0xFC],
        vec![0xF2, 16, 0, 0xFB, 0xF8],
        vec![0x90, 0xF8, 60, 100], // a clock tick inside a message
    ];
    let ports = ["Faders", "Keys", "Clock", ""];
    let mut rng = Rng::new(findings.seed);
    let mut show = Show::new();
    // Follow a clock from any port, so clock bytes do something.
    let mut clock = show.engine.midi_clock().clone();
    clock.sync = true;
    show.engine.set_midi_clock(clock);
    let mut input = show.engine.midi_input();
    let mut stamp: u64 = 0;
    for iter in 0..iterations() {
        let base = rng.pick(&seeds).clone();
        let bytes = mutate(&mut rng, &base, &seeds);
        let port = *rng.pick(&ports);
        // Ticks a beat apart at random tempos, sometimes with gaps.
        stamp += [1u64, 20_833, 10_000, 600_000][rng.below(4)];
        let text = format!("port {port:?}: {}", hex(&bytes));
        let went_wrong = findings.case(iter, &text, || {
            // As the MIDI input thread hands it on: routes get channel
            // messages on the audio thread; the control thread gets
            // everything, the clock with its stamp.
            midi::split_messages(&bytes, |message| {
                let _ = MidiMessage::parse(message);
                input.port(port).send(message);
                show.engine.handle_midi_from(port, message);
            });
            midi::transport_messages(&bytes, |message| {
                show.engine.handle_midi_realtime(port, message, stamp);
            });
            show.run(1)
        });
        findings.reached += 1;
        if went_wrong {
            show = Show::new();
            let mut clock = show.engine.midi_clock().clone();
            clock.sync = true;
            show.engine.set_midi_clock(clock);
            input = show.engine.midi_input();
        }
    }
    findings.finish();
}

/// One random edit of a JSON value somewhere in it.
fn mutate_json(rng: &mut Rng, value: &mut serde_json::Value, donors: &[serde_json::Value]) {
    use serde_json::Value;
    enum Step {
        Key(String),
        At(usize),
    }
    // Choose a random node by its path, then reach it.
    let mut path = Vec::new();
    let mut look: &Value = value;
    for _ in 0..rng.below(8) {
        match look {
            Value::Object(map) if !map.is_empty() => {
                let key = map.keys().nth(rng.below(map.len())).cloned().unwrap();
                look = &map[&key];
                path.push(Step::Key(key));
            }
            Value::Array(items) if !items.is_empty() => {
                let at = rng.below(items.len());
                look = &items[at];
                path.push(Step::At(at));
            }
            _ => break,
        }
    }
    let mut node = value;
    for step in path {
        node = match step {
            Step::Key(key) => node.get_mut(key.as_str()).unwrap(),
            Step::At(at) => node.get_mut(at).unwrap(),
        };
    }
    // Mostly edits that keep the value's type, so the file still reads
    // and the engine gets to see it; now and then anything at all.
    if !rng.chance(6) {
        match node {
            Value::Number(n) => {
                *node = if n.is_f64() {
                    serde_json::json!(*rng.pick(&[
                        0.0,
                        -0.0,
                        -1.0,
                        1.0,
                        0.5,
                        1e-30,
                        1e9,
                        -1e9,
                        1e300,
                        -1e300,
                        400.0,
                        20.0,
                        -144.0,
                        144.0,
                        1.7976931348623157e308,
                    ]))
                } else {
                    serde_json::json!(*rng.pick(&[
                        0i64,
                        1,
                        2,
                        3,
                        7,
                        16,
                        64,
                        128,
                        255,
                        65535,
                        4294967295,
                        -1,
                        i64::MAX,
                    ]))
                };
                return;
            }
            Value::String(_) => {
                *node = serde_json::json!(*rng.pick(&[
                    "",
                    "Verse",
                    "Chorus",
                    "1",
                    "0",
                    "../x",
                    "\u{0}",
                    "Vox",
                    "Keys",
                    "gain",
                    "synth",
                    "aufx:dely:appl",
                ]));
                return;
            }
            Value::Bool(b) => {
                *node = Value::Bool(!*b);
                return;
            }
            _ => {}
        }
    }
    match rng.below(10) {
        0 => {
            *node = serde_json::json!(*rng.pick(&[
                0.0,
                -1.0,
                1.0,
                0.5,
                1e9,
                -1e9,
                1e300,
                -1e300,
                4294967296.0,
                1.7976931348623157e308,
            ]))
        }
        1 => *node = serde_json::json!(*rng.pick(&[0i64, -1, 1, 2, 7, 65535, i64::MAX, i64::MIN])),
        2 => {
            *node = serde_json::json!(*rng.pick(&[
                "",
                "Verse",
                "1",
                "../x",
                "\u{0}",
                "a".repeat(300).as_str()
            ]))
        }
        3 => *node = Value::Null,
        4 => *node = serde_json::json!([]),
        5 => *node = serde_json::json!({}),
        6 => {
            if let Value::Object(map) = node {
                if !map.is_empty() {
                    let key = map.keys().nth(rng.below(map.len())).cloned().unwrap();
                    map.remove(&key);
                }
            }
        }
        7 => {
            if let Value::Array(items) = node {
                if !items.is_empty() {
                    let item = items[rng.below(items.len())].clone();
                    let at = rng.below(items.len() + 1);
                    items.insert(at, item);
                }
            }
        }
        8 => {
            if let Value::Array(items) = node {
                if items.len() > 1 {
                    let a = rng.below(items.len());
                    let b = rng.below(items.len());
                    items.swap(a, b);
                }
            }
        }
        _ => {
            // A subtree from somewhere else: ids and shapes that exist, in
            // places they do not belong.
            let donor = rng.pick(donors);
            let mut part = donor;
            for _ in 0..rng.below(6) {
                part = match part {
                    Value::Object(map) if !map.is_empty() => {
                        map.values().nth(rng.below(map.len())).unwrap()
                    }
                    Value::Array(items) if !items.is_empty() => &items[rng.below(items.len())],
                    _ => break,
                };
            }
            *node = part.clone();
        }
    }
}

/// Session files, opened while audio runs, then played: every snapshot
/// recalled, cues fired, saved and opened again.
#[test]
#[ignore = "fuzzing: run with --ignored"]
fn fuzz_session() {
    let mut findings = Findings::new("session");
    let mut show = Show::new();
    let seed_json: serde_json::Value =
        serde_json::from_str(&show.engine.to_session().to_json().unwrap()).unwrap();
    drop(show);
    let donors = vec![seed_json.clone()];
    let mut rng = Rng::new(findings.seed);
    let reached = Cell::new(0usize);
    // Sessions are slower to try: fewer of them.
    for iter in 0..iterations().div_ceil(4) {
        let mut json = seed_json.clone();
        for _ in 0..1 + rng.below(4) {
            mutate_json(&mut rng, &mut json, &donors);
        }
        let text = serde_json::to_string_pretty(&json).unwrap();
        findings.case(iter, &text, || {
            let Ok(session) = Session::from_json(&text) else {
                return Ok(());
            };
            reached.set(reached.get() + 1);
            let mut show = Show::new();
            let _problems = show.engine.load_session(session);
            show.run(3)?;
            let snapshots: Vec<_> = show.engine.snapshots().iter().map(|s| s.id).collect();
            for id in snapshots {
                let _ = show.engine.recall_snapshot(id);
                show.run(2)?;
            }
            for _ in 0..4 {
                let _ = show.engine.go();
                show.run(30)?;
            }
            show.engine.step_cue(-1);
            show.engine.go_to_top();
            let _ = show.engine.recall_next_snapshot();
            let _ = show.engine.recall_previous_snapshot();
            show.engine.stop_all_cues();
            show.run(2)?;
            // Saved and opened again, it still opens.
            let saved = show
                .engine
                .to_session()
                .to_json()
                .map_err(|e| format!("cannot save what was opened: {e}"))?;
            let reopened = Session::from_json(&saved)
                .map_err(|e| format!("a saved session does not open: {e}"))?;
            let mut again = Show::new();
            again.engine.load_session(reopened);
            again.run(2)
        });
    }
    findings.reached = reached.get();
    findings.finish();
}

/// Plugin settings files and controller files, as loaded from disk.
#[test]
#[ignore = "fuzzing: run with --ignored"]
fn fuzz_settings_and_controller_files() {
    let mut findings = Findings::new("files");
    let mut show = Show::new();
    let slot = show.engine.chain(show.vox).unwrap().slots()[0].id();
    let settings = show
        .engine
        .plugin_settings(slot)
        .unwrap()
        .to_json()
        .unwrap();
    let controller = show.engine.controllers()[0].to_json().unwrap();
    drop(show);
    let seeds: Vec<serde_json::Value> = [&settings, &controller]
        .iter()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    let mut rng = Rng::new(findings.seed);
    let mut show = Show::new();
    let reached = Cell::new(0usize);
    for iter in 0..iterations().div_ceil(4) {
        let which = rng.below(2);
        let mut json = seeds[which].clone();
        for _ in 0..1 + rng.below(3) {
            mutate_json(&mut rng, &mut json, &seeds);
        }
        let text = json.to_string();
        let went_wrong = findings.case(iter, &text, || {
            if which == 0 {
                if let Ok(settings) = PluginSettings::from_json(&text) {
                    reached.set(reached.get() + 1);
                    let slots: Vec<_> = show
                        .engine
                        .chains()
                        .iter()
                        .flat_map(|c| c.slots().iter().map(|s| s.id()))
                        .collect();
                    for slot in slots {
                        let _ = show.engine.apply_plugin_settings(slot, &settings);
                    }
                }
            } else if let Ok(controller) = olh_core::controllers::Controller::from_json(&text) {
                reached.set(reached.get() + 1);
                let id = show.engine.import_controller(controller);
                // Its controls move.
                for bytes in [[0xB0u8, 7, 100], [0x90, 60, 127], [0xE0, 0, 64]] {
                    show.engine.handle_midi_from("Faders", &bytes);
                }
                show.engine.remove_controller(id);
            }
            show.run(1)
        });
        if went_wrong {
            show = Show::new();
        }
    }
    findings.reached = reached.get();
    findings.finish();
}

/// Commands an agent sends over the control socket, valid to begin with:
/// every part of the show, by name and by id.
fn control_seeds(show: &Show) -> Vec<serde_json::Value> {
    use serde_json::json;
    let engine = &show.engine;
    let (vox, keys) = (show.vox.0, show.keys.0);
    let synth = engine.chain(show.keys).unwrap().slots()[0].id().0;
    let route = engine.midi_routes()[0].id.0;
    let fader = engine.controllers()[0].controls[0].id.0;
    vec![
        json!({"command": "get_show"}),
        json!({"command": "get_chain", "chain": "Vox"}),
        json!({"command": "get_plugin", "slot": synth, "params": true}),
        json!({"command": "get_meters"}),
        json!({"command": "get_session"}),
        json!({"command": "set_chain", "chain": "Vox", "output_gain_db": -6.0, "mute": false}),
        json!({"command": "set_chain", "chain": keys, "input_gain_db": 3.0, "bypass": true, "midi_mute": true}),
        json!({"command": "add_chain", "name": "New", "outputs": 2, "inputs": 1, "index": 0}),
        json!({"command": "set_chain_shape", "chain": "Keys", "outputs": 1}),
        json!({"command": "set_stereo_from", "chain": "Vox"}),
        json!({"command": "move_chain", "chain": "Vox", "by": 1}),
        json!({"command": "duplicate_chain", "chain": "Keys"}),
        json!({"command": "remove_chain", "chain": vox}),
        json!({"command": "add_plugin", "chain": "Vox", "plugin": "Trim", "index": 0}),
        json!({"command": "move_plugin", "slot": "Vox/Trim", "chain": "Keys", "index": 1}),
        json!({"command": "copy_plugin", "slot": "Alignment Delay", "chain": "Keys"}),
        json!({"command": "set_plugin", "slot": "Test Synth", "bypass": true, "off": false, "mute": false}),
        json!({"command": "remove_plugin", "slot": "Keys/Trim"}),
        json!({"command": "replace_plugin", "slot": "Vox/Trim", "plugin": "Ducker"}),
        json!({"command": "restart_plugin", "slot": synth}),
        json!({"command": "rename_plugin", "slot": "Alignment Delay", "name": "Align"}),
        json!({"command": "set_param", "slot": "Vox/Trim", "param": "Gain", "text": "-6 dB"}),
        json!({"command": "set_param", "slot": synth, "param": 0, "value": 0.5}),
        json!({"command": "set_param", "slot": "Alignment Delay", "param": "Delay", "text": "12 ms"}),
        json!({"command": "get_params", "slot": "Alignment Delay", "filter": "del"}),
        json!({"command": "param_text", "slot": "Vox/Trim", "param": 0, "value": 0.25}),
        json!({"command": "set_sidechain", "slot": "Keys/Trim", "source": {"type": "chain", "chain": "Vox"}}),
        json!({"command": "copy_plugin_settings", "from": "Vox/Trim", "to": "Keys/Trim"}),
        json!({"command": "add_plugin_snapshot", "slot": synth, "name": "Soft"}),
        json!({"command": "set_chain_input", "chain": "Keys", "first": 1}),
        json!({"command": "set_chain_output", "chain": "Vox"}),
        json!({"command": "set_chain_feed", "into": "Keys", "from": "Vox", "on": true}),
        json!({"command": "add_route", "from": {"type": "hardware", "channel": 0}, "to": {"type": "chain", "chain": keys, "channel": 1}, "gain_db": -3.0}),
        json!({"command": "remove_route", "from": {"type": "hardware", "channel": 0}, "to": {"type": "chain", "chain": vox, "channel": 0}}),
        json!({"command": "capture_snapshot", "name": "Bridge"}),
        json!({"command": "recall_snapshot", "snapshot": "Chorus"}),
        json!({"command": "recall_next_snapshot"}),
        json!({"command": "update_snapshot"}),
        json!({"command": "set_snapshot_filter", "snapshot": "Verse", "filter": {"skip": ["tempo"], "skip_chains": [vox]}}),
        json!({"command": "set_recall_mode", "mode": "full_state"}),
        json!({"command": "add_snapshot_folder", "name": "Act 1", "snapshot": "Verse"}),
        json!({"command": "move_snapshot", "snapshot": "Chorus", "folder": "Act 1", "index": 0}),
        json!({"command": "delete_snapshot", "snapshot": "Verse"}),
        json!({"command": "add_cue", "cue": {"type": "gain", "chain": vox, "output_gain_db": -10.0, "fade": 1.5}}),
        json!({"command": "add_cue", "list": "Show", "cue": {"type": "group", "mode": "step_into", "cues": [{"type": "tempo", "bpm": 90.0}, {"type": "note"}]}}),
        json!({"command": "add_cue", "cue": {"type": "state", "target": {"type": "plugin", "slot": synth}, "bypass": true}}),
        json!({"command": "add_snapshot_cue", "snapshot": "Chorus"}),
        json!({"command": "update_cue", "cue": "2 Chorus", "changes": {"fade": 0.5, "pre_wait": 0.2}}),
        json!({"command": "move_cue", "cue": "4 Down", "index": 0}),
        json!({"command": "copy_cue", "cue": "3 Faster"}),
        json!({"command": "remove_cue", "cue": "1 Verse"}),
        json!({"command": "go"}),
        json!({"command": "go_back"}),
        json!({"command": "fire_cue", "cue": "4 Down"}),
        json!({"command": "set_next_cue", "cue": "3 Faster"}),
        json!({"command": "step_cue", "by": -1}),
        json!({"command": "stop_all_cues"}),
        json!({"command": "add_cue_list", "name": "Encore"}),
        json!({"command": "arm_cue_list", "list": "Show"}),
        json!({"command": "set_tempo", "bpm": 128.0}),
        json!({"command": "tap_tempo"}),
        json!({"command": "play"}),
        json!({"command": "seek", "beats": 16.0}),
        json!({"command": "set_time_signature", "num": 7, "den": 8}),
        json!({"command": "set_midi_clock", "sync": true, "offset_ms": 5.0}),
        json!({"command": "set_tap_settings", "average": 6}),
        json!({"command": "add_midi_route", "from": {"type": "port", "name": "Keys"}, "to": {"type": "plugin", "slot": synth}}),
        json!({"command": "update_midi_route", "route": route, "changes": {"enabled": false, "transform": {"transpose": 12}}}),
        json!({"command": "move_midi_route", "route": route, "index": 3}),
        json!({"command": "send_midi", "data": "90 3C 7F; B0 07 40; E0 00 40"}),
        json!({"command": "send_midi", "port": "Faders", "data": "B1 01 7F; 91 3C 7F"}),
        json!({"command": "stop_all_notes"}),
        json!({"command": "set_mapping", "trigger": {"type": "cc", "channel": 0, "controller": 10}, "target": {"type": "chain_mute", "chain": keys}}),
        json!({"command": "update_mapping", "target": {"type": "chain_mute", "chain": keys}, "changes": {"transform": {"toggle": true, "output_max": 0.2}}}),
        json!({"command": "update_mapping", "target": {"type": "chain_output_gain", "chain": vox}, "changes": {"transform": {"relative": "binary_offset", "logarithmic": true, "input_min": 1.0, "input_max": 1.0}}}),
        json!({"command": "update_mapping", "target": {"type": "chain_output_gain", "chain": vox}, "changes": {"target": {"type": "chain_mute", "chain": keys}}}),
        json!({"command": "remove_mapping", "target": {"type": "chain_output_gain", "chain": vox}}),
        json!({"command": "assign_control", "control": fader, "target": {"type": "param", "slot": synth, "param": 0}}),
        json!({"command": "update_assignment", "map": "Song 1", "index": 0, "changes": {"transform": {"output_min": 0.2, "reverse": true}}}),
        json!({"command": "copy_assignment", "map": "Song 1", "index": 0}),
        json!({"command": "add_control", "controller": "Faders", "kind": "knob", "name": "K1"}),
        json!({"command": "update_controller", "controller": "Tablet", "changes": {"name": "Pad"}}),
        json!({"command": "duplicate_controller_map", "map": "Song 1"}),
        json!({"command": "activate_controller_map"}),
        json!({"command": "set_osc", "enabled": true, "input_port": 50055}),
        json!({"command": "add_osc_destination", "name": "QLab", "port": 53000}),
        json!({"command": "set_latency_compensation", "on": false}),
        json!({"command": "batch", "commands": [{"command": "go"}, {"command": "set_tempo", "bpm": 60.0}]}),
    ]
}

/// What agents send: commands with wrong types, odd names and ids, huge
/// and negative numbers, missing and extra fields. None may crash the show
/// or put garbage on the outputs; what is refused is refused in words.
#[test]
#[ignore = "fuzzing: run with --ignored"]
fn fuzz_control() {
    let mut findings = Findings::new("control");
    // Commands can turn every gain up as far as it goes, as a person can:
    // a route at +24 dB into a chain at +24 dB in and +24 dB out is over
    // +60 dBFS, as asked (whether to limit it is BH-026). Only what is not
    // a number at all is garbage here.
    let quiet = || {
        let mut show = Show::new();
        show.loudest = f32::INFINITY;
        show
    };
    let mut show = quiet();
    let seeds = control_seeds(&show);
    let mut rng = Rng::new(findings.seed);
    let scratch = std::env::temp_dir().join(format!("olh-fuzz-control-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&scratch);
    let reached = Cell::new(0usize);
    for iter in 0..iterations() {
        let mut command = rng.pick(&seeds).clone();
        for _ in 0..rng.below(4) {
            mutate_json(&mut rng, &mut command, &seeds);
        }
        // Files are written only where the fuzzer says.
        if let Some(object) = command.as_object_mut() {
            if object.contains_key("path") {
                object.insert(
                    "path".into(),
                    serde_json::json!(scratch.join("file").to_string_lossy()),
                );
            }
        }
        let text = command.to_string();
        let went_wrong = findings.case(iter, &text, || {
            let mut host = BareHost::default();
            if let Ok(parsed) = control::parse(command.clone()) {
                reached.set(reached.get() + 1);
                let _ = control::execute(&mut show.engine, &mut host, parsed);
            }
            show.run(2)
        });
        // A show changed past recognition, or half-way through something:
        // a fresh one.
        if went_wrong || iter % 500 == 499 {
            show = quiet();
        }
    }
    let _ = std::fs::remove_dir_all(&scratch);
    findings.reached = reached.get();
    findings.finish();
}
