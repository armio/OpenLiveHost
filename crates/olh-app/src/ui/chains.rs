//! The chain strips: the main working area.

use std::collections::BTreeMap;

use eframe::egui::{
    self, Align, Button, ComboBox, CornerRadius, Label, Layout, Margin, RichText, ScrollArea,
    Sense, Stroke, TextEdit, Ui,
};
use olh_core::{ChainId, ControlTarget, HardwarePatch, PluginDescriptor, PluginFormat};

use super::kit::{self, Icon, Kind, Led, Pill};
use super::widgets::{self, db_text};
use super::{
    channel_range_label, theme, width_label, Action, ChainView, HardwareView, SlotView, UiState,
};

/// Width of a strip's contents.
const STRIP_WIDTH: f32 = 168.0;
const SLOT_HEIGHT: f32 = 30.0;
/// Height of everything in a strip above the plugin list.
const TOP_SECTION: f32 = 104.0;
/// Height of everything below the fader.
const BOTTOM_SECTION: f32 = 102.0;
const FADER_RANGE: (f32, f32) = (96.0, 240.0);
/// The least a strip needs: everything above, one plugin row, the shortest
/// fader and everything below. A window too short for it scrolls.
const MIN_INNER_HEIGHT: f32 = TOP_SECTION + SLOT_HEIGHT + 4.0 + FADER_RANGE.0 + BOTTOM_SECTION;

/// How tall the fader is in a strip with `inner_height` to fill, when the
/// longest chain has `most_slots` plugins. The plugin list is given room for
/// every plugin and the add row first; the fader takes what is left, within
/// its limits. All strips share one height so the faders line up.
pub fn fader_height(inner_height: f32, most_slots: usize) -> f32 {
    let wanted = (most_slots.max(2) + 1) as f32 * (SLOT_HEIGHT + 4.0);
    (inner_height - TOP_SECTION - BOTTOM_SECTION - wanted).clamp(FADER_RANGE.0, FADER_RANGE.1)
}

pub fn chains_panel(
    ui: &mut Ui,
    chains: &[ChainView],
    plugins: &[PluginDescriptor],
    hardware: HardwareView,
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    if chains.is_empty() {
        empty(ui, actions);
        return;
    }
    // Room for the frame's own padding and the scroll bar.
    let inner_height =
        (ui.available_height() - 2.0 * f32::from(theme::PAD) - 12.0).max(MIN_INNER_HEIGHT);
    ScrollArea::both()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let most_slots = chains.iter().map(|c| c.slots.len()).max().unwrap_or(0);
            let fader = fader_height(inner_height, most_slots);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = theme::GAP;
                for (index, chain) in chains.iter().enumerate() {
                    strip(
                        ui,
                        Strip {
                            chain,
                            index,
                            count: chains.len(),
                            inner_height,
                            fader,
                        },
                        plugins,
                        hardware,
                        state,
                        actions,
                    );
                }
            });
        });
}

fn empty(ui: &mut Ui, actions: &mut Vec<Action>) {
    ui.vertical_centered(|ui| {
        ui.add_space((ui.available_height() * 0.28).max(24.0));
        ui.label(kit::title("No chains yet"));
        ui.add_space(2.0);
        ui.label(
            RichText::new(
                "A chain is a row of plugins with a fader. Patch an input, add \
                 plugins, patch an output.",
            )
            .color(theme::INK_SOFT),
        );
        ui.add_space(14.0);
        // Centred as a pair.
        let width = 150.0 + 140.0 + ui.spacing().item_spacing.x;
        ui.allocate_ui_with_layout(
            egui::vec2(width, 34.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                if Pill::new("Add stereo chain")
                    .kind(Kind::Signal)
                    .height(34.0)
                    .min_width(150.0)
                    .show(ui)
                    .clicked()
                {
                    actions.push(Action::AddChain { channels: 2 });
                }
                if Pill::new("Add mono chain")
                    .height(34.0)
                    .min_width(140.0)
                    .show(ui)
                    .clicked()
                {
                    actions.push(Action::AddChain { channels: 1 });
                }
            },
        );
    });
}

