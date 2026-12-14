//! The application: owns the engine, the audio stream, MIDI and the UI
//! state, and wires them together once per frame.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, Context, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Render, Styled,
    Window,
};
use olh_audio::midi::{MidiInputs, MidiOutputs};
use olh_audio::{AudioManager, StreamRequest, NULL_DEVICE_ID};
use olh_core::builtin::{self, tone};
use olh_core::control::Host as _;
use olh_core::midi_route::{note_name, MidiDest, MidiSource, ValueRange};
use olh_core::session::{
    CueId, CueListId, Dest, MidiRouteId, Route, SnapshotId, Source, PLUGIN_SETTINGS_EXTENSION,
    SESSION_EXTENSION,
};
use olh_core::{
    ChainId, Engine, EngineError, EngineEvent, MarkerKind, PluginDescriptor, PluginFormat,
    SidechainSource, SlotId,
};
use olh_core::{ControlTarget, Cue, CueAction, CueTarget, GroupMode, PatchChange};
use olh_plugins::scanner::Rescan;
use olh_plugins::HostLoader;

use crate::agent::{AppHost, UiRequest};
use crate::editor_window::EditorWindows;
use crate::settings::AppSettings;
use crate::thumbnails::{picture_key, Thumbnails};
use crate::ui::act::{Act, Frame};
use crate::ui::cues::{cue_detail, CueInfo, NewCue};
use crate::ui::kit::{self, Confirmation};
use crate::ui::midi::{self as midi_ui, KeyEnd, MidiInfo, MidiTarget, RouteView};
use crate::ui::questions::Leaving;
use crate::ui::snapshots::{ShowCue, ShowInfo};
use crate::ui::top_bar::TopBarInfo;
use crate::ui::{
    self, questions, theme, windows, Action, ChainView, HardwareView, SlotView, UiState,
};

/// How the app was asked to start.
#[derive(Default)]
pub struct Options {
    /// Session to open instead of the last one.
    pub session: Option<PathBuf>,
    /// Do not open an audio device; run on the clock.
    pub null_audio: bool,
    /// Start with a small example session.
    pub demo: bool,
    /// Start empty instead of reopening the last session.
    pub new_session: bool,
    /// Shift was held as the app opened, which also starts it empty.
    pub shift_held: bool,
    /// Open the editors of the first few plugins once running (used by the
    /// automated launch check).
    pub open_editors: bool,
    /// Quit by itself after this many seconds (used by the automated launch
    /// check).
    pub exit_after: Option<f64>,
}

struct Status {
    text: String,
    is_error: bool,
}

/// A question waiting for an answer, and what each answer does.
struct Pending {
    question: Confirmation,
    /// The main button's action.
    go: Action,
    /// The second way on, if there is one ("Quit without saving").
    alternative: Option<Action>,
    /// The button the keyboard is on (see [`Confirmation::answers`]).
    focus: usize,
    /// What had the keyboard before the question, to give it back after.
    return_to: Option<gpui_kit::FocusHandle>,
    /// The question has taken the keyboard.
    focused: bool,
}

impl Pending {
    fn new(question: Confirmation, go: Action, alternative: Option<Action>) -> Self {
        Self {
            focus: question.first_focus(),
            question,
            go,
            alternative,
            return_to: None,
            focused: false,
        }
    }
}

pub struct App {
    /// Keeps macOS from napping the app or sleeping while a show runs.
    _show: olh_audio::cores::ShowActivity,
    engine: Engine,
    audio: AudioManager,
    midi: MidiInputs,
    midi_out: MidiOutputs,
    settings: AppSettings,
    plugins: Vec<PluginDescriptor>,
    editors: EditorWindows,
    /// Pictures of plugin editors, per kind of plugin.
    thumbnails: Thumbnails,
    pub(crate) state: UiState,
    session_path: Option<PathBuf>,
    status: Status,
    last_frame: Instant,
    last_slow_poll: Instant,
    /// Device dropouts already put on the CPU timeline.
    marked_dropouts: u64,
    /// Dropouts since the count in the header was last reset. Unlike the
    /// device's own count it carries on across audio restarts.
    dropouts: u64,
    /// When that count started, in seconds since the UNIX epoch.
    dropouts_since: f64,
    /// What opening the session reported, until it is dismissed.
    session_notes: Vec<String>,
    /// An action that cannot be undone, waiting for an answer.
    confirming: Option<Pending>,
    /// The quit was answered (or nothing needed saving): the window may
    /// close.
    quit_allowed: bool,
    /// The question's own keyboard focus, so that Tab and Return stay in
    /// it.
    dialog_focus: gpui_kit::FocusHandle,
    /// What to give the keyboard back to once a question has gone.
    restore_focus: Option<gpui_kit::FocusHandle>,
    shown_title: String,
    started: Instant,
    open_editors_pending: bool,
    exit_after: Option<f64>,
    /// The rescan of the plugins, while one runs.
    rescan: Option<Rescan>,
    /// The parameters of the plugin a chosen cue recalls a snapshot of.
    cue_params: Option<(SlotId, Vec<(u32, String)>)>,
    /// Each plugin's presets, asked of it once and kept.
    presets: std::collections::HashMap<SlotId, Arc<ui::PresetList>>,
    /// OSC control: the server, controllers, feedback.
    osc: olh_audio::osc_control::OscControl,
    /// This computer's network addresses, looked up while the OSC window
    /// is open.
    local_addresses: Vec<std::net::IpAddr>,
    /// Plugins' parameter names, asked once and kept, for the controller
    /// target menu.
    param_names: std::collections::HashMap<SlotId, Vec<(u32, String)>>,
    /// The socket agents and scripts control the show through.
    agents: crate::agent::Agents,
    /// The engine's figures as the window last read them.
    last_stats: Option<olh_core::EngineStats>,
    /// What commands asked of the window, for the next frame.
    ui_requests: Vec<UiRequest>,
    /// The way back to the app from the screen's event handlers.
    act: Act,
    /// The window's own keyboard focus: it has the keyboard whenever no
    /// field or control does, so the shortcuts reach the app.
    focus: gpui_kit::FocusHandle,
    /// Editors closed, audio stopped and settings kept.
    shut_down: bool,
    /// Whether the window was in full screen when the menu bar was last
    /// put up, so its item says Enter or Exit.
    full_screen: bool,
}

impl App {
    pub fn new(options: Options, cx: &mut Context<Self>) -> Self {
        let settings = AppSettings::load();
        let request = if options.null_audio {
            StreamRequest::device(NULL_DEVICE_ID)
        } else {
            StreamRequest {
                input: settings.input_device.clone(),
                output: settings.output_device.clone(),
                sample_rate: settings.sample_rate,
                buffer_size: settings.buffer_size,
                threads: settings.processing_threads,
            }
        };

        let mut engine = Engine::new(Box::new(HostLoader::new()));
        engine.set_allow_settings_across_kinds(settings.settings_across_kinds);
        // The interface looks at MIDI every frame; nothing needs waking.
        let midi = MidiInputs::open(None, Some(engine.midi_input()));
        let midi_out = MidiOutputs::open(engine.midi_output());

        let show_timeline = settings.show_cpu_timeline;
        let show_browser = settings.show_plugin_list;
        let show_thumbnails = settings.show_plugin_thumbnails;
        let mut panel_sizes = kit::PanelSizes::default();
        for (edge, size) in [
            (kit::Edge::Timeline, settings.timeline_height),
            (kit::Edge::Browser, settings.plugin_list_width),
            (kit::Edge::Show, settings.show_column_width),
        ] {
            if let Some(size) = size {
                panel_sizes.set(edge, size);
            }
        }
        let mut app = Self {
            _show: olh_audio::cores::ShowActivity::begin(),
            engine,
            audio: AudioManager::new(request.clone()),
            midi,
            midi_out,
            settings,
            plugins: olh_plugins::scan(),
            editors: EditorWindows::default(),
            thumbnails: Thumbnails::new(Thumbnails::default_folder()),
            state: UiState {
                show_timeline,
                show_browser,
                show_thumbnails,
                panel_sizes,
                ..UiState::default()
            },
            session_path: None,
            status: Status {
                text: "Ready".into(),
                is_error: false,
            },
            last_frame: Instant::now(),
            last_slow_poll: Instant::now(),
            marked_dropouts: 0,
            dropouts: 0,
            dropouts_since: epoch_now(),
            session_notes: Vec::new(),
            confirming: None,
            quit_allowed: false,
            dialog_focus: cx.focus_handle(),
            restore_focus: None,
            shown_title: String::new(),
            started: Instant::now(),
            open_editors_pending: options.open_editors,
            exit_after: options.exit_after,
            rescan: None,
            cue_params: None,
            presets: Default::default(),
            osc: Default::default(),
            local_addresses: Vec::new(),
            param_names: Default::default(),
            agents: Default::default(),
            last_stats: None,
            ui_requests: Vec::new(),
            act: Act::new(cx.weak_entity()),
            focus: cx.focus_handle(),
            shut_down: false,
            full_screen: false,
        };
        // The menu bar's session items act on this app.
        cx.set_global(crate::menus::Target(app.act.clone()));
        if app.settings.agent_control {
            app.agents.set_enabled(true);
            if let Some(problem) = app.agents.problem.clone() {
                app.error(format!("Agent control: {problem}"));
            }
        }

        // Audio first, so that a session's plugins are activated as they load.
        if let Err(err) = app.audio.start(&mut app.engine, request) {
            app.error(format!("Audio device: {err} — running without a device"));
        }

        if options.demo {
            app.build_demo();
        } else if options.new_session || options.shift_held {
            // Nothing to load; the way out if the last session misbehaves.
            if options.shift_held {
                app.info(
                    "Started with an empty session because Shift was held. \
                     Session → Open finds the last one.",
                );
            }
        } else if let Some(path) = options.session.or(app.settings.last_session.clone()) {
            if path.exists() {
                app.load_session(&path);
            }
        }
        app
    }

    fn info(&mut self, text: impl Into<String>) {
        self.status = Status {
            text: text.into(),
            is_error: false,
        };
    }

    fn error(&mut self, text: impl Into<String>) {
        let text = text.into();
        log::warn!("{text}");
        self.status = Status {
            text,
            is_error: true,
        };
    }

    fn hardware(&self) -> HardwareView {
        match self.audio.info() {
            Some(info) => {
                let real = info.device_id != NULL_DEVICE_ID;
                HardwareView {
                    inputs: info.inputs,
                    outputs: info.outputs,
                    sample_rate: info.sample_rate,
                    round_trip_ms: if real { info.round_trip_ms() } else { 0.0 },
                    input_ms: if real {
                        info.input_latency.ms(info.sample_rate)
                    } else {
                        0.0
                    },
                    output_ms: if real {
                        info.output_latency.ms(info.sample_rate)
                    } else {
                        0.0
                    },
                }
            }
            None => HardwareView::default(),
        }
    }

    // --- sessions -----------------------------------------------------------

    /// The engine, and the rest of the app as the host of commands: what
    /// the menus and agents share for files, audio and windows.
    fn host(&mut self) -> (&mut Engine, AppHost<'_>) {
        (
            &mut self.engine,
            AppHost {
                ui_requests: &mut self.ui_requests,
                plugins: &mut self.plugins,
                editors: &mut self.editors,
                state: &mut self.state,
                presets: &mut self.presets,
                session_path: &mut self.session_path,
                settings: &mut self.settings,
                audio: &mut self.audio,
                dropouts: &mut self.dropouts,
                session_notes: &mut self.session_notes,
                rescan: &mut self.rescan,
                midi: &self.midi,
                midi_out: &self.midi_out,
                thumbnails: &mut self.thumbnails,
                last_stats: self.last_stats,
            },
        )
    }

    fn load_session(&mut self, path: &Path) {
        let (engine, mut host) = self.host();
        match host.open_session(engine, path) {
            Ok(warnings) if warnings.is_empty() => self.info(format!("Opened {}", path.display())),
            Ok(warnings) => {
                for warning in &warnings {
                    log::warn!("opening {}: {warning}", path.display());
                }
                self.error(format!(
                    "Opened {}, with issues: see Issues",
                    path.display()
                ))
            }
            Err(err) => self.error(err),
        }
    }

    /// Keep what plugins said about their widths when they were loaded, for
    /// the plugin list now and at the next launch.
    fn learn_widths(&mut self) {
        crate::agent::learn_widths(&self.engine, &mut self.plugins);
    }

    fn save_session(&mut self, path: &Path) {
        let (engine, mut host) = self.host();
        match host.save_session(engine, Some(path)) {
            Ok(path) => self.info(format!("Saved {}", path.display())),
            Err(err) => self.error(err),
        }
    }

    fn session_dialog() -> rfd::FileDialog {
        rfd::FileDialog::new().add_filter("OpenLiveHost session", &[SESSION_EXTENSION])
    }

