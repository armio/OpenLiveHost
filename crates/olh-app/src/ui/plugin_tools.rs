//! One plugin at a time: its snapshots, its settings, a name of its own,
//! and putting another plugin in its place.

use olh_core::PluginDescriptor;

use super::kit::{self, Glyph, Kind, Led, Pill};
use super::{theme, Action, ChainView, PresetList, SlotView, UiState};

use gpui_kit::{AnyElement, IntoElement};

use crate::ui::act::Frame;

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

/// The window that names a plugin, when open.
pub fn rename_window(
    chains: &[ChainView],
    state: &mut UiState,
    f: &mut Frame,
) -> Option<(usize, AnyElement)> {
    let _ = (chains, state, f);
    None
}

/// The window that names a preset to save, when open.
pub fn save_preset_window(
    chains: &[ChainView],
    state: &mut UiState,
    f: &mut Frame,
) -> Option<(usize, AnyElement)> {
    let _ = (chains, state, f);
    None
}

/// A plugin's snapshots, when open.
pub fn snapshots_window(
    chains: &[ChainView],
    state: &mut UiState,
    f: &mut Frame,
) -> Option<(usize, AnyElement)> {
    let _ = (chains, state, f);
    None
}

/// The window that picks a plugin to replace one, when open.
pub fn replace_window(
    chains: &[ChainView],
    plugins: &[PluginDescriptor],
    state: &mut UiState,
    f: &mut Frame,
) -> Option<(usize, AnyElement)> {
    let _ = (chains, plugins, state, f);
    None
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
