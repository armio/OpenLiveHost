//! Agent control of the app: commands from the local socket (see
//! [`olh_core::control`]) carried out here, where the engine lives, with
//! the same code the app's own menus use for files, audio and windows.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use olh_audio::midi::{MidiInputs, MidiOutputs};
use olh_audio::{AudioManager, RestartError, StreamRequest};
use olh_core::control::{self, AudioRequest, Command, Host, Ui, Window};
use olh_core::session::Session;
use olh_core::{ChainMeters, Engine, PluginDescriptor, PluginMeters, SlotId};
use olh_plugins::scanner::{Rescan, RescanOptions, Worker};
use serde_json::{json, Value};

use crate::editor_window::EditorWindows;
use crate::settings::AppSettings;
use crate::ui::{self, midi::KeyEnd, ParamWindow, UiState};

/// How long a picture of the window waits for the interface to settle:
/// a window just opened fades in.
pub const SCREENSHOT_SETTLE: std::time::Duration = std::time::Duration::from_millis(350);

/// A picture of the window an agent asked for, to take when it is due.
pub struct PendingScreenshot {
    pub at: std::time::Instant,
    pub path: PathBuf,
    /// Who to answer once it is written; none for one asked for inside a
    /// batch.
    #[cfg(unix)]
    pub request: Option<control::server::Request>,
    /// The picture once asked of the system, while it is being taken.
    pub taking: Option<crate::screenshot::Taking>,
}

/// Something only the window can do, asked for by a command and done on
/// the next frame.
pub enum UiRequest {
    /// Take a picture of the window and write it here.
    Screenshot(PathBuf),
    /// Close the app.
    Quit,
    /// Fill the screen with the window, or stop.
    ToggleFullscreen,
}

/// The socket agents send commands to, while agent control is on.
#[derive(Default)]
pub struct Agents {
    #[cfg(unix)]
    server: Option<control::server::Server>,
    /// Pictures of the window waiting to be taken.
    pub screenshots: Vec<PendingScreenshot>,
    /// Why the socket could not be opened, if it could not.
    pub problem: Option<String>,
}

impl Agents {
    /// Take commands, or stop taking them.
    pub fn set_enabled(&mut self, on: bool) {
        #[cfg(unix)]
        {
            if !on {
                self.server = None;
                self.problem = None;
                return;
            }
            if self.server.is_some() {
                return;
            }
            // The interface looks for commands every frame, so nothing
            // needs waking.
            let path = control::server::default_socket_path();
            match control::server::Server::start(&path, None) {
                Ok(server) => {
                    log::info!("taking agent commands at {}", path.display());
                    self.server = Some(server);
                    self.problem = None;
                }
                Err(problem) => {
                    log::warn!("agent control: {problem}");
                    self.problem = Some(problem);
                }
            }
        }
        #[cfg(not(unix))]
        {
            if on {
                self.problem = Some("agent control needs macOS or Linux for now".into());
            }
        }
    }

    /// The next command waiting.
    #[cfg(unix)]
    pub fn next(&self) -> Option<control::server::Request> {
        self.server.as_ref()?.try_next()
    }

    /// Where agents connect, while they can.
    pub fn socket(&self) -> Option<PathBuf> {
        #[cfg(unix)]
        {
            self.server.as_ref().map(|s| s.path().to_path_buf())
        }
        #[cfg(not(unix))]
        {
            None
        }
    }
}

/// Keep what plugins said about their widths when they were loaded, for
/// the plugin list now and at the next launch.
pub fn learn_widths(engine: &Engine, plugins: &mut [PluginDescriptor]) {
    let learned: Vec<PluginDescriptor> = engine
        .chains()
        .iter()
        .flat_map(|chain| chain.slots())
        .filter(|slot| slot.widths().is_some() || slot.widens().is_some())
        .map(|slot| slot.descriptor().clone())
        .collect();
    for descriptor in learned {
        let listed = plugins.iter_mut().find(|p| {
            p.same_plugin(&descriptor)
                && ((p.widths.is_none() && descriptor.widths.is_some())
                    || (p.widens.is_none() && descriptor.widens.is_some()))
        });
        if let Some(listed) = listed {
            listed.widths = listed.widths.or(descriptor.widths);
            listed.widens = listed.widens.or(descriptor.widens);
            olh_plugins::widths::remember(&descriptor);
        }
    }
}