struct Strip<'a> {
    chain: &'a ChainView,
    index: usize,
    count: usize,
    inner_height: f32,
    fader: f32,
}

fn strip(
    ui: &mut Ui,
    strip: Strip<'_>,
    plugins: &[PluginDescriptor],
    hardware: HardwareView,
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    let chain = strip.chain;
    let selected = state.selected_chain == Some(chain.id);
    // The selected chain is where plugins from the browser go: a ring, and
    // a slightly lighter card, say which one it is.
    let (fill, stroke) = if selected {
        (theme::ROW_QUIET, Stroke::new(1.5, theme::RING_LOUD))
    } else {
        (theme::CARD, Stroke::new(1.0, theme::HAIRLINE))
    };
    // The card senses clicks as the background of its own contents, so the
    // controls on it stay on top and keep theirs.
    let response = ui
        .scope_builder(
            egui::UiBuilder::new()
                .id_salt(("strip", chain.id))
                .sense(Sense::click()),
            |ui| {
                let response = ui.response();
                kit::card_frame().fill(fill).stroke(stroke).show(ui, |ui| {
                    ui.set_width(STRIP_WIDTH);
                    ui.set_height(strip.inner_height);
                    ui.vertical(|ui| {
                        header(ui, &strip, state, actions);

                        if let Some(first) = patch_selector(
                            ui,
                            ("input", chain.id),
                            "In",
                            chain.input,
                            hardware.inputs,
                            chain.channels,
                        ) {
                            actions.push(Action::SetChainInput(chain.id, first));
                        }
                        ui.add_space(2.0);

                        let list_height =
                            (ui.available_height() - strip.fader - BOTTOM_SECTION).max(SLOT_HEIGHT);
                        ui.allocate_ui(egui::vec2(STRIP_WIDTH, list_height), |ui| {
                            ScrollArea::vertical()
                                .id_salt(("slots", chain.id))
                                .min_scrolled_height(SLOT_HEIGHT)
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    ui.spacing_mut().item_spacing.y = 4.0;
                                    for (slot_index, slot) in chain.slots.iter().enumerate() {
                                        slot_row(ui, chain, slot, slot_index, actions);
                                    }
                                    add_plugin(ui, chain, plugins, state, actions);
                                });
                        });
                        ui.add_space(2.0);

                        fader_section(ui, chain, strip.fader, hardware, state, actions);

                        if let Some(first) = patch_selector(
                            ui,
                            ("output", chain.id),
                            "Out",
                            chain.output,
                            hardware.outputs,
                            chain.channels,
                        ) {
                            actions.push(Action::SetChainOutput(chain.id, first));
                        }
                    });
                });
                response
            },
        )
        .inner;
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::Group,
            true,
            selected,
            format!("Chain {}", chain.name),
        )
    });
    // A click on the card itself, away from its controls, selects the chain.
    if response.clicked() {
        state.selected_chain = Some(chain.id);
    }
}

