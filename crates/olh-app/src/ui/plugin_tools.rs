//! One plugin at a time: its snapshots, its settings, a name of its own,
//! and putting another plugin in its place.

use eframe::egui::{self, Align, Button, Label, Layout, RichText, ScrollArea, Ui, Window};
use olh_core::PluginDescriptor;

use super::kit::{self, Icon, Kind, Led, Pill};
use super::{theme, Action, ChainView, PresetList, SlotView, UiState};

fn find(chains: &[ChainView], slot: olh_core::SlotId) -> Option<(&ChainView, &SlotView)> {
    chains
        .iter()
        .find_map(|c| c.slots.iter().find(|s| s.id == slot).map(|s| (c, s)))
}

/// The plugin menu's *Snapshots*: recall one, store a new one, update the
/// active one, or open them all in their window.
pub fn snapshots_menu(ui: &mut Ui, slot: &SlotView, actions: &mut Vec<Action>) {
    ui.set_min_width(220.0);
    if slot.snapshots.is_empty() {
        ui.label(kit::hint("No snapshots of this plugin yet"));
    }
    for (id, name) in &slot.snapshots {
        let active = slot.active_snapshot == Some(*id);
        if ui
            .add(Button::selectable(active, name))
            .on_hover_text("Recall it")
            .clicked()
        {
            actions.push(Action::RecallPluginSnapshot(slot.id, *id));
            ui.close();
        }
    }
    ui.separator();
    if ui
        .add_enabled(slot.loaded, Button::new("Store new snapshot"))
        .on_hover_text("Store what it is set to now")
        .clicked()
    {
        actions.push(Action::AddPluginSnapshot(slot.id));
        ui.close();
    }
    let active = slot
        .active_snapshot
        .and_then(|id| slot.snapshots.iter().find(|(s, _)| *s == id));
    let update = match active {
        Some((_, name)) => format!("Update “{name}”"),
        None => "Update".to_string(),
    };
    if ui
        .add_enabled(slot.loaded && active.is_some(), Button::new(update))
        .on_hover_text("Store what it is set to now in the snapshot recalled or stored last")
        .clicked()
    {
        if let Some((id, _)) = active {
            actions.push(Action::UpdatePluginSnapshot(slot.id, *id));
        }
        ui.close();
    }
    if ui.button("All snapshots…").clicked() {
        actions.push(Action::ShowPluginSnapshots(slot.id));
        ui.close();
    }
}

/// The plugin menu's *Presets*: those it comes with, the preset files
/// found for it, saving one, opening one from anywhere.
pub fn presets_menu(ui: &mut Ui, slot: &SlotView, presets: &PresetList, actions: &mut Vec<Action>) {
    ui.set_min_width(240.0);
    ScrollArea::vertical()
        .id_salt(("presets", slot.id))
        .max_height(360.0)
        .show(ui, |ui| {
            if !presets.factory.is_empty() {
                ui.label(kit::caption("Comes with"));
                for (index, name) in presets.factory.iter().enumerate() {
                    if ui.button(name).clicked() {
                        actions.push(Action::LoadFactoryPreset(slot.id, index));
                        ui.close();
                    }
                }
            }
            if !presets.files.is_empty() {
                ui.label(kit::caption("Saved"));
                for file in &presets.files {
                    let label = match &file.category {
                        Some(category) => format!("{category} / {}", file.name),
                        None => file.name.clone(),
                    };
                    if ui
                        .button(label)
                        .on_hover_text(file.path.display().to_string())
                        .clicked()
                    {
                        actions.push(Action::LoadPresetFile(slot.id, file.path.clone()));
                        ui.close();
                    }
                }
            }
            if presets.factory.is_empty() && presets.files.is_empty() {
                ui.label(kit::hint("No presets found for it yet"));
            }
        });
    ui.separator();
    if ui
        .add_enabled(slot.loaded, Button::new("Save as preset…"))
        .on_hover_text("Save what it is set to now where its format keeps presets")
        .clicked()
    {
        actions.push(Action::StartSavingPreset(slot.id));
        ui.close();
    }
    if ui
        .add_enabled(slot.loaded, Button::new("Open preset file…"))
        .clicked()
    {
        actions.push(Action::OpenPresetFile(slot.id));
        ui.close();
    }
    if ui
        .button("Look again")
        .on_hover_text("Look for its presets again, after adding some")
        .clicked()
    {
        actions.push(Action::RefreshPresets(slot.id));
        ui.close();
    }
}

