//! The header (session, menus, status lights, tempo), the MIDI-learn notice
//! under it, and the status bar at the bottom of the window.

use eframe::egui::{self, Align, Align2, DragValue, Label, Layout, Margin, RichText, Ui};
use olh_audio::{Latency, StreamInfo, NULL_DEVICE_ID};
use olh_core::layout::Shape;
use olh_core::{ControlTarget, EngineStats};

use super::kit::{self, Led, Pill};
use super::{processing, theme, widgets, Action, UiState, MONO_IN_HINT};

pub struct TopBarInfo<'a> {
    pub session_name: &'a str,
    /// File the session was last saved to or opened from.
    pub session_file: Option<String>,
    pub modified: bool,
    pub stream: Option<&'a StreamInfo>,
    pub stats: EngineStats,
    /// Dropouts since the count was last reset.
    pub xruns: u64,
    pub tempo: f64,
    /// Description of the target waiting for a MIDI message, if any.
    pub learning: Option<String>,
    pub midi_ports: usize,
    pub latency_compensation: bool,
    /// The snapshot recalled last, from anywhere.
    pub snapshot: Option<(olh_core::SnapshotId, String)>,
    /// Settings of one kind of plugin may be put on another.
    pub settings_across_kinds: bool,
    /// Agents and scripts may control the show.
    pub agent_control: bool,
    /// Quick Assign is on.
    pub quick_assign: bool,
    pub playing: bool,
    /// Where the transport is: `12.3.1`.
    pub position: String,
    pub time_signature: olh_core::transport::TimeSignature,
    /// Following a MIDI clock: on or off, from which input, whether one
    /// is arriving.
    pub clock: super::transport::ClockInfo<'a>,
}

/// The state of the audio device, as a light and a word.
pub fn audio_light(stream: Option<&StreamInfo>, running: bool) -> (Led, String) {
    match stream {
        Some(stream) if running && stream.device_id == NULL_DEVICE_ID => {
            (Led::Caution, "No device".to_string())
        }
        Some(stream) if running => (Led::On, shorten(&stream.device_name, 22)),
        _ => (Led::Alert, "Stopped".to_string()),
    }
}

/// The state of the processor: calm, busy, or out of time.
pub fn cpu_light(load: f32, peak: f32) -> Led {
    if load >= 0.8 || peak >= 1.0 {
        Led::Alert
    } else if load >= 0.5 || peak >= 0.75 {
        Led::Caution
    } else {
        Led::On
    }
}

/// `text` cut to `max` characters, with an ellipsis if anything was lost.
pub fn shorten(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let kept: String = text.chars().take(max.saturating_sub(1)).collect();
        format!("{}…", kept.trim_end())
    }
}

/// `48`, `44.1`: a sample rate in kHz.
fn kilohertz(rate: f64) -> String {
    let text = format!("{:.1}", rate / 1000.0);
    text.strip_suffix(".0").map(str::to_string).unwrap_or(text)
}

