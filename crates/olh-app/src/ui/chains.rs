//! The chain strips: the main working area.

use eframe::egui::{
    self, Align, Button, ComboBox, Frame, Label, Layout, Margin, RichText, ScrollArea, Sense,
    Stroke, TextEdit, Ui,
};
use olh_core::{ChainId, ControlTarget, HardwarePatch};

use super::widgets::{self, db_text};
use super::{
    channel_range_label, theme, width_label, Action, ChainView, HardwareView, SlotView, UiState,
};

const STRIP_WIDTH: f32 = 172.0;
const STRIP_PADDING: i8 = 8;
const FADER_HEIGHT: f32 = 190.0;
/// Space the fader section, mute row and output selector need below the
/// plugin list.
const BOTTOM_SECTION: f32 = FADER_HEIGHT + 96.0;

pub fn chains_panel(
    ui: &mut Ui,
    chains: &[ChainView],
    hardware: HardwareView,
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    ScrollArea::horizontal()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let height = ui.available_height();
            ui.horizontal_top(|ui| {
                for (index, chain) in chains.iter().enumerate() {
                    strip(
                        ui,
                        chain,
                        index,
                        chains.len(),
                        height,
                        hardware,
                        state,
                        actions,
                    );
                }
                if chains.is_empty() {
                    ui.vertical(|ui| {
                        ui.add_space(24.0);
                        ui.label(
                            RichText::new("No chains yet")
                                .size(18.0)
                                .color(theme::TEXT_DIM),
                        );
                        ui.label(
                            RichText::new(
                                "A chain is a row of plugins with a fader: patch an input, \
                                 add plugins, patch an output.",
                            )
                            .color(theme::TEXT_DIM),
                        );
                        ui.add_space(8.0);
                        if ui.button("+  Stereo chain").clicked() {
                            actions.push(Action::AddChain { channels: 2 });
                        }
                        if ui.button("+  Mono chain").clicked() {
                            actions.push(Action::AddChain { channels: 1 });
                        }
                    });
                }
            });
        });
}

#[allow(clippy::too_many_arguments)]
fn strip(
    ui: &mut Ui,
    chain: &ChainView,
    index: usize,
    chain_count: usize,
    height: f32,
    hardware: HardwareView,
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    let selected = state.selected_chain == Some(chain.id);
    let stroke = if selected {
        Stroke::new(2.0, theme::ACCENT)
    } else {
        Stroke::new(1.0, theme::BORDER)
    };
    // Leave room for the frame's own padding and the horizontal scroll bar.
    let inner_height = (height - 2.0 * STRIP_PADDING as f32 - 18.0).max(BOTTOM_SECTION + 120.0);

    Frame::new()
        .fill(theme::STRIP)
        .stroke(stroke)
        .corner_radius(6)
        .inner_margin(Margin::same(STRIP_PADDING))
        .show(ui, |ui| {
            ui.set_width(STRIP_WIDTH);
            ui.set_height(inner_height);
            ui.vertical(|ui| {
                header(ui, chain, index, chain_count, state, actions);

                if let Some(first) = patch_selector(
                    ui,
                    ("input", chain.id),
                    "IN",
                    chain.input,
                    hardware.inputs,
                    chain.channels,
                ) {
                    actions.push(Action::SetChainInput(chain.id, first));
                }
                ui.separator();

                let list_height = (ui.available_height() - BOTTOM_SECTION).max(60.0);
                ui.allocate_ui(egui::vec2(STRIP_WIDTH, list_height), |ui| {
                    ScrollArea::vertical()
                        .id_salt(("slots", chain.id))
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for (slot_index, slot) in chain.slots.iter().enumerate() {
                                slot_row(ui, chain, slot, slot_index, actions);
                            }
                            let add = ui.add_sized(
                                [ui.available_width(), 24.0],
                                Button::new(RichText::new("+ plugin").color(theme::TEXT_DIM)),
                            );
                            if add
                                .on_hover_text("Select this chain, then pick a plugin on the left")
                                .clicked()
                            {
                                state.selected_chain = Some(chain.id);
                            }
                        });
                });
                ui.separator();

                fader_section(ui, chain, hardware, state, actions);

                if let Some(first) = patch_selector(
                    ui,
                    ("output", chain.id),
                    "OUT",
                    chain.output,
                    hardware.outputs,
                    chain.channels,
                ) {
                    actions.push(Action::SetChainOutput(chain.id, first));
                }
            });
        });
}

