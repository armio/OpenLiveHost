//! The chain strips: the main working area.

use std::collections::BTreeMap;

use olh_core::layout::{Shape, SlotCaps};
use olh_core::{
    ControlTarget, HardwarePatch, PluginDescriptor, PluginFormat, SidechainPatch, SidechainSource,
};

use super::drag;
use super::kit::{self, Glyph, Kind, Led, Pill};
use super::widgets::{self, GainModule, Power, GAIN_MODULE_HEIGHT};
use super::{
    channel_range_label, insert_refusal, latency_is_high, latency_text, new_plugin_caps,
    samples_text, shape_label, shape_refusal, sidechain_label, stereo_point_refusal, theme,
    width_label, Action, ChainView, HardwareView, MeterBars, PluginBars, Refusal, SlotView,
    UiState, HIGH_LATENCY_MS, MONO_IN_HINT, NEW_PLUGIN,
};

use gpui_kit::{AnyElement, IntoElement};

use crate::ui::act::Frame;

/// Width of a strip's contents.
const STRIP_WIDTH: f32 = 200.0;
/// The line of a plugin row that is pressed: its power button, its name and
/// its menu. A fingertip high.
const SLOT_HEIGHT: f32 = theme::ROW_HEIGHT;
/// Under that line: the plugin's meters and its latency.
const SLOT_METERS: f32 = 22.0;
const SLOT_PAD: f32 = 6.0;
/// Over the line, when there is one: a picture of the plugin's editor.
const THUMBNAIL_HEIGHT: f32 = 56.0;
/// A whole plugin row.
const PLUGIN_ROW: f32 = SLOT_HEIGHT + SLOT_METERS + SLOT_PAD;
/// Between plugin rows. They are rows of one list, each a full fingertip
/// high, so they sit closer than separate controls do.
const SLOT_GAP: f32 = 4.0;
/// Between the parts of a strip.
const SECTION_GAP: f32 = theme::TOUCH_GAP;
/// The name of the chain and its menu.
const HEADER_HEIGHT: f32 = theme::TOUCH;
/// Under the list: the total of the plugins' latency, and how late the
/// chain's output is after the hardware inputs.
const TOTAL_HEIGHT: f32 = 42.0;
/// The column the latency figures are right-aligned in, and how wide it is.
const LATENCY_INSET: f32 = 12.0;
const LATENCY_WIDTH: f32 = 52.0;
/// Everything in a strip that is not the plugin list: the header, a gain
/// module at each end, the latency total, the mute, and the gaps between
/// the six parts.
const FIXED_HEIGHT: f32 =
    HEADER_HEIGHT + 2.0 * GAIN_MODULE_HEIGHT + TOTAL_HEIGHT + theme::TOUCH + 5.0 * SECTION_GAP;
/// The least the plugin list gets: one plugin and the row that adds another.
const MIN_LIST_HEIGHT: f32 = PLUGIN_ROW + SLOT_GAP + SLOT_HEIGHT;
/// The least a strip needs. A window too short for it scrolls.
const MIN_INNER_HEIGHT: f32 = FIXED_HEIGHT + MIN_LIST_HEIGHT;

// Checked when the app is built: everything in a strip that is pressed is a
// fingertip high, and a plugin row has room for a name between its light
// and its menu.
const _: () = {
    assert!(SLOT_HEIGHT >= theme::TOUCH && HEADER_HEIGHT >= theme::TOUCH);
    assert!(GAIN_MODULE_HEIGHT >= theme::TOUCH);
    assert!(MIN_LIST_HEIGHT >= 2.0 * theme::TOUCH);
    assert!(STRIP_WIDTH - 2.0 * theme::TOUCH >= 100.0);
    // The least list holds a whole plugin and the row that adds one.
    assert!(MIN_LIST_HEIGHT >= PLUGIN_ROW + theme::TOUCH);
    // A plugin's two meters have room beside its latency.
    assert!(STRIP_WIDTH - theme::TOUCH - LATENCY_INSET - LATENCY_WIDTH - 8.0 >= 80.0);
};