pub fn header(ui: &mut Ui, info: &TopBarInfo<'_>, state: &mut UiState, actions: &mut Vec<Action>) {
    kit::card_frame()
        .inner_margin(Margin::symmetric(14, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.set_height(theme::TOUCH);
                // How much room there is decides how much is said: the
                // Quick Assign pill, when it is on, takes the MIDI light's
                // place and, when narrower still, the transport position's.
                let room = ui.available_width();
                let roomy = room >= 1120.0;
                let (midi_room, position_room) = if info.quick_assign {
                    (room >= 1400.0, room >= 1240.0)
                } else {
                    (roomy, roomy)
                };

                session_title(ui, info, if roomy { 240.0 } else { 170.0 });
                // A hairline between what the session is and what can be done.
                let (divider, _) =
                    ui.allocate_exact_size(egui::vec2(13.0, 26.0), egui::Sense::hover());
                ui.painter().vline(
                    divider.center().x,
                    divider.y_range(),
                    egui::Stroke::new(1.0, theme::HAIRLINE),
                );
                menus(ui, info, state, actions);

                kit::right_aligned(ui, "status", |ui| {
                    ui.spacing_mut().item_spacing.x = if roomy { 22.0 } else { 14.0 };
                    // Narrow, the latency waits in Setup → Audio device;
                    // narrow with Quick Assign on (setting up, not a show),
                    // so do the dropouts and the snapshot.
                    let showing = !(info.quick_assign && !roomy);
                    audio_block(ui, info, state);
                    if roomy {
                        latency_block(ui, info, state);
                    }
                    cpu_light_block(ui, info, state);
                    if showing {
                        dropouts_light(ui, info, actions);
                    }
                    if midi_room {
                        midi_light(ui, info, state);
                    }
                    if showing {
                        snapshot_block(ui, info, state);
                    }
                    if info.quick_assign {
                        // Hard to miss while it is on: every touch maps.
                        if Pill::new("Quick Assign")
                            .kind(kit::Kind::Caution)
                            .show(ui)
                            .on_hover_text("Press to stop linking controls (⌘⇧A)")
                            .clicked()
                        {
                            actions.push(Action::SetQuickAssign(false));
                        }
                    }
                    transport_block(ui, info, position_room, state, actions);
                    tempo(ui, info, state, actions);
                });
            });
        });
}

fn session_title(ui: &mut Ui, info: &TopBarInfo<'_>, max_width: f32) {
    let name = if info.session_name.is_empty() {
        "Untitled"
    } else {
        info.session_name
    };
    let saved = match (&info.session_file, info.modified) {
        (Some(file), true) => format!("{file} · unsaved changes"),
        (Some(file), false) => file.clone(),
        (None, true) => "Not saved yet".to_string(),
        (None, false) => "New session".to_string(),
    };
    ui.allocate_ui_with_layout(
        egui::vec2(max_width, theme::TOUCH),
        Layout::top_down(Align::Min),
        |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.add(Label::new(kit::title(name)).truncate());
            kit::text_row(ui, |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if info.modified {
                    kit::led(ui, Led::Caution);
                }
                ui.add(Label::new(kit::hint(saved)).truncate());
            });
        },
    );
}

