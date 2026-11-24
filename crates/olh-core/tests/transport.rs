//! The transport end to end: what plugins are told, play and stop,
//! following a MIDI beat clock, tap tempo, the time signature in sessions,
//! snapshots and tempo cues, and control from MIDI and OSC.

use std::any::Any;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use olh_core::builtin::BuiltinLoader;
use olh_core::midi::{transport_messages, ControlTarget};
use olh_core::osc::parse_message;
use olh_core::plugin::{
    ActivateConfig, ParamInfo, PluginDescriptor, PluginError, PluginFormat, PluginInstance,
    PluginLoader, PluginProcessor, ProcessContext, Transport,
};
use olh_core::remote::{self, EngineCommand, Remote};
use olh_core::transport::{MidiClockSettings, TapSettings, TimeSignature};
use olh_core::{AudioConfig, Cue, CueAction, CueId, Engine, RtProcessor, Session};

const BLOCK: usize = 480;
const RATE: f64 = 48_000.0;

/// A plugin that remembers the transport of every block.
struct Watch {
    descriptor: PluginDescriptor,
    seen: Arc<Mutex<Vec<Transport>>>,
}

struct WatchProcessor {
    seen: Arc<Mutex<Vec<Transport>>>,
}

impl PluginInstance for Watch {
    fn descriptor(&self) -> &PluginDescriptor {
        &self.descriptor
    }
    fn activate(&mut self, _: &ActivateConfig) -> Result<Box<dyn PluginProcessor>, PluginError> {
        Ok(Box::new(WatchProcessor {
            seen: self.seen.clone(),
        }))
    }
    fn deactivate(&mut self, _: Box<dyn PluginProcessor>) {}
    fn params(&mut self) -> Vec<ParamInfo> {
        Vec::new()
    }
    fn param_value(&mut self, _: u32) -> Option<f64> {
        None
    }
    fn param_text(&mut self, _: u32, _: f64) -> String {
        String::new()
    }
    fn param_changed_by_host(&mut self, _: u32, _: f64) {}
    fn save_state(&mut self) -> Result<Vec<u8>, PluginError> {
        Ok(Vec::new())
    }
    fn load_state(&mut self, _: &[u8]) -> Result<(), PluginError> {
        Ok(())
    }
}

impl PluginProcessor for WatchProcessor {
    fn process(&mut self, ctx: &mut ProcessContext<'_>) {
        if let Ok(mut seen) = self.seen.try_lock() {
            seen.push(*ctx.transport);
        }
    }
    fn into_any(self: Box<Self>) -> Box<dyn Any + Send> {
        self
    }
}

struct WatchLoader {
    seen: Arc<Mutex<Vec<Transport>>>,
    builtin: BuiltinLoader,
}

impl PluginLoader for WatchLoader {
    fn instantiate(
        &mut self,
        descriptor: &PluginDescriptor,
    ) -> Result<Box<dyn PluginInstance>, PluginError> {
        if descriptor.id == "test.watch" {
            return Ok(Box::new(Watch {
                descriptor: descriptor.clone(),
                seen: self.seen.clone(),
            }));
        }
        self.builtin.instantiate(descriptor)
    }
}

fn watch_descriptor() -> PluginDescriptor {
    PluginDescriptor {
        format: PluginFormat::Clap,
        id: "test.watch".into(),
        name: "Watch".into(),
        vendor: String::new(),
        version: String::new(),
        category: String::new(),
        path: Default::default(),
        is_instrument: false,
        widths: None,
        widens: None,
    }
}

/// An engine with the watching plugin on a chain, running, on a clock the
/// test moves by hand.
struct Rig {
    engine: Engine,
    rt: RtProcessor,
    seen: Arc<Mutex<Vec<Transport>>>,
    now: Rc<Cell<Instant>>,
}

impl Rig {
    fn new() -> Self {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mut engine = Engine::new(Box::new(WatchLoader {
            seen: seen.clone(),
            builtin: BuiltinLoader,
        }));
        let now = Rc::new(Cell::new(Instant::now()));
        let clock = now.clone();
        engine.set_clock(Box::new(move || clock.get()));
        let chain = engine.add_chain("Main", 2);
        engine.set_chain_input(chain, Some(0)).unwrap();
        engine.set_chain_output(chain, Some(0)).unwrap();
        engine.add_plugin(chain, None, &watch_descriptor()).unwrap();
        let rt = engine
            .start(AudioConfig {
                sample_rate: RATE,
                max_block: BLOCK,
                inputs: 2,
                outputs: 2,
            })
            .unwrap();
        Self {
            engine,
            rt,
            seen,
            now,
        }
    }