    /// A small session that shows the moving parts; used by `--demo`.
    fn build_demo(&mut self) {
        let has = |plugins: &[PluginDescriptor], id: &str| {
            plugins
                .iter()
                .find(|p| p.format == PluginFormat::AudioUnit && p.id == id)
                .cloned()
        };
        let trim = builtin::descriptor("gain").expect("built-in");
        let delay = builtin::descriptor("delay").expect("built-in");
        let tone_generator = builtin::descriptor("tone").expect("built-in");
        let ducker = builtin::descriptor("ducker").expect("built-in");
        let synth = builtin::descriptor("synth").expect("built-in");
        let eq = has(&self.plugins, "aufx:nbeq:appl");
        let dynamics = has(&self.plugins, "aufx:dcmp:appl");
        let reverb = has(&self.plugins, "aufx:mrev:appl");
        let limiter = has(&self.plugins, "aufx:lmtr:appl");

        self.engine.set_name("Demo");
        let engine = &mut self.engine;

        let vox = engine.add_chain("Lead Vox", 1);
        // The singer's trim keeps two settings of its own: one per mic.
        if let Ok(slot) = engine.add_plugin(vox, None, &trim) {
            let _ = engine.set_param(slot, olh_core::builtin::gain::GAIN, 0.4);
            let _ = engine.add_plugin_snapshot(slot, "Handheld");
            let _ = engine.set_param(slot, olh_core::builtin::gain::GAIN, 0.6);
            let _ = engine.add_plugin_snapshot(slot, "Headset");
            let _ = engine.rename_plugin(slot, Some("Mic trim".into()));
        }
        for plugin in [&eq, &dynamics].into_iter().flatten() {
            let _ = engine.add_plugin(vox, None, plugin);
        }

        let keys = engine.add_chain("Keys", 2);
        // Any keyboard plays the test synth: an octave down below middle C,
        // as it is from middle C up.
        if let Ok(slot) = engine.add_plugin(keys, None, &synth) {
            let to = MidiDest::Plugin { slot };
            for (notes, transpose) in [(ValueRange::new(60, 127), 0), (ValueRange::new(0, 59), -12)]
            {
                if let Ok(id) = engine.add_midi_route(MidiSource::AllInputs, to.clone()) {
                    if let Some(mut route) = engine.midi_route(id).cloned() {
                        route.filter.notes = notes;
                        route.transform.transpose = transpose;
                        let _ = engine.update_midi_route(route);
                    }
                }
            }
        }
        if let Ok(slot) = engine.add_plugin(keys, None, &tone_generator) {
            let _ = engine.set_param(slot, tone::ENABLED, 1.0);
            let _ = engine.set_param(slot, tone::LEVEL, tone::db_to_normalized(-18.0));
            let _ = engine.set_param(slot, tone::KIND, 1.0);
        }
        // The keys make room for the voice: a ducker keyed from the vocal.
        if let Ok(slot) = engine.add_plugin(keys, None, &ducker) {
            let _ = engine.set_sidechain(slot, Some(SidechainSource::Chain(vox)));
        }

        let verb = engine.add_chain("Vox Reverb", 2);
        if let Some(reverb) = &reverb {
            let _ = engine.add_plugin(verb, None, reverb);
        }
        let _ = engine.add_plugin(verb, None, &delay);

        let main = engine.add_chain("Main", 2);
        if let Some(limiter) = &limiter {
            let _ = engine.add_plugin(main, None, limiter);
        }
        let _ = engine.add_plugin(main, None, &trim);

        // Vox and keys feed the main bus; vox also feeds the reverb, which
        // returns to the main bus. Only the main bus reaches the outputs,
        // and it starts muted so the demo never makes noise unasked.
        let link = |from: ChainId, from_ch: u32, to: ChainId, to_ch: u32| {
            Route::new(
                Source::Chain {
                    chain: from,
                    channel: from_ch,
                },
                Dest::Chain {
                    chain: to,
                    channel: to_ch,
                },
            )
        };
        for ch in 0..2 {
            let _ = engine.add_route(link(vox, 0, main, ch));
            let _ = engine.add_route(link(vox, 0, verb, ch));
            let _ = engine.add_route(link(keys, ch, main, ch));
            let _ = engine.add_route(link(verb, ch, main, ch));
        }
        let _ = engine.set_chain_output(main, Some(0));
        let _ = engine.set_chain_mute(main, true);
        let _ = engine.set_chain_input_gain_db(vox, 6.0);
        let _ = engine.set_chain_input_gain_db(keys, 3.0);
        let _ = engine.set_chain_output_gain_db(keys, -6.0);
        let _ = engine.set_chain_output_gain_db(verb, -12.0);

        let verse = engine.capture_snapshot("Verse");
        let _ = engine.set_chain_output_gain_db(verb, -4.0);
        let chorus = engine.capture_snapshot("Chorus");
        // The chorus keeps whatever tempo is set; the second song's
        // snapshots are in a folder of their own.
        let mut keep_tempo = olh_core::SnapshotFilter::default();
        keep_tempo.set_part(olh_core::SnapshotPart::Tempo, false);
        let _ = engine.set_snapshot_filter(chorus, keep_tempo);
        let _ = engine.set_chain_output_gain_db(verb, -8.0);
        let ballad = engine.capture_snapshot("Ballad");
        let _ = engine.set_chain_output_gain_db(keys, -3.0);
        let outro = engine.capture_snapshot("Outro");
        let song_2 = engine.add_snapshot_folder("Song 2");
        let _ = engine.move_snapshot(ballad, Some(song_2), 0);
        let _ = engine.move_snapshot(outro, Some(song_2), 1);
        let _ = engine.recall_snapshot(verse);
        // A fader box: two faders on the vocal and keys, a button that
        // mutes the main bus.
        let faders = engine.add_controller(
            "Fader box",
            olh_core::controllers::ControllerKind::Midi {
                input: None,
                output: None,
            },
        );
        let show_map = engine.add_controller_map("Show");
        for (n, target) in [
            (0u8, ControlTarget::ChainOutputGain { chain: vox }),
            (1, ControlTarget::ChainOutputGain { chain: keys }),
        ] {
            if let Ok(id) = engine.add_control(faders, olh_core::controllers::ControlKind::Fader) {
                if let Some(mut controller) = engine.controller(faders).cloned() {
                    if let Some(control) = controller.controls.iter_mut().find(|c| c.id == id) {
                        control.source = Some(olh_core::controllers::ControlSource::Cc {
                            channel: 0,
                            controller: n,
                        });
                    }
                    let _ = engine.update_controller(controller);
                }
                let _ = engine.assign_control(show_map, id, target);
            }
        }
        if let Ok(id) = engine.add_control(faders, olh_core::controllers::ControlKind::Button) {
            if let Some(mut controller) = engine.controller(faders).cloned() {
                if let Some(control) = controller.controls.iter_mut().find(|c| c.id == id) {
                    control.name = "Main mute".into();
                    control.source = Some(olh_core::controllers::ControlSource::Note {
                        channel: 0,
                        note: 36,
                    });
                    control.transform.toggle = true;
                }
                let _ = engine.update_controller(controller);
            }
            let _ = engine.assign_control(show_map, id, ControlTarget::ChainMute { chain: main });
        }
        engine.add_snapshot_cue("Song 1 · verse", Some(verse));
        engine.add_snapshot_cue("Song 1 · chorus", Some(chorus));
        engine.add_snapshot_cue("Song 2 · verse", Some(verse));
        engine.clear_modified();

        self.state.selected_chain = Some(vox);
        self.info("Demo session — the Main bus starts muted");
    }

    // --- actions ------------------------------------------------------------

    /// Carry out an action, asking first if it cannot be undone.
    pub(crate) fn apply(&mut self, action: Action) {
        let unsaved = self.engine.is_modified();
        let name = self.engine.name().to_string();
        match plan(action, unsaved, &name, |action| self.question_for(action)) {
            Plan::Run(action) => self.run(action),
            // One question at a time: another one waits until this is
            // answered (the first is not replaced under the user's finger).
            Plan::Ask(_) if self.confirming.is_some() => {
                self.error("Answer the question on screen first");
            }
            Plan::Ask(pending) => self.confirming = Some(*pending),
        }
    }

    /// Answer the question on screen. The question goes before its action
    /// runs, so an action that asks again (a save that is cancelled) can.
    pub(crate) fn answer(&mut self, answer: kit::Answer) {
        let Some(pending) = self.confirming.take() else {
            return;
        };
        match answer {
            kit::Answer::Cancel => {}
            kit::Answer::Confirm => self.run(pending.go),
            kit::Answer::Alternative => {
                if let Some(action) = pending.alternative {
                    self.run(action);
                }
            }
        }
        // The keyboard goes back where it was, once the frame is drawn.
        self.restore_focus = pending.return_to;
    }

    /// What to ask before `action`, if it destroys something.
    fn question_for(&self, action: &Action) -> Option<Confirmation> {
        match action {
            Action::RemoveChain(id) => {
                let chain = self.engine.chain(*id)?;
                let links = self.engine.chain_links(*id);
                // An empty chain nothing is patched to or controls is as
                // quick to make again as to remove.
                (!links.is_empty()).then(|| questions::remove_chain(chain.name(), links))
            }
            // Sound that is going out stops for a moment: say what changes,
            // and let it be put off.
            Action::ApplyAudioSettings(request) => {
                let info = self.audio.info()?;
                if info.device_id == NULL_DEVICE_ID {
                    return None;
                }
                let draft = ui::AudioSettingsDraft {
                    input: request.input.clone(),
                    output: request.output.clone(),
                    sample_rate: request.sample_rate,
                    buffer_size: request.buffer_size,
                    threads: request.threads,
                };
                let changes = ui::windows::audio_changes(
                    self.audio.devices(),
                    self.audio.request(),
                    Some(info),
                    &draft,
                );
                Some(questions::restart_audio(&info.device_name, &changes))
            }
            Action::ReplacePlugin(id, plugin) => {
                let slot = self.engine.slot(*id)?;
                Some(questions::replace_plugin(
                    slot.name(),
                    &plugin.name,
                    slot.descriptor().id == plugin.id,
                ))
            }
            Action::RemovePlugin(id) => {
                let slot = self.engine.slot(*id)?;
                let chain = self
                    .engine
                    .chain_of(*id)
                    .and_then(|chain| self.engine.chain(chain))
                    .map_or("its chain", |chain| chain.name());
                Some(questions::remove_plugin(&slot.descriptor().name, chain))
            }
            Action::RemoveMidiRoute(id) => {
                let route = self.engine.midi_route(*id)?;
                let (from, to) = (
                    self.midi_route_from(&route.from),
                    self.midi_route_to(&route.to),
                );
                Some(questions::remove_midi_route(&midi_ui::route_title(
                    &from, &to,
                )))
            }
            Action::DeleteSnapshot(id) => {
                let snapshot = self.engine.snapshots().iter().find(|s| s.id == *id)?;
                let mut cues = 0;
                for list in self.engine.cue_lists() {
                    for cue in &list.cues {
                        cue.walk(&mut |c| {
                            if c.action
                                == (CueAction::Snapshot {
                                    snapshot: Some(*id),
                                })
                            {
                                cues += 1;
                            }
                        });
                    }
                }
                Some(questions::delete_snapshot(&snapshot.name, cues))
            }
            Action::RemoveCue(id) => {
                let (_, cue) = self.engine.cue(*id)?;
                let mut inside = 0;
                cue.walk(&mut |_| inside += 1);
                Some(questions::remove_cue(&cue.title(), inside - 1))
            }
            Action::RemoveCueList(id) => {
                let list = self.engine.cue_list(*id)?;
                let mut count = 0;
                for cue in &list.cues {
                    cue.walk(&mut |_| count += 1);
                }
                Some(questions::remove_cue_list(&list.name, count))
            }
            _ => None,
        }
    }

    pub(crate) fn run(&mut self, action: Action) {
        match self.perform(action) {
            Ok(Some(message)) => self.info(message),
            Ok(None) => {}
            Err(message) => self.error(message),
        }
    }

