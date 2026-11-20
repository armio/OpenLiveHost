//! Floating windows: plugin parameters, audio settings, the routing matrix
//! and MIDI control assignments.

use eframe::egui::{
    self, Button, ComboBox, Grid, Id, Label, RichText, ScrollArea, Slider, TextEdit, Ui, Window,
};
use olh_audio::{DeviceInfo, StreamInfo, StreamRequest};
use olh_core::session::{Dest, Source};
use olh_core::{ControlTarget, Engine, MidiMapping, Route, SlotId};

use super::{theme, Action, ChainView, HardwareView, UiState};

/// Generic parameter editors. These talk to the engine directly: every
/// visible parameter is read, and written when its control moves.
pub fn param_windows(
    ctx: &egui::Context,
    engine: &mut Engine,
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    state
        .param_windows
        .retain(|w| w.open && engine.slot(w.slot).is_some());
    for (index, window) in state.param_windows.iter_mut().enumerate() {
        let slot = window.slot;
        // Cascade new windows so they neither stack exactly nor cover the
        // top bar.
        let offset = (index % 8) as f32 * 26.0;
        Window::new(&window.title)
            .id(Id::unique(("params", slot)))
            .open(&mut window.open)
            .default_pos([270.0 + offset, 90.0 + offset])
            .default_size([430.0, 420.0])
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.add(
                        TextEdit::singleline(&mut window.filter)
                            .hint_text("Filter parameters…")
                            .desired_width(220.0),
                    );
                    ui.label(
                        RichText::new(format!("{} parameters", window.params.len()))
                            .small()
                            .color(theme::TEXT_DIM),
                    );
                });
                ui.separator();
                let needle = window.filter.trim().to_lowercase();
                let visible: Vec<_> = window
                    .params
                    .iter()
                    .filter(|p| !p.hidden || !needle.is_empty())
                    .filter(|p| needle.is_empty() || p.name.to_lowercase().contains(&needle))
                    .collect();
                if visible.is_empty() {
                    ui.label(RichText::new("No parameters.").color(theme::TEXT_DIM));
                }
                let row_height = 24.0;
                ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show_rows(ui, row_height, visible.len(), |ui, range| {
                        for param in &visible[range] {
                            param_row(ui, engine, slot, param, actions);
                        }
                    });
            });
    }
}

fn param_row(
    ui: &mut Ui,
    engine: &mut Engine,
    slot: SlotId,
    param: &olh_core::ParamInfo,
    actions: &mut Vec<Action>,
) {
    let Some(mut value) = engine.param_value(slot, param.id) else {
        return;
    };
    let target = ControlTarget::Param {
        slot,
        param: param.id,
    };
    ui.horizontal(|ui| {
        let name = ui
            .allocate_ui_with_layout(
                egui::vec2(150.0, 20.0),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_width(150.0);
                    ui.add(Label::new(&param.name).truncate().selectable(false))
                },
            )
            .inner
            .on_hover_text(&param.name);
        name.context_menu(|ui| param_menu(ui, engine, slot, param, target, actions));

        let mut changed = false;
        ui.add_enabled_ui(!param.read_only, |ui| {
            if param.steps == 1 {
                let mut on = value >= 0.5;
                if ui.checkbox(&mut on, "").changed() {
                    value = if on { 1.0 } else { 0.0 };
                    changed = true;
                }
            } else {
                let mut slider = Slider::new(&mut value, 0.0..=1.0).show_value(false);
                if param.steps > 1 {
                    slider = slider.step_by(1.0 / param.steps as f64);
                }
                ui.spacing_mut().slider_width = 150.0;
                let response = ui.add(slider);
                changed = response.changed();
                if response.double_clicked() {
                    value = param.default;
                    changed = true;
                }
                response.context_menu(|ui| param_menu(ui, engine, slot, param, target, actions));
            }
        });
        if changed {
            if let Err(err) = engine.set_param(slot, param.id, value) {
                log::warn!("could not set {}: {err}", param.name);
            }
        }
        let text = engine.param_text(slot, param.id, value);
        let unit = if param.unit.is_empty() {
            String::new()
        } else {
            format!(" {}", param.unit)
        };
        ui.label(RichText::new(format!("{text}{unit}")).monospace());
        if engine.mapping_for(target).is_some() {
            ui.label(RichText::new("MIDI").small().color(theme::ACCENT));
        }
    });
}