fn header(ui: &mut Ui, strip: &Strip<'_>, state: &mut UiState, actions: &mut Vec<Action>) {
    let chain = strip.chain;
    ui.horizontal(|ui| {
        ui.set_height(26.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let more = kit::icon_button(ui, Icon::More, "Chain actions");
            egui::Popup::menu(&more).show(|ui| chain_menu(ui, strip, state, actions));

            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let renaming = matches!(&state.renaming_chain, Some((id, _)) if *id == chain.id);
                if renaming {
                    let mut finished = false;
                    if let Some((_, text)) = state.renaming_chain.as_mut() {
                        let edit = ui.add(
                            TextEdit::singleline(text)
                                .font(theme::semibold(theme::SIZE_HEADING))
                                .desired_width(f32::INFINITY),
                        );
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
                        Label::new(kit::heading(&chain.name))
                            .truncate()
                            .selectable(false)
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
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(kit::caption(width_label(chain.channels)));
        if chain.snapshot_safe {
            ui.label(kit::caption("· Safe").color(theme::INK_SOFT))
                .on_hover_text("Snapshots leave this chain and its plugins alone");
        }
    });
}

fn chain_menu(ui: &mut Ui, strip: &Strip<'_>, state: &mut UiState, actions: &mut Vec<Action>) {
    let chain = strip.chain;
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
        .add_enabled(strip.index > 0, Button::new("Move left"))
        .clicked()
    {
        actions.push(Action::MoveChain(chain.id, -1));
        ui.close();
    }
    if ui
        .add_enabled(strip.index + 1 < strip.count, Button::new("Move right"))
        .clicked()
    {
        actions.push(Action::MoveChain(chain.id, 1));
        ui.close();
    }
    ui.separator();
    let mut safe = chain.snapshot_safe;
    if kit::check(ui, &mut safe, "Snapshot safe")
        .on_hover_text("Snapshots leave this chain and its plugins alone")
        .changed()
    {
        actions.push(Action::SetChainSafe(chain.id, safe));
    }
    if ui.button("MIDI learn: fader").clicked() {
        actions.push(Action::Learn(ControlTarget::ChainOutputGain {
            chain: chain.id,
        }));
        ui.close();
    }
    if ui.button("MIDI learn: mute").clicked() {
        actions.push(Action::Learn(ControlTarget::ChainMute { chain: chain.id }));
        ui.close();
    }
    ui.separator();
    // Red is a light and a fill here, never a word: the ellipsis says a
    // question follows.
    if ui.button("Remove chain…").clicked() {
        actions.push(Action::RemoveChain(chain.id));
        ui.close();
    }
}

/// What a patch selector shows for the current patch.
pub fn patch_label(patch: HardwarePatch, channels: usize) -> String {
    match patch {
        HardwarePatch::None => "Not connected".to_string(),
        HardwarePatch::Consecutive(first) => channel_range_label(first, channels),
        HardwarePatch::Custom => "Custom".to_string(),
    }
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
    let text = patch_label(current, chain_channels);
    let color = if current == HardwarePatch::None {
        theme::INK_FAINT
    } else {
        theme::INK
    };
    let mut picked = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.spacing_mut().button_padding.x = 8.0;
        ui.add_sized([26.0, 20.0], Label::new(kit::caption(label)));
        ComboBox::from_id_salt(id)
            .selected_text(RichText::new(text).color(color))
            .truncate()
            .width(ui.available_width())
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(current == HardwarePatch::None, "Not connected")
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
                    ui.label(kit::hint("The device has too few channels"));
                }
                if current == HardwarePatch::Custom {
                    ui.label(kit::hint("Set in the routing matrix"));
                }
            })
            .response
            .on_hover_text(match (label, current) {
                (_, HardwarePatch::Custom) => {
                    "Patched in the routing matrix (Setup → Routing matrix)"
                }
                ("In", _) => "Hardware input this chain listens to",
                _ => "Hardware output this chain plays to",
            });
    });
    picked
}

/// The light on a plugin row, and what pressing it does.
pub fn slot_light(slot: &SlotView) -> (Led, &'static str) {
    if !slot.loaded {
        (Led::Alert, "Plugin missing on this computer")
    } else if slot.restarting {
        (Led::Pending, "Restarting…")
    } else if !slot.active {
        (Led::Alert, "Not running")
    } else if slot.bypass {
        (Led::Off, "Bypassed — click to enable")
    } else {
        (Led::On, "Active — click to bypass")
    }
}