fn file_stem(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// A picture of the app's window, saved as PNG.
pub fn write_png(picture: &crate::thumbnails::Picture, path: &Path) -> Result<(), String> {
    let bytes = picture
        .to_png()
        .map_err(|e| format!("Could not write {}: {e}", path.display()))?;
    std::fs::write(path, bytes).map_err(|e| format!("Could not write {}: {e}", path.display()))
}

/// Where a picture of the window goes unless an agent says.
pub fn screenshot_path(asked: Option<PathBuf>) -> PathBuf {
    asked.unwrap_or_else(|| {
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S%.3f");
        std::env::temp_dir().join(format!("openlivehost-{stamp}.png"))
    })
}

/// The parts of the app that lie outside the engine, borrowed for one
/// command (or one menu choice that shares its code).
pub struct AppHost<'a> {
    /// What only the window can do, for the next frame.
    pub ui_requests: &'a mut Vec<UiRequest>,
    pub plugins: &'a mut Vec<PluginDescriptor>,
    pub editors: &'a mut EditorWindows,
    pub state: &'a mut UiState,
    pub presets: &'a mut HashMap<SlotId, Arc<ui::PresetList>>,
    pub session_path: &'a mut Option<PathBuf>,
    pub settings: &'a mut AppSettings,
    pub audio: &'a mut AudioManager,
    pub dropouts: &'a mut u64,
    /// What opening the session reported, for the Issues window.
    pub session_notes: &'a mut Vec<String>,
    pub rescan: &'a mut Option<Rescan>,
    pub midi: &'a MidiInputs,
    pub midi_out: &'a MidiOutputs,
    pub thumbnails: &'a mut crate::thumbnails::Thumbnails,
    /// The engine's figures as the window last read them.
    pub last_stats: Option<olh_core::EngineStats>,
}