    /// Carry out one action. `Ok(Some(text))` is a confirmation for the
    /// status line, `Err(text)` a failure to show there.
    fn perform(&mut self, action: Action) -> Result<Option<String>, String> {
        fn done(result: Result<(), olh_core::EngineError>) -> Result<Option<String>, String> {
            result.map(|()| None).map_err(|e| e.to_string())
        }
        match action {
            Action::NewSession => {
                let (engine, mut host) = self.host();
                host.new_session(engine);
                Ok(Some("New session".into()))
            }
            Action::OpenSession => {
                if let Some(path) = Self::session_dialog().pick_file() {
                    self.load_session(&path);
                }
                Ok(None)
            }
            Action::SaveSession => {
                match self.session_path.clone() {
                    Some(path) => self.save_session(&path),
                    None => return self.save_as(),
                }
                Ok(None)
            }
            Action::SaveSessionAs => self.save_as(),
            // Save, and only once it is saved go on: a save that is
            // cancelled or fails leaves the session, its editors and the
            // audio as they are.
            Action::SaveThen(then) => {
                self.perform(Action::SaveSession)?;
                if self.engine.is_modified() {
                    return Err("Not saved, so nothing was closed".into());
                }
                self.perform(*then)
            }
            Action::Quit => {
                // Asked through `apply`; here when nothing needs saving.
                self.perform(Action::QuitNow)
            }
            Action::QuitNow => {
                self.quit_allowed = true;
                self.ui_requests.push(UiRequest::Quit);
                Ok(None)
            }

            Action::AddChain(shape) => {
                let name = format!("Chain {}", self.engine.chains().len() + 1);
                // Patched to nothing: an open microphone and a new sound on
                // the PA are both conscious choices.
                let id = self.engine.add_chain(name, shape.output);
                self.state.selected_chain = Some(id);
                if shape.widens() {
                    // An empty chain takes any shape.
                    self.engine
                        .set_chain_shape(id, shape)
                        .map_err(|e| e.to_string())?;
                }
                Ok(None)
            }
            Action::RemoveChain(id) => {
                if self.state.selected_chain == Some(id) {
                    self.state.selected_chain = None;
                }
                self.state.meters.remove(&id);
                done(self.engine.remove_chain(id))
            }
            Action::DuplicateChain(id) => {
                let name = self
                    .engine
                    .chain(id)
                    .map_or_else(String::new, |c| c.name().to_string());
                match self.engine.duplicate_chain(id) {
                    Ok((copy, warnings)) => {
                        self.state.selected_chain = Some(copy);
                        for warning in &warnings {
                            log::warn!("duplicating {name}: {warning}");
                        }
                        Ok(Some(if warnings.is_empty() {
                            format!("Duplicated {name}: the copy is muted until you unmute it")
                        } else {
                            format!(
                                "Duplicated {name}, muted; {} did not copy cleanly: {}",
                                warnings.len(),
                                warnings.join("; ")
                            )
                        }))
                    }
                    Err(err) => Err(format!("{name}: {err}")),
                }
            }
            Action::RenameChain(id, name) => done(self.engine.rename_chain(id, name)),
            Action::SetChainColor(id, color) => done(self.engine.set_chain_color(id, color)),
            Action::SetPinnedChain(id) => done(self.engine.set_pinned_chain(id)),
            Action::ShowChain(id) => {
                self.state.selected_chain = Some(id);
                self.state.reveal_chain = Some(id);
                Ok(None)
            }
            Action::SetChainShape(id, shape) => done(self.engine.set_chain_shape(id, shape)),
            Action::SetStereoFrom(id, slot) => done(self.engine.set_stereo_from(id, slot)),
            Action::MoveChain(id, delta) => {
                let index = self.engine.chains().iter().position(|c| c.id() == id);
                match index {
                    Some(index) => done(
                        self.engine
                            .move_chain(id, index.saturating_add_signed(delta)),
                    ),
                    None => Ok(None),
                }
            }
            Action::MoveChainTo(id, index) => done(self.engine.move_chain(id, index)),
            Action::SetInputGain(id, db) => done(self.engine.set_chain_input_gain_db(id, db)),
            Action::SetOutputGain(id, db) => done(self.engine.set_chain_output_gain_db(id, db)),
            Action::SetMute(id, mute) => done(self.engine.set_chain_mute(id, mute)),
            Action::SetChainBypass(id, bypass) => done(self.engine.set_chain_bypass(id, bypass)),
            Action::SetLatencyCompensation(on) => {
                self.engine.set_latency_compensation(on);
                Ok(Some(if on {
                    "Latency compensation on: parallel chains are lined up".to_string()
                } else {
                    "Latency compensation off".to_string()
                }))
            }
            Action::SetChainSafe(id, safe) => done(self.engine.set_chain_snapshot_safe(id, safe)),
            Action::SetChainInput(id, first) => done(self.engine.set_chain_input(id, first)),
            Action::SetChainFeed(into, from, on) => {
                done(self.engine.set_chain_feed(into, from, on))
            }
            Action::SetChainOutput(id, first) => done(self.engine.set_chain_output(id, first)),

            Action::AddPlugin(chain, descriptor) => {
                let added = self.engine.add_plugin(chain, None, &descriptor);
                self.learn_widths();
                match added {
                    // An instrument is silent without MIDI: it plays from
                    // every input until its route is changed.
                    Ok(slot) if descriptor.is_instrument && self.engine.takes_midi(slot) => {
                        let to = MidiDest::Plugin { slot };
                        let _ = self.engine.add_midi_route(MidiSource::AllInputs, to);
                        Ok(Some(format!(
                            "Added {}; it plays from all MIDI inputs (Setup → MIDI routing)",
                            descriptor.name
                        )))
                    }
                    Ok(_) => Ok(Some(format!("Added {}", descriptor.name))),
                    // A width refusal names the plugin itself.
                    Err(err @ EngineError::Width(_)) => Err(err.to_string()),
                    Err(err) => Err(format!("{}: {err}", descriptor.name)),
                }
            }
            Action::RemovePlugin(slot) => {
                self.editors.close(&mut self.engine, slot);
                done(self.engine.remove_plugin(slot))
            }
            Action::MovePlugin(slot, chain, index) => {
                done(self.engine.move_plugin(slot, chain, index))
            }
            Action::CopyPlugin(slot, chain, index) => {
                let name = self.engine.slot(slot).map(|s| s.descriptor().name.clone());
                self.engine
                    .copy_plugin(slot, chain, index)
                    .map(|_| name.map(|name| format!("Copied {name}")))
                    .map_err(|e| e.to_string())
            }
            Action::SetBypass(slot, bypass) => done(self.engine.set_bypass(slot, bypass)),
            Action::SetPluginOff(slot, off) => done(self.engine.set_plugin_off(slot, off)),
            Action::SetPluginMute(slot, mute) => done(self.engine.set_plugin_mute(slot, mute)),
            Action::StartRenamingPlugin(slot, name) => {
                self.state.renaming_plugin = Some((slot, name));
                Ok(None)
            }
            Action::StartReplacingPlugin(slot) => {
                self.state.replacing_plugin = Some(slot);
                self.state.replace_filter.clear();
                Ok(None)
            }
            Action::ShowPluginSnapshots(slot) => {
                self.state.plugin_snapshots = Some(slot);
                Ok(None)
            }
            Action::RenamePlugin(slot, name) => done(self.engine.rename_plugin(slot, name)),
            Action::AddPluginSnapshot(slot) => {
                let name = format!("Snapshot {}", self.engine.plugin_snapshots(slot).len() + 1);
                self.engine
                    .add_plugin_snapshot(slot, name.clone())
                    .map(|_| Some(format!("Stored plugin snapshot “{name}”")))
                    .map_err(|e| e.to_string())
            }
            Action::UpdatePluginSnapshot(slot, id) => self
                .engine
                .update_plugin_snapshot(slot, id)
                .map(|()| Some("Plugin snapshot updated".into()))
                .map_err(|e| e.to_string()),
            Action::RecallPluginSnapshot(slot, id) => {
                let name = self
                    .engine
                    .plugin_snapshots(slot)
                    .iter()
                    .find(|s| s.id == id)
                    .map(|s| s.name.clone())
                    .unwrap_or_default();
                self.engine
                    .recall_plugin_snapshot(slot, id)
                    .map(|()| Some(format!("Recalled plugin snapshot “{name}”")))
                    .map_err(|e| e.to_string())
            }
            Action::RenamePluginSnapshot(slot, id, name) => {
                done(self.engine.rename_plugin_snapshot(slot, id, name))
            }
            Action::DeletePluginSnapshot(slot, id) => {
                done(self.engine.delete_plugin_snapshot(slot, id))
            }
            Action::MovePluginSnapshot(slot, id, index) => {
                done(self.engine.move_plugin_snapshot(slot, id, index))
            }
            Action::AddPluginSnapshotCue(slot, id) => {
                let name = self
                    .engine
                    .plugin_snapshots(slot)
                    .iter()
                    .find(|s| s.id == id)
                    .map(|s| s.name.clone())
                    .unwrap_or_default();
                let plugin = self
                    .engine
                    .slot(slot)
                    .map(|s| s.name().to_string())
                    .unwrap_or_default();
                self.engine
                    .add_plugin_snapshot_cue(format!("{plugin}: {name}"), slot, id);
                Ok(Some(format!("Added a cue recalling “{name}”")))
            }
            Action::CopyPluginSettings(from, to) => {
                let name = self.engine.slot(to).map(|s| s.name().to_string());
                self.engine
                    .copy_plugin_settings(from, to)
                    .map(|()| name.map(|n| format!("Copied the settings to {n}")))
                    .map_err(|e| e.to_string())
            }
            Action::SavePluginSettings(slot) => self.save_plugin_settings(slot),
            Action::LoadPluginSettings(slot) => self.load_plugin_settings(slot),
            Action::ReplacePlugin(slot, plugin) => {
                self.presets.remove(&slot);
                self.editors.close(&mut self.engine, slot);
                self.state.param_windows.retain(|w| w.slot != slot);
                match self.engine.replace_plugin(slot, &plugin) {
                    Ok(warnings) if warnings.is_empty() => {
                        Ok(Some(format!("Replaced it with {}", plugin.name)))
                    }
                    Ok(warnings) => Err(warnings.join(" · ")),
                    Err(err) => Err(err.to_string()),
                }
            }
            Action::LoadFactoryPreset(slot, index) => {
                let name = self
                    .presets
                    .get(&slot)
                    .and_then(|p| p.factory.get(index).cloned());
                self.engine
                    .load_factory_preset(slot, index)
                    .map(|()| name.map(|n| format!("Loaded the preset “{n}”")))
                    .map_err(|e| e.to_string())
            }
            Action::LoadPresetFile(slot, path) => self.load_preset_file(slot, &path),
            Action::OpenPresetFile(slot) => {
                let Some(plugin) = self.engine.slot(slot).map(|s| s.descriptor().clone()) else {
                    return Ok(None);
                };
                let mut dialog = rfd::FileDialog::new();
                if let Some(ext) = olh_plugins::presets::extension(plugin.format) {
                    dialog = dialog.add_filter("Presets", &[ext]);
                }
                if let Some(folder) = olh_plugins::presets::user_folder(&plugin) {
                    if folder.is_dir() {
                        dialog = dialog.set_directory(folder);
                    }
                }
                match dialog.pick_file() {
                    Some(path) => self.load_preset_file(slot, &path),
                    None => Ok(None),
                }
            }
            Action::StartSavingPreset(slot) => {
                self.state.saving_preset = Some((slot, String::new()));
                Ok(None)
            }
            Action::SavePreset(slot, name) => {
                let plugin = self
                    .engine
                    .slot(slot)
                    .map(|s| s.descriptor().clone())
                    .ok_or("That plugin is gone")?;
                let data = self
                    .engine
                    .save_preset_file(slot)
                    .map_err(|e| e.to_string())?;
                let path = olh_plugins::presets::path_for(&plugin, &name)
                    .map_err(|e| format!("Could not save the preset: {e}"))?;
                std::fs::write(&path, data)
                    .map_err(|e| format!("Could not save the preset: {e}"))?;
                self.presets.remove(&slot);
                Ok(Some(format!("Saved the preset to {}", path.display())))
            }
            Action::RefreshPresets(slot) => {
                self.presets.remove(&slot);
                Ok(None)
            }
            Action::SetOsc(enabled, input, output) => {
                self.engine.set_osc_settings(enabled, input, output);
                Ok(None)
            }
            Action::AddOscDestination => {
                let n = self.engine.osc_settings().destinations.len() + 1;
                self.engine
                    .add_osc_destination(format!("Destination {n}"), "127.0.0.1", 53000);
                Ok(None)
            }
            Action::UpdateOscDestination(destination) => {
                self.engine.update_osc_destination(destination);
                Ok(None)
            }
            Action::RemoveOscDestination(id) => {
                self.engine.remove_osc_destination(id);
                Ok(None)
            }
            Action::SetTriggersWhenArmed(list, armed) => {
                done(self.engine.set_triggers_when_armed(list, armed))
            }
            Action::AddController(kind) => {
                let name = format!("{} {}", kind.label(), self.engine.controllers().len() + 1);
                let id = self.engine.add_controller(name, kind);
                self.state.selected_controller = Some(id);
                self.state.selected_control = None;
                Ok(None)
            }
            Action::LoadController => {
                let Some(path) = rfd::FileDialog::new()
                    .add_filter("Controller", &[olh_core::controllers::CONTROLLER_EXTENSION])
                    .pick_file()
                else {
                    return Ok(None);
                };
                let json = std::fs::read_to_string(&path)
                    .map_err(|e| format!("Could not read {}: {e}", path.display()))?;
                let controller = olh_core::controllers::Controller::from_json(&json)
                    .map_err(|e| format!("Not a controller: {e}"))?;
                let name = controller.name.clone();
                let id = self.engine.import_controller(controller);
                self.state.selected_controller = Some(id);
                Ok(Some(format!("Loaded the controller “{name}”")))
            }
            Action::SaveController(id) => {
                let Some(controller) = self.engine.controller(id).cloned() else {
                    return Ok(None);
                };
                let ext = olh_core::controllers::CONTROLLER_EXTENSION;
                let Some(path) = rfd::FileDialog::new()
                    .add_filter("Controller", &[ext])
                    .set_file_name(format!("{}.{ext}", controller.name))
                    .save_file()
                else {
                    return Ok(None);
                };
                let json = controller.to_json().map_err(|e| e.to_string())?;
                std::fs::write(&path, json)
                    .map_err(|e| format!("Could not save the controller: {e}"))?;
                Ok(Some(format!("Saved the controller to {}", path.display())))
            }
            Action::UpdateController(controller) => done(self.engine.update_controller(controller)),
            Action::RemoveController(id) => {
                self.engine.remove_controller(id);
                Ok(None)
            }
            Action::AddControl(controller, kind) => {
                let id = self
                    .engine
                    .add_control(controller, kind)
                    .map_err(|e| e.to_string())?;
                self.state.selected_control = Some(id);
                // Straight away it listens for the hardware.
                self.engine.learn_control(Some(id));
                Ok(Some("Move the control on the hardware".into()))
            }
            Action::LearnControl(control) => {
                self.engine.learn_control(control);
                Ok(control.map(|_| "Move the control on the hardware".to_string()))
            }
            Action::AddControllerMap => {
                let name = format!("Map {}", self.engine.controller_maps().len() + 1);
                let id = self.engine.add_controller_map(name);
                self.engine.activate_controller_map(Some(id));
                Ok(None)
            }
            Action::DuplicateControllerMap(id) => {
                let copy = self
                    .engine
                    .duplicate_controller_map(id)
                    .map_err(|e| e.to_string())?;
                self.engine.activate_controller_map(Some(copy));
                Ok(None)
            }
            Action::RenameControllerMap(id, name) => {
                done(self.engine.rename_controller_map(id, name))
            }
            Action::RemoveControllerMap(id) => {
                self.engine.remove_controller_map(id);
                Ok(None)
            }
            Action::ActivateControllerMap(id) => {
                self.engine.activate_controller_map(id);
                Ok(None)
            }
            Action::AssignControl(map, control, target) => {
                done(self.engine.assign_control(map, control, target))
            }
            Action::UpdateAssignment(map, index, assignment) => {
                done(self.engine.update_assignment(map, index, assignment))
            }
            Action::RemoveAssignment(map, index) => done(self.engine.remove_assignment(map, index)),
            Action::CopyAssignment(map, index) => self
                .engine
                .copy_assignment_to_same_kind(map, index)
                .map(|n| {
                    Some(match n {
                        0 => "There is no other plugin of that kind".to_string(),
                        1 => "It drives 1 more plugin".to_string(),
                        n => format!("It drives {n} more plugins"),
                    })
                })
                .map_err(|e| e.to_string()),
            Action::SetTouchTurn(control) => {
                self.engine.set_touch_and_turn(control);
                Ok(None)
            }
            Action::SetQuickAssign(on) => {
                self.engine.set_quick_assign(on);
                Ok(Some(if on {
                    "Quick Assign: move a control in a plugin and one on the hardware together"
                        .into()
                } else {
                    "Quick Assign off".into()
                }))
            }
            Action::SetAgentControl(on) => {
                self.settings.agent_control = on;
                self.settings.save();
                self.agents.set_enabled(on);
                match (&self.agents.problem, self.agents.socket()) {
                    (Some(problem), _) => Err(format!("Agent control: {problem}")),
                    (None, Some(path)) => Ok(Some(format!(
                        "Agents and scripts on this computer can control the show ({})",
                        path.display()
                    ))),
                    (None, None) => Ok(Some("Agent control off".into())),
                }
            }
            Action::SetSettingsAcrossKinds(allow) => {
                self.engine.set_allow_settings_across_kinds(allow);
                self.settings.settings_across_kinds = allow;
                self.settings.save();
                Ok(None)
            }
            Action::SetSlotMidiMute(slot, mute) => done(self.engine.set_slot_midi_mute(slot, mute)),
            Action::SetChainMidiMute(chain, mute) => {
                done(self.engine.set_chain_midi_mute(chain, mute))
            }
            Action::SetSlotSafe(slot, safe) => done(self.engine.set_slot_snapshot_safe(slot, safe)),
            Action::RestartPlugin(slot) => done(self.engine.restart_plugin(slot)),
            Action::SetSidechain(slot, source) => done(self.engine.set_sidechain(slot, source)),
            Action::OpenEditor(slot) => {
                self.state.selected_slot = Some(slot);
                self.open_editor(slot);
                Ok(None)
            }
            Action::OpenParams(slot) => {
                self.open_params(slot);
                Ok(None)
            }
            Action::TakeThumbnail(slot) => {
                if self.editors.take_picture(slot) {
                    Ok(Some("Taking a picture of the editor".into()))
                } else {
                    Err("Open the plugin's editor to take a picture of it".into())
                }
            }
            Action::RemoveThumbnail(slot) => {
                if let Some(slot) = self.engine.slot(slot) {
                    self.thumbnails.remove(&thumbnail_key(slot.descriptor()));
                }
                Ok(None)
            }

            Action::CaptureSnapshot(name) => {
                let id = self.engine.capture_snapshot(name.clone());
                self.state.selected_snapshot = Some(id);
                Ok(Some(format!("Stored snapshot “{name}”")))
            }
            Action::UpdateSnapshot(id) => {
                let name = self.engine.snapshot(id).map(|s| s.name.clone());
                self.engine
                    .update_snapshot(id)
                    .map(|()| Some(format!("Updated snapshot “{}”", name.unwrap_or_default())))
                    .map_err(|e| e.to_string())
            }
            Action::RecallSnapshot(id) => {
                let name = self
                    .engine
                    .snapshots()
                    .iter()
                    .find(|s| s.id == id)
                    .map(|s| s.name.clone())
                    .unwrap_or_default();
                self.engine
                    .recall_snapshot(id)
                    .map(|()| Some(format!("Recalled “{name}”")))
                    .map_err(|e| e.to_string())
            }
            Action::RenameSnapshot(id, name) => done(self.engine.rename_snapshot(id, name)),
            Action::DeleteSnapshot(id) => done(self.engine.delete_snapshot(id)),
            Action::SetRecallMode(mode) => {
                self.engine.set_recall_mode(mode);
                Ok(None)
            }
            Action::RecallNextSnapshot | Action::RecallPreviousSnapshot => {
                let recalled = if matches!(action, Action::RecallNextSnapshot) {
                    self.engine.recall_next_snapshot()
                } else {
                    self.engine.recall_previous_snapshot()
                };
                Ok(recalled.and_then(|id| {
                    self.state.selected_snapshot = Some(id);
                    self.engine
                        .snapshot(id)
                        .map(|s| format!("Recalled snapshot “{}”", s.name))
                }))
            }
            Action::UpdateChosenSnapshot => match self.snapshot_to_update() {
                Some(id) => self.perform(Action::UpdateSnapshot(id)),
                None => Ok(Some("Select or recall a snapshot to update it".to_string())),
            },
            Action::SetSnapshotFilter(id, filter) => {
                done(self.engine.set_snapshot_filter(id, filter))
            }
            Action::SetDefaultSnapshotFilter(filter) => {
                self.engine.set_default_snapshot_filter(filter);
                Ok(Some("New snapshots start with this filter".into()))
            }
            Action::SetSnapshotOptions(options) => {
                self.engine.set_snapshot_options(options);
                Ok(None)
            }
            Action::MoveSnapshot(id, folder, index) => {
                done(self.engine.move_snapshot(id, folder, index))
            }
            Action::MoveSnapshotFolder(id, index) => {
                done(self.engine.move_snapshot_folder(id, index))
            }
            Action::AddSnapshotFolder(snapshot) => {
                let name = format!("Folder {}", self.engine.snapshot_folders().len() + 1);
                let folder = self.engine.add_snapshot_folder(name.clone());
                if let Some(id) = snapshot {
                    let _ = self.engine.move_snapshot(id, Some(folder), 0);
                }
                // Named straight away.
                self.state.renaming_folder = Some((folder, name));
                Ok(None)
            }
            Action::RenameSnapshotFolder(id, name) => {
                done(self.engine.rename_snapshot_folder(id, name))
            }
            Action::SetSnapshotFolderCollapsed(id, collapsed) => {
                done(self.engine.set_snapshot_folder_collapsed(id, collapsed))
            }
            Action::RemoveSnapshotFolder(id) => done(self.engine.remove_snapshot_folder(id)),

            Action::AddCue(name, snapshot) => {
                self.engine.add_snapshot_cue(name, snapshot);
                Ok(None)
            }
            Action::RemoveCue(id) => done(self.engine.remove_cue(id)),
            Action::MoveCue(id, list, parent, index) => {
                done(self.engine.move_cue(id, list, parent, index))
            }
            Action::CopyCue(id, list, parent, index) => {
                let copy = self.engine.copy_cue(id, list, parent, index);
                copy.map(|copy| {
                    self.state.selected_cue = Some(copy);
                    None
                })
                .map_err(|e| e.to_string())
            }
            Action::GoCue(id) => done(self.engine.fire_cue(id)),
            Action::NextCue => done(self.engine.go()),
            Action::PreviousCue => done(self.engine.go_back()),
            Action::SetNextCue(id) => done(self.engine.set_next_cue(id)),
            Action::StepCue(by) => {
                self.engine.step_cue(by);
                Ok(None)
            }
            Action::GoToTop => {
                self.engine.go_to_top();
                Ok(None)
            }
            Action::StopAllCues => {
                self.engine.stop_all_cues();
                Ok(Some("Stopped all cues".to_string()))
            }
            Action::ShowCueLists(cue) => {
                self.state.show_cue_lists = true;
                if cue.is_some() {
                    self.state.selected_cue = cue;
                }
                Ok(None)
            }
            Action::AddCueList => {
                let number = self.engine.cue_lists().len() + 1;
                let id = self.engine.add_cue_list(format!("List {number}"));
                self.state.selected_cue_list = Some(id);
                self.state.selected_cue = None;
                Ok(None)
            }
            Action::RenameCueList(id, name) => done(self.engine.rename_cue_list(id, name)),
            Action::SetCueListNumber(id, number) => {
                done(self.engine.set_cue_list_number(id, number))
            }
            Action::RemoveCueList(id) => done(self.engine.remove_cue_list(id)),
            Action::ArmCueList(id) => done(self.engine.arm_cue_list(id)),
            Action::NewCue(list, kind) => self.new_cue(list, kind),
            Action::UpdateCue(cue) => done(self.engine.update_cue(cue)),

            Action::SetTempo(bpm) => {
                self.engine.set_tempo(bpm);
                Ok(None)
            }
            Action::TapTempo => {
                self.engine.tap_tempo();
                Ok(None)
            }
            Action::TogglePlay => {
                self.engine.toggle_transport();
                Ok(None)
            }
            Action::ReturnToZero => {
                self.engine.return_to_zero();
                Ok(None)
            }
            Action::SetTimeSignature(signature) => {
                self.engine.set_time_signature(signature);
                Ok(None)
            }
            Action::SetMidiClock(settings) => {
                self.engine.set_midi_clock(settings);
                Ok(None)
            }
            Action::SetTapSettings(settings) => {
                self.engine.set_tap_settings(settings);
                Ok(None)
            }

            Action::Learn(target) => {
                self.engine.start_midi_learn(target);
                Ok(None)
            }
            Action::CancelLearn => {
                self.engine.cancel_midi_learn();
                Ok(None)
            }
            Action::RemoveMapping(target) => {
                self.engine.remove_mapping(target);
                Ok(None)
            }
            Action::SetMappingTransform(target, transform) => {
                self.engine
                    .set_mapping_transform(target, transform)
                    .map_err(|e| e.to_string())?;
                Ok(None)
            }

            Action::ShowMidiRouting(slot) => {
                self.state.show_midi_routing = true;
                let Some(slot) = slot else {
                    return Ok(None);
                };
                let first = self
                    .engine
                    .midi_routes()
                    .iter()
                    .find(|r| r.to.slot() == Some(slot))
                    .map(|r| r.id);
                match first {
                    Some(id) => {
                        self.select_midi_route(id);
                        Ok(None)
                    }
                    None => self.add_midi_route(MidiSource::AllInputs, MidiDest::Plugin { slot }),
                }
            }
            Action::AddMidiRoute(from, to) => self.add_midi_route(from, to),
            Action::UpdateMidiRoute(route) => done(self.engine.update_midi_route(route)),
            Action::RemoveMidiRoute(id) => done(self.engine.remove_midi_route(id)),
            Action::MoveMidiRoute(id, index) => done(self.engine.move_midi_route(id, index)),
            Action::LearnKey(learn) => {
                self.state.key_learn = learn;
                Ok(None)
            }
            Action::StopAllNotes => {
                self.engine.stop_all_notes();
                Ok(Some("Stopped all notes".to_string()))
            }
            Action::SetMidiPortLabel(port, label) => {
                self.engine.set_midi_port_label(&port, &label);
                Ok(None)
            }
            Action::MoveMidiPort(from, to) => match self.engine.move_midi_port(&from, &to) {
                0 => Err(format!("No route could move from {from} to {to}")),
                1 => Ok(Some(format!("Moved 1 route from {from} to {to}"))),
                n => Ok(Some(format!("Moved {n} routes from {from} to {to}"))),
            },

            Action::ToggleRoute(from, to) => {
                if self.engine.has_route(from, to) {
                    self.engine.remove_route(from, to);
                    Ok(None)
                } else {
                    done(self.engine.add_route(Route::new(from, to)))
                }
            }
            Action::ApplyAudioSettings(request) => {
                let (engine, mut host) = self.host();
                host.apply_audio(engine, request)
                    .map(|()| Some("Audio restarted".into()))
            }
            Action::RefreshDevices => {
                self.audio.refresh_devices();
                Ok(None)
            }
            Action::RescanPlugins => {
                if self.rescan.is_some() {
                    return Ok(None);
                }
                // New plugins are loaded in scanner processes, never here;
                // the rescan reports back as it goes (see `poll_rescan`).
                let (_, mut host) = self.host();
                host.rescan_plugins()
                    .map(|_| Some("Rescanning the plugins…".into()))
            }
            Action::ToggleTimeline => {
                self.state.show_timeline = !self.state.show_timeline;
                Ok(None)
            }
            Action::ClearLoadHistory => {
                self.engine.clear_load_history();
                Ok(Some("CPU timeline cleared".into()))
            }
            Action::ExportLoadHistory => self.export_load_history(),
            Action::ShowLog => {
                let path = crate::logging::file().ok_or("There is no log file")?;
                reveal(&path).map_err(|e| format!("Could not show {}: {e}", path.display()))?;
                Ok(None)
            }
            Action::ResetDropouts => {
                self.dropouts = 0;
                self.dropouts_since = epoch_now();
                Ok(Some(
                    "Dropout counter reset; the CPU timeline keeps its marks".into(),
                ))
            }
            Action::ShowIssues => {
                self.state.show_issues = true;
                self.state.issue_focus = Some(0);
                self.state.panels.raise("issues");
                Ok(None)
            }
            Action::DismissSessionNotes => {
                self.session_notes.clear();
                Ok(None)
            }
            Action::ShowLastDropout => {
                self.state.show_timeline = true;
                let history = self.engine.load_history();
                let latest = history
                    .markers()
                    .filter(|m| m.kind == MarkerKind::Dropout)
                    .map(|m| m.time)
                    .last();
                let timeline = &mut self.state.timeline;
                match latest {
                    Some(time) => {
                        timeline.all = false;
                        timeline.end =
                            ui::timeline::view_end_at(time, timeline.span, history.now());
                        Ok(Some(format!(
                            "Latest dropout: {}",
                            ui::timeline::clock(time, true)
                        )))
                    }
                    None => Ok(Some("No dropout on the CPU timeline".into())),
                }
            }
        }
    }