fn header(
    ui: &mut Ui,
    chain: &ChainView,
    index: usize,
    chain_count: usize,
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.menu_button("…", |ui| {
                if ui.button("Rename").clicked() {
                    state.renaming_chain = Some((chain.id, chain.name.clone()));
                    ui.close();
                }
                ui.menu_button("Width", |ui| {
                    for channels in [1, 2, 4, 6, 8] {
                        if ui
                            .selectable_label(chain.channels == channels, width_label(channels))
                            .clicked()
                        {
                            actions.push(Action::SetChainChannels(chain.id, channels));
                            ui.close();
                        }
                    }
                });
                ui.separator();
                if ui
                    .add_enabled(index > 0, Button::new("Move left"))
                    .clicked()
                {
                    actions.push(Action::MoveChain(chain.id, -1));
                    ui.close();
                }
                if ui
                    .add_enabled(index + 1 < chain_count, Button::new("Move right"))
                    .clicked()
                {
                    actions.push(Action::MoveChain(chain.id, 1));
                    ui.close();
                }
                ui.separator();
                let mut safe = chain.snapshot_safe;
                if ui
                    .checkbox(&mut safe, "Snapshot safe")
                    .on_hover_text("Snapshots leave this chain and its plugins alone")
                    .changed()
                {
                    actions.push(Action::SetChainSafe(chain.id, safe));
                }
                if ui.button("MIDI learn: fader").clicked() {
                    actions.push(Action::Learn(ControlTarget::ChainGain { chain: chain.id }));
                    ui.close();
                }
                if ui.button("MIDI learn: mute").clicked() {
                    actions.push(Action::Learn(ControlTarget::ChainMute { chain: chain.id }));
                    ui.close();
                }
                ui.separator();
                if ui
                    .button(RichText::new("Remove chain").color(theme::DANGER))
                    .clicked()
                {
                    actions.push(Action::RemoveChain(chain.id));
                    ui.close();
                }
            });

            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let renaming = matches!(&state.renaming_chain, Some((id, _)) if *id == chain.id);
                if renaming {
                    let mut finished = false;
                    if let Some((_, text)) = state.renaming_chain.as_mut() {
                        let edit = ui.add(TextEdit::singleline(text).desired_width(f32::INFINITY));
                        if !edit.has_focus() && !edit.lost_focus() {
                            edit.request_focus();
                        }
                        finished = edit.lost_focus();
                    }
                    if finished {
                        if let Some((id, text)) = state.renaming_chain.take() {
                            let cancelled = ui.input(|i| i.key_pressed(egui::Key::Escape));
                            let text = text.trim().to_string();
                            if !cancelled && !text.is_empty() {
                                actions.push(Action::RenameChain(id, text));
                            }
                        }
                    }
                } else {
                    let name = ui.add(
                        Label::new(RichText::new(&chain.name).strong().size(15.0))
                            .truncate()
                            .sense(Sense::click()),
                    );
                    if name.clicked() {
                        state.selected_chain = Some(chain.id);
                    }
                    if name.double_clicked() {
                        state.renaming_chain = Some((chain.id, chain.name.clone()));
                    }
                    name.on_hover_text("Click to select · double-click to rename");
                }
            });
        });
    });
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(width_label(chain.channels))
                .small()
                .color(theme::TEXT_DIM),
        );
        if chain.snapshot_safe {
            ui.label(RichText::new("SAFE").small().color(theme::WARN));
        }
    });
}