/// A small window that names a preset to save.
pub fn save_preset_window(
    ctx: &egui::Context,
    chains: &[ChainView],
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    let Some((id, _)) = state.saving_preset.as_ref() else {
        return;
    };
    let Some((_, slot)) = find(chains, *id) else {
        state.saving_preset = None;
        return;
    };
    let mut open = true;
    let mut done = None;
    Window::new("Save preset")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, -80.0])
        .show(ctx, |ui| {
            ui.set_width(360.0);
            ui.label(kit::hint(format!(
                "What {} is set to now, as a preset of its own format, where other hosts \
                 find it too.",
                slot.name
            )));
            ui.add_space(theme::GAP);
            let Some((_, text)) = state.saving_preset.as_mut() else {
                return;
            };
            let edit = ui.add(kit::text_field(text, "Preset name").desired_width(f32::INFINITY));
            if !edit.has_focus() && !edit.lost_focus() {
                edit.request_focus();
            }
            let entered = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            ui.add_space(theme::GAP);
            let name = text.trim().to_string();
            if (Pill::new("Save")
                .kind(Kind::Signal)
                .enabled(!name.is_empty())
                .show(ui)
                .clicked()
                || entered)
                && !name.is_empty()
            {
                done = Some(name);
            }
        });
    if let Some(name) = done {
        actions.push(Action::SavePreset(slot.id, name));
        state.saving_preset = None;
    } else if !open || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        state.saving_preset = None;
    }
}

/// The plugin menu's *Settings*: copy them to another plugin of the same
/// kind, save them to a file, load them from one.
pub fn settings_menu(
    ui: &mut Ui,
    slot: &SlotView,
    chains: &[ChainView],
    actions: &mut Vec<Action>,
) {
    ui.set_min_width(220.0);
    let others: Vec<(&ChainView, &SlotView)> = chains
        .iter()
        .flat_map(|c| c.slots.iter().map(move |s| (c, s)))
        .filter(|(_, s)| s.id != slot.id && s.kind == slot.kind && s.loaded)
        .collect();
    ui.add_enabled_ui(slot.loaded && !others.is_empty(), |ui| {
        ui.menu_button("Copy to", |ui| {
            kit::menu_spacing(ui);
            for (chain, other) in &others {
                if ui
                    .button(format!("{} · {}", other.name, chain.name))
                    .clicked()
                {
                    actions.push(Action::CopyPluginSettings(slot.id, other.id));
                    ui.close();
                }
            }
        })
        .response
        .on_disabled_hover_text(format!("There is no other {} to copy them to", slot.plugin));
    });
    if ui
        .add_enabled(slot.loaded, Button::new("Save to a file…"))
        .clicked()
    {
        actions.push(Action::SavePluginSettings(slot.id));
        ui.close();
    }
    if ui.button("Load from a file…").clicked() {
        actions.push(Action::LoadPluginSettings(slot.id));
        ui.close();
    }
}

/// A small window that gives a plugin a name of its own.
pub fn rename_window(
    ctx: &egui::Context,
    chains: &[ChainView],
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    let Some((id, _)) = state.renaming_plugin.as_ref() else {
        return;
    };
    let Some((_, slot)) = find(chains, *id) else {
        state.renaming_plugin = None;
        return;
    };
    let mut open = true;
    let mut done = None;
    Window::new("Rename plugin")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, -80.0])
        .show(ctx, |ui| {
            ui.set_width(360.0);
            ui.label(kit::hint(format!(
                "A name of its own, shown instead of “{}”. Leave it empty for the plugin's.",
                slot.plugin
            )));
            ui.add_space(theme::GAP);
            let Some((_, text)) = state.renaming_plugin.as_mut() else {
                return;
            };
            let edit = ui.add(kit::text_field(text, &slot.plugin).desired_width(f32::INFINITY));
            if !edit.has_focus() && !edit.lost_focus() {
                edit.request_focus();
            }
            let entered = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            ui.add_space(theme::GAP);
            ui.horizontal(|ui| {
                if Pill::new("Rename").kind(Kind::Signal).show(ui).clicked() || entered {
                    done = Some(Some(text.clone()));
                }
                if Pill::new("Use the plugin's name").show(ui).clicked() {
                    done = Some(None);
                }
            });
        });
    if let Some(name) = done {
        actions.push(Action::RenamePlugin(slot.id, name));
        state.renaming_plugin = None;
    } else if !open || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        state.renaming_plugin = None;
    }
}