impl AppHost<'_> {
    fn slot_title(engine: &Engine, slot: SlotId) -> Option<String> {
        let chain = engine.chain(engine.chain_of(slot)?)?;
        let plugin = engine.slot(slot)?;
        Some(format!("{} — {}", plugin.descriptor().name, chain.name()))
    }

    /// Open the plugin's own editor, or the generic parameter window if it
    /// has none (or this platform cannot host it).
    pub fn open_editor(&mut self, engine: &mut Engine, slot: SlotId) -> Result<(), String> {
        let title = Self::slot_title(engine, slot).ok_or("That plugin is gone")?;
        let has_editor = engine
            .slot_mut(slot)
            .and_then(|s| s.instance_mut())
            .is_some_and(|i| i.has_editor());
        if has_editor && EditorWindows::supported() {
            match self.editors.open(engine, slot, &title) {
                Ok(()) => return Ok(()),
                Err(err) => {
                    self.open_params(engine, slot)?;
                    return Err(format!("{title}: {err}; its parameters are shown instead"));
                }
            }
        }
        self.open_params(engine, slot)
    }

    pub fn open_params(&mut self, engine: &mut Engine, slot: SlotId) -> Result<(), String> {
        if self.state.param_windows.iter().any(|w| w.slot == slot) {
            return Ok(());
        }
        let title = Self::slot_title(engine, slot).ok_or("That plugin is gone")?;
        let params = engine.params(slot).map_err(|e| format!("{title}: {e}"))?;
        self.state.param_windows.push(ParamWindow {
            slot,
            title,
            params,
            filter: String::new(),
            open: true,
        });
        Ok(())
    }

    /// Restart audio as asked. Only once it runs are the settings kept for
    /// the next launch: a device that is not there leaves audio as it was,
    /// and one that fails to start leaves the settings that worked, with a
    /// way back to them (see [`AudioManager::last_working`]).
    pub fn apply_audio(
        &mut self,
        engine: &mut Engine,
        request: StreamRequest,
    ) -> Result<(), String> {
        let name = |audio: &AudioManager, id: &str| {
            audio
                .devices()
                .iter()
                .find(|d| d.id == id)
                .map_or_else(|| id.to_string(), |d| d.name.clone())
        };
        match self.audio.restart(engine, request.clone()) {
            Ok(()) => {
                self.settings.input_device = request.input.clone();
                self.settings.output_device = request.output.clone();
                self.settings.sample_rate = request.sample_rate;
                self.settings.buffer_size = request.buffer_size;
                self.settings.processing_threads = request.threads;
                self.settings.save();
                self.state.audio_draft = Default::default();
                Ok(())
            }
            Err(RestartError::Missing(device)) => Err(format!(
                "Audio device: {} is not connected. Audio goes on as it was; nothing was changed",
                name(self.audio, &device)
            )),
            Err(RestartError::Failed(reason)) => {
                let back = self
                    .audio
                    .last_working()
                    .and_then(|r| r.output.clone().or(r.input.clone()))
                    .map(|id| name(self.audio, &id));
                Err(match back {
                    Some(back) => format!(
                        "Audio device: {reason} — no sound is going out. The settings that \
                         worked are kept: Audio device → Go back to {back}"
                    ),
                    None => format!("Audio device: {reason} — no sound is going out"),
                })
            }
        }
    }

    fn audio_status(&self) -> Value {
        match self.audio.info() {
            Some(info) => json!({
                "device": info.device_name,
                "device_id": info.device_id,
                "sample_rate": info.sample_rate,
                "buffer_size": info.buffer_size,
                "inputs": info.inputs,
                "outputs": info.outputs,
                "round_trip_ms": info.round_trip_ms(),
                "threads": info.threads,
            }),
            None => Value::Null,
        }
    }
}