fn menus(ui: &mut Ui, info: &TopBarInfo<'_>, state: &mut UiState, actions: &mut Vec<Action>) {
    // Not a `MenuBar`: that takes the rest of the row, and the status lights
    // need it.
    ui.scope(|ui| {
        egui::containers::menu::menu_style(ui.style_mut());
        // Words without a frame, but with a fingertip of room around each.
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.spacing_mut().button_padding = egui::vec2(12.0, 8.0);
        let label = |text: &str| RichText::new(text).font(theme::medium(theme::SIZE_BODY));
        ui.menu_button(label("Session"), |ui| {
            kit::menu_spacing(ui);
            if ui.button("New").clicked() {
                actions.push(Action::NewSession);
                ui.close();
            }
            if ui.button("Open…").clicked() {
                actions.push(Action::OpenSession);
                ui.close();
            }
            ui.separator();
            if ui.button("Save").clicked() {
                actions.push(Action::SaveSession);
                ui.close();
            }
            if ui.button("Save as…").clicked() {
                actions.push(Action::SaveSessionAs);
                ui.close();
            }
        });
        ui.menu_button(label("Chain"), |ui| {
            kit::menu_spacing(ui);
            for (label, shape) in [
                ("Add mono chain", Shape::even(1)),
                ("Add stereo chain", Shape::even(2)),
                ("Add mono in, stereo out chain", Shape::mono_in(2)),
                ("Add 4-channel chain", Shape::even(4)),
                ("Add 6-channel chain", Shape::even(6)),
                ("Add 8-channel chain", Shape::even(8)),
            ] {
                let button = ui.button(label);
                let button = if shape.widens() {
                    button.on_hover_text(MONO_IN_HINT)
                } else {
                    button
                };
                if button.clicked() {
                    actions.push(Action::AddChain(shape));
                    ui.close();
                }
            }
            ui.separator();
            let selected = state.selected_chain;
            if ui
                .add_enabled(
                    selected.is_some(),
                    egui::Button::new("Duplicate selected chain"),
                )
                .on_hover_text("A muted copy, right after it")
                .on_disabled_hover_text("Select a chain first")
                .clicked()
            {
                if let Some(id) = selected {
                    actions.push(Action::DuplicateChain(id));
                }
                ui.close();
            }
        });
        ui.menu_button(label("Setup"), |ui| {
            kit::menu_spacing(ui);
            if ui.button("Audio device…").clicked() {
                state.show_audio_settings = true;
                ui.close();
            }
            if ui.button("Routing matrix…").clicked() {
                state.show_routing = true;
                ui.close();
            }
            if ui.button("MIDI control…").clicked() {
                state.show_mappings = true;
                ui.close();
            }
            if ui
                .button("MIDI routing…")
                .on_hover_text("Which MIDI plays which plugin, filtered and changed on the way")
                .clicked()
            {
                state.show_midi_routing = true;
                ui.close();
            }
            if ui
                .button("Controllers…")
                .on_hover_text("Hardware controllers, and the maps of what their controls drive")
                .clicked()
            {
                state.show_controllers = true;
                ui.close();
            }
            if ui
                .button("Tempo and transport…")
                .on_hover_text("The time signature, following a MIDI clock, tap tempo")
                .clicked()
            {
                state.show_transport = true;
                ui.close();
            }
            if ui
                .button("OSC…")
                .on_hover_text("Control from the network: Companion, Stream Deck, QLab, TouchOSC")
                .clicked()
            {
                state.show_osc = true;
                ui.close();
            }
            if ui
                .button("Stop all notes")
                .on_hover_text("Stop every note the MIDI routes are playing")
                .clicked()
            {
                actions.push(Action::StopAllNotes);
                ui.close();
            }
            ui.separator();
            let mut across = info.settings_across_kinds;
            if kit::check(ui, &mut across, "Settings across plugin kinds")
                .on_hover_text(
                    "Let settings and snapshots of one kind of plugin be put on another, \
                     parameter by parameter: between two versions or formats of a plugin, \
                     say. A reverb's settings on a distortion mean nothing, so this is off \
                     unless you need it. Kept on this computer.",
                )
                .clicked()
            {
                actions.push(Action::SetSettingsAcrossKinds(across));
            }
            let mut agents = info.agent_control;
            if kit::check(ui, &mut agents, "Agent control")
                .on_hover_text(
                    "Let AI agents and scripts on this computer do anything you can do \
                     here, through `olh mcp` and `olh do`: build the show, set plugins, \
                     recall snapshots, fire cues. Nothing on the network can connect, \
                     and what an agent does is shown in the status line. Kept on this \
                     computer.",
                )
                .clicked()
            {
                actions.push(Action::SetAgentControl(agents));
            }
            let mut compensate = info.latency_compensation;
            if kit::check(ui, &mut compensate, "Latency compensation")
                .on_hover_text(
                    "Where chains meet, delay the ones with less plugin latency so they \
                     arrive together with the slowest: no comb filtering between \
                     parallel chains. The slowest path is never made later. Saved with \
                     the session.",
                )
                .clicked()
            {
                actions.push(Action::SetLatencyCompensation(compensate));
                ui.close();
            }
            ui.separator();
            if kit::check(ui, &mut state.show_browser, "Plugin list")
                .on_hover_text(
                    "The list of installed plugins beside the chains. Every chain \
                     can also add plugins from its own Add plugin row.",
                )
                .clicked()
            {
                ui.close();
            }
            if kit::check(ui, &mut state.show_timeline, "CPU timeline")
                .on_hover_text("A recording of the load over time, with dropouts and cues marked")
                .clicked()
            {
                ui.close();
            }
            if crate::editor_window::EditorWindows::supported()
                && kit::check(ui, &mut state.show_thumbnails, "Plugin thumbnails")
                    .on_hover_text(
                        "A picture of each plugin's editor in its row, taken while the \
                         editor is open. Kept on this computer for every copy of the plugin.",
                    )
                    .clicked()
            {
                ui.close();
            }
            ui.separator();
            if ui
                .button("Show log file")
                .on_hover_text(
                    "What the app has been doing, and why something failed: plugins that \
                     could not be loaded, audio devices that went away. The run before is \
                     kept beside it.",
                )
                .clicked()
            {
                actions.push(Action::ShowLog);
                ui.close();
            }
        });
    });
}