    /// Follow a running rescan, and take its result when it is done.
    fn poll_rescan(&mut self) {
        let Some(rescan) = &mut self.rescan else {
            return;
        };
        self.state.rescan = Some(rescan.progress().clone());
        if !rescan.is_finished() {
            return;
        }
        let report = self.rescan.take().map(Rescan::wait).unwrap_or_default();
        self.state.rescan = None;
        self.plugins = report.plugins;
        self.learn_widths();
        let mut message = format!("Rescan done: {} plugins", self.plugins.len());
        match report.failed.as_slice() {
            [] => self.info(message),
            [(name, reason)] => {
                message.push_str(&format!(" · {name} could not be loaded: {reason}"));
                self.error(message);
            }
            failed => {
                let names: Vec<&str> = failed.iter().map(|(name, _)| name.as_str()).collect();
                let shown = names.iter().take(3).copied().collect::<Vec<_>>().join(", ");
                let more = names.len().saturating_sub(3);
                message.push_str(&format!(
                    " · {} could not be loaded: {shown}{} (Setup → Show log file)",
                    names.len(),
                    if more > 0 {
                        format!(" and {more} more")
                    } else {
                        String::new()
                    }
                ));
                self.error(message);
            }
        }
    }

    fn save_as(&mut self) -> Result<Option<String>, String> {
        let suggested = if self.engine.name().is_empty() {
            "Untitled".to_string()
        } else {
            self.engine.name().to_string()
        };
        let picked = Self::session_dialog()
            .set_file_name(format!("{suggested}.{SESSION_EXTENSION}"))
            .save_file();
        if let Some(mut path) = picked {
            if path.extension().is_none() {
                path.set_extension(SESSION_EXTENSION);
            }
            self.save_session(&path);
        }
        Ok(None)
    }

    /// Open the plugin's own editor, or the generic parameter window if it
    /// has none (or this platform cannot host it).
    fn open_editor(&mut self, slot: SlotId) {
        let (engine, mut host) = self.host();
        if let Err(err) = host.open_editor(engine, slot) {
            self.error(err);
        }
    }

    fn open_params(&mut self, slot: SlotId) {
        let (engine, mut host) = self.host();
        if let Err(err) = host.open_params(engine, slot) {
            self.error(err);
        }
    }

    // --- per-frame work -----------------------------------------------------