fn param_menu(
    ui: &mut Ui,
    engine: &mut Engine,
    slot: SlotId,
    param: &olh_core::ParamInfo,
    target: ControlTarget,
    actions: &mut Vec<Action>,
) {
    if ui.button("Reset to default").clicked() {
        let _ = engine.set_param(slot, param.id, param.default);
        ui.close();
    }
    if ui.button("MIDI learn").clicked() {
        actions.push(Action::Learn(target));
        ui.close();
    }
    if let Some(trigger) = engine.mapping_for(target) {
        if ui
            .button(format!("Remove MIDI control ({})", trigger.label()))
            .clicked()
        {
            actions.push(Action::RemoveMapping(target));
            ui.close();
        }
    }
}

pub fn audio_settings_window(
    ctx: &egui::Context,
    devices: &[DeviceInfo],
    request: &StreamRequest,
    stream: Option<&StreamInfo>,
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    if !state.show_audio_settings {
        return;
    }
    let mut open = true;
    Window::new("Audio device")
        .open(&mut open)
        .resizable(false)
        .default_pos([300.0, 90.0])
        .default_width(380.0)
        .show(ctx, |ui| {
            let draft = &mut state.audio_draft;
            // The draft starts out as what is currently requested.
            if draft.device.is_none() && draft.sample_rate.is_none() && draft.buffer_size.is_none()
            {
                draft.device = request
                    .device
                    .clone()
                    .or_else(|| stream.map(|s| s.device_id.clone()));
                draft.sample_rate = request.sample_rate.or(stream.map(|s| s.sample_rate));
                draft.buffer_size = request.buffer_size.or(stream.map(|s| s.buffer_size));
            }
            let selected = devices
                .iter()
                .find(|d| Some(&d.id) == draft.device.as_ref());

            Grid::new("audio-settings")
                .num_columns(2)
                .spacing([12.0, 8.0])
                .show(ui, |ui| {
                    ui.label("Device");
                    ComboBox::from_id_salt("device")
                        .width(250.0)
                        .selected_text(selected.map_or("—", |d| d.name.as_str()))
                        .show_ui(ui, |ui| {
                            for device in devices {
                                let label = format!(
                                    "{}   ({} in / {} out)",
                                    device.name, device.inputs, device.outputs
                                );
                                if ui
                                    .selectable_label(
                                        draft.device.as_ref() == Some(&device.id),
                                        label,
                                    )
                                    .clicked()
                                {
                                    draft.device = Some(device.id.clone());
                                    // Keep the settings if the new device
                                    // supports them, else take its own.
                                    if !draft.sample_rate.is_some_and(|r| {
                                        device.sample_rates.iter().any(|s| (s - r).abs() < 0.5)
                                    }) {
                                        draft.sample_rate = Some(device.sample_rate);
                                    }
                                }
                            }
                        });
                    ui.end_row();

                    ui.label("Sample rate");
                    ComboBox::from_id_salt("sample-rate")
                        .width(250.0)
                        .selected_text(
                            draft
                                .sample_rate
                                .map_or("—".to_string(), |r| format!("{r:.0} Hz")),
                        )
                        .show_ui(ui, |ui| {
                            for rate in selected.map(|d| d.sample_rates.as_slice()).unwrap_or(&[]) {
                                if ui
                                    .selectable_label(
                                        draft.sample_rate.is_some_and(|r| (r - rate).abs() < 0.5),
                                        format!("{rate:.0} Hz"),
                                    )
                                    .clicked()
                                {
                                    draft.sample_rate = Some(*rate);
                                }
                            }
                        });
                    ui.end_row();

                    ui.label("Buffer size");
                    let range = selected.map_or((16, 4096), |d| d.buffer_size_range);
                    let rate = draft.sample_rate.unwrap_or(48_000.0).max(1.0);
                    ComboBox::from_id_salt("buffer-size")
                        .width(250.0)
                        .selected_text(draft.buffer_size.map_or("—".to_string(), |b| {
                            format!("{b} samples  ({:.1} ms)", b as f64 / rate * 1000.0)
                        }))
                        .show_ui(ui, |ui| {
                            for size in [16_u32, 32, 64, 128, 256, 512, 1024, 2048, 4096] {
                                if size < range.0 || size > range.1 {
                                    continue;
                                }
                                if ui
                                    .selectable_label(
                                        draft.buffer_size == Some(size),
                                        format!(
                                            "{size} samples  ({:.1} ms)",
                                            size as f64 / rate * 1000.0
                                        ),
                                    )
                                    .clicked()
                                {
                                    draft.buffer_size = Some(size);
                                }
                            }
                        });
                    ui.end_row();
                });

            ui.add_space(6.0);
            if let Some(stream) = stream {
                ui.label(
                    RichText::new(format!(
                        "Running: {} · {:.0} Hz · {} samples · {} in / {} out · round trip {:.1} ms",
                        stream.device_name,
                        stream.sample_rate,
                        stream.buffer_size,
                        stream.inputs,
                        stream.outputs,
                        stream.round_trip_ms()
                    ))
                    .small()
                    .color(theme::TEXT_DIM),
                );
            }
            ui.label(
                RichText::new(
                    "Input and output use the same device. To combine two devices, create an \
                     Aggregate Device in Audio MIDI Setup and select it here.",
                )
                .small()
                .color(theme::TEXT_DIM),
            );
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui
                    .add(Button::new(RichText::new("Apply").strong()).fill(theme::ACCENT.gamma_multiply(0.6)))
                    .on_hover_text("Restarts audio with these settings")
                    .clicked()
                {
                    actions.push(Action::ApplyAudioSettings(StreamRequest {
                        device: draft.device.clone(),
                        sample_rate: draft.sample_rate,
                        buffer_size: draft.buffer_size,
                    }));
                }
                if ui.button("Refresh devices").clicked() {
                    actions.push(Action::RefreshDevices);
                }
            });
        });
    if !open {
        state.show_audio_settings = false;
        state.audio_draft = Default::default();
    }
}

