//! The plugin browser.

use eframe::egui::{
    self, Align, CollapsingHeader, CornerRadius, Layout, Role, ScrollArea, Sense, Ui, WidgetInfo,
};
use olh_core::{PluginDescriptor, PluginFormat};

use super::chains::grouped;
use super::kit::{self, Icon, Kind, Pill};
use super::{theme, Action, ChainView, UiState};

pub fn browser_panel(
    ui: &mut Ui,
    plugins: &[PluginDescriptor],
    chains: &[ChainView],
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    let count = plugins.len().to_string();
    let more = kit::card_heading(ui, "Plugins", Some(&count), Some("Plugin list actions"));
    if let Some(more) = more {
        kit::menu(&more, |ui| {
            let rescan = ui
                .add_enabled(state.rescan.is_none(), egui::Button::new("Rescan"))
                .on_hover_text(RESCAN_HINT)
                .on_disabled_hover_text("A rescan is running");
            if rescan.clicked() {
                actions.push(Action::RescanPlugins);
                ui.close();
            }
            if ui
                .button("Hide plugin list")
                .on_hover_text("Bring it back from the Setup menu")
                .clicked()
            {
                state.show_browser = false;
                ui.close();
            }
        });
    }
    if let Some(progress) = &state.rescan {
        rescan_progress(ui, progress);
    }
    kit::search_field(ui, &mut state.browser_filter, "Search plugins");
    if let Some(format) = kit::segmented(
        ui,
        state.browser_format,
        &[
            (None, "All", ""),
            (Some(PluginFormat::AudioUnit), "AU", "Audio Units"),
            (Some(PluginFormat::Vst3), "VST3", ""),
            (
                Some(PluginFormat::Builtin),
                "Built-in",
                "Utilities that come with OpenLiveHost",
            ),
        ],
    ) {
        state.browser_format = format;
    }

    let target = state
        .selected_chain
        .and_then(|id| chains.iter().find(|c| c.id == id));
    ui.add(
        egui::Label::new(match target {
            Some(chain) => kit::hint(format!("+ adds to {}", chain.name)),
            None if chains.is_empty() => kit::hint("Add a chain, then add plugins to it"),
            None => kit::hint("+ asks which chain to add to"),
        })
        .truncate(),
    );

    let groups = grouped(plugins, state.browser_format, &state.browser_filter);
    let searching = !state.browser_filter.trim().is_empty();

    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if groups.is_empty() {
                if searching {
                    kit::empty_state(
                        ui,
                        "No plugins match",
                        "Try fewer letters or another format.",
                    );
                } else {
                    let (title, body) = if state.browser_format == Some(PluginFormat::Vst3) {
                        (
                            "No VST3 plugins found yet",
                            "The first rescan loads every plugin once and can take a while.",
                        )
                    } else {
                        (
                            "No plugins found",
                            "Rescan looks for plugins installed on this computer.",
                        )
                    };
                    kit::empty_state(ui, title, body);
                    // What to do about it is right here, not in a menu.
                    if state.rescan.is_none()
                        && Pill::new("Rescan").kind(Kind::Glass).show(ui).clicked()
                    {
                        actions.push(Action::RescanPlugins);
                    }
                }
            }
            for (vendor, list) in groups {
                CollapsingHeader::new(kit::caption(format!("{vendor} · {}", list.len())))
                    .id_salt(("vendor", &vendor))
                    // Collapsed vendors would hide search hits.
                    .open(searching.then_some(true))
                    .default_open(true)
                    .show_unindented(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        for plugin in list {
                            plugin_row(ui, plugin, target, chains, actions);
                        }
                        ui.add_space(4.0);
                    });
            }
        });
}

const RESCAN_HINT: &str = "Look for newly installed plugins. Each new plugin is loaded once, in a \
                           separate process, to see what it contains. That can take a while; \
                           the show carries on meanwhile.";

/// How far the rescan has got: what it is loading, and a bar.
fn rescan_progress(ui: &mut Ui, progress: &olh_plugins::scanner::Progress) {
    let total = progress.total.max(progress.done);
    let counted = if total == 0 {
        "Rescanning…".to_string()
    } else {
        format!("Rescanning {} of {total}", (progress.done + 1).min(total))
    };
    ui.add(egui::Label::new(kit::strong(&counted)).truncate());
    if let Some(current) = &progress.current {
        ui.add(egui::Label::new(kit::hint(current)).truncate());
    }
    let fraction = if total == 0 {
        0.0
    } else {
        progress.done as f32 / total as f32
    };
    kit::progress_bar(ui, fraction, &counted);
    ui.add_space(theme::GAP / 2.0);
}