/// Every snapshot of one plugin: recall, store, update, rename, reorder,
/// put in a cue, delete.
pub fn snapshots_window(
    ctx: &egui::Context,
    chains: &[ChainView],
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    let Some(id) = state.plugin_snapshots else {
        return;
    };
    let Some((chain, slot)) = find(chains, id) else {
        state.plugin_snapshots = None;
        return;
    };
    let mut open = true;
    Window::new("Plugin snapshots")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_pos([420.0, 140.0])
        .show(ctx, |ui| {
            ui.set_width(420.0);
            ui.label(kit::title(&slot.name));
            ui.label(kit::hint(format!(
                "{} on {}. A plugin snapshot holds its settings, to recall here or from a cue.",
                slot.plugin, chain.name
            )));
            ui.add_space(theme::GAP);
            ScrollArea::vertical()
                .id_salt("plugin-snapshots")
                .max_height(320.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    if slot.snapshots.is_empty() {
                        kit::empty_state(
                            ui,
                            "No snapshots yet",
                            "Set the plugin up and press Store to keep what it is set to.",
                        );
                    }
                    let count = slot.snapshots.len();
                    for (index, (snapshot, name)) in slot.snapshots.iter().enumerate() {
                        snapshot_row(ui, slot, index, count, *snapshot, name, state, actions);
                    }
                });
            ui.add_space(theme::GAP);
            ui.horizontal(|ui| {
                if Pill::new("Store new")
                    .kind(Kind::Signal)
                    .enabled(slot.loaded)
                    .show(ui)
                    .on_hover_text("Store what it is set to now")
                    .clicked()
                {
                    actions.push(Action::AddPluginSnapshot(slot.id));
                }
            });
        });
    if !open {
        state.plugin_snapshots = None;
    }
}

#[allow(clippy::too_many_arguments)]
fn snapshot_row(
    ui: &mut Ui,
    slot: &SlotView,
    index: usize,
    count: usize,
    snapshot: olh_core::PluginSnapshotId,
    name: &str,
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    if let Some((renaming, text)) = state.renaming_plugin_snapshot.as_mut() {
        if *renaming == snapshot {
            let edit = ui.add(kit::text_field(text, "Name").desired_width(f32::INFINITY));
            if !edit.has_focus() && !edit.lost_focus() {
                edit.request_focus();
            }
            if edit.lost_focus() {
                let cancelled = ui.input(|i| i.key_pressed(egui::Key::Escape));
                let text = text.trim().to_string();
                if !cancelled && !text.is_empty() {
                    actions.push(Action::RenamePluginSnapshot(slot.id, snapshot, text));
                }
                state.renaming_plugin_snapshot = None;
            }
            return;
        }
    }
    let active = slot.active_snapshot == Some(snapshot);
    kit::row_frame(active, false).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.set_height(theme::ROW_HEIGHT);
            ui.spacing_mut().item_spacing.x = 4.0;
            if active {
                kit::led(ui, Led::On).on_hover_text("Recalled or stored last");
            } else {
                ui.add_space(14.0);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let more = kit::icon_button(ui, Icon::More, "Snapshot actions");
                kit::menu(&more, |ui| {
                    if ui.button("Update with what it is set to now").clicked() {
                        actions.push(Action::UpdatePluginSnapshot(slot.id, snapshot));
                        ui.close();
                    }
                    if ui.button("Rename").clicked() {
                        state.renaming_plugin_snapshot = Some((snapshot, name.to_string()));
                        ui.close();
                    }
                    if ui.add_enabled(index > 0, Button::new("Move up")).clicked() {
                        actions.push(Action::MovePluginSnapshot(slot.id, snapshot, index - 1));
                        ui.close();
                    }
                    if ui
                        .add_enabled(index + 1 < count, Button::new("Move down"))
                        .clicked()
                    {
                        actions.push(Action::MovePluginSnapshot(slot.id, snapshot, index + 1));
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Add to cue list").clicked() {
                        actions.push(Action::AddPluginSnapshotCue(slot.id, snapshot));
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Delete").clicked() {
                        actions.push(Action::DeletePluginSnapshot(slot.id, snapshot));
                        ui.close();
                    }
                });
                if Pill::new("Recall")
                    .kind(Kind::Ghost)
                    .enabled(slot.loaded)
                    .show(ui)
                    .clicked()
                {
                    actions.push(Action::RecallPluginSnapshot(slot.id, snapshot));
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    let text = if active {
                        kit::strong(name)
                    } else {
                        RichText::new(name).color(theme::INK_BODY)
                    };
                    ui.add(Label::new(text).truncate());
                });
            });
        });
    });
}