/// One row or column of the routing matrix.
struct Port<T> {
    label: String,
    endpoint: T,
}

pub fn routing_window(
    ctx: &egui::Context,
    chains: &[ChainView],
    routes: &[Route],
    hardware: HardwareView,
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    if !state.show_routing {
        return;
    }
    let mut sources: Vec<Port<Source>> = (0..hardware.inputs)
        .map(|ch| Port {
            label: format!("In {}", ch + 1),
            endpoint: Source::Hardware { channel: ch as u32 },
        })
        .collect();
    let mut destinations: Vec<Port<Dest>> = Vec::new();
    for chain in chains {
        for ch in 0..chain.channels {
            let suffix = channel_suffix(ch, chain.channels);
            sources.push(Port {
                label: format!("{}{suffix}", chain.name),
                endpoint: Source::Chain {
                    chain: chain.id,
                    channel: ch as u32,
                },
            });
            destinations.push(Port {
                label: format!("{}{suffix}", chain.name),
                endpoint: Dest::Chain {
                    chain: chain.id,
                    channel: ch as u32,
                },
            });
        }
    }
    destinations.extend((0..hardware.outputs).map(|ch| Port {
        label: format!("Out {}", ch + 1),
        endpoint: Dest::Hardware { channel: ch as u32 },
    }));

    let mut open = state.show_routing;
    Window::new("Routing matrix")
        .open(&mut open)
        .default_pos([260.0, 70.0])
        .default_size([640.0, 420.0])
        .show(ctx, |ui| {
            ui.label(
                RichText::new(
                    "Rows are sources, columns are destinations. Several sources into one \
                     destination are summed. Chain outputs are taken after the fader.",
                )
                .small()
                .color(theme::TEXT_DIM),
            );
            ui.separator();
            ScrollArea::both()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    Grid::new("routing-matrix")
                    .striped(true)
                    .spacing([4.0, 2.0])
                    .show(ui, |ui| {
                        ui.label(RichText::new("from \\ to").small().color(theme::TEXT_DIM));
                        for destination in &destinations {
                            ui.label(RichText::new(&destination.label).small());
                        }
                        ui.end_row();
                        for source in &sources {
                            ui.label(RichText::new(&source.label).small());
                            for destination in &destinations {
                                let (from, to) = (source.endpoint, destination.endpoint);
                                let same_chain = matches!(
                                    (from, to),
                                    (Source::Chain { chain: a, .. }, Dest::Chain { chain: b, .. })
                                        if a == b
                                );
                                if same_chain {
                                    ui.label(RichText::new("·").color(theme::TEXT_DIM));
                                    continue;
                                }
                                let mut connected =
                                    routes.iter().any(|r| r.from == from && r.to == to);
                                if ui.checkbox(&mut connected, "").changed() {
                                    actions.push(Action::ToggleRoute(from, to));
                                }
                            }
                            ui.end_row();
                        }
                    });
                });
        });
    state.show_routing = open;
}