fn slot_row(
    ui: &mut Ui,
    chain: &ChainView,
    slot: &SlotView,
    index: usize,
    actions: &mut Vec<Action>,
) {
    let out_of_play = slot.bypass || !slot.active;
    let stroke = if slot.error.is_some() {
        Stroke::new(1.0, theme::ALERT)
    } else if slot.editor_open {
        Stroke::new(1.0, theme::RING)
    } else {
        Stroke::NONE
    };
    kit::row_frame(false, out_of_play)
        .stroke(stroke)
        .inner_margin(Margin::symmetric(2, 2))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                let (light, hint) = slot_light(slot);
                let power = widgets::light_button(ui, light, hint);
                if power.clicked() && slot.loaded {
                    actions.push(Action::SetBypass(slot.id, !slot.bypass));
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let more = kit::icon_button(ui, Icon::More, "Plugin actions");
                    egui::Popup::menu(&more).show(|ui| slot_menu(ui, chain, slot, index, actions));
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        let text_color = if out_of_play {
                            theme::INK_QUIET
                        } else {
                            theme::INK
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
                            ui.label(kit::strong(&slot.name));
                            let vendor = if slot.vendor.is_empty() {
                                String::new()
                            } else {
                                format!("{} · ", slot.vendor)
                            };
                            ui.label(format!("{vendor}{}", slot.format.label()));
                            if slot.latency > 0 {
                                ui.label(format!("Latency: {} samples", slot.latency));
                            }
                            if slot.snapshot_safe {
                                ui.label("Snapshot safe");
                            }
                            if let Some(error) = &slot.error {
                                ui.horizontal(|ui| {
                                    kit::led(ui, Led::Alert);
                                    ui.label(kit::strong(error));
                                });
                            }
                            ui.label(kit::hint("Click to open the editor"));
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
    if kit::check(ui, &mut safe, "Snapshot safe")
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
    if ui.button("Remove…").clicked() {
        actions.push(Action::RemovePlugin(slot.id));
        ui.close();
    }
}

/// Plugins whose name or vendor contains `needle`, grouped by vendor with
/// the built-in ones first. `needle` is matched without regard to case.
pub fn grouped<'a>(
    plugins: &'a [PluginDescriptor],
    format: Option<PluginFormat>,
    needle: &str,
) -> Vec<(String, Vec<&'a PluginDescriptor>)> {
    let needle = needle.trim().to_lowercase();
    let mut groups: BTreeMap<(u8, String), Vec<&PluginDescriptor>> = BTreeMap::new();
    for plugin in plugins {
        if format.is_some_and(|f| f != plugin.format) {
            continue;
        }
        if !needle.is_empty()
            && !plugin.name.to_lowercase().contains(&needle)
            && !plugin.vendor.to_lowercase().contains(&needle)
        {
            continue;
        }
        let order = u8::from(plugin.format != PluginFormat::Builtin);
        let vendor = if plugin.vendor.is_empty() {
            "Other".to_string()
        } else {
            plugin.vendor.clone()
        };
        groups.entry((order, vendor)).or_default().push(plugin);
    }
    groups
        .into_iter()
        .map(|((_, vendor), mut list)| {
            list.sort_by_key(|p| p.name.to_lowercase());
            (vendor, list)
        })
        .collect()
}

/// The row at the end of a chain's plugins: opens a searchable list right
/// there, so a plugin can be added without a trip to the browser.
fn add_plugin(
    ui: &mut Ui,
    chain: &ChainView,
    plugins: &[PluginDescriptor],
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), SLOT_HEIGHT - 2.0),
        Sense::click(),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Add plugin"));
    let popup_id = egui::Popup::default_response_id(&response);
    let open = egui::Popup::is_id_open(ui.ctx(), popup_id);
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let lifted = response.hovered() || open;
        if lifted {
            painter.rect_filled(rect, CornerRadius::same(theme::RADIUS_ROW), theme::ROW);
        } else {
            painter.rect_stroke(
                rect,
                CornerRadius::same(theme::RADIUS_ROW),
                Stroke::new(1.0, theme::HAIRLINE),
                egui::StrokeKind::Inside,
            );
        }
        kit::focus_ring(ui, &response, f32::from(theme::RADIUS_ROW));
        let color = if lifted { theme::INK } else { theme::INK_QUIET };
        let painter = ui.painter();
        kit::paint_icon(
            painter,
            egui::pos2(rect.left() + 15.0, rect.center().y),
            Icon::Plus,
            color,
        );
        painter.text(
            egui::pos2(rect.left() + 30.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            "Add plugin",
            egui::FontId::proportional(theme::SIZE_BODY),
            color,
        );
    }
    if response.clicked() {
        state.add_plugin_filter.clear();
        state.selected_chain = Some(chain.id);
        // The list opens ready to be typed into.
        state.focus_add_plugin = true;
    }
    egui::Popup::menu(&response)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .width(260.0)
        .show(|ui| {
            ui.set_width(260.0);
            let search = kit::search_field(ui, &mut state.add_plugin_filter, "Search plugins");
            if std::mem::take(&mut state.focus_add_plugin) {
                search.request_focus();
            }
            ui.add_space(2.0);
            let groups = grouped(plugins, None, &state.add_plugin_filter);
            ScrollArea::vertical()
                .max_height(300.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    if groups.is_empty() {
                        kit::empty_state(
                            ui,
                            "No plugins match",
                            "Try fewer letters, or press Rescan in the plugin list to \
                             look for newly installed plugins.",
                        );
                    }
                    for (vendor, list) in groups {
                        ui.add_space(4.0);
                        ui.label(kit::caption(vendor));
                        for plugin in list {
                            let row = ui.add(
                                Button::new(&plugin.name)
                                    .frame_when_inactive(false)
                                    .right_text(kit::hint(plugin.format.label()))
                                    .min_size(egui::vec2(ui.available_width(), 26.0)),
                            );
                            if row.clicked() {
                                actions.push(Action::AddPlugin(chain.id, plugin.clone()));
                                ui.close();
                            }
                        }
                    }
                });
        });
}