/// How tall the plugin list is in a strip with `inner_height` to fill. The
/// two ends of a chain keep their size; the plugins take everything else.
pub fn list_height(inner_height: f32) -> f32 {
    (inner_height - FIXED_HEIGHT).max(MIN_LIST_HEIGHT)
}

/// Why a carried plugin cannot be let go where it is over (*Saturn is
/// stereo only, and the chain has 8 channels*). Letting go there anyway is
/// refused by the engine, which says so in the status bar.
fn drop_refusal(
    carried: &drag::Carried,
    target: Option<drag::DropTarget>,
    chains: &[ChainView],
    copying: bool,
) -> Option<Refusal> {
    let Some(drag::DropTarget::Plugin { chain, gap }) = target else {
        return None;
    };
    let chain = chains.iter().find(|c| c.id == chain)?;
    plugin_refusal(carried, chain, gap, copying)
}

/// Why a carried plugin cannot go into `gap` of `chain`.
fn plugin_refusal(
    carried: &drag::Carried,
    chain: &ChainView,
    gap: usize,
    copying: bool,
) -> Option<Refusal> {
    let drag::Carried::Plugin {
        slot,
        name,
        widths,
        widens,
    } = carried
    else {
        return None;
    };
    let from = chain.slots.iter().position(|s| s.id == *slot);
    // A copy is a new plugin; a plugin moved within its chain is counted
    // once it has been taken out.
    let (id, index) = match (copying, from) {
        (true, _) => (NEW_PLUGIN, gap),
        (false, None) => (*slot, gap),
        (false, Some(_)) => (*slot, drag::landing(from, gap)?),
    };
    let caps = SlotCaps {
        id,
        name: name.clone(),
        widths: *widths,
        widens: *widens,
    };
    insert_refusal(chain, &caps, Some(index))
}

/// The move that letting go of `carried` at `target` makes, if any.
pub fn drop_action(
    carried: &drag::Carried,
    target: drag::DropTarget,
    chains: &[ChainView],
    copying: bool,
) -> Option<Action> {
    match (carried, target) {
        (drag::Carried::Chain { id, .. }, drag::DropTarget::Chain { gap }) => {
            let from = chains.iter().position(|c| c.id == *id)?;
            drag::landing(Some(from), gap).map(|to| Action::MoveChainTo(*id, to))
        }
        // A copy lands in the gap as it is, beside the original too.
        (drag::Carried::Plugin { slot, .. }, drag::DropTarget::Plugin { chain, gap })
            if copying =>
        {
            Some(Action::CopyPlugin(*slot, chain, gap))
        }
        (drag::Carried::Plugin { slot, .. }, drag::DropTarget::Plugin { chain, gap }) => {
            let into = chains.iter().find(|c| c.id == chain)?;
            let from = into.slots.iter().position(|s| s.id == *slot);
            drag::landing(from, gap).map(|to| Action::MovePlugin(*slot, chain, to))
        }
        _ => None,
    }
}

struct Strip<'a> {
    chain: &'a ChainView,
    /// Every chain, this one included: what a sidechain can be fed from.
    chains: &'a [ChainView],
    index: usize,
    inner_height: f32,
}

/// One end of a chain.
#[derive(Clone, Copy, PartialEq, Eq)]
enum End {
    Input,
    Output,
}

/// What a gain module shows for the current patch.
pub fn patch_label(patch: HardwarePatch, channels: usize) -> String {
    match patch {
        HardwarePatch::None => "None".to_string(),
        HardwarePatch::Consecutive(first) => channel_range_label(first, channels),
        HardwarePatch::Custom => "Custom".to_string(),
    }
}