impl Host for AppHost<'_> {
    fn name(&self) -> &str {
        "the app"
    }

    fn plugins(&mut self) -> Vec<PluginDescriptor> {
        self.plugins.clone()
    }

    fn session_path(&self) -> Option<PathBuf> {
        self.session_path.clone()
    }

    fn new_session(&mut self, engine: &mut Engine) {
        self.editors.close_all(engine);
        self.state.param_windows.clear();
        self.presets.clear();
        engine.new_session();
        self.session_notes.clear();
        *self.session_path = None;
        self.state.selected_chain = None;
    }

    fn open_session(&mut self, engine: &mut Engine, path: &Path) -> Result<Vec<String>, String> {
        let session =
            Session::load(path).map_err(|e| format!("Could not open {}: {e}", path.display()))?;
        self.editors.close_all(engine);
        self.state.param_windows.clear();
        self.presets.clear();
        let warnings = engine.load_session(session);
        self.session_notes.clone_from(&warnings);
        self.state.show_issues |= !warnings.is_empty();
        learn_widths(engine, self.plugins);
        if engine.name().is_empty() {
            engine.set_name(file_stem(path));
            engine.clear_modified();
        }
        *self.session_path = Some(path.to_path_buf());
        self.state.selected_chain = engine.chains().first().map(|c| c.id());
        self.settings.last_session = Some(path.to_path_buf());
        self.settings.save();
        Ok(warnings)
    }

    fn save_session(
        &mut self,
        engine: &mut Engine,
        path: Option<&Path>,
    ) -> Result<PathBuf, String> {
        let path = path
            .map(Path::to_path_buf)
            .or_else(|| self.session_path.clone())
            .ok_or("The show has no file yet: give save_session a path")?;
        if engine.name().is_empty() {
            engine.set_name(file_stem(&path));
        }
        engine
            .to_session()
            .save(&path)
            .map_err(|e| format!("Could not save: {e}"))?;
        engine.clear_modified();
        *self.session_path = Some(path.clone());
        self.settings.last_session = Some(path.clone());
        self.settings.save();
        Ok(path)
    }

    fn plugin_added(&mut self, engine: &mut Engine, _slot: SlotId) {
        learn_widths(engine, self.plugins);
    }

    fn changed(&mut self, engine: &mut Engine, command: &Command, reply: &Value) {
        // What the menus do when a plugin is put in another's place.
        if let Command::ReplacePlugin { .. } = command {
            if let Some(slot) = reply["slot"].as_u64().map(SlotId) {
                self.presets.remove(&slot);
                self.editors.close(engine, slot);
                self.state.param_windows.retain(|w| w.slot != slot);
            }
        }
        if let Command::RemovePlugin { .. } | Command::RemoveChain { .. } = command {
            self.state
                .param_windows
                .retain(|w| engine.slot(w.slot).is_some());
        }
    }

    fn preset_files(&mut self, plugin: &PluginDescriptor) -> Vec<PathBuf> {
        olh_plugins::presets::find(plugin)
            .into_iter()
            .map(|p| p.path)
            .collect()
    }

    fn preset_path(&mut self, plugin: &PluginDescriptor, name: &str) -> Result<PathBuf, String> {
        olh_plugins::presets::path_for(plugin, name)
            .map_err(|e| format!("Could not save the preset: {e}"))
    }

    fn stats(&mut self, engine: &mut Engine) -> olh_core::EngineStats {
        self.last_stats.unwrap_or_else(|| engine.stats())
    }

    fn meters(&mut self, engine: &mut Engine, chain: olh_core::ChainId) -> Option<ChainMeters> {
        // The meters the window shows: reading the engine's would take the
        // peaks away from them.
        let shown = self.state.meters.get(&chain)?;
        let slots: Vec<SlotId> = engine
            .chain(chain)?
            .slots()
            .iter()
            .map(|s| s.id())
            .collect();
        Some(ChainMeters {
            input: shown.input.hold.clone(),
            output: shown.output.hold.clone(),
            faults: shown.faults,
            plugins: slots
                .into_iter()
                .filter_map(|slot| {
                    let bars = shown.plugins.get(&slot)?;
                    Some(PluginMeters {
                        slot,
                        input: bars.input.hold.clone(),
                        output: bars.output.hold.clone(),
                    })
                })
                .collect(),
        })
    }

    fn status(&mut self, _engine: &mut Engine) -> Value {
        json!({
            "audio_device": self.audio_status(),
            "dropouts": *self.dropouts,
            "audio_failure": self.audio.failure(),
            "rescanning": self.rescan.is_some(),
        })
    }

    fn audio_devices(&mut self) -> Result<Value, String> {
        self.audio.refresh_devices();
        let request = self.audio.request();
        Ok(json!({
            "devices": self.audio.devices().iter().map(|d| json!({
                "id": d.id,
                "name": d.name,
                "inputs": d.inputs,
                "outputs": d.outputs,
                "sample_rates": d.sample_rates,
                "buffer_sizes": [d.buffer_size_range.0, d.buffer_size_range.1],
                "sample_rate": d.sample_rate,
                "buffer_size": d.buffer_size,
                "default_input": d.is_default_input,
                "default_output": d.is_default_output,
            })).collect::<Vec<_>>(),
            "asked_for": {
                "input": request.input,
                "output": request.output,
                "sample_rate": request.sample_rate,
                "buffer_size": request.buffer_size,
                "threads": request.threads,
            },
            "running": self.audio_status(),
        }))
    }

    fn set_audio(&mut self, engine: &mut Engine, asked: AudioRequest) -> Result<Value, String> {
        let current = self.audio.request().clone();
        let request = StreamRequest {
            input: asked.input.or(current.input),
            output: asked.output.or(current.output),
            sample_rate: asked.sample_rate.or(current.sample_rate),
            buffer_size: asked.buffer_size.or(current.buffer_size),
            threads: asked.threads.or(current.threads),
        };
        self.apply_audio(engine, request)?;
        Ok(json!({ "running": self.audio_status() }))
    }

    fn midi_ports(&mut self) -> Result<Value, String> {
        Ok(json!({
            "inputs": self.midi.port_names(),
            "outputs": self.midi_out.port_names(),
        }))
    }

    fn rescan_plugins(&mut self) -> Result<String, String> {
        if self.rescan.is_some() {
            return Ok("A rescan is already running".into());
        }
        // New plugins are loaded in scanner processes, never here; the app
        // takes the result when it is done.
        let worker = Worker::this_program()
            .map_err(|e| format!("Could not rescan: this program was not found: {e}"))?;
        *self.rescan = Some(Rescan::start(RescanOptions::new(worker)));
        self.state.rescan = Some(Default::default());
        Ok("Rescanning the plugins; list_plugins shows them once it is done".into())
    }

    fn export_load_history(&mut self, engine: &mut Engine, path: &Path) -> Result<String, String> {
        let history = engine.load_history();
        if history.is_empty() {
            return Err("Nothing has been recorded yet".into());
        }
        let csv = ui::timeline::to_csv(history.points(), history.markers());
        std::fs::write(path, csv).map_err(|e| format!("Could not export: {e}"))?;
        Ok(format!(
            "Exported {} measurements to {}",
            history.len(),
            path.display()
        ))
    }

    fn reset_dropouts(&mut self) -> Result<(), String> {
        *self.dropouts = 0;
        Ok(())
    }

    fn log_file(&mut self) -> Option<PathBuf> {
        crate::logging::file()
    }

    fn settings_across_kinds_changed(&mut self, allow: bool) {
        self.settings.settings_across_kinds = allow;
        self.settings.save();
    }

    fn ui(&mut self, engine: &mut Engine, request: Ui) -> Result<Value, String> {
        match request {
            Ui::OpenEditor(slot) => {
                self.state.selected_slot = Some(slot);
                self.open_editor(engine, slot)?;
            }
            Ui::CloseEditor(slot) => {
                self.editors.close(engine, slot);
                self.state.param_windows.retain(|w| w.slot != slot);
            }
            Ui::OpenParams(slot) => self.open_params(engine, slot)?,
            Ui::TakeThumbnail(slot) => {
                if !self.editors.take_picture(slot) {
                    return Err(
                        "Open the plugin's editor (open_editor) to take a picture of it".into(),
                    );
                }
                return Ok(json!({ "message": "Taking a picture of the editor" }));
            }
            Ui::RemoveThumbnail(slot) => {
                let plugin = engine
                    .slot(slot)
                    .map(|s| s.descriptor().clone())
                    .ok_or("That plugin is gone")?;
                self.thumbnails.remove(&crate::app::thumbnail_key(&plugin));
            }
            Ui::ShowWindow {
                window,
                show,
                slot,
                cue,
            } => {
                let state = &mut *self.state;
                match window {
                    Window::AudioSettings => state.show_audio_settings = show,
                    Window::Routing => state.show_routing = show,
                    Window::Mappings => state.show_mappings = show,
                    Window::MidiRouting => {
                        state.show_midi_routing = show;
                        if let Some(slot) = slot {
                            state.selected_midi_route = engine
                                .midi_routes()
                                .iter()
                                .find(|r| r.to.slot() == Some(slot))
                                .map(|r| r.id);
                        }
                    }
                    Window::CueLists => {
                        state.show_cue_lists = show;
                        if cue.is_some() {
                            state.selected_cue = cue;
                        }
                    }
                    Window::Osc => state.show_osc = show,
                    Window::Controllers => state.show_controllers = show,
                    Window::Transport => state.show_transport = show,
                    Window::Timeline => state.show_timeline = show,
                    Window::PluginList => state.show_browser = show,
                    Window::Thumbnails => state.show_thumbnails = show,
                    Window::Issues => state.show_issues = show,
                    Window::PluginSnapshots => {
                        state.plugin_snapshots = if show {
                            Some(slot.ok_or("Name the plugin whose snapshots to show")?)
                        } else {
                            None
                        };
                    }
                }
            }
            Ui::Select { chain, slot } => {
                self.state.selected_slot = slot;
                self.state.selected_chain = chain.or_else(|| slot.and_then(|s| engine.chain_of(s)));
            }
            Ui::LearnKey { route, end } => {
                self.state.key_learn = end.map(|end| {
                    (
                        route,
                        match end {
                            control::KeyEnd::Lowest => KeyEnd::Lowest,
                            control::KeyEnd::Highest => KeyEnd::Highest,
                        },
                    )
                });
                if end.is_some() {
                    return Ok(json!({ "message": "Play the key on the keyboard" }));
                }
            }
            Ui::Screenshot(path) => {
                // Within a batch nothing can wait for the picture: it is
                // written when the next frame has been drawn.
                let path = screenshot_path(path);
                self.ui_requests.push(UiRequest::Screenshot(path.clone()));
                return Ok(json!({ "path": path, "written_after_this_frame": true }));
            }
            Ui::RevealLog => {
                let path = crate::logging::file().ok_or("There is no log file")?;
                crate::app::reveal(&path)
                    .map_err(|e| format!("Could not show {}: {e}", path.display()))?;
            }
            Ui::Quit => {
                self.ui_requests.push(UiRequest::Quit);
                return Ok(json!({ "message": "Quitting" }));
            }
        }
        Ok(json!({}))
    }
}