fn channel_suffix(channel: usize, channels: usize) -> String {
    match (channels, channel) {
        (1, _) => String::new(),
        (2, 0) => " L".to_string(),
        (2, 1) => " R".to_string(),
        (_, n) => format!(" {}", n + 1),
    }
}

/// Human-readable name of something a MIDI control can drive.
pub fn target_label(target: ControlTarget, engine: &Engine) -> String {
    let chain_name = |id| {
        engine
            .chain(id)
            .map_or("(removed chain)".to_string(), |c| c.name().to_string())
    };
    let slot_name = |id| {
        engine.slot(id).map_or("(removed plugin)".to_string(), |s| {
            s.descriptor().name.clone()
        })
    };
    match target {
        ControlTarget::ChainGain { chain } => format!("{} fader", chain_name(chain)),
        ControlTarget::ChainMute { chain } => format!("{} mute", chain_name(chain)),
        ControlTarget::SlotBypass { slot } => format!("{} bypass", slot_name(slot)),
        ControlTarget::Param { slot, param } => {
            format!("{} parameter {param}", slot_name(slot))
        }
        ControlTarget::RecallSnapshot { snapshot } => {
            let name = engine
                .snapshots()
                .iter()
                .find(|s| s.id == snapshot)
                .map_or("(removed)", |s| s.name.as_str());
            format!("recall “{name}”")
        }
        ControlTarget::GoCue { cue } => {
            let name = engine
                .cues()
                .iter()
                .find(|c| c.id == cue)
                .map_or("(removed)", |c| c.name.as_str());
            format!("fire cue “{name}”")
        }
        ControlTarget::NextCue => "next cue".to_string(),
        ControlTarget::PreviousCue => "previous cue".to_string(),
        ControlTarget::TapTempo => "tap tempo".to_string(),
    }
}

pub fn mappings_window(
    ctx: &egui::Context,
    mappings: &[(MidiMapping, String)],
    midi_ports: &[String],
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    if !state.show_mappings {
        return;
    }
    let mut open = state.show_mappings;
    Window::new("MIDI control")
        .open(&mut open)
        .default_pos([320.0, 110.0])
        .default_size([460.0, 360.0])
        .show(ctx, |ui| {
            if midi_ports.is_empty() {
                ui.label(RichText::new("No MIDI inputs connected.").color(theme::WARN));
            } else {
                ui.label(
                    RichText::new(format!("Listening on: {}", midi_ports.join(", ")))
                        .small()
                        .color(theme::TEXT_DIM),
                );
            }
            ui.label(
                RichText::new(
                    "To assign a control, choose “MIDI learn” from the menu of a fader, plugin, \
                     parameter, snapshot or cue, then move the control.",
                )
                .small()
                .color(theme::TEXT_DIM),
            );
            ui.horizontal(|ui| {
                ui.label("Learn:");
                for (label, target) in [
                    ("Next cue", ControlTarget::NextCue),
                    ("Previous cue", ControlTarget::PreviousCue),
                    ("Tap tempo", ControlTarget::TapTempo),
                ] {
                    if ui.button(label).clicked() {
                        actions.push(Action::Learn(target));
                    }
                }
            });
            ui.separator();
            ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if mappings.is_empty() {
                        ui.label(RichText::new("No controls assigned yet.").color(theme::TEXT_DIM));
                    }
                    Grid::new("mappings")
                        .num_columns(3)
                        .striped(true)
                        .spacing([16.0, 6.0])
                        .show(ui, |ui| {
                            for (mapping, label) in mappings {
                                ui.label(RichText::new(mapping.trigger.label()).monospace());
                                ui.label(label);
                                if ui.small_button("Remove").clicked() {
                                    actions.push(Action::RemoveMapping(mapping.target));
                                }
                                ui.end_row();
                            }
                        });
                });
        });
    state.show_mappings = open;
}
