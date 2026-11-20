//! The plugin browser.

use std::collections::BTreeMap;

use eframe::egui::{CollapsingHeader, Label, RichText, ScrollArea, Sense, TextEdit, Ui};
use olh_core::{PluginDescriptor, PluginFormat};

use super::{theme, Action, ChainView, UiState};

pub fn browser_panel(
    ui: &mut Ui,
    plugins: &[PluginDescriptor],
    chains: &[ChainView],
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.heading("Plugins");
        ui.label(
            RichText::new(format!("{}", plugins.len()))
                .small()
                .color(theme::TEXT_DIM),
        );
    });
    ui.add(
        TextEdit::singleline(&mut state.browser_filter)
            .hint_text("Search…")
            .desired_width(f32::INFINITY),
    );
    ui.horizontal(|ui| {
        for (format, label) in [
            (None, "All"),
            (Some(PluginFormat::AudioUnit), "AU"),
            (Some(PluginFormat::Vst3), "VST3"),
            (Some(PluginFormat::Builtin), "Built-in"),
        ] {
            if ui
                .selectable_label(state.browser_format == format, label)
                .clicked()
            {
                state.browser_format = format;
            }
        }
    });

    let target = state
        .selected_chain
        .and_then(|id| chains.iter().find(|c| c.id == id));
    match target {
        Some(chain) => ui.label(
            RichText::new(format!("Double-click adds to “{}”", chain.name))
                .small()
                .color(theme::TEXT_DIM),
        ),
        None => ui.label(
            RichText::new("Select a chain to add plugins to it")
                .small()
                .color(theme::WARN),
        ),
    };
    ui.separator();

    let needle = state.browser_filter.trim().to_lowercase();
    let mut groups: BTreeMap<(u8, String), Vec<&PluginDescriptor>> = BTreeMap::new();
    for plugin in plugins {
        if state.browser_format.is_some_and(|f| f != plugin.format) {
            continue;
        }
        if !needle.is_empty()
            && !plugin.name.to_lowercase().contains(&needle)
            && !plugin.vendor.to_lowercase().contains(&needle)
        {
            continue;
        }
        // Built-ins first, then vendors alphabetically.
        let order = if plugin.format == PluginFormat::Builtin {
            0
        } else {
            1
        };
        let vendor = if plugin.vendor.is_empty() {
            "Other".to_string()
        } else {
            plugin.vendor.clone()
        };
        groups.entry((order, vendor)).or_default().push(plugin);
    }

    let footer = 34.0;
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .max_height((ui.available_height() - footer).max(40.0))
        .show(ui, |ui| {
            if groups.is_empty() {
                let text = if state.browser_format == Some(PluginFormat::Vst3) && needle.is_empty()
                {
                    "No VST3 plugins known yet. Press Rescan to look for them; the first \
                     scan loads every plugin once and can take a while."
                } else {
                    "No plugins match."
                };
                ui.label(RichText::new(text).color(theme::TEXT_DIM));
            }
            for ((_, vendor), mut list) in groups {
                list.sort_by_key(|p| p.name.to_lowercase());
                CollapsingHeader::new(
                    RichText::new(format!("{vendor}  ({})", list.len())).strong(),
                )
                .id_salt(("vendor", &vendor))
                // Collapsed vendors would hide search hits.
                .open((!needle.is_empty()).then_some(true))
                .default_open(true)
                .show(ui, |ui| {
                    for plugin in list {
                        let row = ui.add(
                            Label::new(&plugin.name)
                                .truncate()
                                .selectable(false)
                                .sense(Sense::click()),
                        );
                        if row.double_clicked() {
                            if let Some(chain) = target {
                                actions.push(Action::AddPlugin(chain.id, plugin.clone()));
                            }
                        }
                        row.on_hover_ui(|ui| {
                            ui.label(RichText::new(&plugin.name).strong());
                            ui.label(format!(
                                "{} · {}{}",
                                plugin.format.label(),
                                plugin.category,
                                if plugin.version.is_empty() {
                                    String::new()
                                } else {
                                    format!(" · v{}", plugin.version)
                                }
                            ));
                            ui.label(RichText::new(&plugin.id).small().color(theme::TEXT_DIM));
                        })
                        .context_menu(|ui| {
                            for chain in chains {
                                if ui.button(format!("Add to “{}”", chain.name)).clicked() {
                                    actions.push(Action::AddPlugin(chain.id, plugin.clone()));
                                    ui.close();
                                }
                            }
                            if chains.is_empty() {
                                ui.label("Add a chain first");
                            }
                        });
                    }
                });
            }
        });

    ui.separator();
    if ui
        .button("Rescan")
        .on_hover_text(
            "Look for newly installed plugins. New VST3 plugins are loaded once to see what \
             they contain, so this can take a while.",
        )
        .clicked()
    {
        actions.push(Action::RescanPlugins);
    }
}