/// The command an agent sends to do what an action of the app does. Every
/// action is listed (no wildcard), so a new one cannot be added without
/// saying how an agent does the same; a test checks each name is a command.
#[cfg(test)]
pub fn command_for(action: &ui::Action) -> Option<&'static str> {
    use ui::Action as A;
    Some(match action {
        // The operator's own switch: an agent cannot turn itself on.
        A::SetAgentControl(_) => return None,
        A::NewSession => "new_session",
        A::OpenSession => "open_session",
        A::SaveSession | A::SaveSessionAs | A::SaveThen(_) => "save_session",
        A::Quit | A::QuitNow => "quit",
        A::AddChain(_) => "add_chain",
        A::RemoveChain(_) => "remove_chain",
        A::RenameChain(..) => "rename_chain",
        A::SetChainColor(..) | A::SetPinnedChain(_) => "set_chain",
        A::ShowChain(_) => "select",
        A::DuplicateChain(_) => "duplicate_chain",
        A::SetChainShape(..) => "set_chain_shape",
        A::SetStereoFrom(..) => "set_stereo_from",
        A::MoveChain(..) | A::MoveChainTo(..) => "move_chain",
        A::SetInputGain(..)
        | A::SetOutputGain(..)
        | A::SetMute(..)
        | A::SetChainBypass(..)
        | A::SetChainSafe(..)
        | A::SetChainMidiMute(..) => "set_chain",
        A::SetLatencyCompensation(_) => "set_latency_compensation",
        A::SetChainInput(..) => "set_chain_input",
        A::SetChainFeed(..) => "set_chain_feed",
        A::SetChainOutput(..) => "set_chain_output",
        A::AddPlugin(..) => "add_plugin",
        A::RemovePlugin(_) => "remove_plugin",
        A::MovePlugin(..) => "move_plugin",
        A::CopyPlugin(..) => "copy_plugin",
        A::SetBypass(..)
        | A::SetSlotSafe(..)
        | A::SetSlotMidiMute(..)
        | A::SetPluginOff(..)
        | A::SetPluginMute(..) => "set_plugin",
        A::StartRenamingPlugin(..) | A::RenamePlugin(..) => "rename_plugin",
        A::StartReplacingPlugin(_) | A::ReplacePlugin(..) => "replace_plugin",
        A::ShowPluginSnapshots(_) => "show_window",
        A::AddPluginSnapshot(_) => "add_plugin_snapshot",
        A::UpdatePluginSnapshot(..) => "update_plugin_snapshot",
        A::RecallPluginSnapshot(..) => "recall_plugin_snapshot",
        A::RenamePluginSnapshot(..) => "rename_plugin_snapshot",
        A::DeletePluginSnapshot(..) => "delete_plugin_snapshot",
        A::MovePluginSnapshot(..) => "move_plugin_snapshot",
        A::AddPluginSnapshotCue(..) => "add_plugin_snapshot_cue",
        A::CopyPluginSettings(..) => "copy_plugin_settings",
        A::SavePluginSettings(_) => "save_plugin_settings",
        A::LoadPluginSettings(_) => "load_plugin_settings",
        A::LoadFactoryPreset(..) | A::LoadPresetFile(..) | A::OpenPresetFile(_) => "load_preset",
        A::StartSavingPreset(_) | A::SavePreset(..) => "save_preset",
        A::RefreshPresets(_) => "list_presets",
        A::SetSettingsAcrossKinds(_) => "set_settings_across_kinds",
        A::SetOsc(..) => "set_osc",
        A::AddOscDestination => "add_osc_destination",
        A::UpdateOscDestination(_) => "update_osc_destination",
        A::RemoveOscDestination(_) => "remove_osc_destination",
        A::SetTriggersWhenArmed(..) => "set_triggers_when_armed",
        A::AddController(_) => "add_controller",
        A::LoadController => "load_controller",
        A::SaveController(_) => "save_controller",
        A::UpdateController(_) => "update_controller",
        A::RemoveController(_) => "remove_controller",
        A::AddControl(..) => "add_control",
        A::LearnControl(_) => "learn_control",
        A::AddControllerMap => "add_controller_map",
        A::DuplicateControllerMap(_) => "duplicate_controller_map",
        A::RenameControllerMap(..) => "rename_controller_map",
        A::RemoveControllerMap(_) => "remove_controller_map",
        A::ActivateControllerMap(_) => "activate_controller_map",
        A::AssignControl(..) => "assign_control",
        A::UpdateAssignment(..) => "update_assignment",
        A::RemoveAssignment(..) => "remove_assignment",
        A::CopyAssignment(..) => "copy_assignment",
        A::SetTouchTurn(_) => "set_touch_turn",
        A::SetQuickAssign(_) => "set_quick_assign",
        A::RestartPlugin(_) => "restart_plugin",
        A::SetSidechain(..) => "set_sidechain",
        A::OpenEditor(_) => "open_editor",
        A::TakeThumbnail(_) => "take_thumbnail",
        A::RemoveThumbnail(_) => "remove_thumbnail",
        A::OpenParams(_) => "open_params",
        A::CaptureSnapshot(_) => "capture_snapshot",
        A::UpdateSnapshot(_) | A::UpdateChosenSnapshot => "update_snapshot",
        A::RecallSnapshot(_) => "recall_snapshot",
        A::RenameSnapshot(..) => "rename_snapshot",
        A::DeleteSnapshot(_) => "delete_snapshot",
        A::SetRecallMode(_) => "set_recall_mode",
        A::RecallNextSnapshot => "recall_next_snapshot",
        A::RecallPreviousSnapshot => "recall_previous_snapshot",
        A::SetSnapshotFilter(..) => "set_snapshot_filter",
        A::SetDefaultSnapshotFilter(_) => "set_default_snapshot_filter",
        A::SetSnapshotOptions(_) => "set_snapshot_options",
        A::MoveSnapshot(..) => "move_snapshot",
        A::MoveSnapshotFolder(..) => "move_snapshot_folder",
        A::AddSnapshotFolder(_) => "add_snapshot_folder",
        A::RenameSnapshotFolder(..) => "rename_snapshot_folder",
        A::SetSnapshotFolderCollapsed(..) => "set_snapshot_folder_collapsed",
        A::RemoveSnapshotFolder(_) => "remove_snapshot_folder",
        A::AddCue(..) => "add_snapshot_cue",
        A::RemoveCue(_) => "remove_cue",
        A::MoveCue(..) => "move_cue",
        A::CopyCue(..) => "copy_cue",
        A::GoCue(_) => "fire_cue",
        A::NextCue => "go",
        A::PreviousCue => "go_back",
        A::SetNextCue(_) => "set_next_cue",
        A::StepCue(_) => "step_cue",
        A::GoToTop => "go_to_top",
        A::StopAllCues => "stop_all_cues",
        A::ShowCueLists(_) => "show_window",
        A::AddCueList => "add_cue_list",
        A::RenameCueList(..) => "rename_cue_list",
        A::SetCueListNumber(..) => "set_cue_list_number",
        A::RemoveCueList(_) => "remove_cue_list",
        A::ArmCueList(_) => "arm_cue_list",
        A::NewCue(..) => "add_cue",
        A::UpdateCue(_) => "update_cue",
        A::SetTempo(_) => "set_tempo",
        A::TapTempo => "tap_tempo",
        A::TogglePlay => "toggle_transport",
        A::ReturnToZero => "return_to_zero",
        A::SetTimeSignature(_) => "set_time_signature",
        A::SetMidiClock(_) => "set_midi_clock",
        A::SetTapSettings(_) => "set_tap_settings",
        A::Learn(_) => "midi_learn",
        A::CancelLearn => "cancel_midi_learn",
        A::RemoveMapping(_) => "remove_mapping",
        A::SetMappingTransform(..) => "update_mapping",
        A::ShowMidiRouting(_) => "show_window",
        A::AddMidiRoute(..) => "add_midi_route",
        A::UpdateMidiRoute(_) => "update_midi_route",
        A::RemoveMidiRoute(_) => "remove_midi_route",
        A::MoveMidiRoute(..) => "move_midi_route",
        A::LearnKey(_) => "learn_key",
        A::StopAllNotes => "stop_all_notes",
        A::SetMidiPortLabel(..) => "set_midi_port_label",
        A::MoveMidiPort(..) => "move_midi_port",
        A::ToggleRoute(..) => "add_route",
        A::ApplyAudioSettings(_) => "set_audio",
        A::RefreshDevices => "list_audio_devices",
        A::RescanPlugins => "rescan_plugins",
        A::ToggleTimeline => "show_window",
        A::ClearLoadHistory => "clear_load_history",
        A::ExportLoadHistory => "export_load_history",
        A::ResetDropouts => "reset_dropouts",
        A::ShowLastDropout | A::ShowIssues => "show_window",
        // What opening said is the operator's to read; an agent is told it
        // by open_session, and reads each plugin's error from get_chain.
        A::DismissSessionNotes => return None,
        A::ShowLog => "show_log",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every action of the app has a command that does the same.
    #[test]
    fn every_action_of_the_app_has_a_command() {
        use olh_core::layout::Shape;
        use olh_core::{ChainId, CueId};
        let names: std::collections::HashSet<&str> =
            control::catalogue().iter().map(|c| c.name).collect();
        // A sample of actions; the exhaustive match in command_for covers
        // the rest at compile time, this checks the names it gives.
        let actions = [
            ui::Action::AddChain(Shape::even(2)),
            ui::Action::RemoveChain(ChainId(1)),
            ui::Action::GoCue(CueId(1)),
            ui::Action::ToggleTimeline,
            ui::Action::ShowLog,
            ui::Action::RescanPlugins,
        ];
        for action in &actions {
            let name = command_for(action).unwrap();
            assert!(names.contains(name), "{name}");
        }
        // And every name the match can give.
        let source = include_str!("agent.rs");
        let start = source.find("pub fn command_for").unwrap();
        let end = source[start..].find("\n}\n").unwrap() + start;
        for piece in source[start..end].split("=> \"").skip(1) {
            let name = &piece[..piece.find('"').unwrap()];
            assert!(names.contains(name), "{name} is not a command");
        }
    }
}
