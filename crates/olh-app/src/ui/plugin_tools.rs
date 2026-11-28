//! One plugin at a time: its snapshots, a name of its own, a preset to
//! save, and putting another plugin in its place. (The menus a plugin's
//! card has for its snapshots, presets and settings are in `slot_menus`.)

use olh_core::{PluginDescriptor, PluginSnapshotId, SlotId};

use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::{
    div, px, Anchor, AnyElement, Div, InteractiveElement, IntoElement, KeyDownEvent, ParentElement,
    StatefulInteractiveElement, Styled,
};

use super::act::{Act, Frame};
use super::cues::{line_field, sized};
use super::kit::{self, Glyph, IconButton, Kind, Led, Pill};
use super::{theme, Action, ChainView, SlotView, UiState};

fn find(chains: &[ChainView], slot: olh_core::SlotId) -> Option<(&ChainView, &SlotView)> {
    chains
        .iter()
        .find_map(|c| c.slots.iter().find(|s| s.id == slot).map(|s| (c, s)))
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

/// How a plugin is listed among those that can replace `slot`.
pub fn replace_label(plugin: &PluginDescriptor, slot: &SlotView) -> String {
    if plugin.id == slot.kind {
        format!("{} · the same plugin", plugin.name)
    } else if plugin.vendor.is_empty() {
        plugin.name.clone()
    } else {
        format!("{} · {}", plugin.name, plugin.vendor)
    }
}

/// How wide the small naming windows are, inside and out.
const NAMING_WIDTH: f32 = 360.0;
/// The padding a floating window puts around what is in it.
const PANEL_PADDING: f32 = 32.0;

/// Where a small window goes: in the middle of the main window, a little
/// above it, as tall as `height` roughly.
fn centered(f: &Frame, width: f32, height: f32) -> (f32, f32) {
    let viewport = f.window.viewport_size();
    let x = (f32::from(viewport.width) - width) / 2.0;
    let y = f32::from(viewport.height) / 2.0 - 80.0 - height / 2.0;
    (x.max(theme::GAP), y.max(theme::GAP))
}

/// What is in a small window, closed by Escape.
fn closed_by_escape(act: &Act, close: impl Fn(&mut UiState) + 'static, content: Div) -> Div {
    let act = act.clone();
    content.on_key_down(move |event: &KeyDownEvent, _, cx| {
        if event.keystroke.key == "escape" {
            act.state(cx, &close);
            cx.stop_propagation();
        }
    })
}

/// The window that names a plugin, when open.
pub fn rename_window(
    chains: &[ChainView],
    state: &mut UiState,
    f: &mut Frame,
) -> Option<(usize, AnyElement)> {
    let (id, text) = state.renaming_plugin.clone()?;
    let Some((_, slot)) = find(chains, id) else {
        state.renaming_plugin = None;
        return None;
    };
    let field = line_field(f, ("rename-plugin", id.0), &text, &slot.plugin, true)
        .on_change(f, |state, _, text| {
            if let Some((_, typed)) = state.renaming_plugin.as_mut() {
                *typed = text;
            }
        })
        .on_enter(f, move |state, actions, text| {
            actions.push(Action::RenamePlugin(id, Some(text)));
            state.renaming_plugin = None;
        });
    let field = if field.fresh { field.focus(f) } else { field };
    let content = kit::column()
        .gap(px(theme::GAP))
        .child(kit::hint(format!(
            "A name of its own, shown instead of “{}”. Leave it empty for the plugin's.",
            slot.plugin
        )))
        .child(sized(field.element(f.cx)))
        .child(
            kit::row()
                .gap(px(theme::TOUCH_GAP))
                .child(
                    Pill::new("rename-plugin-go", "Rename")
                        .kind(Kind::Signal)
                        .on_click(f.click_with(move |state, actions| {
                            if let Some((_, typed)) = state.renaming_plugin.take() {
                                actions.push(Action::RenamePlugin(id, Some(typed)));
                            }
                        })),
                )
                .child(
                    Pill::new("rename-plugin-own", "Use the plugin's name").on_click(f.click_with(
                        move |state, actions| {
                            actions.push(Action::RenamePlugin(id, None));
                            state.renaming_plugin = None;
                        },
                    )),
                ),
        );
    let content = closed_by_escape(&f.act, |state| state.renaming_plugin = None, content);
    let (x, y) = centered(f, NAMING_WIDTH + PANEL_PADDING, 200.0);
    Some(
        kit::Panel::new("rename-plugin", "Rename plugin")
            .width(NAMING_WIDTH + PANEL_PADDING)
            .at(x, y)
            .show(
                state,
                f.window,
                &f.act,
                |state| state.renaming_plugin = None,
                content,
            ),
    )
}

/// The window that names a preset to save, when open.
pub fn save_preset_window(
    chains: &[ChainView],
    state: &mut UiState,
    f: &mut Frame,
) -> Option<(usize, AnyElement)> {
    let (id, text) = state.saving_preset.clone()?;
    let Some((_, slot)) = find(chains, id) else {
        state.saving_preset = None;
        return None;
    };
    let field = line_field(f, ("save-preset", id.0), &text, "Preset name", true)
        .on_change(f, |state, _, text| {
            if let Some((_, typed)) = state.saving_preset.as_mut() {
                *typed = text;
            }
        })
        .on_enter(f, move |state, actions, text| {
            let name = text.trim();
            if !name.is_empty() {
                actions.push(Action::SavePreset(id, name.to_string()));
                state.saving_preset = None;
            }
        });
    let field = if field.fresh { field.focus(f) } else { field };
    let name = text.trim().to_string();
    let content = kit::column()
        .gap(px(theme::GAP))
        .child(kit::hint(format!(
            "What {} is set to now, as a preset of its own format, where other hosts \
             find it too.",
            slot.name
        )))
        .child(sized(field.element(f.cx)))
        .child(
            kit::row().child(
                Pill::new("save-preset-go", "Save")
                    .kind(Kind::Signal)
                    .enabled(!name.is_empty())
                    .on_click(f.click_with(move |state, actions| {
                        let typed = state.saving_preset.as_ref().map(|(_, t)| t.trim());
                        if let Some(name) = typed.filter(|n| !n.is_empty()) {
                            actions.push(Action::SavePreset(id, name.to_string()));
                            state.saving_preset = None;
                        }
                    })),
            ),
        );
    let content = closed_by_escape(&f.act, |state| state.saving_preset = None, content);
    let (x, y) = centered(f, NAMING_WIDTH + PANEL_PADDING, 200.0);
    Some(
        kit::Panel::new("save-preset", "Save preset")
            .width(NAMING_WIDTH + PANEL_PADDING)
            .at(x, y)
            .show(
                state,
                f.window,
                &f.act,
                |state| state.saving_preset = None,
                content,
            ),
    )
}

/// A plugin's snapshots, when open: recall, store, update, rename, reorder,
/// put in a cue, delete.
pub fn snapshots_window(
    chains: &[ChainView],
    state: &mut UiState,
    f: &mut Frame,
) -> Option<(usize, AnyElement)> {
    let id = state.plugin_snapshots?;
    let Some((chain, slot)) = find(chains, id) else {
        state.plugin_snapshots = None;
        return None;
    };
    let mut rows: Vec<AnyElement> = Vec::new();
    if slot.snapshots.is_empty() {
        rows.push(
            kit::empty_state(
                "No snapshots yet",
                "Set the plugin up and press Store to keep what it is set to.",
            )
            .into_any_element(),
        );
    }
    let count = slot.snapshots.len();
    for (index, (snapshot, name)) in slot.snapshots.iter().enumerate() {
        rows.push(snapshot_row(slot, index, count, *snapshot, name, state, f));
    }
    let content = kit::column()
        .gap(px(theme::GAP))
        .child(kit::title(slot.name.clone()))
        .child(kit::hint(format!(
            "{} on {}. A plugin snapshot holds its settings, to recall here or from a cue.",
            slot.plugin, chain.name
        )))
        .child(
            div()
                .id("plugin-snapshots")
                .max_h(px(320.0))
                .overflow_y_scroll()
                .child(kit::column().gap(px(4.0)).children(rows)),
        )
        .child(
            kit::row().child(
                Pill::new("plugin-snapshot-store", "Store new")
                    .kind(Kind::Signal)
                    .enabled(slot.loaded)
                    .tooltip("Store what it is set to now")
                    .on_click(f.click(move || Action::AddPluginSnapshot(id))),
            ),
        );
    Some(
        kit::Panel::new("plugin-snapshots", "Plugin snapshots")
            .width(420.0 + PANEL_PADDING)
            .at(420.0, 140.0)
            .show(
                state,
                f.window,
                &f.act,
                |state| state.plugin_snapshots = None,
                content,
            ),
    )
}

#[allow(clippy::too_many_arguments)]
fn snapshot_row(
    slot: &SlotView,
    index: usize,
    count: usize,
    snapshot: PluginSnapshotId,
    name: &str,
    state: &UiState,
    f: &mut Frame,
) -> AnyElement {
    let id = slot.id;
    if let Some((renaming, text)) = state.renaming_plugin_snapshot.as_ref() {
        if *renaming == snapshot {
            return rename_snapshot_field(id, snapshot, text, f);
        }
    }
    let active = slot.active_snapshot == Some(snapshot);
    let menu_act = f.act.clone();
    let renamed = name.to_string();
    let more = IconButton::new(
        ("plugin-snapshot-actions", snapshot.0),
        Glyph::More,
        "Snapshot actions",
    )
    .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
        let act = &menu_act;
        let renamed = renamed.clone();
        menu.item(
            PopupMenuItem::new("Update with what it is set to now")
                .on_click(act.click(move || Action::UpdatePluginSnapshot(id, snapshot))),
        )
        .item(
            PopupMenuItem::new("Rename").on_click(act.click_with(move |state, _| {
                state.renaming_plugin_snapshot = Some((snapshot, renamed.clone()));
            })),
        )
        .item(PopupMenuItem::new("Move up").disabled(index == 0).on_click(
            act.click(move || Action::MovePluginSnapshot(id, snapshot, index.saturating_sub(1))),
        ))
        .item(
            PopupMenuItem::new("Move down")
                .disabled(index + 1 >= count)
                .on_click(act.click(move || Action::MovePluginSnapshot(id, snapshot, index + 1))),
        )
        .separator()
        .item(
            PopupMenuItem::new("Add to cue list")
                .on_click(act.click(move || Action::AddPluginSnapshotCue(id, snapshot))),
        )
        .separator()
        .item(
            PopupMenuItem::new("Delete")
                .on_click(act.click(move || Action::DeletePluginSnapshot(id, snapshot))),
        )
    });
    let light = div()
        .id(("plugin-snapshot-light", snapshot.0))
        .w(px(14.0))
        .flex_none()
        .flex()
        .justify_center();
    let light = if active {
        light
            .child(kit::led(Led::On))
            .tooltip(kit::tooltip_text("Recalled or stored last"))
    } else {
        light
    };
    let text = if active {
        kit::strong(name.to_string())
    } else {
        kit::body(name.to_string())
    };
    kit::row_frame(active, false)
        .gap(px(4.0))
        .child(light)
        .child(
            text.flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis(),
        )
        .child(
            Pill::new(("plugin-snapshot-recall", snapshot.0), "Recall")
                .kind(Kind::Ghost)
                .enabled(slot.loaded)
                .on_click(f.click(move || Action::RecallPluginSnapshot(id, snapshot))),
        )
        .child(more)
        .into_any_element()
}