    /// Process `blocks` blocks and give the transport of the last.
    fn run(&mut self, blocks: usize) -> Transport {
        for _ in 0..blocks {
            self.rt.begin_block(BLOCK);
            self.rt.process_block();
        }
        self.engine.idle();
        *self.seen.lock().unwrap().last().unwrap()
    }

    fn wait(&mut self, seconds: f64) {
        self.now
            .set(self.now.get() + Duration::from_secs_f64(seconds));
    }
}

/// Blocks of [`BLOCK`] samples in one beat at 120 bpm: half a second.
const BEAT_BLOCKS: usize = 50;

#[test]
fn plugins_are_told_where_the_transport_is_and_whether_it_plays() {
    let mut rig = Rig::new();
    let still = rig.run(10);
    assert!(!still.playing);
    assert_eq!(still.beats, 0.0);
    assert_eq!(still.time_sig_num, 4);

    rig.engine.play();
    assert!(rig.engine.is_playing());
    rig.run(1);
    // One beat later (the block seen is the last one, from its start).
    let t = rig.run(BEAT_BLOCKS);
    assert!(t.playing);
    assert!((t.beats - 1.0).abs() < 1e-9, "{}", t.beats);
    assert_eq!(t.song_samples, BEAT_BLOCKS as u64 * BLOCK as u64);
    assert_eq!(t.bar_start, 0.0);
    assert_eq!(rig.engine.position_text(), "1.2.1");

    // Five beats in, in 4/4: the second bar.
    let t = rig.run(4 * BEAT_BLOCKS);
    assert!((t.beats - 5.0).abs() < 1e-9);
    assert_eq!(t.bar_start, 4.0);

    // Stopped, it stays where it is.
    rig.engine.stop_transport();
    let stopped = rig.run(BEAT_BLOCKS);
    assert!(!stopped.playing);
    let later = rig.run(BEAT_BLOCKS);
    assert_eq!(stopped.beats, later.beats);

    // A jump: bars of 6/8 are three quarter notes.
    rig.engine
        .set_time_signature(TimeSignature { num: 6, den: 8 });
    rig.engine.seek(7.0);
    let t = rig.run(1);
    assert_eq!((t.time_sig_num, t.time_sig_den), (6, 8));
    assert_eq!(t.beats, 7.0);
    assert_eq!(t.bar_start, 6.0);
    assert_eq!(t.song_samples, 7 * BEAT_BLOCKS as u64 * BLOCK as u64);
    assert_eq!(rig.engine.position_text(), "3.3.1");

    rig.engine.return_to_zero();
    assert_eq!(rig.run(1).beats, 0.0);
}

/// The bytes of 24 ticks a beat at `bpm`, from `start` microseconds; gives
/// where the next would be.
fn ticks(engine: &mut Engine, port: &str, bpm: f64, start: u64, count: u64) -> u64 {
    let interval = 60_000_000.0 / bpm / 24.0;
    for n in 0..count {
        let stamp = start + (n as f64 * interval) as u64;
        engine.handle_midi_realtime(port, &[0xF8], stamp);
    }
    start + (count as f64 * interval) as u64
}

#[test]
fn the_tempo_and_transport_follow_a_midi_clock() {
    let mut rig = Rig::new();
    // Not following: ignored.
    ticks(&mut rig.engine, "Clock", 100.0, 0, 48);
    assert_eq!(rig.engine.tempo(), 120.0);

    rig.engine.set_midi_clock(MidiClockSettings {
        source: Some("Clock".into()),
        sync: true,
        ..MidiClockSettings::default()
    });
    // From another port: ignored.
    ticks(&mut rig.engine, "Keys", 100.0, 0, 48);
    assert_eq!(rig.engine.tempo(), 120.0);
    assert!(!rig.engine.clock_arriving());

    let next = ticks(&mut rig.engine, "Clock", 100.0, 0, 48);
    assert!(
        (rig.engine.tempo() - 100.0).abs() < 0.05,
        "{}",
        rig.engine.tempo()
    );
    assert!(rig.engine.clock_arriving());
    rig.wait(1.0);
    assert!(!rig.engine.clock_arriving());

    // Start: from zero, playing.
    rig.engine.seek(9.0);
    rig.engine.handle_midi_realtime("Clock", &[0xFA], next);
    assert!(rig.engine.is_playing());
    assert_eq!(rig.run(1).beats, 0.0);
    // Stop, then song position 16 sixteenths in (beat 4), then continue.
    rig.engine.handle_midi_realtime("Clock", &[0xFC], next);
    assert!(!rig.engine.is_playing());
    rig.engine
        .handle_midi_realtime("Clock", &[0xF2, 16, 0], next);
    rig.engine.handle_midi_realtime("Clock", &[0xFB], next);
    assert!(rig.engine.is_playing());
    assert_eq!(rig.run(1).beats, 4.0);

    // Tempo only: start and stop are left alone.
    let mut settings = rig.engine.midi_clock().clone();
    settings.ignore_transport = true;
    rig.engine.set_midi_clock(settings);
    rig.engine.handle_midi_realtime("Clock", &[0xFC], next);
    assert!(rig.engine.is_playing());
}