    fn handle_engine_events(&mut self) {
        for event in self.engine.idle() {
            self.editors.handle_event(&mut self.engine, &event);
            match event {
                EngineEvent::Error(message) => self.error(message),
                EngineEvent::MidiLearned { mapping } => {
                    let target = windows::target_label(mapping.target, &self.engine);
                    self.info(format!("{} now controls {target}", mapping.trigger.label()));
                }
                EngineEvent::ControlLearned { control } => {
                    if let Some((controller, control)) = self.engine.control(control) {
                        let source = control
                            .source
                            .as_ref()
                            .map(|s| s.describe())
                            .unwrap_or_default();
                        self.info(format!(
                            "{} · {} is {source}",
                            control.name, controller.name
                        ));
                    }
                }
                EngineEvent::QuickAssigned { control, target } => {
                    let target = windows::target_label(target, &self.engine);
                    if let Some((_, control)) = self.engine.control(control) {
                        self.info(format!("Quick Assign: {} drives {target}", control.name));
                    }
                }
                EngineEvent::ParamsChanged { slot } | EngineEvent::PluginRestarted { slot } => {
                    // Parameter lists can change with a preset or a restart.
                    if let Some(index) =
                        self.state.param_windows.iter().position(|w| w.slot == slot)
                    {
                        if let Ok(params) = self.engine.params(slot) {
                            self.state.param_windows[index].params = params;
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// Open the native editors of the first few Audio Units.
    fn open_first_editors(&mut self) {
        let slots: Vec<SlotId> = self
            .engine
            .chains()
            .iter()
            .flat_map(|c| c.slots())
            .filter(|s| s.is_loaded() && s.descriptor().format == PluginFormat::AudioUnit)
            .map(|s| s.id())
            .take(3)
            .collect();
        for slot in slots {
            self.open_editor(slot);
        }
    }

    /// Put dropouts the audio device reported on the CPU timeline.
    fn mark_dropouts(&mut self) {
        let reported = self.audio.xruns();
        if reported > self.marked_dropouts {
            let new = reported - self.marked_dropouts;
            let label = if new == 1 {
                "Dropout".to_string()
            } else {
                format!("{new} dropouts")
            };
            self.engine.mark_load(MarkerKind::Dropout, label);
            self.dropouts += new;
        }
        // A restarted stream counts from zero again.
        self.marked_dropouts = reported;
    }

    /// Save the CPU timeline as a CSV file.
    fn export_load_history(&mut self) -> Result<Option<String>, String> {
        let history = self.engine.load_history();
        if history.is_empty() {
            return Err("Nothing has been recorded yet".into());
        }
        let name = format!("cpu-{}.csv", chrono::Local::now().format("%Y-%m-%d-%H%M"));
        let Some(path) = rfd::FileDialog::new()
            .add_filter("CSV", &["csv"])
            .set_file_name(name)
            .save_file()
        else {
            return Ok(None);
        };
        let (engine, mut host) = self.host();
        host.export_load_history(engine, &path).map(Some)
    }

    /// Carry out what agents and scripts have sent, as if done here.
    fn serve_agents(&mut self) {
        #[cfg(unix)]
        while let Some(request) = self.agents.next() {
            use olh_core::control::{self, Command};
            let command = match control::parse(request.command.clone()) {
                Ok(command) => command,
                Err(err) => {
                    request.answer(Err(err));
                    continue;
                }
            };
            if let Command::Screenshot { path } = &command {
                // Taken once windows just opened have finished fading in,
                // and answered when it has been drawn.
                let path = crate::agent::screenshot_path(path.as_ref().map(PathBuf::from));
                self.agents
                    .screenshots
                    .push(crate::agent::PendingScreenshot {
                        at: Instant::now() + crate::agent::SCREENSHOT_SETTLE,
                        path,
                        request: Some(request),
                        taking: None,
                    });
                continue;
            }
            let reads = command.reads();
            let name = command.name();
            let result = {
                let (engine, mut host) = self.host();
                control::execute(engine, &mut host, command)
            };
            // The person at the computer sees what an agent did.
            if !reads {
                match &result {
                    Ok(reply) => {
                        let text = reply
                            .get("message")
                            .and_then(serde_json::Value::as_str)
                            .map_or_else(|| name.replace('_', " "), str::to_string);
                        self.info(format!("Agent: {text}"));
                    }
                    Err(err) => self.error(format!("Agent: {err}")),
                }
            }
            request.answer(result);
        }
    }

    /// What commands asked of the window: pictures of it once the interface
    /// has settled, and quitting.
    fn window_requests(&mut self, window: &mut Window) {
        for request in std::mem::take(&mut self.ui_requests) {
            match request {
                UiRequest::Screenshot(path) => {
                    self.agents
                        .screenshots
                        .push(crate::agent::PendingScreenshot {
                            at: Instant::now() + crate::agent::SCREENSHOT_SETTLE,
                            path,
                            #[cfg(unix)]
                            request: None,
                            taking: None,
                        });
                }
                // Asked for by the app itself, an agent that has dealt with
                // unsaved changes, or the launch check: no question.
                UiRequest::Quit => {
                    self.quit_allowed = true;
                    window.remove_window();
                }
                UiRequest::ToggleFullscreen => window.toggle_fullscreen(),
            }
        }
        let now = Instant::now();
        let mut waiting = Vec::new();
        for mut shot in std::mem::take(&mut self.agents.screenshots) {
            if shot.at > now {
                waiting.push(shot);
                continue;
            }
            let taking = match shot.taking.as_mut() {
                Some(taking) => taking,
                None => match crate::screenshot::start(window) {
                    Ok(taking) => shot.taking.insert(taking),
                    Err(err) => {
                        Self::answer_screenshot(shot, Err(err));
                        continue;
                    }
                },
            };
            match taking.take() {
                Some(picture) => {
                    let result = picture.and_then(|picture| {
                        crate::agent::write_png(&picture, &shot.path)
                            .map(|()| serde_json::json!({ "path": shot.path }))
                    });
                    Self::answer_screenshot(shot, result);
                }
                None => waiting.push(shot),
            }
        }
        self.agents.screenshots = waiting;
    }

    fn answer_screenshot(
        shot: crate::agent::PendingScreenshot,
        result: Result<serde_json::Value, String>,
    ) {
        if let Err(err) = &result {
            log::warn!("picture of the window: {err}");
        }
        #[cfg(unix)]
        if let Some(request) = shot.request {
            request.answer(result);
        }
        #[cfg(not(unix))]
        let _ = (shot, result);
    }

    /// Things that only need doing about once a second.
    fn slow_poll(&mut self) {
        self.gather_presets();
        if self.state.show_controllers {
            self.gather_param_names();
        }
        if self.state.show_osc {
            self.local_addresses = olh_audio::osc::local_addresses();
        }
        self.midi.refresh();
        self.midi_out.refresh();
        if let Some(reason) = self.audio.failure() {
            // Reopen with the same request: if the device is really gone the
            // engine carries on without one instead of going silent.
            let request = self.audio.request().clone();
            self.audio.refresh_devices();
            match self.audio.start(&mut self.engine, request) {
                Ok(()) => self.error(format!("{reason}; audio restarted")),
                Err(err) => self.error(format!("{reason}; {err} — running without a device")),
            }
        }
    }

    fn build_views(&mut self, dt: f32) -> Vec<ChainView> {
        let mut views = Vec::with_capacity(self.engine.chains().len());
        let timing = self.engine.timing();
        let name_of = |id: ChainId| {
            self.engine
                .chain(id)
                .map_or_else(String::new, |c| c.name().to_string())
        };
        for chain in self.engine.chains() {
            let id = chain.id();
            let mut delayed_into: Vec<(String, u32)> = Vec::new();
            for route in self.engine.routes() {
                if !matches!(route.from, Source::Chain { chain, .. } if chain == id) {
                    continue;
                }
                let delay = timing.route_delay(route.from, route.to);
                let into = match route.to {
                    Dest::Chain { chain, .. } => name_of(chain),
                    Dest::Hardware { channel } => format!("Out {}", channel + 1),
                    Dest::Sidechain { slot, .. } => self
                        .engine
                        .slot(slot)
                        .map_or_else(String::new, |s| format!("{} key", s.descriptor().name)),
                };
                if delay > 0 && !delayed_into.iter().any(|(name, _)| *name == into) {
                    delayed_into.push((into, delay));
                }
            }
            if let Some(meters) = self.engine.take_meters(id) {
                self.state.meters.entry(id).or_default().update(&meters, dt);
            }
            views.push(ChainView {
                id,
                name: chain.name().to_string(),
                color: chain.color(),
                channels: chain.channels(),
                input_channels: chain.input_channels(),
                stereo_from: chain.stereo_from(),
                input_gain_db: chain.input_gain_db(),
                output_gain_db: chain.output_gain_db(),
                key_sources: self
                    .engine
                    .chains()
                    .iter()
                    .map(|other| other.id())
                    .filter(|other| self.engine.can_key(id, *other))
                    .collect(),
                fed_by: self.engine.chain_feeds(id),
                timing: timing.chain(id),
                input_delay: timing.input_delay(id),
                delayed_into,
                mute: chain.mute(),
                bypass: chain.bypass(),
                snapshot_safe: chain.snapshot_safe(),
                pinned: self.engine.pinned_chain() == Some(chain.id()),
                midi_mute: chain.midi_mute(),
                input: self.engine.chain_input(id),
                output: self.engine.chain_output(id),
                latency: chain.latency(),
                slots: chain
                    .slots()
                    .iter()
                    .map(|slot| SlotView {
                        id: slot.id(),
                        name: slot.name().to_string(),
                        plugin: slot.descriptor().name.clone(),
                        kind: slot.descriptor().id.clone(),
                        off: slot.off(),
                        mute: slot.mute(),
                        snapshots: slot
                            .plugin_snapshots()
                            .iter()
                            .map(|s| (s.id, s.name.clone()))
                            .collect(),
                        active_snapshot: slot.active_snapshot(),
                        presets: self.presets.get(&slot.id()).cloned(),
                        vendor: slot.descriptor().vendor.clone(),
                        format: slot.descriptor().format,
                        bypass: slot.bypass(),
                        snapshot_safe: slot.snapshot_safe(),
                        loaded: slot.is_loaded(),
                        active: slot.is_active(),
                        restarting: slot.is_restarting(),
                        error: slot.error().map(str::to_string),
                        latency: slot.latency(),
                        editor_open: self.editors.is_open(slot.id())
                            || self.state.param_windows.iter().any(|w| w.slot == slot.id()),
                        sidechain_inputs: slot.sidechain_inputs(),
                        sidechain: self.engine.sidechain(slot.id()),
                        channels: chain.channels(),
                        chain_bypass: chain.bypass(),
                        widths: slot.widths(),
                        widens: slot.widens(),
                        takes_midi: self.engine.takes_midi(slot.id()),
                        is_instrument: slot.descriptor().is_instrument,
                        midi_routes: self
                            .engine
                            .midi_routes()
                            .iter()
                            .filter(|r| r.to.slot() == Some(slot.id()))
                            .count(),
                        midi_mute: slot.midi_mute(),
                        midi_muted: self.engine.midi_muted(slot.id()),
                        thumbnail: if self.state.show_thumbnails {
                            self.thumbnails.get(&thumbnail_key(slot.descriptor()))
                        } else {
                            None
                        },
                        native_editor: self.editors.is_open(slot.id()),
                    })
                    .collect(),
            });
        }
        views
    }

    /// Add a cue of a kind, with what it acts on filled in, where the Cue
    /// lists window's choice says: into the chosen group, after the chosen
    /// cue, or at the end; a cue that is not a group, at the top of a list,
    /// goes into a group of its own.
    fn new_cue(&mut self, list: CueListId, kind: NewCue) -> Result<Option<String>, String> {
        let first_chain = self.engine.chains().first().map(|c| c.id());
        let need_chain = || first_chain.ok_or("Add a chain first: this cue acts on one");
        let action = match kind {
            NewCue::Group => CueAction::Group {
                mode: GroupMode::FireAll,
                cues: Vec::new(),
            },
            NewCue::Snapshot => CueAction::Snapshot {
                snapshot: self.engine.last_recalled_snapshot().or(self
                    .engine
                    .snapshots()
                    .first()
                    .map(|s| s.id)),
            },
            NewCue::Gain => CueAction::Gain {
                chain: need_chain()?,
                input_gain_db: None,
                output_gain_db: Some(0.0),
                mute: None,
            },
            NewCue::State => CueAction::State {
                target: CueTarget::Chain {
                    chain: need_chain()?,
                },
                bypass: None,
                off: None,
                mute: None,
                midi_mute: None,
            },
            NewCue::ControllerMap => CueAction::ControllerMap {
                map: self.engine.active_controller_map().or(self
                    .engine
                    .controller_maps()
                    .first()
                    .map(|m| m.id)),
            },
            NewCue::SendOsc => CueAction::SendOsc {
                destination: self
                    .engine
                    .osc_settings()
                    .destinations
                    .first()
                    .map(|d| d.id),
                message: "/go".into(),
            },
            NewCue::PluginSnapshot => {
                // The first plugin that has snapshots, or else the first.
                let slots: Vec<&olh_core::Slot> = self
                    .engine
                    .chains()
                    .iter()
                    .flat_map(|c| c.slots())
                    .collect();
                let slot = slots
                    .iter()
                    .find(|s| !s.plugin_snapshots().is_empty())
                    .or(slots.first())
                    .ok_or("Add a plugin first: this cue recalls one of its snapshots")?;
                CueAction::PluginSnapshot {
                    slot: slot.id(),
                    snapshot: slot
                        .active_snapshot()
                        .or(slot.plugin_snapshots().first().map(|s| s.id)),
                    params: None,
                }
            }
            NewCue::MidiMute => CueAction::MidiMute {
                targets: Vec::new(),
            },
            NewCue::MidiRoutes => CueAction::MidiRoutes { routes: Vec::new() },
            NewCue::Tempo => CueAction::Tempo {
                bpm: self.engine.tempo(),
                time_signature: None,
            },
            NewCue::AudioRoute => CueAction::AudioRoute {
                chain: need_chain()?,
                input: PatchChange::Unchanged,
                output: PatchChange::Unchanged,
            },
            NewCue::SendMidi => CueAction::SendMidi {
                port: self
                    .midi_out
                    .port_names()
                    .into_iter()
                    .next()
                    .unwrap_or_default(),
                messages: String::new(),
            },
            NewCue::Note => CueAction::Note,
        };
        let name = if kind == NewCue::Note { "Note" } else { "" };
        let cue = Cue::new(CueId(0), name, action);

        let cues = self
            .engine
            .cue_list(list)
            .map(|l| l.cues.clone())
            .unwrap_or_default();
        let chosen = self
            .state
            .selected_cue
            .filter(|id| olh_core::cues::find(&cues, *id).is_some());
        let (parent, index) = match chosen {
            Some(id) if olh_core::cues::find(&cues, id).is_some_and(|c| c.action.is_group()) => {
                (Some(id), None)
            }
            Some(id) => match olh_core::cues::position(&cues, id) {
                Some((parent, index)) => (parent, Some(index + 1)),
                None => (None, None),
            },
            None => (None, None),
        };
        let added = if parent.is_none() && kind != NewCue::Group {
            let group = Cue::new(
                CueId(0),
                "",
                CueAction::Group {
                    mode: GroupMode::FireAll,
                    cues: Vec::new(),
                },
            );
            let group = self
                .engine
                .add_cue(list, None, index, group)
                .map_err(|e| e.to_string())?;
            self.engine.add_cue(list, Some(group), None, cue)
        } else {
            self.engine.add_cue(list, parent, index, cue)
        };
        let id = added.map_err(|e| e.to_string())?;
        self.state.selected_cue = Some(id);
        Ok(None)
    }

    fn cue_info<'a>(&'a self, outputs: &'a [String]) -> CueInfo<'a> {
        cue_info(&self.engine, outputs, &[])
    }

    /// The parameters of the plugin the chosen cue recalls a snapshot of,
    /// asked of the plugin once and kept while the same plugin is chosen.
    fn cue_params(&mut self) -> Vec<(u32, String)> {
        let slot = self
            .state
            .selected_cue
            .and_then(|id| self.engine.cue(id))
            .and_then(|(_, cue)| match cue.action {
                CueAction::PluginSnapshot { slot, .. } => Some(slot),
                _ => None,
            });
        let Some(slot) = slot else {
            self.cue_params = None;
            return Vec::new();
        };
        if let Some((cached, params)) = &self.cue_params {
            if *cached == slot {
                return params.clone();
            }
        }
        let params: Vec<(u32, String)> = self
            .engine
            .params(slot)
            .map(|params| {
                params
                    .into_iter()
                    .filter(|p| p.is_recallable())
                    .map(|p| (p.id, p.name))
                    .collect()
            })
            .unwrap_or_default();
        self.cue_params = Some((slot, params.clone()));
        params
    }

    /// Take in what OSC controllers sent, and tell them what changed.
    fn run_osc(&mut self) {
        // Looked at every frame; nothing needs waking.
        self.osc.sync(&self.engine, None);
        for event in self.osc.poll(&mut self.engine) {
            match event {
                olh_audio::osc_control::OscEvent::App(command) => self.osc_command(&command),
                olh_audio::osc_control::OscEvent::Status(text) => self.info(text),
                olh_audio::osc_control::OscEvent::Error(text) => self.error(text),
            }
        }
        for failure in self.osc.send(&mut self.engine) {
            self.error(failure);
        }
    }

    /// Every plugin, chain by chain, in order.
    fn all_slots(&self) -> Vec<SlotId> {
        self.engine
            .chains()
            .iter()
            .flat_map(|c| c.slots().iter().map(|s| s.id()))
            .collect()
    }

    /// An application command from OSC, as LiveProfessor names it after
    /// `/Command/`, in lower case.
    fn osc_command(&mut self, command: &str) {
        let selected = self
            .state
            .selected_slot
            .filter(|id| self.engine.slot(*id).is_some());
        let slot = selected.and_then(|id| self.engine.slot(id));
        let action = match command {
            "project/newproject" | "project/closeproject" => Some(Action::NewSession),
            "project/openproject" => Some(Action::OpenSession),
            "project/saveproject" => Some(Action::SaveSession),
            "project/saveas" => Some(Action::SaveSessionAs),
            "application/quit" | "general/exit" => Some(Action::Quit),
            "chains/addnewchain" => Some(Action::AddChain(olh_core::layout::Shape::even(2))),
            "options/audio&midioptions" => {
                self.state.show_audio_settings = true;
                None
            }
            "options/projectoptions" => {
                self.state.show_osc = true;
                None
            }
            "view/cuelistpanel" | "viewmodes/livecuelist" => Some(Action::ShowCueLists(None)),
            "view/pluginaudiorouting" | "viewmodes/patchview" => {
                self.state.show_routing = true;
                None
            }
            "view/pluginmidipanel" => Some(Action::ShowMidiRouting(selected)),
            "view/pluginsnapshotpanel" => selected.map(Action::ShowPluginSnapshots),
            "view/fullscreen" => {
                self.ui_requests.push(UiRequest::ToggleFullscreen);
                None
            }
            "selectedplugin/enableprocessingonselectedplugin" => {
                slot.map(|s| Action::SetPluginOff(s.id(), !s.off()))
            }
            "selectedplugin/enablebypassonselectedplugin" => {
                slot.map(|s| Action::SetBypass(s.id(), !s.bypass()))
            }
            "selectedplugin/enableaudiomuteonselectedplugin" => {
                slot.map(|s| Action::SetPluginMute(s.id(), !s.mute()))
            }
            "selectedplugin/enablemidimuteonselectedplugin" => {
                slot.map(|s| Action::SetSlotMidiMute(s.id(), !s.midi_mute()))
            }
            "selectedplugin/enableiso-modeonselectedplugin" => {
                slot.map(|s| Action::SetSlotSafe(s.id(), !s.snapshot_safe()))
            }
            "selectedplugin/createnewpluginsnapshot" => selected.map(Action::AddPluginSnapshot),
            "selectedplugin/updateactivesnapshot" => slot.and_then(|s| {
                s.active_snapshot()
                    .map(|id| Action::UpdatePluginSnapshot(s.id(), id))
            }),
            "selectedplugin/renameactivesnapshot" => {
                if let Some(s) = slot {
                    let active = s
                        .active_snapshot()
                        .and_then(|id| s.plugin_snapshots().iter().find(|p| p.id == id).cloned());
                    if let Some(active) = active {
                        self.state.renaming_plugin_snapshot = Some((active.id, active.name));
                    }
                    self.state.plugin_snapshots = Some(s.id());
                }
                None
            }
            "selectedplugin/duplicateselectedplugin" => selected.and_then(|id| {
                let chain = self.engine.chain_of(id)?;
                let index = self
                    .engine
                    .chain(chain)?
                    .slots()
                    .iter()
                    .position(|s| s.id() == id)?;
                Some(Action::CopyPlugin(id, chain, index + 1))
            }),
            "selectedplugin/removeselectedplugin" => selected.map(Action::RemovePlugin),
            "pluginwindows/showhideselectedplugin" => match selected {
                Some(id) if self.editors.is_open(id) => {
                    self.editors.close(&mut self.engine, id);
                    None
                }
                Some(id) => Some(Action::OpenEditor(id)),
                None => None,
            },
            "pluginwindows/togglepluginwindows" => {
                self.editors.close_all(&mut self.engine);
                None
            }
            "pluginwindows/selectnextplugin" | "pluginwindows/selectpreviousplugin" => {
                let slots = self.all_slots();
                let at = selected.and_then(|id| slots.iter().position(|s| *s == id));
                let next = match (at, command.ends_with("nextplugin")) {
                    (Some(i), true) => slots.get(i + 1).or(slots.last()),
                    (Some(i), false) => slots.get(i.saturating_sub(1)),
                    (None, _) => slots.first(),
                };
                self.state.selected_slot = next.copied();
                if let Some(name) = next.and_then(|id| self.engine.slot(*id)) {
                    self.info(format!("Selected {}", name.name()));
                }
                None
            }
            "pluginwindows/selectnextchain" | "pluginwindows/selectpreviouschain" => {
                let chains: Vec<_> = self.engine.chains().iter().map(|c| c.id()).collect();
                let at = self
                    .state
                    .selected_chain
                    .and_then(|id| chains.iter().position(|c| *c == id));
                let next = match (at, command.ends_with("nextchain")) {
                    (Some(i), true) => chains.get(i + 1).or(chains.last()),
                    (Some(i), false) => chains.get(i.saturating_sub(1)),
                    (None, _) => chains.first(),
                };
                self.state.selected_chain = next.copied();
                None
            }
            _ => {
                self.info(format!(
                    "OSC: /Command/{command} is not something this version does"
                ));
                None
            }
        };
        if let Some(action) = action {
            self.apply(action);
        }
    }

    /// Load a preset file of a plugin's format.
    fn load_preset_file(&mut self, slot: SlotId, path: &Path) -> Result<Option<String>, String> {
        let data =
            std::fs::read(path).map_err(|e| format!("Could not read {}: {e}", path.display()))?;
        self.engine
            .load_preset_file(slot, &data)
            .map_err(|e| e.to_string())?;
        Ok(Some(format!("Loaded the preset “{}”", file_stem(path))))
    }

    /// Ask every plugin that has not been asked yet for its parameters'
    /// names, for the controller target menu.
    fn gather_param_names(&mut self) {
        let wanted: Vec<SlotId> = self
            .engine
            .chains()
            .iter()
            .flat_map(|c| c.slots())
            .filter(|s| s.is_loaded() && !self.param_names.contains_key(&s.id()))
            .map(|s| s.id())
            .collect();
        for slot in wanted {
            let names = self
                .engine
                .params(slot)
                .map(|params| {
                    params
                        .into_iter()
                        .filter(|p| !p.hidden)
                        .map(|p| (p.id, p.name))
                        .collect()
                })
                .unwrap_or_default();
            self.param_names.insert(slot, names);
        }
        let engine = &self.engine;
        self.param_names
            .retain(|slot, _| engine.slot(*slot).is_some());
    }

    /// Ask every plugin that has not been asked yet for its presets.
    fn gather_presets(&mut self) {
        let wanted: Vec<(SlotId, PluginDescriptor)> = self
            .engine
            .chains()
            .iter()
            .flat_map(|c| c.slots())
            .filter(|s| {
                olh_plugins::presets::extension(s.descriptor().format).is_some()
                    && !self.presets.contains_key(&s.id())
            })
            .map(|s| (s.id(), s.descriptor().clone()))
            .collect();
        for (slot, plugin) in wanted {
            let list = ui::PresetList {
                factory: self.engine.factory_presets(slot),
                files: olh_plugins::presets::find(&plugin),
            };
            self.presets.insert(slot, Arc::new(list));
        }
        // Plugins that are gone are forgotten.
        let engine = &self.engine;
        self.presets.retain(|slot, _| engine.slot(*slot).is_some());
    }

    /// Save a plugin's settings to a file of their own.
    fn save_plugin_settings(&mut self, slot: SlotId) -> Result<Option<String>, String> {
        let settings = self
            .engine
            .plugin_settings(slot)
            .map_err(|e| e.to_string())?;
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Plugin settings", &[PLUGIN_SETTINGS_EXTENSION])
            .set_file_name(format!("{}.{PLUGIN_SETTINGS_EXTENSION}", settings.name))
            .save_file()
        else {
            return Ok(None);
        };
        settings
            .save(&path)
            .map_err(|e| format!("Could not save the settings: {e}"))?;
        Ok(Some(format!("Saved the settings to {}", path.display())))
    }

    /// Load settings saved from a plugin of the same kind.
    fn load_plugin_settings(&mut self, slot: SlotId) -> Result<Option<String>, String> {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Plugin settings", &[PLUGIN_SETTINGS_EXTENSION])
            .pick_file()
        else {
            return Ok(None);
        };
        let settings = olh_core::session::PluginSettings::load(&path)
            .map_err(|e| format!("Could not read {}: {e}", path.display()))?;
        self.engine
            .apply_plugin_settings(slot, &settings)
            .map_err(|e| e.to_string())?;
        Ok(Some(format!("Loaded “{}”", settings.name)))
    }

    fn select_midi_route(&mut self, id: MidiRouteId) {
        self.state.selected_midi_route = Some(id);
        self.state.controllers_draft = None;
    }

    fn add_midi_route(&mut self, from: MidiSource, to: MidiDest) -> Result<Option<String>, String> {
        let name = self.midi_route_to(&to);
        let source = from.label().to_lowercase();
        let message = match to {
            MidiDest::Plugin { .. } => format!("{name} plays from {source}"),
            MidiDest::Port { .. } => format!("{name} gets {source}"),
        };
        let id = self
            .engine
            .add_midi_route(from, to)
            .map_err(|e| e.to_string())?;
        self.state.show_midi_routing = true;
        self.select_midi_route(id);
        Ok(Some(message))
    }

    fn midi_route_from(&self, from: &MidiSource) -> String {
        route_from_name(&self.engine, from)
    }

    fn midi_route_to(&self, to: &MidiDest) -> String {
        route_to_name(&self.engine, to)
    }

    /// Set the end of a key zone being learned from a key just played.
    fn learn_key(&mut self, message: &[u8]) {
        let Some((id, end)) = self.state.key_learn else {
            return;
        };
        let Some(olh_core::MidiMessage::NoteOn { note, .. }) =
            olh_core::MidiMessage::parse(message)
        else {
            return;
        };
        self.state.key_learn = None;
        let Some(mut route) = self.engine.midi_route(id).cloned() else {
            return;
        };
        let notes = &mut route.filter.notes;
        let word = match end {
            KeyEnd::Lowest => {
                notes.low = note;
                notes.high = notes.high.max(note);
                "Lowest"
            }
            KeyEnd::Highest => {
                notes.high = note;
                notes.low = notes.low.min(note);
                "Highest"
            }
        };
        match self.engine.update_midi_route(route) {
            Ok(()) => self.info(format!("{word} key set to {}", note_name(note))),
            Err(err) => self.error(err.to_string()),
        }
    }

    /// The routes for the MIDI routing window, each with its light: lit
    /// for a moment after MIDI got through.
    fn midi_route_views(&mut self, now: Instant) -> Vec<RouteView> {
        const LIT_FOR: Duration = Duration::from_millis(150);
        let outputs = self.midi_out.port_names();
        let routes: Vec<_> = self.engine.midi_routes().to_vec();
        self.state
            .midi_activity
            .retain(|id, _| routes.iter().any(|r| r.id == *id));
        routes
            .into_iter()
            .map(|route| {
                let count = self.engine.midi_route_activity(route.id);
                let seen = self
                    .state
                    .midi_activity
                    .entry(route.id)
                    .or_insert((count, now - LIT_FOR));
                if seen.0 != count {
                    *seen = (count, now);
                }
                let active = now.duration_since(seen.1) < LIT_FOR;
                let to = self.midi_route_to(&route.to);
                let from = self.midi_route_from(&route.from);
                let (place, resting, muted) = match &route.to {
                    MidiDest::Plugin { slot } => (
                        self.engine
                            .chain_of(*slot)
                            .and_then(|c| self.engine.chain(c))
                            .map(|c| c.name().to_string())
                            .unwrap_or_default(),
                        (!self.engine.takes_midi(*slot)).then(|| format!("{to} is not loaded")),
                        self.engine.midi_muted(*slot),
                    ),
                    MidiDest::Port { name } => (
                        "MIDI output".to_string(),
                        (!outputs.contains(name)).then(|| format!("{to} is not connected")),
                        false,
                    ),
                };
                let resting = resting.or_else(|| {
                    let slot = route.from.slot()?;
                    (!self.engine.produces_midi(slot)).then(|| format!("{from} is not loaded"))
                });
                RouteView {
                    route,
                    from,
                    to,
                    place,
                    resting,
                    muted,
                    active,
                }
            })
            .collect()
    }

    /// Every plugin that sends MIDI out, chain by chain.
    fn midi_sources(&self) -> Vec<MidiTarget> {
        self.engine
            .chains()
            .iter()
            .flat_map(|chain| {
                chain
                    .slots()
                    .iter()
                    .filter(|slot| self.engine.produces_midi(slot.id()))
                    .map(move |slot| MidiTarget {
                        slot: slot.id(),
                        plugin: slot.descriptor().name.clone(),
                        chain: chain.name().to_string(),
                    })
            })
            .collect()
    }

    /// Every plugin a MIDI route can play, chain by chain.
    fn midi_targets(&self) -> Vec<MidiTarget> {
        self.engine
            .chains()
            .iter()
            .flat_map(|chain| {
                chain
                    .slots()
                    .iter()
                    .filter(|slot| self.engine.takes_midi(slot.id()))
                    .map(move |slot| MidiTarget {
                        slot: slot.id(),
                        plugin: slot.descriptor().name.clone(),
                        chain: chain.name().to_string(),
                    })
            })
            .collect()
    }

    /// The keyboard shortcuts. Space plays and stops unless a field is
    /// being typed in; the others hold ⌘ (Ctrl elsewhere) or ⌥. New, Open
    /// and Save are the menu bar's (see `menus`).
    fn key_down(&mut self, event: &KeyDownEvent, typing: bool) -> bool {
        let keystroke = &event.keystroke;
        let m = keystroke.modifiers;
        let command = if cfg!(target_os = "macos") {
            m.platform
        } else {
            m.control
        };
        let key = keystroke.key.as_str();
        // While a question is open the keyboard answers it, and stays in
        // it: GO, Update and the other shortcuts wait. Stopping the cues
        // is the one thing that gets past it, as it never loses anything.
        if self.confirming.is_some() {
            match (command, m.alt, m.shift, key) {
                (true, false, false, "escape") => self.run(Action::StopAllCues),
                (false, false, false, "escape") => self.answer(kit::Answer::Cancel),
                (false, false, back, "tab") => {
                    if let Some(pending) = self.confirming.as_mut() {
                        pending.focus = pending.question.next_focus(pending.focus, back);
                    }
                }
                (false, false, false, "enter" | "space") => {
                    let answer = self
                        .confirming
                        .as_ref()
                        .and_then(|p| p.question.answers().get(p.focus).copied())
                        .unwrap_or(kit::Answer::Cancel);
                    self.answer(answer);
                }
                _ => {}
            }
            return true;
        }
        // The Issues window, while it has the keyboard: Tab goes through its
        // buttons, Return or Space presses one, Escape closes it. The show's
        // shortcuts, with ⌥ or ⌘, still work.
        if let Some(at) = self.state.issue_focus.filter(|_| self.state.show_issues) {
            let chains = self.build_views(0.0);
            let issues = ui::issues::issues(&chains, &self.state.meters, &self.session_notes);
            let buttons = ui::issues::buttons(&issues);
            match (command, m.alt, m.shift, key) {
                (false, false, false, "escape") => {
                    self.state.show_issues = false;
                    self.state.issue_focus = None;
                    return true;
                }
                (false, false, back, "tab") => {
                    let n = buttons.len().max(1);
                    self.state.issue_focus =
                        Some(if back { (at + n - 1) % n } else { (at + 1) % n });
                    return true;
                }
                (false, false, false, "enter" | "space") => {
                    if let Some(fix) = buttons.get(at) {
                        self.apply(fix.action());
                    }
                    return true;
                }
                _ => {}
            }
        }
        let action = match (command, m.alt, m.shift, key) {
            // Issues: ⌘⇧I opens them with the keyboard on the first button.
            (true, false, true, "i") => Action::ShowIssues,
            // Cue lists, as LiveProfessor has them: ⌥↑ and ⌥↓ step, ⌘⎋ stops
            // everything; ⌥↩ is GO and ⌥← is Back, ⌥ Home goes to the top.
            (true, false, false, "escape") => Action::StopAllCues,
            (false, true, false, "enter") => Action::NextCue,
            (false, true, false, "left") => Action::PreviousCue,
            (false, true, false, "up") => Action::StepCue(-1),
            (false, true, false, "down") => Action::StepCue(1),
            (false, true, false, "home") => Action::GoToTop,
            // Snapshots: ⌘] and ⌘[ recall the next and the one before, ⌘U
            // updates the one the Update button names (the selected one,
            // or else the last recall).
            (true, false, false, "]") => Action::RecallNextSnapshot,
            (true, false, false, "[") => Action::RecallPreviousSnapshot,
            (true, false, false, "u") => Action::UpdateChosenSnapshot,
            // Quick Assign, as LiveProfessor has it on ⌘A (with Shift here,
            // so text fields keep Select All).
            (true, false, true, "a") => Action::SetQuickAssign(!self.engine.quick_assign()),
            (false, false, false, "space") if !typing => Action::TogglePlay,
            _ => return false,
        };
        self.apply(action);
        true
    }

    fn update_title(&mut self, window: &mut Window) {
        let name = if self.engine.name().is_empty() {
            "Untitled"
        } else {
            self.engine.name()
        };
        let title = format!(
            "{name}{} — OpenLiveHost",
            if self.engine.is_modified() {
                " •"
            } else {
                ""
            }
        );
        if title != self.shown_title {
            window.set_window_title(&title);
            self.shown_title = title;
        }
    }
}

/// Show a file in the Finder (on other systems, open its folder).
pub(crate) fn reveal(path: &Path) -> std::io::Result<()> {
    let mut command = if cfg!(target_os = "macos") {
        let mut open = std::process::Command::new("open");
        open.arg("-R").arg(path);
        open
    } else {
        let mut open = std::process::Command::new("xdg-open");
        open.arg(path.parent().unwrap_or(path));
        open
    };
    command.spawn().map(drop)
}

/// The name of where a route takes MIDI from.
fn route_from_name(engine: &Engine, from: &MidiSource) -> String {
    match from {
        MidiSource::Plugin { slot } => engine
            .slot(*slot)
            .map(|s| s.descriptor().name.clone())
            .unwrap_or_else(|| "a plugin that is gone".to_string()),
        MidiSource::Port { name } => engine.midi_port_label(name).to_string(),
        other => other.label().to_string(),
    }
}

/// The name of where a route sends MIDI: its plugin's or its output's.
fn route_to_name(engine: &Engine, to: &MidiDest) -> String {
    match to {
        MidiDest::Plugin { slot } => engine
            .slot(*slot)
            .map(|s| s.descriptor().name.clone())
            .unwrap_or_else(|| "a plugin that is gone".to_string()),
        MidiDest::Port { name } => engine.midi_port_label(name).to_string(),
    }
}

/// What the Cue lists window, and the show column, need to know.
fn cue_info<'a>(
    engine: &'a Engine,
    outputs: &'a [String],
    params: &'a [(u32, String)],
) -> CueInfo<'a> {
    let mut running = HashSet::new();
    for list in engine.cue_lists() {
        for cue in &list.cues {
            cue.walk(&mut |c| {
                if engine.cue_is_running(c.id) {
                    running.insert(c.id);
                }
            });
        }
    }
    CueInfo {
        lists: engine.cue_lists(),
        armed: engine.armed_cue_list(),
        places: engine
            .cue_lists()
            .iter()
            .map(|l| (l.id, engine.next_cue(l.id), engine.last_fired_cue(l.id)))
            .collect(),
        running,
        chains: engine
            .chains()
            .iter()
            .map(|c| (c.id(), c.name().to_string()))
            .collect(),
        plugins: engine
            .chains()
            .iter()
            .flat_map(|c| {
                c.slots()
                    .iter()
                    .map(move |s| (s.id(), format!("{} · {}", s.name(), c.name())))
            })
            .collect(),
        snapshots: engine
            .snapshots()
            .iter()
            .map(|s| (s.id, s.name.clone()))
            .collect(),
        plugin_snapshots: engine
            .chains()
            .iter()
            .flat_map(|c| c.slots())
            .map(|s| {
                let list = s
                    .plugin_snapshots()
                    .iter()
                    .map(|p| (p.id, p.name.clone()))
                    .collect();
                (s.id(), list)
            })
            .collect(),
        params,
        controller_maps: engine
            .controller_maps()
            .iter()
            .map(|m| (m.id, m.name.clone()))
            .collect(),
        osc_destinations: engine
            .osc_settings()
            .destinations
            .iter()
            .map(|d| (d.id, d.name.clone()))
            .collect(),
        routes: engine
            .midi_routes()
            .iter()
            .map(|r| {
                let title = midi_ui::route_title(
                    &route_from_name(engine, &r.from),
                    &route_to_name(engine, &r.to),
                );
                (r.id, title)
            })
            .collect(),
        outputs,
    }
}

/// Where a kind of plugin's picture is kept.
pub(crate) fn thumbnail_key(descriptor: &olh_core::PluginDescriptor) -> String {
    picture_key(descriptor.format, &descriptor.id)
}

fn file_stem(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

impl App {
    /// Start the steady tick that keeps meters, MIDI, OSC, agents and
    /// plugin housekeeping going when nobody touches anything, and the
    /// tidying up when the app quits.
    pub fn start_ticking(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(33))
                .await;
            let alive = this.update(cx, |app, cx| {
                app.logic();
                cx.notify();
            });
            if alive.is_err() {
                break;
            }
        })
        .detach();
        cx.on_app_quit(|app, _| {
            app.shutdown();
            async {}
        })
        .detach();
    }

    /// Everything that is not drawing, once a tick.
    fn logic(&mut self) {
        while let Some(message) = self.midi.try_recv() {
            if olh_core::midi::is_transport_message(&message.data) {
                self.engine
                    .handle_midi_realtime(&message.port, &message.data, message.stamp);
                continue;
            }
            self.learn_key(&message.data);
            self.engine.handle_midi_from(&message.port, &message.data);
        }
        self.run_osc();
        self.serve_agents();
        self.handle_engine_events();
        self.editors.update(&mut self.engine);
        for (slot, picture) in self.editors.take_pictures() {
            if let Some(slot) = self.engine.slot(slot) {
                self.thumbnails
                    .store(&thumbnail_key(slot.descriptor()), &picture);
            }
        }
        self.mark_dropouts();
        self.poll_rescan();
        if self.state.show_timeline != self.settings.show_cpu_timeline
            || self.state.show_browser != self.settings.show_plugin_list
            || self.state.show_thumbnails != self.settings.show_plugin_thumbnails
        {
            self.settings.show_cpu_timeline = self.state.show_timeline;
            self.settings.show_plugin_list = self.state.show_browser;
            self.settings.show_plugin_thumbnails = self.state.show_thumbnails;
            self.settings.save();
        }
        if self.last_slow_poll.elapsed() >= Duration::from_secs(1) {
            self.last_slow_poll = Instant::now();
            self.slow_poll();
            self.keep_panel_sizes();
        }
        if self.open_editors_pending && self.started.elapsed() >= Duration::from_secs(2) {
            self.open_editors_pending = false;
            self.open_first_editors();
        }
        if self
            .exit_after
            .is_some_and(|seconds| self.started.elapsed().as_secs_f64() >= seconds)
        {
            self.exit_after = None;
            self.ui_requests.push(UiRequest::Quit);
        }
    }

    /// The snapshot Update writes to, and ⌘U with it: the one selected, or
    /// else the one recalled last.
    fn snapshot_to_update(&self) -> Option<SnapshotId> {
        ui::snapshots::update_target(
            self.state.selected_snapshot,
            self.engine.last_recalled_snapshot(),
            self.engine.snapshots(),
        )
    }

    /// The window's close button asks about unsaved changes, as Quit does:
    /// nothing is closed or stopped until it is answered.
    pub fn ask_before_closing(&self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            this.update(cx, |app, cx| {
                if app.quit_allowed || !app.engine.is_modified() {
                    return true;
                }
                app.apply(Action::Quit);
                cx.notify();
                false
            })
            .unwrap_or(true)
        });
    }