/// The field a plugin snapshot is renamed in, in place of its row. Return
/// or leaving it renames; Escape leaves the name as it was.
fn rename_snapshot_field(
    slot: SlotId,
    snapshot: PluginSnapshotId,
    text: &str,
    f: &mut Frame,
) -> AnyElement {
    // Done once: whether by Return or by leaving the field, and not after
    // Escape.
    let finish = move |state: &mut UiState, actions: &mut Vec<Action>, text: String| {
        if state.renaming_plugin_snapshot.as_ref().map(|(id, _)| *id) != Some(snapshot) {
            return;
        }
        let text = text.trim().to_string();
        if !text.is_empty() {
            actions.push(Action::RenamePluginSnapshot(slot, snapshot, text));
        }
        state.renaming_plugin_snapshot = None;
    };
    let field = line_field(
        f,
        ("rename-plugin-snapshot", snapshot.0),
        text,
        "Name",
        true,
    )
    .on_change(f, |state, _, text| {
        if let Some((_, typed)) = state.renaming_plugin_snapshot.as_mut() {
            *typed = text;
        }
    })
    .on_enter(f, finish)
    .on_blur(f, finish);
    let field = if field.fresh { field.focus(f) } else { field };
    let act = f.act.clone();
    let content = div()
        // A press anywhere else renames, as leaving the field does.
        .on_mouse_down_out(move |_, _, cx| {
            act.update(cx, move |state, actions| {
                let typed = state.renaming_plugin_snapshot.as_ref();
                let typed = typed.map(|(_, text)| text.clone()).unwrap_or_default();
                finish(state, actions, typed)
            })
        })
        .child(sized(field.element(f.cx)));
    closed_by_escape(
        &f.act,
        |state| state.renaming_plugin_snapshot = None,
        content,
    )
    .into_any_element()
}