#[test]
fn a_transport_that_drifts_from_the_clock_is_put_back() {
    let mut rig = Rig::new();
    rig.engine.set_midi_clock(MidiClockSettings {
        sync: true,
        ..MidiClockSettings::default()
    });
    // Song position at beat 8, and play.
    rig.engine.handle_midi_realtime("Any", &[0xF2, 32, 0], 0);
    rig.engine.handle_midi_realtime("Any", &[0xFB], 0);
    rig.run(1);
    // The clock's first tick is beat 8: nothing to correct.
    ticks(&mut rig.engine, "Any", 120.0, 0, 1);
    let t = rig.run(1);
    assert!((t.beats - 8.0).abs() < 0.05, "{}", t.beats);
    // The transport is put far ahead: the clock's next ticks bring it back,
    // once a batch of them has been taken.
    rig.engine.seek(20.0);
    rig.run(1);
    ticks(&mut rig.engine, "Any", 120.0, 20_833, 23);
    rig.engine.idle();
    let t = rig.run(1);
    assert!((t.beats - 9.0).abs() < 0.05, "{}", t.beats);
}

#[test]
fn clock_messages_are_picked_out_of_what_a_port_delivers() {
    let mut found = Vec::new();
    transport_messages(
        &[
            0x90, 60, 100, 0xF8, 0xF2, 3, 1, 0xFA, 0xF0, 0xF8, 0xF7, 0xFC,
        ],
        |m| found.push(m.to_vec()),
    );
    assert_eq!(
        found,
        [vec![0xF8], vec![0xF2, 3, 1], vec![0xFA], vec![0xFC]]
    );
}

#[test]
fn tap_tempo_averages_as_set() {
    let mut rig = Rig::new();
    let tap = |rig: &mut Rig, seconds: f64| {
        rig.wait(seconds);
        rig.engine.tap_tempo();
    };
    // Waiting for four taps: the tempo holds until the fourth.
    rig.engine.set_tap_settings(TapSettings {
        average: 4,
        wait: true,
    });
    tap(&mut rig, 0.0);
    tap(&mut rig, 0.5);
    tap(&mut rig, 0.5);
    assert_eq!(rig.engine.tempo(), 120.0);
    tap(&mut rig, 0.6);
    // Three intervals: 0.5, 0.5 and 0.6 s.
    assert!((rig.engine.tempo() - 60.0 / (1.6 / 3.0)).abs() < 0.01);

    // A pause of more than three seconds starts afresh; without waiting,
    // the second tap sets the tempo.
    rig.engine.set_tap_settings(TapSettings {
        average: 2,
        wait: false,
    });
    tap(&mut rig, 4.0);
    tap(&mut rig, 0.4);
    assert!((rig.engine.tempo() - 150.0).abs() < 0.01);
    // Only the last two count.
    tap(&mut rig, 1.0);
    assert!((rig.engine.tempo() - 60.0).abs() < 0.01);
}

