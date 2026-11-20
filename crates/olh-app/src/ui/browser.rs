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
    ui.horizontal(|ui| {
        ui.label(kit::caption("Plugins"));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(kit::hint(plugins.len().to_string()))
                .on_hover_text("Plugins known on this computer");
        });
    });
    ui.add_space(2.0);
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
            Some(chain) => kit::hint(format!("Double-click to add to {}", chain.name)),
            None if chains.is_empty() => kit::hint("Add a chain, then add plugins to it"),
            None => kit::hint("Select a chain to add plugins to it"),
        })
        .truncate(),
    );

    let groups = grouped(plugins, state.browser_format, &state.browser_filter);
    let searching = !state.browser_filter.trim().is_empty();

    let footer = 40.0;
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .max_height((ui.available_height() - footer).max(40.0))
        .show(ui, |ui| {
            if groups.is_empty() {
                if state.browser_format == Some(PluginFormat::Vst3) && !searching {
                    kit::empty_state(
                        ui,
                        "No VST3 plugins found yet",
                        "Press Rescan to look for them. The first scan loads every \
                         plugin once and can take a while.",
                    );
                } else if searching {
                    kit::empty_state(
                        ui,
                        "No plugins match",
                        "Try fewer letters or another format.",
                    );
                } else {
                    kit::empty_state(
                        ui,
                        "No plugins found",
                        "Press Rescan to look for installed plugins.",
                    );
                }
            }
            for (vendor, list) in groups {
                CollapsingHeader::new(kit::caption(format!("{vendor} · {}", list.len())))
                    .id_salt(("vendor", &vendor))
                    // Collapsed vendors would hide search hits.
                    .open(searching.then_some(true))
                    .default_open(true)
                    .show_unindented(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        for plugin in list {
                            plugin_row(ui, plugin, target, chains, actions);
                        }
                        ui.add_space(4.0);
                    });
            }
        });

    ui.add_space(4.0);
    ui.horizontal(|ui| {
        if Pill::new("Rescan")
            .kind(Kind::Glass)
            .show(ui)
            .on_hover_text(
                "Look for newly installed plugins. New VST3 plugins are loaded once to \
                 see what they contain, so this can take a while.",
            )
            .clicked()
        {
            actions.push(Action::RescanPlugins);
        }
    });
}

/// One plugin: double-click, or the plus that appears under the pointer,
/// adds it to the selected chain; right-click offers every chain.
fn plugin_row(
    ui: &mut Ui,
    plugin: &PluginDescriptor,
    target: Option<&ChainView>,
    chains: &[ChainView],
    actions: &mut Vec<Action>,
) {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 26.0), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, &plugin.name));
    let over_plus = response
        .hover_pos()
        .is_some_and(|pos| pos.x >= rect.right() - 30.0);
    if ui.is_rect_visible(rect) {
        let lifted = response.hovered() || response.has_focus();
        if lifted {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(theme::RADIUS_ROW), theme::ROW);
        }
        kit::focus_ring(ui, &response, f32::from(theme::RADIUS_ROW));
        let painter = ui.painter();
        let room = if lifted && target.is_some() {
            34.0
        } else {
            8.0
        };
        let clip = rect.with_max_x(rect.right() - room);
        painter.with_clip_rect(clip).text(
            egui::pos2(rect.left() + 8.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            &plugin.name,
            egui::FontId::proportional(theme::SIZE_BODY),
            if lifted { theme::INK } else { theme::INK_BODY },
        );
        if lifted && target.is_some() {
            let center = egui::pos2(rect.right() - 15.0, rect.center().y);
            if over_plus {
                painter.circle_filled(center, 11.0, theme::ROW_HOVER);
            }
            kit::paint_icon(painter, center, Icon::Plus, theme::INK);
        }
    }

    let add = response.double_clicked()
        || (response.clicked() && over_plus)
        // Enter or Space on a focused row.
        || (response.clicked() && response.has_focus() && response.hover_pos().is_none());
    if add {
        if let Some(chain) = target {
            actions.push(Action::AddPlugin(chain.id, plugin.clone()));
        }
    }
    response
        .on_hover_ui_at_pointer(|ui| {
            ui.label(kit::strong(&plugin.name));
            let mut line = plugin.format.label().to_string();
            if !plugin.category.is_empty() {
                line.push_str(&format!(" · {}", plugin.category));
            }
            if !plugin.version.is_empty() {
                line.push_str(&format!(" · v{}", plugin.version));
            }
            ui.label(line);
            ui.label(kit::hint(&plugin.id));
        })
        .context_menu(|ui| {
            for chain in chains {
                if ui.button(format!("Add to {}", chain.name)).clicked() {
                    actions.push(Action::AddPlugin(chain.id, plugin.clone()));
                    ui.close();
                }
            }
            if chains.is_empty() {
                ui.label(kit::hint("Add a chain first"));
            }
        });
}