fn audio_block(ui: &mut Ui, info: &TopBarInfo<'_>, state: &mut UiState) {
    let (light, word) = audio_light(info.stream, info.stats.running);
    let title = match info.stream {
        Some(stream) if info.stats.running => format!(
            "Audio · {} kHz · {}",
            kilohertz(stream.sample_rate),
            stream.buffer_size
        ),
        _ => "Audio".to_string(),
    };
    let response = kit::status_light(ui, &title, light, &word).on_hover_ui(|ui| {
        kit::tooltip_spacing(ui);
        match info.stream {
            Some(stream) if info.stats.running => {
                ui.label(kit::strong(&stream.device_name));
                ui.label(format!(
                    "{} Hz · {} samples per buffer",
                    stream.sample_rate, stream.buffer_size
                ));
                ui.label(format!("{} in · {} out", stream.inputs, stream.outputs));
                ui.label(format!(
                    "Hardware round trip: {:.1} ms",
                    stream.round_trip_ms()
                ));
                if stream.device_id == NULL_DEVICE_ID {
                    ui.label(
                        RichText::new("Nothing is being heard: no audio device is open.")
                            .color(theme::CAUTION),
                    );
                }
            }
            _ => {
                ui.label(kit::strong("Audio is stopped"));
            }
        }
        ui.label(kit::hint("Click to choose a device"));
    });
    if response.clicked() {
        state.show_audio_settings = true;
    }
}

/// The audio interface's round trip, as its driver reports it. Plugins add
/// to it; each chain says by how much.
fn latency_block(ui: &mut Ui, info: &TopBarInfo<'_>, state: &mut UiState) {
    let stream = info
        .stream
        .filter(|s| info.stats.running && s.device_id != NULL_DEVICE_ID);
    let word = match stream {
        Some(stream) => format!("{:.1} ms", stream.round_trip_ms()),
        None => "None".to_string(),
    };
    let spoken = format!("Interface latency: {word}");
    let response = kit::status_block(ui, "Latency", &spoken, |ui| {
        ui.label(
            RichText::new(&word)
                .font(theme::mono_medium(theme::SIZE_BODY))
                .color(if stream.is_some() {
                    theme::INK
                } else {
                    theme::INK_FAINT
                }),
        );
    })
    .on_hover_ui(|ui| {
        kit::tooltip_spacing(ui);
        ui.label(kit::strong("Audio interface latency"));
        match stream {
            Some(stream) => {
                ui.label(format!(
                    "Round trip {:.2} ms: from the input converter to the output \
                     converter, as the driver reports it, before any plugin.",
                    stream.round_trip_ms()
                ));
                latency_table(ui, stream);
                ui.label(kit::hint(
                    "Plugins add to this: each chain says how much under its plugins.",
                ));
            }
            None => {
                ui.label("No audio device is open.");
            }
        }
        ui.label(kit::hint("Click for the audio device settings"));
    });
    if response.clicked() {
        state.show_audio_settings = true;
    }
}