    /// Close editors, stop the audio and keep the settings, as the app
    /// quits. Done once, however the app goes.
    pub fn shutdown(&mut self) {
        if self.shut_down {
            return;
        }
        self.shut_down = true;
        self.editors.close_all(&mut self.engine);
        self.audio.stop(&mut self.engine);
        self.settings.save();
    }
}

impl Drop for App {
    /// Closing the window takes the app with it before the app is told it
    /// is quitting: tidy up here too, before the engine goes.
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl App {
    /// Remember how big the timeline and the side columns were left, once
    /// a second rather than on every move of a drag.
    fn keep_panel_sizes(&mut self) {
        let sizes = self.state.panel_sizes;
        let kept = |size: f32, default: f32| (size != default).then_some(size);
        let timeline = kept(sizes.timeline, kit::Edge::Timeline.default_size());
        let browser = kept(sizes.browser, kit::Edge::Browser.default_size());
        let show = kept(sizes.show, kit::Edge::Show.default_size());
        if (timeline, browser, show)
            != (
                self.settings.timeline_height,
                self.settings.plugin_list_width,
                self.settings.show_column_width,
            )
        {
            self.settings.timeline_height = timeline;
            self.settings.plugin_list_width = browser;
            self.settings.show_column_width = show;
            self.settings.save();
        }
    }
}

impl Render for App {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.window_requests(window);
        self.update_title(window);
        if window.is_fullscreen() != self.full_screen {
            self.full_screen = window.is_fullscreen();
            crate::menus::full_screen_changed(cx, self.full_screen);
        }
        // A question takes the keyboard while it is open, and gives it back
        // to what had it once it is answered.
        if let Some(pending) = self.confirming.as_mut() {
            if !pending.focused {
                pending.focused = true;
                pending.return_to = window.focused(cx);
                self.dialog_focus.focus(window, cx);
            }
        } else if let Some(handle) = self.restore_focus.take() {
            handle.focus(window, cx);
        }
        // Nothing has the keyboard: the app takes it, for the shortcuts.
        if window.focused(cx).is_none() {
            self.focus.focus(window, cx);
        }
        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32().min(0.25);
        self.last_frame = now;