/// The plugins another plugin can be replaced with, best matches first:
/// the same kind (a missing plugin found again), then the same vendor,
/// then the rest, each filtered by what is typed.
pub fn replace_choices<'a>(
    plugins: &'a [PluginDescriptor],
    slot: &SlotView,
    filter: &str,
) -> Vec<&'a PluginDescriptor> {
    let filter = filter.trim().to_lowercase();
    let mut choices: Vec<&PluginDescriptor> = plugins
        .iter()
        .filter(|p| {
            filter.is_empty()
                || p.name.to_lowercase().contains(&filter)
                || p.vendor.to_lowercase().contains(&filter)
        })
        .collect();
    choices.sort_by_key(|p| {
        (
            p.id != slot.kind,
            p.name != slot.plugin,
            p.vendor != slot.vendor,
            p.name.to_lowercase(),
        )
    });
    choices
}

/// Pick the plugin to put in another's place.
pub fn replace_window(
    ctx: &egui::Context,
    chains: &[ChainView],
    plugins: &[PluginDescriptor],
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    let Some(id) = state.replacing_plugin else {
        return;
    };
    let Some((chain, slot)) = find(chains, id) else {
        state.replacing_plugin = None;
        return;
    };
    let mut open = true;
    let mut chosen = None;
    Window::new("Replace plugin")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_pos([420.0, 120.0])
        .show(ctx, |ui| {
            ui.set_width(440.0);
            ui.label(kit::title(format!("Replace {}", slot.name)));
            ui.add(
                Label::new(kit::hint(format!(
                    "On {}. The new plugin takes its place, name, bypass, mutes, safety and \
                     routing. The same plugin found again gets its settings and snapshots too; \
                     another starts as it comes.",
                    chain.name
                )))
                .wrap(),
            );
            ui.add_space(theme::GAP);
            kit::search_field(ui, &mut state.replace_filter, "Search plugins");
            ui.add_space(theme::GAP);
            ScrollArea::vertical()
                .id_salt("replace-plugins")
                .max_height(360.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let choices = replace_choices(plugins, slot, &state.replace_filter);
                    if choices.is_empty() {
                        ui.label(kit::hint("No plugin matches."));
                    }
                    for plugin in choices {
                        let same = plugin.id == slot.kind;
                        let label = if same {
                            format!("{} · the same plugin", plugin.name)
                        } else if plugin.vendor.is_empty() {
                            plugin.name.clone()
                        } else {
                            format!("{} · {}", plugin.name, plugin.vendor)
                        };
                        if ui
                            .add(
                                Button::new(label)
                                    .min_size(egui::vec2(ui.available_width(), theme::ROW_HEIGHT)),
                            )
                            .on_hover_text(plugin.format.label())
                            .clicked()
                        {
                            chosen = Some(plugin.clone());
                        }
                    }
                });
        });
    if let Some(plugin) = chosen {
        actions.push(Action::ReplacePlugin(slot.id, plugin));
        state.replacing_plugin = None;
    } else if !open {
        state.replacing_plugin = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use olh_core::PluginFormat;

    fn plugin(id: &str, name: &str, vendor: &str) -> PluginDescriptor {
        PluginDescriptor {
            format: PluginFormat::Builtin,
            id: id.into(),
            name: name.into(),
            vendor: vendor.into(),
            version: String::new(),
            category: String::new(),
            path: Default::default(),
            is_instrument: false,
            widths: None,
            widens: None,
        }
    }

    #[test]
    fn the_same_plugin_comes_first_then_its_vendors() {
        let plugins = vec![
            plugin("b", "Bus Comp", "Other"),
            plugin("c", "Compressor", "Acme"),
            plugin("a", "Acme Comp", "Acme"),
            plugin("x", "Lost Comp", "Acme"),
        ];
        let slot = SlotView {
            plugin: "Lost Comp".into(),
            kind: "x".into(),
            vendor: "Acme".into(),
            ..super::super::tests::slot_view()
        };
        let names: Vec<_> = replace_choices(&plugins, &slot, "")
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        assert_eq!(names, ["Lost Comp", "Acme Comp", "Compressor", "Bus Comp"]);
        let names: Vec<_> = replace_choices(&plugins, &slot, "bus")
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        assert_eq!(names, ["Bus Comp"]);
    }
}