/// What feeds a chain's input, in a few words: its hardware inputs, the
/// chains that feed it, or both (`1–2 + Keys`, `Keys + Vox`, `Keys + 2`).
pub fn input_label(chain: &ChainView, chains: &[ChainView]) -> String {
    let names: Vec<&str> = chain
        .fed_by
        .iter()
        .filter_map(|id| chains.iter().find(|c| c.id == *id))
        .map(|c| c.name.as_str())
        .collect();
    let feeds = match names.as_slice() {
        [] => None,
        [one] => Some(one.to_string()),
        [one, two] => Some(format!("{one} + {two}")),
        [one, rest @ ..] => Some(format!("{one} + {}", rest.len())),
    };
    match (chain.input, feeds) {
        (HardwarePatch::None, Some(feeds)) => feeds,
        (HardwarePatch::None, None) => patch_label(HardwarePatch::None, chain.input_channels),
        (hardware, None) => patch_label(hardware, chain.input_channels),
        (hardware, Some(_)) => format!(
            "{} + {}",
            patch_label(hardware, chain.input_channels),
            match names.len() {
                1 => names[0].to_string(),
                n => format!("{n} chains"),
            }
        ),
    }
}

/// The state of a plugin, as its row shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotState {
    Active,
    Bypassed,
    /// Its processing is switched off: out of the signal path.
    Off,
    /// The whole chain is bypassed, and the plugin with it.
    ChainBypassed,
    Restarting,
    NotRunning,
    Missing,
}

impl SlotState {
    pub fn of(slot: &SlotView) -> Self {
        if !slot.loaded {
            Self::Missing
        } else if slot.off {
            Self::Off
        } else if slot.restarting {
            Self::Restarting
        } else if !slot.active {
            Self::NotRunning
        } else if slot.chain_bypass {
            Self::ChainBypassed
        } else if slot.bypass {
            Self::Bypassed
        } else {
            Self::Active
        }
    }

    /// Whether the plugin's own bypass can be switched from its row: not
    /// while the chain's bypass overrides it.
    pub fn bypass_switchable(self) -> bool {
        self != Self::ChainBypassed
    }

    /// What pressing the power button does: switch an off plugin on, or
    /// bypass and put back in.
    pub fn power_action(self, slot: &SlotView) -> Option<Action> {
        match self {
            Self::Off => Some(Action::SetPluginOff(slot.id, false)),
            _ if slot.loaded => Some(Action::SetBypass(slot.id, !slot.bypass)),
            _ => None,
        }
    }

    /// What the power button shows.
    pub fn power(self) -> Power {
        match self {
            Self::Active => Power::On,
            Self::Bypassed | Self::ChainBypassed => Power::Bypassed,
            Self::Off | Self::Restarting => Power::Pending,
            Self::NotRunning | Self::Missing => Power::Fault,
        }
    }

    /// What pressing the power button does, or why it does nothing.
    pub fn hint(self) -> &'static str {
        match self {
            Self::Active => "Bypass",
            Self::Bypassed => "Bypassed — press to put it back in",
            Self::Off => "Switched off — press to switch it on",
            Self::ChainBypassed => {
                "The whole chain is bypassed — put it back in at the foot of the strip"
            }
            Self::Restarting => "Restarting…",
            Self::NotRunning => "Not running — bypass it, or restart it from its menu",
            Self::Missing => "Missing on this computer",
        }
    }

    /// The word under the plugin's name; nothing while it plays as usual.
    pub fn word(self) -> Option<&'static str> {
        match self {
            Self::Active => None,
            Self::Bypassed => Some("Bypassed"),
            Self::Off => Some("Off"),
            Self::ChainBypassed => Some("Chain bypassed"),
            Self::Restarting => Some("Restarting…"),
            Self::NotRunning => Some("Not running"),
            Self::Missing => Some("Missing"),
        }
    }

    /// Whether the plugin's latency counts towards the chain's: whenever it
    /// is running. Bypassed, it delays what it passes on by as much.
    pub fn adds_latency(self) -> bool {
        matches!(self, Self::Active | Self::Bypassed | Self::ChainBypassed)
    }
}