fn fader_section(
    ui: &mut Ui,
    chain: &ChainView,
    height: f32,
    hardware: HardwareView,
    state: &UiState,
    actions: &mut Vec<Action>,
) {
    let meter = state.meters.get(&chain.id);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        // Fader and meter as one block in the middle of the strip.
        let block = widgets::FADER_WIDTH + 10.0 + widgets::meter_width(chain.channels);
        ui.add_space(((STRIP_WIDTH - block) / 2.0).max(0.0));
        if let Some(db) = widgets::fader(ui, chain.gain_db, height, &chain.name) {
            actions.push(Action::SetGain(chain.id, db));
        }
        ui.add_space(10.0);
        match meter {
            Some(meter) => widgets::meter(ui, &meter.output, &meter.hold, height),
            None => widgets::meter(ui, &vec![0.0; chain.channels], &[], height),
        }
    });

    ui.horizontal(|ui| {
        let mute = Pill::new("Mute")
            .kind(if chain.mute { Kind::Alert } else { Kind::Glass })
            .min_width(68.0)
            .show(ui)
            .on_hover_text(if chain.mute {
                "Muted — click to unmute"
            } else {
                "Click to mute this chain"
            });
        if mute.clicked() {
            actions.push(Action::SetMute(chain.id, !chain.mute));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(kit::figure(format!("{} dB", db_text(chain.gain_db))));
        });
    });

    ui.horizontal(|ui| {
        ui.set_height(14.0);
        let faults = meter.map_or(0, |m| m.faults);
        if faults > 0 {
            kit::led(ui, Led::Alert);
            ui.label(kit::caption("Plugin fault").color(theme::INK))
                .on_hover_text(format!(
                    "A plugin produced invalid audio {faults} times. The chain was \
                     silenced for those buffers instead of passing it on."
                ));
        } else if chain.latency > 0 && hardware.sample_rate > 0.0 {
            let ms = chain.latency as f64 / hardware.sample_rate * 1000.0;
            ui.label(kit::hint(format!("Latency {ms:.1} ms")))
                .on_hover_text(format!(
                    "{} samples of plugin latency on this chain",
                    chain.latency
                ));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use olh_core::SlotId;

    fn plugin(name: &str, vendor: &str, format: PluginFormat) -> PluginDescriptor {
        PluginDescriptor {
            format,
            id: name.to_lowercase(),
            name: name.to_string(),
            vendor: vendor.to_string(),
            version: String::new(),
            category: String::new(),
            path: Default::default(),
            is_instrument: false,
        }
    }

    #[test]
    fn the_plugin_list_gets_room_before_the_fader_grows() {
        // A tall strip with short chains: the fader takes its full length.
        assert_eq!(fader_height(700.0, 2), FADER_RANGE.1);
        // Long chains take the room back from the fader…
        assert!(fader_height(700.0, 8) < fader_height(700.0, 4));
        // …but never all of it.
        assert_eq!(fader_height(700.0, 30), FADER_RANGE.0);
        // A short window: the fader is at its minimum, not gone.
        assert_eq!(fader_height(MIN_INNER_HEIGHT, 2), FADER_RANGE.0);
        // Everything fits in the strip's height, with a plugin row to spare.
        for height in [MIN_INNER_HEIGHT, 480.0, 640.0, 900.0] {
            for slots in [0, 3, 12] {
                let fader = fader_height(height, slots);
                assert!(
                    TOP_SECTION + BOTTOM_SECTION + fader + SLOT_HEIGHT + 4.0 <= height,
                    "{height} with {slots} plugins"
                );
            }
        }
    }

    #[test]
    fn an_unpatched_chain_says_so_in_words() {
        assert_eq!(patch_label(HardwarePatch::None, 2), "Not connected");
        assert_eq!(patch_label(HardwarePatch::Consecutive(0), 2), "1–2");
        assert_eq!(patch_label(HardwarePatch::Consecutive(4), 1), "5");
        assert_eq!(patch_label(HardwarePatch::Custom, 2), "Custom");
    }

    #[test]
    fn a_plugin_light_is_lit_only_while_it_is_in_the_signal_path() {
        let mut slot = SlotView {
            id: SlotId(1),
            name: "EQ".into(),
            vendor: String::new(),
            format: PluginFormat::AudioUnit,
            bypass: false,
            snapshot_safe: false,
            loaded: true,
            active: true,
            restarting: false,
            error: None,
            latency: 0,
            editor_open: false,
        };
        assert_eq!(slot_light(&slot).0, Led::On);
        slot.bypass = true;
        // Bypassed is a hollow ring, not a dimmer green: it reads without colour.
        assert_eq!(slot_light(&slot).0, Led::Off);
        slot.restarting = true;
        assert_eq!(slot_light(&slot).0, Led::Pending);
        slot.restarting = false;
        slot.active = false;
        assert_eq!(slot_light(&slot).0, Led::Alert);
        slot.loaded = false;
        assert_eq!(
            slot_light(&slot),
            (Led::Alert, "Plugin missing on this computer")
        );
    }

    #[test]
    fn plugins_are_grouped_by_vendor_with_ours_first() {
        let plugins = vec![
            plugin("Pro-Q 3", "FabFilter", PluginFormat::Vst3),
            plugin("AUDelay", "Apple", PluginFormat::AudioUnit),
            plugin("Trim", "OpenLiveHost", PluginFormat::Builtin),
            plugin("AUBandpass", "Apple", PluginFormat::AudioUnit),
            plugin("Mystery", "", PluginFormat::Vst3),
        ];
        let groups = grouped(&plugins, None, "");
        let vendors: Vec<&str> = groups.iter().map(|(v, _)| v.as_str()).collect();
        assert_eq!(vendors, ["OpenLiveHost", "Apple", "FabFilter", "Other"]);
        let apple: Vec<&str> = groups[1].1.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(apple, ["AUBandpass", "AUDelay"]);

        // Search looks at names and vendors, whatever the case.
        let hits = grouped(&plugins, None, "  FAB ");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].1[0].name, "Pro-Q 3");
        assert_eq!(grouped(&plugins, None, "delay")[0].1[0].name, "AUDelay");
        assert!(grouped(&plugins, None, "nothing like this").is_empty());

        // The format filter narrows it further.
        let vst = grouped(&plugins, Some(PluginFormat::Vst3), "");
        assert_eq!(vst.len(), 2);
    }
}