/// A drop-down that patches a chain 1:1 to consecutive hardware channels.
/// Returns `Some(new_first_channel)` when the user picked something.
fn patch_selector(
    ui: &mut Ui,
    id: (&'static str, ChainId),
    label: &str,
    current: HardwarePatch,
    hardware_channels: usize,
    chain_channels: usize,
) -> Option<Option<u32>> {
    let text = match current {
        HardwarePatch::None => "—".to_string(),
        HardwarePatch::Consecutive(first) => channel_range_label(first, chain_channels),
        HardwarePatch::Custom => "custom".to_string(),
    };
    let mut picked = None;
    ui.horizontal(|ui| {
        ui.add_sized(
            [28.0, 20.0],
            Label::new(RichText::new(label).small().color(theme::TEXT_DIM)),
        );
        ComboBox::from_id_salt(id)
            .selected_text(text)
            .width(ui.available_width() - 4.0)
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(current == HardwarePatch::None, "— not connected")
                    .clicked()
                {
                    picked = Some(None);
                }
                let mut first = 0;
                while first + chain_channels <= hardware_channels {
                    let selected = current == HardwarePatch::Consecutive(first as u32);
                    if ui
                        .selectable_label(
                            selected,
                            channel_range_label(first as u32, chain_channels),
                        )
                        .clicked()
                    {
                        picked = Some(Some(first as u32));
                    }
                    first += chain_channels;
                }
                if hardware_channels < chain_channels {
                    ui.label(
                        RichText::new("device has too few channels")
                            .small()
                            .color(theme::TEXT_DIM),
                    );
                }
            });
    });
    picked
}

fn slot_row(
    ui: &mut Ui,
    chain: &ChainView,
    slot: &SlotView,
    index: usize,
    actions: &mut Vec<Action>,
) {
    let fill = if slot.bypass || !slot.active {
        theme::SLOT_BYPASSED
    } else {
        theme::SLOT
    };
    let stroke = if slot.error.is_some() {
        Stroke::new(1.0, theme::DANGER)
    } else if slot.editor_open {
        Stroke::new(1.0, theme::ACCENT)
    } else {
        Stroke::NONE
    };
    Frame::new()
        .fill(fill)
        .stroke(stroke)
        .corner_radius(4)
        .inner_margin(Margin::symmetric(4, 2))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                // Power: lit when the plugin is in the signal path.
                let (color, hint) = if !slot.loaded {
                    (theme::DANGER, "Plugin missing")
                } else if slot.restarting {
                    (theme::WARN, "Restarting…")
                } else if !slot.active {
                    (theme::DANGER, "Not running")
                } else if slot.bypass {
                    (theme::TEXT_DIM, "Bypassed — click to enable")
                } else {
                    (theme::GOOD, "Active — click to bypass")
                };
                let power = widgets::dot_button(ui, color).on_hover_text(hint);
                if power.clicked() && slot.loaded {
                    actions.push(Action::SetBypass(slot.id, !slot.bypass));
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.menu_button("…", |ui| slot_menu(ui, chain, slot, index, actions));
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        let text_color = if slot.bypass || !slot.active {
                            theme::TEXT_DIM
                        } else {
                            theme::TEXT
                        };
                        let name = ui.add(
                            Button::new(RichText::new(&slot.name).color(text_color))
                                .frame(false)
                                .truncate(),
                        );
                        if name.clicked() {
                            actions.push(Action::OpenEditor(slot.id));
                        }
                        name.on_hover_ui(|ui| {
                            ui.label(RichText::new(&slot.name).strong());
                            let vendor = if slot.vendor.is_empty() {
                                String::new()
                            } else {
                                format!("{} · ", slot.vendor)
                            };
                            ui.label(format!("{vendor}{}", slot.format.label()));
                            if slot.latency > 0 {
                                ui.label(format!("Latency: {} samples", slot.latency));
                            }
                            if let Some(error) = &slot.error {
                                ui.colored_label(theme::DANGER, error);
                            }
                            ui.label(
                                RichText::new("Click to open the editor")
                                    .small()
                                    .color(theme::TEXT_DIM),
                            );
                        });
                    });
                });
            });
        });
}