/// What makes up an interface's latency each way, in milliseconds.
pub fn latency_table(ui: &mut Ui, stream: &StreamInfo) {
    latency_parts_grid(
        ui,
        "latency-parts",
        stream.input_latency,
        stream.output_latency,
        stream.sample_rate,
    );
}

/// The parts of an interface's latency, in and out, in milliseconds.
pub fn latency_parts_grid(
    ui: &mut Ui,
    id: &str,
    input: Latency,
    output: Latency,
    sample_rate: f64,
) {
    let ms = |frames: u32| -> String {
        if sample_rate > 0.0 {
            format!("{:.2}", f64::from(frames) / sample_rate * 1000.0)
        } else {
            format!("{frames} smp")
        }
    };
    // Figures to read, not controls to press: as tall as their text.
    ui.spacing_mut().interact_size.y = 0.0;
    egui::Grid::new(id)
        .num_columns(3)
        .spacing([18.0, 3.0])
        .show(ui, |ui| {
            ui.label(kit::caption("ms"));
            ui.label(kit::caption("In"));
            ui.label(kit::caption("Out"));
            ui.end_row();
            for (name, get) in [
                (
                    "Converters",
                    (|l: &Latency| l.converter) as fn(&Latency) -> u32,
                ),
                ("Device", |l| l.device),
                ("Safety offset", |l| l.safety_offset),
                ("Buffer", |l| l.buffer),
            ] {
                ui.label(RichText::new(name).color(theme::INK_SOFT));
                ui.label(kit::figure(ms(get(&input))));
                ui.label(kit::figure(ms(get(&output))));
                ui.end_row();
            }
            ui.label(kit::strong("Total"));
            ui.label(kit::figure(ms(input.total())).color(theme::INK));
            ui.label(kit::figure(ms(output.total())).color(theme::INK));
            ui.end_row();
        });
}

fn cpu_light_block(ui: &mut Ui, info: &TopBarInfo<'_>, state: &mut UiState) {
    let load = info.stats.load;
    // The peak the engine reports is the worst buffer since the last frame;
    // the readout holds on to it long enough to be seen.
    let peak = state.processing.peak_load();
    let light = cpu_light(load, peak);
    let word = format!("{:.0} %", load * 100.0);
    let color = match light {
        Led::Alert => theme::ALERT,
        Led::Caution => theme::CAUTION,
        _ => theme::INK_SOFT,
    };
    let spoken = format!("CPU: {word}");
    let response = kit::status_block(ui, "CPU", &spoken, |ui| {
        kit::led(ui, light);
        // Fixed width: the figure changes all the time and must not push
        // its neighbours around.
        let (figure, _) = ui.allocate_exact_size(egui::vec2(44.0, 16.0), egui::Sense::hover());
        ui.painter().text(
            figure.left_center(),
            egui::Align2::LEFT_CENTER,
            &word,
            theme::mono_medium(theme::SIZE_BODY - 0.5),
            theme::INK,
        );
        widgets::load_bar(ui, load, peak, color);
    })
    .on_hover_ui(|ui| {
        kit::tooltip_spacing(ui);
        ui.label(kit::strong("Processor load"));
        ui.label(format!(
            "{:.0} % of each buffer's time is spent processing; the slowest \
             recent buffer took {:.0} %.",
            load * 100.0,
            peak * 100.0
        ));
        if info.stats.running {
            ui.label(match info.stats.threads {
                1 => "Every chain on one core.".to_string(),
                n => format!(
                    "Chains that do not feed each other are processed at the same \
                     time, on up to {n} cores."
                ),
            });
        }
        ui.label(kit::hint("Click to show or hide the CPU timeline"));
    });
    if response.clicked() {
        state.show_timeline = !state.show_timeline;
    }
}