#[test]
fn the_time_signature_is_kept_in_sessions_snapshots_and_tempo_cues() {
    let mut engine = Engine::new(Box::new(BuiltinLoader));
    let now = Rc::new(Cell::new(Instant::now()));
    let clock = now.clone();
    engine.set_clock(Box::new(move || clock.get()));

    // Snapshots take it with the tempo.
    engine.set_time_signature(TimeSignature { num: 7, den: 8 });
    let seven = engine.capture_snapshot("Seven");
    engine.set_time_signature(TimeSignature::default());
    engine.recall_snapshot(seven).unwrap();
    assert_eq!(engine.time_signature(), TimeSignature { num: 7, den: 8 });

    // A tempo cue may set it, or leave it.
    let list = engine.add_cue_list("Show");
    let waltz = engine
        .add_cue(
            list,
            None,
            None,
            Cue::new(
                CueId(0),
                "Waltz",
                CueAction::Tempo {
                    bpm: 90.0,
                    time_signature: Some(TimeSignature { num: 3, den: 4 }),
                },
            ),
        )
        .unwrap();
    let faster = engine
        .add_cue(
            list,
            None,
            None,
            Cue::new(
                CueId(0),
                "Faster",
                CueAction::Tempo {
                    bpm: 100.0,
                    time_signature: None,
                },
            ),
        )
        .unwrap();
    engine.fire_cue(waltz).unwrap();
    assert_eq!(engine.time_signature(), TimeSignature { num: 3, den: 4 });
    assert_eq!(engine.tempo(), 90.0);
    engine.fire_cue(faster).unwrap();
    assert_eq!(engine.time_signature(), TimeSignature { num: 3, den: 4 });
    assert_eq!(engine.tempo(), 100.0);

    // Sessions keep it, the clock and tap settings, through a file's text.
    engine.set_midi_clock(MidiClockSettings {
        source: Some("Clock".into()),
        sync: true,
        offset_ms: 12.0,
        averaging: 48,
        ignore_transport: true,
    });
    engine.set_tap_settings(TapSettings {
        average: 6,
        wait: true,
    });
    let text = engine.to_session().to_json().unwrap();
    let mut other = Engine::new(Box::new(BuiltinLoader));
    let problems = other.load_session(Session::from_json(&text).unwrap());
    assert!(problems.is_empty(), "{problems:?}");
    assert_eq!(other.time_signature(), TimeSignature { num: 3, den: 4 });
    assert_eq!(other.midi_clock(), engine.midi_clock());
    assert_eq!(other.tap_settings(), engine.tap_settings());
    // Odd ones are made sensible.
    other.set_time_signature(TimeSignature { num: 0, den: 3 });
    assert_eq!(other.time_signature(), TimeSignature { num: 1, den: 4 });
}

#[test]
fn midi_controls_and_osc_drive_the_transport() {
    let mut rig = Rig::new();
    rig.engine.start_midi_learn(ControlTarget::TransportPlay);
    rig.engine.handle_midi(&[0x90, 36, 100]);
    assert!(!rig.engine.is_playing(), "learning does not fire");
    rig.engine.handle_midi(&[0x90, 36, 100]);
    assert!(rig.engine.is_playing());
    rig.engine.handle_midi(&[0x90, 36, 100]);
    assert!(!rig.engine.is_playing());

    rig.engine.start_midi_learn(ControlTarget::ClockSync);
    rig.engine.handle_midi(&[0x90, 37, 100]);
    rig.engine.handle_midi(&[0x90, 37, 100]);
    assert!(rig.engine.midi_clock().sync);

    // LiveProfessor's addresses.
    let parse = |text: &str| remote::parse(&parse_message(text).unwrap());
    assert_eq!(
        parse("/Command/Transport&Tempo/StartStopTransport"),
        Remote::Engine(EngineCommand::StartStopTransport)
    );
    assert_eq!(
        parse("/Transport/Tempo 98.5"),
        Remote::Engine(EngineCommand::Tempo(98.5))
    );
    assert_eq!(
        parse("/Tempo 97"),
        Remote::Engine(EngineCommand::Tempo(97.0))
    );
    for text in [
        "/Command/Transport&Tempo/StartStopTransport",
        "/Command/Transport&Tempo/MidiClockSyncOnOff",
    ] {
        let Remote::Engine(command) = parse(text) else {
            panic!("{text}");
        };
        rig.engine.run_remote(&command).unwrap();
    }
    assert!(rig.engine.is_playing());
    assert!(!rig.engine.midi_clock().sync);
    assert!(rig.engine.show_state().playing);

    rig.run(BEAT_BLOCKS * 2);
    let Remote::Engine(command) = parse("/Command/Transport&Tempo/ReturnToZero") else {
        panic!();
    };
    rig.engine.run_remote(&command).unwrap();
    assert_eq!(rig.run(1).beats, 0.0);
}

/// MIDI's song position counts sixteenths in 14 bits: the furthest it can
/// say is the last sixteenth of bar 1024 in 4/4, and a sequencer started
/// further on sends a position that has wrapped round to bar 1. Played
/// through that point, the transport counts on from the clock's ticks.
#[test]
fn a_clock_played_past_bar_1024_is_followed_past_it() {
    let mut rig = Rig::new();
    rig.engine.set_midi_clock(MidiClockSettings {
        sync: true,
        ..MidiClockSettings::default()
    });
    // The last position MIDI can send: 16383 sixteenths.
    rig.engine
        .handle_midi_realtime("Any", &[0xF2, 0x7F, 0x7F], 0);
    rig.engine.handle_midi_realtime("Any", &[0xFB], 0);
    assert_eq!(rig.engine.position_text(), "1024.4.4");
    let mut next = 0;
    for _ in 0..2 {
        next = ticks(&mut rig.engine, "Any", 120.0, next, 24);
        rig.run(BEAT_BLOCKS);
    }
    let position = rig.engine.position_text();
    assert!(position.starts_with("1025."), "{position}");
}