/// The window that picks a plugin to replace one, when open.
pub fn replace_window(
    chains: &[ChainView],
    plugins: &[PluginDescriptor],
    state: &mut UiState,
    f: &mut Frame,
) -> Option<(usize, AnyElement)> {
    let id = state.replacing_plugin?;
    let Some((chain, slot)) = find(chains, id) else {
        state.replacing_plugin = None;
        return None;
    };
    // The kit's search field, a fingertip high.
    let search = kit::text_field(
        f,
        "replace-plugin-search",
        &state.replace_filter,
        "Search plugins",
        |state, text| state.replace_filter = text,
    );
    let search = sized(
        search
            .element(f.cx)
            .prefix(kit::glyph(Glyph::Search, theme::INK_FAINT, 14.0))
            .cleanable(true),
    );
    let choices = replace_choices(plugins, slot, &state.replace_filter);
    let mut rows: Vec<AnyElement> = Vec::new();
    if choices.is_empty() {
        rows.push(kit::hint("No plugin matches.").into_any_element());
    }
    for (index, plugin) in choices.into_iter().enumerate() {
        let chosen = plugin.clone();
        rows.push(
            kit::row_frame(false, false)
                .id(("replace-plugin-choice", index))
                .cursor_pointer()
                .child(
                    kit::body(replace_label(plugin, slot))
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis(),
                )
                .tooltip(kit::tooltip_text(plugin.format.label()))
                .on_click(f.click_with(move |state, actions| {
                    actions.push(Action::ReplacePlugin(id, chosen.clone()));
                    state.replacing_plugin = None;
                }))
                .into_any_element(),
        );
    }
    let content = kit::column()
        .gap(px(theme::GAP))
        .child(kit::title(format!("Replace {}", slot.name)))
        .child(kit::hint(format!(
            "On {}. The new plugin takes its place, name, bypass, mutes, safety and \
             routing. The same plugin found again gets its settings and snapshots too; \
             another starts as it comes.",
            chain.name
        )))
        .child(search)
        .child(
            div()
                .id("replace-plugins")
                .max_h(px(360.0))
                .overflow_y_scroll()
                .child(kit::column().gap(px(2.0)).children(rows)),
        );
    Some(
        kit::Panel::new("replace-plugin", "Replace plugin")
            .width(440.0 + PANEL_PADDING)
            .at(420.0, 120.0)
            .show(
                state,
                f.window,
                &f.act,
                |state| state.replacing_plugin = None,
                content,
            ),
    )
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

    #[test]
    fn replacements_say_which_is_the_same_plugin() {
        let slot = SlotView {
            plugin: "Lost Comp".into(),
            kind: "x".into(),
            vendor: "Acme".into(),
            ..super::super::tests::slot_view()
        };
        assert_eq!(
            replace_label(&plugin("x", "Lost Comp", "Acme"), &slot),
            "Lost Comp · the same plugin"
        );
        assert_eq!(
            replace_label(&plugin("b", "Bus Comp", "Other"), &slot),
            "Bus Comp · Other"
        );
        assert_eq!(replace_label(&plugin("t", "Trim", ""), &slot), "Trim");
    }
}