fn dropouts_light(ui: &mut Ui, info: &TopBarInfo<'_>, actions: &mut Vec<Action>) {
    let (light, word) = if info.xruns == 0 {
        (Led::Off, "None".to_string())
    } else {
        (Led::Alert, info.xruns.to_string())
    };
    let response = kit::status_light(ui, "Dropouts", light, &word).on_hover_ui(|ui| {
        kit::tooltip_spacing(ui);
        ui.label(kit::strong("Dropouts"));
        ui.label(
            "Times the audio device reported that processing was too slow and a \
             buffer was late.",
        );
        if info.xruns > 0 {
            ui.label(kit::hint("Click to reset the count"));
        }
    });
    if response.clicked() && info.xruns > 0 {
        actions.push(Action::ResetDropouts);
    }
}

fn midi_light(ui: &mut Ui, info: &TopBarInfo<'_>, state: &mut UiState) {
    let (light, word) = match (info.learning.is_some(), info.midi_ports) {
        (true, _) => (Led::Pending, "Learning".to_string()),
        (false, 0) => (Led::Off, "None".to_string()),
        (false, 1) => (Led::On, "1 input".to_string()),
        (false, n) => (Led::On, format!("{n} inputs")),
    };
    let response = kit::status_light(ui, "MIDI", light, &word).on_hover_ui(|ui| {
        kit::tooltip_spacing(ui);
        ui.label(kit::strong("MIDI control"));
        ui.label(match info.midi_ports {
            0 => "No MIDI inputs are connected.".to_string(),
            1 => "Listening to 1 MIDI input.".to_string(),
            n => format!("Listening to {n} MIDI inputs."),
        });
        ui.label(kit::hint("Click to see what each control is assigned to"));
    });
    if response.clicked() {
        state.show_mappings = true;
    }
}

/// The snapshot recalled last: what the show is on.
fn snapshot_block(ui: &mut Ui, info: &TopBarInfo<'_>, state: &mut UiState) {
    let word = info
        .snapshot
        .as_ref()
        .map_or_else(|| "None".to_string(), |(_, name)| shorten(name, 20));
    let spoken = match &info.snapshot {
        Some((_, name)) => format!("Snapshot: {name}"),
        None => "Snapshot: none recalled yet".to_string(),
    };
    let response = kit::status_block(ui, "Snapshot", &spoken, |ui| {
        ui.label(kit::status_word(&word));
    })
    .on_hover_ui(|ui| {
        kit::tooltip_spacing(ui);
        ui.label(kit::strong("Snapshot recalled last"));
        ui.label(match &info.snapshot {
            Some((_, name)) => format!("“{name}”, from the list, a cue or a controller. What is heard may have been changed since."),
            None => "No snapshot has been recalled yet.".to_string(),
        });
        ui.label(kit::hint("Click to select it in the list · ⌘[ and ⌘] recall the one before and after"));
    });
    if response.clicked() {
        if let Some((id, _)) = &info.snapshot {
            state.selected_snapshot = Some(*id);
        }
    }
}