fn slot_menu(
    ui: &mut Ui,
    chain: &ChainView,
    slot: &SlotView,
    index: usize,
    actions: &mut Vec<Action>,
) {
    if ui
        .add_enabled(slot.loaded, Button::new("Open editor"))
        .clicked()
    {
        actions.push(Action::OpenEditor(slot.id));
        ui.close();
    }
    if ui
        .add_enabled(slot.loaded, Button::new("Parameters…"))
        .clicked()
    {
        actions.push(Action::OpenParams(slot.id));
        ui.close();
    }
    ui.separator();
    if ui.add_enabled(index > 0, Button::new("Move up")).clicked() {
        actions.push(Action::MovePlugin(slot.id, chain.id, index - 1));
        ui.close();
    }
    if ui
        .add_enabled(index + 1 < chain.slots.len(), Button::new("Move down"))
        .clicked()
    {
        actions.push(Action::MovePlugin(slot.id, chain.id, index + 1));
        ui.close();
    }
    ui.separator();
    let mut safe = slot.snapshot_safe;
    if ui
        .checkbox(&mut safe, "Snapshot safe")
        .on_hover_text("Snapshots leave this plugin alone")
        .changed()
    {
        actions.push(Action::SetSlotSafe(slot.id, safe));
    }
    if ui.button("MIDI learn: bypass").clicked() {
        actions.push(Action::Learn(ControlTarget::SlotBypass { slot: slot.id }));
        ui.close();
    }
    if ui
        .add_enabled(slot.loaded, Button::new("Restart plugin"))
        .clicked()
    {
        actions.push(Action::RestartPlugin(slot.id));
        ui.close();
    }
    ui.separator();
    if ui
        .button(RichText::new("Remove").color(theme::DANGER))
        .clicked()
    {
        actions.push(Action::RemovePlugin(slot.id));
        ui.close();
    }
}

fn fader_section(
    ui: &mut Ui,
    chain: &ChainView,
    hardware: HardwareView,
    state: &UiState,
    actions: &mut Vec<Action>,
) {
    let meter = state.meters.get(&chain.id);
    ui.horizontal(|ui| {
        ui.add_space(22.0);
        if let Some(db) = widgets::fader(ui, chain.gain_db, FADER_HEIGHT) {
            actions.push(Action::SetGain(chain.id, db));
        }
        ui.add_space(14.0);
        match meter {
            Some(meter) => widgets::meter(ui, &meter.output, &meter.hold, FADER_HEIGHT),
            None => widgets::meter(ui, &vec![0.0; chain.channels], &[], FADER_HEIGHT),
        }
    });

    ui.horizontal(|ui| {
        let (fill, text) = if chain.mute {
            (theme::DANGER, theme::TEXT)
        } else {
            (theme::SLOT, theme::TEXT_DIM)
        };
        let mute = ui.add(
            Button::new(RichText::new("MUTE").strong().color(text))
                .fill(fill)
                .min_size(egui::vec2(64.0, 26.0)),
        );
        if mute.clicked() {
            actions.push(Action::SetMute(chain.id, !chain.mute));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(format!("{} dB", db_text(chain.gain_db))).monospace());
        });
    });

    ui.horizontal(|ui| {
        let faults = meter.map_or(0, |m| m.faults);
        if faults > 0 {
            ui.label(RichText::new("PLUGIN FAULT").small().color(theme::DANGER))
                .on_hover_text(format!(
                    "A plugin produced invalid audio {faults} times; the chain was silenced \
                     for those blocks."
                ));
        } else if chain.latency > 0 && hardware.sample_rate > 0.0 {
            let ms = chain.latency as f64 / hardware.sample_rate * 1000.0;
            ui.label(
                RichText::new(format!("latency {ms:.1} ms"))
                    .small()
                    .color(theme::TEXT_DIM),
            )
            .on_hover_text(format!("{} samples of plugin latency", chain.latency));
        } else {
            ui.label(RichText::new(" ").small());
        }
    });
}