/// The second line under a plugin's name.
#[derive(Clone, Copy)]
enum Second<'a> {
    None,
    /// What is unusual about the plugin: bypassed, not running, missing.
    State(&'a str),
    /// Where its sidechain comes from.
    Key(&'a str),
}

/// One place a sidechain can be fed from, as the menu lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyChoice {
    pub source: SidechainSource,
    pub label: String,
    /// Why it cannot be chosen, if it cannot.
    pub refused: Option<String>,
}

/// Everything the sidechain of a plugin on `chain` could be fed from: the
/// other chains first, then the hardware inputs, `width` channels at a time.
pub fn key_choices(
    chain: &ChainView,
    chains: &[ChainView],
    width: usize,
    hardware_inputs: usize,
) -> Vec<KeyChoice> {
    let mut choices: Vec<KeyChoice> = chains
        .iter()
        .filter(|other| other.id != chain.id)
        .map(|other| KeyChoice {
            source: SidechainSource::Chain(other.id),
            label: other.name.clone(),
            refused: (!chain.key_sources.contains(&other.id)).then(|| {
                format!(
                    "{} feeds {}: keying from it would be a feedback loop",
                    chain.name, other.name
                )
            }),
        })
        .collect();
    let width = width.max(1);
    let mut first = 0;
    while first + width <= hardware_inputs {
        choices.push(KeyChoice {
            source: SidechainSource::Hardware(first as u32),
            label: format!("Input {}", channel_range_label(first as u32, width)),
            refused: None,
        });
        first += width;
    }
    choices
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

/// The chains, side by side.
pub fn chains_panel(
    chains: &[ChainView],
    plugins: &[PluginDescriptor],
    hardware: HardwareView,
    state: &mut UiState,
    f: &mut Frame,
) -> AnyElement {
    let _ = (chains, plugins, hardware, state, f);
    crate::ui::kit::hint("Chains (being ported to GPUI)").into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use olh_core::{ChainId, SlotId};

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
            widths: None,
            widens: None,
        }
    }

    #[test]
    fn the_plugin_list_takes_whatever_the_two_ends_leave() {
        // Every part of a strip is accounted for, at any height.
        for height in [MIN_INNER_HEIGHT, 480.0, 640.0, 900.0] {
            assert_eq!(FIXED_HEIGHT + list_height(height), height, "{height}");
        }
        // A window too short still shows a plugin and the row that adds one;
        // the strip scrolls instead of squeezing them out.
        assert_eq!(list_height(100.0), MIN_LIST_HEIGHT);
        // A taller window is all plugins.
        assert_eq!(list_height(900.0) - list_height(800.0), 100.0);
    }

    #[test]
    fn an_unpatched_chain_says_so_in_words() {
        assert_eq!(patch_label(HardwarePatch::None, 2), "None");
        assert_eq!(patch_label(HardwarePatch::Consecutive(0), 2), "1–2");
        assert_eq!(patch_label(HardwarePatch::Consecutive(4), 1), "5");
        assert_eq!(patch_label(HardwarePatch::Custom, 2), "Custom");
    }

    #[test]
    fn a_plugin_row_says_whether_the_plugin_is_in_the_signal_path() {
        let mut slot = SlotView {
            plugin: String::new(),
            kind: String::new(),
            off: false,
            mute: false,
            snapshots: Vec::new(),
            active_snapshot: None,
            presets: None,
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
            latency: 128,
            editor_open: false,
            sidechain_inputs: 0,
            sidechain: SidechainPatch::None,
            channels: 2,
            chain_bypass: false,
            widths: None,
            widens: None,
            takes_midi: false,
            is_instrument: false,
            midi_routes: 0,
            midi_mute: false,
            midi_muted: false,
            thumbnail: None,
            native_editor: false,
        };
        // Playing: the power symbol is lit, nothing is written under the
        // name, and its latency counts.
        let state = SlotState::of(&slot);
        assert_eq!(state.power(), Power::On);
        assert_eq!(state.word(), None);
        assert!(state.adds_latency());
        assert_eq!(state.hint(), "Bypass");

        // Bypassed: unlit, said in words, and its latency no longer counts.
        slot.bypass = true;
        let state = SlotState::of(&slot);
        assert_eq!(state.power(), Power::Bypassed);
        assert_eq!(state.word(), Some("Bypassed"));
        // Bypass keeps a plugin's latency.
        assert!(state.adds_latency());

        // The chain bypassed: the row says so, its own switch is out of
        // reach, and its own setting is kept underneath.
        slot.chain_bypass = true;
        let state = SlotState::of(&slot);
        assert_eq!(state, SlotState::ChainBypassed);
        assert_eq!(state.power(), Power::Bypassed);
        assert_eq!(state.word(), Some("Chain bypassed"));
        assert!(!state.bypass_switchable() && state.adds_latency());
        slot.bypass = false;
        assert_eq!(SlotState::of(&slot), SlotState::ChainBypassed);
        slot.chain_bypass = false;
        slot.bypass = true;
        assert!(SlotState::of(&slot).bypass_switchable());

        // Trouble outranks bypass, and is never only a colour.
        slot.restarting = true;
        assert_eq!(SlotState::of(&slot).power(), Power::Pending);
        slot.restarting = false;
        slot.active = false;
        assert_eq!(SlotState::of(&slot).power(), Power::Fault);
        assert_eq!(SlotState::of(&slot).word(), Some("Not running"));
        assert!(!SlotState::of(&slot).adds_latency());
        slot.loaded = false;
        assert_eq!(SlotState::of(&slot), SlotState::Missing);
        assert_eq!(SlotState::of(&slot).word(), Some("Missing"));
    }

    #[test]
    fn wide_chains_meter_each_plugin_by_its_loudest_channel() {
        assert_eq!(widgets::plugin_meter_levels(&[0.5]), [0.5]);
        assert_eq!(widgets::plugin_meter_levels(&[0.5, 0.25]), [0.5, 0.25]);
        assert_eq!(
            widgets::plugin_meter_levels(&[0.1, 0.7, 0.2, 0.3, 0.0, 0.4]),
            [0.7]
        );
        assert!(widgets::plugin_meter_levels(&[]).is_empty());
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

    fn chain(id: u64, name: &str, key_sources: &[u64]) -> ChainView {
        ChainView {
            id: ChainId(id),
            name: name.to_string(),
            color: None,
            channels: 2,
            input_channels: 2,
            stereo_from: None,
            input_gain_db: 0.0,
            output_gain_db: 0.0,
            mute: false,
            bypass: false,
            snapshot_safe: false,
            midi_mute: false,
            input: HardwarePatch::None,
            output: HardwarePatch::None,
            latency: 0,
            key_sources: key_sources.iter().map(|id| ChainId(*id)).collect(),
            fed_by: Vec::new(),
            timing: Default::default(),
            input_delay: 0,
            delayed_into: Vec::new(),
            slots: Vec::new(),
        }
    }

    fn slot(id: u64, name: &str) -> SlotView {
        SlotView {
            plugin: name.to_string(),
            kind: name.to_string(),
            off: false,
            mute: false,
            snapshots: Vec::new(),
            active_snapshot: None,
            presets: None,
            id: SlotId(id),
            name: name.to_string(),
            vendor: String::new(),
            format: PluginFormat::Builtin,
            bypass: false,
            snapshot_safe: false,
            loaded: true,
            active: true,
            restarting: false,
            error: None,
            latency: 0,
            editor_open: false,
            sidechain_inputs: 0,
            sidechain: SidechainPatch::None,
            channels: 2,
            chain_bypass: false,
            widths: None,
            widens: None,
            takes_midi: false,
            is_instrument: false,
            midi_routes: 0,
            midi_mute: false,
            midi_muted: false,
            thumbnail: None,
            native_editor: false,
        }
    }

    #[test]
    fn a_plugin_carried_onto_a_mono_in_chain_is_checked_where_it_would_land() {
        use olh_core::Widths;
        let mut vox = chain(1, "Vox", &[]);
        vox.input_channels = 1;
        vox.slots = vec![slot(10, "Gate"), slot(11, "Verb")];
        vox.slots[0].widths = Some(Widths::of([1]));
        vox.slots[1].widths = Some(Widths::of([2]));
        vox.stereo_from = Some(SlotId(11));
        let carried = drag::Carried::Plugin {
            slot: SlotId(10),
            name: "Gate".into(),
            widths: Some(Widths::of([1])),
            widens: Some(false),
        };
        // Moved past the reverb (gap 2, landing at 1) the gate would be
        // stereo; a copy of it there too.
        assert!(plugin_refusal(&carried, &vox, 2, false).is_some());
        assert!(plugin_refusal(&carried, &vox, 2, true).is_some());
        // A copy before it is fine.
        assert!(plugin_refusal(&carried, &vox, 0, true).is_none());
        // Moved beside itself it stays put: nothing to refuse.
        assert!(plugin_refusal(&carried, &vox, 1, false).is_none());
    }

    #[test]
    fn letting_go_moves_to_where_the_bar_was() {
        use drag::{Carried, DropTarget};
        let mut keys = chain(2, "Keys", &[]);
        keys.slots = vec![slot(10, "Tone"), slot(11, "Ducker"), slot(12, "Trim")];
        let chains = [chain(1, "Vox", &[]), keys, chain(3, "Main", &[])];
        let carry_chain = |id| Carried::Chain {
            id: ChainId(id),
            name: String::new(),
        };
        let carry_plugin = |id| Carried::Plugin {
            slot: SlotId(id),
            name: String::new(),
            widths: None,
            widens: None,
        };

        // Main to the front; Vox to the end (counted once it is out).
        let to_front = drop_action(
            &carry_chain(3),
            DropTarget::Chain { gap: 0 },
            &chains,
            false,
        );
        assert!(matches!(to_front, Some(Action::MoveChainTo(ChainId(3), 0))));
        let to_end = drop_action(
            &carry_chain(1),
            DropTarget::Chain { gap: 3 },
            &chains,
            false,
        );
        assert!(matches!(to_end, Some(Action::MoveChainTo(ChainId(1), 2))));
        // Let go beside itself: nothing moves.
        assert!(drop_action(
            &carry_chain(2),
            DropTarget::Chain { gap: 2 },
            &chains,
            false
        )
        .is_none());

        // Tone below Trim, in its own chain.
        let down = drop_action(
            &carry_plugin(10),
            DropTarget::Plugin {
                chain: ChainId(2),
                gap: 3,
            },
            &chains,
            false,
        );
        assert!(matches!(
            down,
            Some(Action::MovePlugin(SlotId(10), ChainId(2), 2))
        ));
        // Trim into another chain: where it is let go.
        let across = drop_action(
            &carry_plugin(12),
            DropTarget::Plugin {
                chain: ChainId(3),
                gap: 0,
            },
            &chains,
            false,
        );
        assert!(matches!(
            across,
            Some(Action::MovePlugin(SlotId(12), ChainId(3), 0))
        ));
        // A chain cannot be let go among plugins, nor a plugin among chains.
        let mixed = DropTarget::Plugin {
            chain: ChainId(3),
            gap: 0,
        };
        assert!(drop_action(&carry_chain(1), mixed, &chains, false).is_none());
        assert!(drop_action(
            &carry_plugin(10),
            DropTarget::Chain { gap: 0 },
            &chains,
            false
        )
        .is_none());

        // With Option held a plugin is copied, into the gap as it is: beside
        // itself too, where a move would do nothing.
        let beside = DropTarget::Plugin {
            chain: ChainId(2),
            gap: 1,
        };
        assert!(drop_action(&carry_plugin(10), beside, &chains, false).is_none());
        let copy = drop_action(&carry_plugin(10), beside, &chains, true);
        assert!(matches!(
            copy,
            Some(Action::CopyPlugin(SlotId(10), ChainId(2), 1))
        ));
        // Option does not copy a chain.
        let chain_copy = drop_action(&carry_chain(3), DropTarget::Chain { gap: 0 }, &chains, true);
        assert!(matches!(
            chain_copy,
            Some(Action::MoveChainTo(ChainId(3), 0))
        ));
    }

    #[test]
    fn the_input_says_what_feeds_it() {
        let mut bus = chain(3, "Bus", &[1, 2, 4]);
        let chains = [
            chain(1, "Vox", &[]),
            chain(2, "Keys", &[]),
            chain(4, "Pads", &[]),
        ];
        assert_eq!(input_label(&bus, &chains), "None");
        bus.fed_by = vec![ChainId(1)];
        assert_eq!(input_label(&bus, &chains), "Vox");
        bus.fed_by = vec![ChainId(1), ChainId(2)];
        assert_eq!(input_label(&bus, &chains), "Vox + Keys");
        bus.fed_by = vec![ChainId(1), ChainId(2), ChainId(4)];
        assert_eq!(input_label(&bus, &chains), "Vox + 2");
        // With hardware inputs as well.
        bus.input = HardwarePatch::Consecutive(0);
        bus.fed_by = vec![ChainId(2)];
        assert_eq!(input_label(&bus, &chains), "1–2 + Keys");
        bus.fed_by = vec![ChainId(1), ChainId(2)];
        assert_eq!(input_label(&bus, &chains), "1–2 + 2 chains");
    }

    #[test]
    fn a_sidechain_is_offered_every_other_chain_and_the_inputs() {
        // Keys can be keyed from the voice; the main bus is fed by the keys,
        // so keying the keys from it would loop.
        let chains = [
            chain(1, "Lead Vox", &[]),
            chain(2, "Keys", &[1]),
            chain(3, "Main", &[1, 2]),
        ];
        let choices = key_choices(&chains[1], &chains, 2, 5);
        let labels: Vec<&str> = choices.iter().map(|c| c.label.as_str()).collect();
        // Never its own chain; inputs two at a time, and no half pair.
        assert_eq!(labels, ["Lead Vox", "Main", "Input 1–2", "Input 3–4"]);
        assert_eq!(choices[0].refused, None);
        let reason = choices[1].refused.as_deref().expect("refused");
        assert!(reason.contains("feedback loop"), "{reason}");
        assert_eq!(choices[2].source, SidechainSource::Hardware(0));
        assert_eq!(choices[3].source, SidechainSource::Hardware(2));

        // A mono sidechain is offered the inputs one at a time.
        let mono = key_choices(&chains[0], &chains, 1, 2);
        let labels: Vec<&str> = mono.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(labels, ["Keys", "Main", "Input 1", "Input 2"]);
    }

    #[test]
    fn a_keyed_plugin_says_where_its_key_comes_from() {
        let chains = [chain(1, "Lead Vox", &[]), chain(2, "Keys", &[1])];
        let from = |patch| sidechain_label(patch, 2, &chains);
        assert_eq!(from(SidechainPatch::None), None);
        assert_eq!(
            from(SidechainPatch::From(SidechainSource::Chain(ChainId(1)))).as_deref(),
            Some("Lead Vox")
        );
        assert_eq!(
            from(SidechainPatch::From(SidechainSource::Hardware(2))).as_deref(),
            Some("Input 3–4")
        );
        assert_eq!(from(SidechainPatch::Custom).as_deref(), Some("Custom"));
    }
}