/// Play and stop, where the transport is, and whether a clock leads it.
fn transport_block(
    ui: &mut Ui,
    info: &TopBarInfo<'_>,
    show_position: bool,
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    ui.horizontal(|ui| {
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
        ui.spacing_mut().item_spacing.x = theme::TOUCH_GAP;
        let (word, kind) = if info.playing {
            ("Stop", kit::Kind::Signal)
        } else {
            ("Play", kit::Kind::Glass)
        };
        let play = Pill::new(word).kind(kind).show(ui).on_hover_ui(|ui| {
            kit::tooltip_spacing(ui);
            ui.label(kit::strong(if info.playing {
                "The transport plays"
            } else {
                "The transport is stopped"
            }));
            ui.label(format!("At {} · Space plays and stops", info.position));
            ui.label(kit::hint("Right-click to go back to zero or MIDI learn"));
        });
        play.context_menu(|ui| {
            if ui.button("Return to zero").clicked() {
                actions.push(Action::ReturnToZero);
                ui.close();
            }
            if ui.button("MIDI learn: start and stop").clicked() {
                actions.push(Action::Learn(ControlTarget::TransportPlay));
                ui.close();
            }
            if ui.button("MIDI learn: return to zero").clicked() {
                actions.push(Action::Learn(ControlTarget::ReturnToZero));
                ui.close();
            }
        });
        if play.clicked() {
            actions.push(Action::TogglePlay);
        }
        // Where the transport is, with the clock's light when one leads
        // it: pressed, what it follows.
        let following = info.clock.clock.sync;
        let clock = ui
            .scope_builder(
                egui::UiBuilder::new()
                    .id_salt("position")
                    .sense(egui::Sense::click()),
                |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if show_position {
                            // Wide enough for `999.16.4` without the row
                            // shifting.
                            let (rect, _) = ui
                                .allocate_exact_size(egui::vec2(64.0, 20.0), egui::Sense::hover());
                            ui.painter().text(
                                rect.left_center(),
                                Align2::LEFT_CENTER,
                                &info.position,
                                theme::mono(theme::SIZE_BODY),
                                theme::INK,
                            );
                        }
                        if following {
                            kit::led(
                                ui,
                                if info.clock.arriving {
                                    Led::On
                                } else {
                                    Led::Caution
                                },
                            );
                        }
                    });
                },
            )
            .response;
        let clock = clock
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(match (following, info.clock.arriving) {
                (true, true) => "Following the MIDI clock · press to choose where it comes from",
                (true, false) => {
                    "Following a MIDI clock, but none is arriving · press to choose where it \
                     comes from"
                }
                (false, _) => "Where the transport is · press to follow a MIDI clock",
            });
        egui::Popup::from_toggle_button_response(&clock)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                kit::menu_spacing(ui);
                ui.set_width(320.0);
                ui.label(kit::strong("MIDI clock"));
                super::transport::clock_source(ui, &info.clock, actions);
                if ui.button("Tempo and transport…").clicked() {
                    state.show_transport = true;
                    ui.close();
                }
            });
    });
}

fn tempo(ui: &mut Ui, info: &TopBarInfo<'_>, state: &mut UiState, actions: &mut Vec<Action>) {
    // No caption: the unit says what the figure is, and both parts are a
    // fingertip high.
    ui.horizontal(|ui| {
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
        ui.spacing_mut().item_spacing.x = theme::TOUCH_GAP;
        ui.spacing_mut().button_padding = egui::vec2(10.0, 8.0);
        let mut tempo = info.tempo;
        if ui
            .add(
                DragValue::new(&mut tempo)
                    .range(20.0..=400.0)
                    .speed(0.1)
                    .fixed_decimals(1)
                    .suffix(" bpm"),
            )
            .on_hover_text("Tempo · drag to change · press twice to type")
            .changed()
        {
            actions.push(Action::SetTempo(tempo));
        }
        let signature = info.time_signature.to_string();
        let sig = ui
            .add(egui::Button::new(kit::figure(&signature)).frame(false))
            .on_hover_text("Time signature · click to change");
        // Stays open while it is used: the steps are small.
        egui::Popup::from_toggle_button_response(&sig)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                kit::menu_spacing(ui);
                super::transport::signature_editor(ui, info.time_signature, actions);
                if ui.button("Tempo and transport…").clicked() {
                    state.show_transport = true;
                    ui.close();
                }
            });
        let tap = Pill::new("Tap")
            .show(ui)
            .on_hover_text("Tap the tempo · MIDI learn for it is in Setup → MIDI control");
        tap.context_menu(|ui| {
            if ui.button("MIDI learn: tap tempo").clicked() {
                actions.push(Action::Learn(ControlTarget::TapTempo));
                ui.close();
            }
        });
        if tap.clicked() {
            actions.push(Action::TapTempo);
        }
    });
}