        let chains = self.build_views(dt);
        let hardware = self.hardware();
        let learning = self
            .engine
            .midi_learn_target()
            .map(|target| windows::target_label(target, &self.engine));
        let midi_ports = self.midi.port_names();
        // Read once per frame: reading resets the engine's peaks.
        let stats = self.engine.stats();
        self.last_stats = Some(stats);
        self.state.processing.update(&stats, dt);

        let mut f = Frame {
            window,
            cx,
            act: self.act.clone(),
            text_fields: Vec::new(),
        };

        let top = TopBarInfo {
            session_name: self.engine.name(),
            session_file: self
                .session_path
                .as_deref()
                .and_then(Path::file_name)
                .map(|name| name.to_string_lossy().into_owned()),
            modified: self.engine.is_modified(),
            stream: self.audio.info(),
            stats,
            xruns: self.dropouts,
            xruns_since: self.dropouts_since,
            tempo: self.engine.tempo(),
            learning: learning.clone(),
            midi_ports: midi_ports.len(),
            latency_compensation: self.engine.latency_compensation(),
            snapshot: self
                .engine
                .last_recalled_snapshot()
                .and_then(|id| self.engine.snapshot(id))
                .map(|s| (s.id, s.name.clone())),
            settings_across_kinds: self.engine.allow_settings_across_kinds(),
            agent_control: self.settings.agent_control,
            quick_assign: self.engine.quick_assign(),
            playing: self.engine.is_playing(),
            position: self.engine.position_text(),
            time_signature: self.engine.time_signature(),
            clock: ui::transport::ClockInfo {
                clock: self.engine.midi_clock(),
                arriving: self.engine.clock_arriving(),
                tempo: self.engine.tempo(),
                inputs: &midi_ports,
                labels: self.engine.midi_port_labels(),
            },
        };
        let gap = px(theme::GAP);
        let header = div()
            .flex()
            .flex_col()
            .flex_none()
            .gap(gap)
            .px(gap)
            .pt(gap)
            .child(ui::top_bar::header(&top, &mut self.state, &mut f))
            .when_some(learning.as_deref(), |this, target| {
                this.child(ui::top_bar::learn_notice(target, &mut f))
            });
        let issues = ui::issues::issues(&chains, &self.state.meters, &self.session_notes);
        let status_bar = ui::top_bar::status_bar(
            &self.status.text,
            self.status.is_error,
            issues.len(),
            &mut self.state,
            &mut f,
        );
        let timeline = self.state.show_timeline.then(|| {
            let history = self.engine.load_history();
            let counter = ui::timeline::DropoutCounter {
                count: self.dropouts,
                since: self.dropouts_since,
            };
            ui::timeline::timeline_panel(history, counter, &mut self.state, &mut f)
        });
        let browser = self
            .state
            .show_browser
            .then(|| ui::browser::browser_panel(&self.plugins, &chains, &mut self.state, &mut f));
        let show_panel = {
            let outputs = self.midi_out.port_names();
            let info = self.cue_info(&outputs);
            let armed = self.engine.armed_cue_list();
            let list = armed.and_then(|id| self.engine.cue_list(id));
            let cues: Vec<ShowCue> = armed
                .map(|id| self.engine.cue_steps(id))
                .unwrap_or_default()
                .iter()
                .filter_map(|step| {
                    let (_, cue) = self.engine.cue(step.cue)?;
                    Some(ShowCue {
                        id: cue.id,
                        title: cue.title(),
                        number: cue.number.clone(),
                        name: if cue.name.is_empty() && cue.number.is_empty() {
                            cue.title()
                        } else {
                            cue.name.clone()
                        },
                        depth: step.depth,
                        detail: cue_detail(cue, &info),
                        running: info.running.contains(&cue.id),
                    })
                })
                .collect();
            let items = self.engine.snapshot_items();
            let show = ShowInfo {
                snapshots: self.engine.snapshots(),
                items: &items,
                folders: self.engine.snapshot_folders(),
                options: self.engine.snapshot_options(),
                cue_list: list.map(|l| l.name.as_str()),
                cues: &cues,
                next_cue: armed.and_then(|id| self.engine.next_cue(id)),
                last_cue: armed.and_then(|id| self.engine.last_fired_cue(id)),
                cues_running: self.engine.cues_running(),
                last_recalled: self.engine.last_recalled_snapshot(),
                recall_mode: self.engine.recall_mode(),
            };
            ui::snapshots::show_panel(&show, &mut self.state, &mut f)
        };
        let chains_panel =
            ui::chains::chains_panel(&chains, &self.plugins, hardware, &mut self.state, &mut f);