/// One plugin, with the button that adds it: to the selected chain, or to
/// one chosen from a list if none is selected. Double-clicking the name is a
/// shortcut for the same.
fn plugin_row(
    ui: &mut Ui,
    plugin: &PluginDescriptor,
    target: Option<&ChainView>,
    chains: &[ChainView],
    actions: &mut Vec<Action>,
) {
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), theme::ROW_HEIGHT),
        Layout::right_to_left(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let add_name = match target {
                Some(chain) => format!("Add {} to {}", plugin.name, chain.name),
                None => format!("Add {} to a chain", plugin.name),
            };
            // Not offered for a chain it cannot run at the width of.
            let refusal =
                target.and_then(|chain| super::width_refusal(plugin.widths, chain.channels));
            let add = ui
                .add_enabled_ui(refusal.is_none(), |ui| {
                    kit::icon_button(ui, Icon::Plus, &add_name)
                })
                .inner;
            if let (Some(refusal), Some(chain)) = (&refusal, target) {
                add.clone().on_disabled_hover_text(format!(
                    "{refusal}: {} {}",
                    chain.name,
                    olh_core::plugin::chain_width_words(chain.channels)
                ));
            }
            match target {
                Some(chain) => {
                    if add.clicked() {
                        actions.push(Action::AddPlugin(chain.id, plugin.clone()));
                    }
                }
                None => {
                    kit::menu(&add, |ui| add_to_menu(ui, plugin, chains, actions));
                }
            }

            let (rect, response) = ui.allocate_exact_size(ui.available_size(), Sense::click());
            response.widget_info(|| WidgetInfo::labeled(Role::Button, true, &plugin.name));
            if ui.is_rect_visible(rect) {
                let lifted = response.hovered() || response.has_focus();
                let fill = if response.is_pointer_button_down_on() {
                    Some(theme::ROW_HOVER)
                } else if lifted {
                    Some(theme::ROW)
                } else {
                    None
                };
                if let Some(fill) = fill {
                    ui.painter()
                        .rect_filled(rect, CornerRadius::same(theme::RADIUS_ROW), fill);
                }
                kit::focus_ring(ui, &response, f32::from(theme::RADIUS_ROW));
                let color = if lifted { theme::INK } else { theme::INK_BODY };
                let painter = ui.painter();
                let name = kit::truncated(
                    painter,
                    &plugin.name,
                    egui::FontId::proportional(theme::SIZE_BODY),
                    color,
                    rect.width() - 12.0,
                );
                painter.galley(
                    egui::pos2(rect.left() + 8.0, rect.center().y - name.size().y / 2.0),
                    name,
                    color,
                );
            }
            let shortcut = response.double_clicked()
                // Enter or Space on a focused row.
                || (response.clicked() && response.has_focus() && response.hover_pos().is_none());
            if shortcut && refusal.is_none() {
                if let Some(chain) = target {
                    actions.push(Action::AddPlugin(chain.id, plugin.clone()));
                }
            }
            response
                .on_hover_ui_at_pointer(|ui| {
                    kit::tooltip_spacing(ui);
                    ui.label(kit::strong(&plugin.name));
                    let mut line = plugin.format.label().to_string();
                    if !plugin.category.is_empty() {
                        line.push_str(&format!(" · {}", plugin.category));
                    }
                    if !plugin.version.is_empty() {
                        line.push_str(&format!(" · v{}", plugin.version));
                    }
                    ui.label(line);
                    if let Some(widths) = plugin.widths {
                        ui.label(widths.describe());
                    }
                    ui.label(kit::hint(&plugin.id));
                })
                .context_menu(|ui| add_to_menu(ui, plugin, chains, actions));
        },
    );
}

/// Every chain the plugin could be added to.
fn add_to_menu(
    ui: &mut Ui,
    plugin: &PluginDescriptor,
    chains: &[ChainView],
    actions: &mut Vec<Action>,
) {
    for chain in chains {
        let refusal = super::width_refusal(plugin.widths, chain.channels);
        let choice = ui
            .add_enabled(
                refusal.is_none(),
                egui::Button::new(format!("Add to {}", chain.name)),
            )
            .on_disabled_hover_text(refusal.unwrap_or_default());
        if choice.clicked() {
            actions.push(Action::AddPlugin(chain.id, plugin.clone()));
            ui.close();
        }
    }
    if chains.is_empty() {
        ui.label(kit::hint("Add a chain first"));
    }
}