/// Shown under the header while a MIDI control is being assigned.
pub fn learn_notice(ui: &mut Ui, target: &str, actions: &mut Vec<Action>) {
    kit::notice(ui, kit::Tone::Neutral, |ui| {
        ui.horizontal(|ui| {
            kit::led(ui, Led::Pending);
            ui.label(kit::strong(format!(
                "Move a MIDI control to assign it to {target}"
            )));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if Pill::new("Cancel").show(ui).clicked() {
                    actions.push(Action::CancelLearn);
                }
            });
        });
    });
}

/// The status bar at the bottom of the window: the last message on the left,
/// the processing time on the right.
pub fn status_bar(ui: &mut Ui, message: &str, is_error: bool, state: &mut UiState) {
    kit::text_row(ui, |ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(kit::hint(concat!(
                "OpenLiveHost ",
                env!("CARGO_PKG_VERSION")
            )));
            ui.add_space(8.0);
            if processing::processing_time(ui, &state.processing).clicked() {
                state.show_timeline = !state.show_timeline;
            }
            ui.add_space(8.0);
            // The message gets what is left, and is cut short rather than
            // pushing the figures out of the window.
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let text = if is_error {
                    kit::led(ui, Led::Alert);
                    RichText::new(message)
                        .size(theme::SIZE_SMALL)
                        .color(theme::INK)
                } else {
                    kit::hint(message)
                };
                ui.add(Label::new(text).truncate()).on_hover_text(message);
            });
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(id: &str, name: &str) -> StreamInfo {
        StreamInfo {
            device_id: id.to_string(),
            device_name: name.to_string(),
            input_device: None,
            output_device: None,
            sample_rate: 48_000.0,
            buffer_size: 512,
            inputs: 2,
            outputs: 2,
            input_latency: Latency {
                buffer: 512,
                ..Latency::default()
            },
            output_latency: Latency {
                buffer: 512,
                ..Latency::default()
            },
            threads: 4,
        }
    }

    #[test]
    fn the_audio_light_says_what_can_be_heard() {
        let real = stream("AppleUSBAudioEngine:1", "Scarlett 18i20 USB");
        assert_eq!(
            audio_light(Some(&real), true),
            (Led::On, "Scarlett 18i20 USB".to_string())
        );
        // Running without a device is not the same as running.
        let null = stream(NULL_DEVICE_ID, "No audio device");
        assert_eq!(
            audio_light(Some(&null), true),
            (Led::Caution, "No device".to_string())
        );
        assert_eq!(audio_light(Some(&real), false).0, Led::Alert);
        assert_eq!(
            audio_light(None, false),
            (Led::Alert, "Stopped".to_string())
        );
    }

    #[test]
    fn the_cpu_light_warns_before_it_is_too_late() {
        assert_eq!(cpu_light(0.1, 0.2), Led::On);
        assert_eq!(cpu_light(0.55, 0.6), Led::Caution);
        // A calm average with one buffer close to the limit is worth a look.
        assert_eq!(cpu_light(0.1, 0.8), Led::Caution);
        assert_eq!(cpu_light(0.85, 0.9), Led::Alert);
        // A buffer that took longer than it lasts was late.
        assert_eq!(cpu_light(0.1, 1.0), Led::Alert);
    }

    #[test]
    fn long_device_names_are_cut_with_an_ellipsis() {
        assert_eq!(shorten("Built-in Output", 22), "Built-in Output");
        assert_eq!(
            shorten("Universal Audio Thunderbolt Apollo x8p", 22),
            "Universal Audio Thund…"
        );
        assert_eq!(shorten("Señal Móvil Ñandú 24×8", 10), "Señal Móv…");
        assert!(shorten("Universal Audio Thunderbolt", 22).chars().count() <= 22);
    }

    #[test]
    fn sample_rates_read_naturally() {
        assert_eq!(kilohertz(48_000.0), "48");
        assert_eq!(kilohertz(44_100.0), "44.1");
        assert_eq!(kilohertz(96_000.0), "96");
    }
}