        // The floating windows, nearest last.
        let mut panels: Vec<(usize, gpui_kit::AnyElement)> = Vec::new();
        panels.extend(ui::issues::issues_window(&issues, &mut self.state, &mut f));
        panels.extend(windows::param_windows(
            &mut self.engine,
            &mut self.state,
            &mut f,
        ));
        let go_back = self
            .audio
            .last_working()
            .filter(|_| !self.audio.running_as_asked());
        panels.extend(windows::audio_settings_window(
            self.audio.devices(),
            self.audio.request(),
            self.audio.info(),
            go_back,
            &mut self.state,
            &mut f,
        ));
        let timing = self.engine.timing();
        panels.extend(windows::routing_window(
            &chains,
            self.engine.routes(),
            &timing,
            hardware,
            &mut self.state,
            &mut f,
        ));
        let mappings: Vec<_> = self
            .engine
            .mappings()
            .iter()
            .map(|m| (*m, windows::target_label(m.target, &self.engine)))
            .collect();
        panels.extend(windows::mappings_window(
            &mappings,
            &midi_ports,
            &mut self.state,
            &mut f,
        ));
        if self.state.show_controllers {
            let catalog = ui::controllers::TargetCatalog {
                chains: self
                    .engine
                    .chains()
                    .iter()
                    .map(|c| (c.id(), c.name().to_string()))
                    .collect(),
                plugins: self
                    .engine
                    .chains()
                    .iter()
                    .flat_map(|c| {
                        c.slots()
                            .iter()
                            .map(move |s| (s.id(), format!("{} · {}", s.name(), c.name())))
                    })
                    .map(|(slot, name)| ui::controllers::PluginTargets {
                        slot,
                        name,
                        params: self.param_names.get(&slot).cloned().unwrap_or_default(),
                    })
                    .collect(),
                snapshots: self
                    .engine
                    .snapshots()
                    .iter()
                    .map(|s| (s.id, s.name.clone()))
                    .collect(),
            };
            let labels = self
                .engine
                .active_controller_map()
                .and_then(|id| self.engine.controller_maps().iter().find(|m| m.id == id))
                .map(|m| {
                    m.assignments
                        .iter()
                        .map(|a| windows::target_label(a.target, &self.engine))
                        .collect()
                })
                .unwrap_or_default();
            let outputs = self.midi_out.port_names();
            let info = ui::controllers::ControllersInfo {
                controllers: self.engine.controllers(),
                maps: self.engine.controller_maps(),
                active_map: self.engine.active_controller_map(),
                learning: self.engine.control_learning(),
                touch_turn: self.engine.touch_and_turn(),
                quick_assign: self.engine.quick_assign(),
                midi_inputs: &midi_ports,
                midi_outputs: &outputs,
                catalog: &catalog,
                labels,
            };
            panels.extend(ui::controllers::controllers_window(
                &info,
                &mut self.state,
                &mut f,
            ));
        }
        if self.state.show_transport {
            let inputs = self.midi.port_names();
            let info = ui::transport::TransportInfo {
                clock: self.engine.midi_clock(),
                arriving: self.engine.clock_arriving(),
                tap: self.engine.tap_settings(),
                time_signature: self.engine.time_signature(),
                playing: self.engine.is_playing(),
                position: self.engine.position_text(),
                tempo: self.engine.tempo(),
                inputs: &inputs,
                labels: self.engine.midi_port_labels(),
            };
            panels.extend(ui::transport::transport_window(
                &info,
                &mut self.state,
                &mut f,
            ));
        }
        if self.state.show_osc {
            let status = self.osc.status();
            let clients = self.osc.clients().copied().collect();
            let log = self
                .osc
                .log()
                .map(|(when, from, text)| {
                    (now.duration_since(*when).as_secs_f64(), *from, text.clone())
                })
                .collect();
            let info = ui::osc::OscInfo {
                settings: self.engine.osc_settings(),
                status,
                addresses: &self.local_addresses,
                clients,
                log,
            };
            panels.extend(ui::osc::osc_window(&info, &mut self.state, &mut f));
        }
        panels.extend(ui::plugin_tools::rename_window(
            &chains,
            &mut self.state,
            &mut f,
        ));
        panels.extend(ui::plugin_tools::save_preset_window(
            &chains,
            &mut self.state,
            &mut f,
        ));
        panels.extend(ui::plugin_tools::snapshots_window(
            &chains,
            &mut self.state,
            &mut f,
        ));
        panels.extend(ui::plugin_tools::replace_window(
            &chains,
            &self.plugins,
            &mut self.state,
            &mut f,
        ));
        if self.state.snapshot_filter.is_some() {
            let filter_chains = self
                .engine
                .chains()
                .iter()
                .map(|chain| ui::snapshot_filter::FilterChain {
                    id: chain.id(),
                    name: chain.name().to_string(),
                    safe: chain.snapshot_safe(),
                    plugins: chain
                        .slots()
                        .iter()
                        .map(|slot| ui::snapshot_filter::FilterPlugin {
                            id: slot.id(),
                            name: slot.descriptor().name.clone(),
                            safe: slot.snapshot_safe(),
                        })
                        .collect(),
                })
                .collect();
            let info = ui::snapshot_filter::FilterInfo {
                snapshots: self.engine.snapshots(),
                default_filter: self.engine.default_snapshot_filter(),
                chains: filter_chains,
                recall_mode: self.engine.recall_mode(),
            };
            panels.extend(ui::snapshot_filter::filter_window(
                &info,
                &mut self.state,
                &mut f,
            ));
        }
        if self.state.show_cue_lists {
            let outputs = self.midi_out.port_names();
            let params = self.cue_params();
            let info = cue_info(&self.engine, &outputs, &params);
            panels.extend(ui::cues::cue_lists_window(&info, &mut self.state, &mut f));
        }
        if self.state.show_midi_routing {
            let routes = self.midi_route_views(now);
            let targets = self.midi_targets();
            let outputs = self.midi_out.port_names();
            let sources = self.midi_sources();
            panels.extend(midi_ui::midi_routing_window(
                &MidiInfo {
                    routes: &routes,
                    targets: &targets,
                    ports: &midi_ports,
                    outputs: &outputs,
                    sources: &sources,
                    labels: self.engine.midi_port_labels(),
                },
                &mut self.state,
                &mut f,
            ));
        }
        panels.sort_by_key(|(depth, _)| *depth);

        let confirmation = self.confirming.as_ref().map(|pending| {
            let act = self.act.clone();
            let stop_cues = self.engine.cues_running().then(|| {
                let act = self.act.clone();
                Box::new(move |_: &mut Window, cx: &mut gpui_kit::App| {
                    act.with_app(cx, |app| app.run(Action::StopAllCues))
                }) as kit::StopCues
            });
            kit::confirmation(
                &pending.question,
                pending.focus,
                &self.dialog_focus,
                move |answer, _, cx| act.with_app(cx, |app| app.answer(answer)),
                stop_cues,
            )
        });

        let room = f.window.viewport_size();
        let sizes = self.state.panel_sizes.shown(
            f32::from(room.width),
            f32::from(room.height),
            browser.is_some(),
        );
        let main = div()
            .flex()
            .flex_row()
            .flex_1()
            .min_h_0()
            .pt(gap)
            .child(div().w(gap).flex_none())
            .when_some(browser, |this, browser| {
                this.child(
                    div()
                        .w(px(sizes.browser))
                        .flex_none()
                        .h_full()
                        .child(browser),
                )
                .child(kit::edge_handle(kit::Edge::Browser, &self.act))
            })
            .child(div().flex_1().min_w_0().h_full().child(chains_panel))
            .child(kit::edge_handle(kit::Edge::Show, &self.act))
            .child(
                div()
                    .w(px(sizes.show))
                    .flex_none()
                    .h_full()
                    .child(show_panel),
            )
            .child(div().w(gap).flex_none());

        let act = self.act.clone();
        let text_fields = std::mem::take(&mut f.text_fields);
        let typing_in = text_fields.clone();
        let app_focus = self.focus.clone();
        div()
            .id("app")
            .track_focus(&self.focus)
            // Before anything pressed sees it: a text field that has the
            // keyboard gives it back to the app, and takes it again if it
            // was the one pressed.
            .capture_any_mouse_down(move |_, window, cx| {
                if window
                    .focused(cx)
                    .is_some_and(|focused| text_fields.contains(&focused))
                {
                    app_focus.focus(window, cx);
                }
            })
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::GROUND)
            .text_color(theme::INK_BODY)
            .font_family(theme::SANS)
            .text_size(px(theme::SIZE_BODY))
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                // Space is a space while a text field has the keyboard; a
                // gain figure or a button with it leaves Space to the
                // transport.
                let typing = window
                    .focused(cx)
                    .is_some_and(|focused| typing_in.contains(&focused));
                act.with_app(cx, |app| {
                    app.key_down(event, typing);
                });
            })
            .child(header)
            .child(main)
            .when_some(timeline, |this, timeline| {
                this.child(kit::edge_handle(kit::Edge::Timeline, &self.act))
                    .child(
                        div()
                            .flex_none()
                            .h(px(sizes.timeline))
                            .px(gap)
                            .child(timeline),
                    )
            })
            .child(div().flex_none().child(status_bar))
            .children(panels.into_iter().map(|(_, panel)| panel))
            .children(confirmation)
            .on_drag_move::<kit::PanelDrag>({
                let act = self.act.clone();
                move |event, _window, cx| {
                    let drag = event.drag(cx).clone();
                    let at = event.event.position - drag.grab.get();
                    act.state(cx, |state| state.panels.move_to(drag.id, at));
                }
            })
            // An edge being dragged sets its side's size, from the size it
            // was drawn at, as far as the window leaves room for.
            .on_drag_move::<kit::EdgeDrag>({
                let act = self.act.clone();
                move |event, window, cx| {
                    let drag = event.drag(cx).clone();
                    let at = event.event.position;
                    let room = window.viewport_size();
                    let (width, height) = (f32::from(room.width), f32::from(room.height));
                    act.state(cx, |state| {
                        let browser = state.show_browser;
                        let now = state.panel_sizes.shown(width, height, browser);
                        let pressed = state
                            .edge_pressed
                            .filter(|(edge, _)| *edge == drag.edge)
                            .map(|(_, at)| at);
                        let size = drag.size_at(pressed, at, now.get(drag.edge));
                        state.panel_sizes.set(drag.edge, size);
                        let fits = state.panel_sizes.shown(width, height, browser);
                        state.panel_sizes.set(drag.edge, fits.get(drag.edge));
                    });
                }
            })
    }
}

/// Now, in seconds since the UNIX epoch.
fn epoch_now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

/// What [`App::apply`] does with an action: run it now, or ask first.
enum Plan {
    Run(Action),
    Ask(Box<Pending>),
}

/// Leaving a session with unsaved changes asks whether to save; an action
/// that destroys something asks whether to; everything else is done at
/// once.
fn plan(
    action: Action,
    unsaved: bool,
    session: &str,
    question_for: impl FnOnce(&Action) -> Option<Confirmation>,
) -> Plan {
    let leaving = match action {
        Action::NewSession => Leaving::New,
        Action::OpenSession => Leaving::Open,
        Action::Quit => Leaving::Quit,
        _ => {
            return match question_for(&action) {
                Some(question) => Plan::Ask(Box::new(Pending::new(question, action, None))),
                None => Plan::Run(action),
            }
        }
    };
    if !unsaved {
        return Plan::Run(leaving_action(leaving));
    }
    Plan::Ask(Box::new(Pending::new(
        questions::unsaved_changes(session, leaving),
        Action::SaveThen(Box::new(leaving_action(leaving))),
        Some(leaving_action(leaving)),
    )))
}

/// The way on once the session may be left, with or without saving.
fn leaving_action(leaving: Leaving) -> Action {
    match leaving {
        Leaving::New => Action::NewSession,
        Leaving::Open => Action::OpenSession,
        Leaving::Quit => Action::QuitNow,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use olh_core::ChainId;

    #[test]
    fn an_action_with_nothing_to_ask_is_done_at_once() {
        let never = |_: &Action| None;
        assert!(matches!(
            plan(Action::SetTempo(128.0), true, "Show", never),
            Plan::Run(Action::SetTempo(t)) if t == 128.0
        ));
        assert!(matches!(
            plan(Action::SetMute(ChainId(1), true), false, "Show", never),
            Plan::Run(Action::SetMute(ChainId(1), true))
        ));
        // Leaving with nothing unsaved leaves.
        assert!(matches!(
            plan(Action::Quit, false, "Show", never),
            Plan::Run(Action::QuitNow)
        ));
    }

    #[test]
    fn what_cannot_be_undone_is_asked_first() {
        let ask = |_: &Action| Some(questions::remove_plugin("Trim", "Main"));
        match plan(Action::RemoveChain(ChainId(1)), false, "Show", ask) {
            Plan::Ask(pending) => {
                assert!(matches!(pending.go, Action::RemoveChain(ChainId(1))));
                assert!(pending.alternative.is_none());
            }
            Plan::Run(_) => panic!("removing was not asked"),
        }
        match plan(Action::Quit, true, "Show", |_: &Action| None) {
            Plan::Ask(pending) => {
                assert!(
                    matches!(pending.go, Action::SaveThen(ref then) if matches!(**then, Action::QuitNow))
                );
                assert!(matches!(pending.alternative, Some(Action::QuitNow)));
            }
            Plan::Run(_) => panic!("quitting with unsaved changes was not asked"),
        }
    }
}
