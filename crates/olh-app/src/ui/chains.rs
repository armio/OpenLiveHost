//! The chain strips: the main working area.
//!
//! The strips stand side by side and scroll sideways. Each has its colour
//! band, a header (the name, which is also what the chain is dragged by,
//! and the chain's menu), the gain module at its input, its plugins (each a
//! card with a power button, its name, a picture of its editor, its meters
//! and its latency, and a menu), the latency they add up to, the gain
//! module at its output, and its bypass and mute.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use gpui_kit::component::menu::DropdownMenu;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::scroll::{ScrollableElement, ScrollbarAxis};
use gpui_kit::component::{Icon, IconName};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, point, px, Anchor, AnyElement, App as Gpui, AppContext, Bounds, Div, Entity, FocusHandle,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ParentElement, Pixels, Point,
    ScrollHandle, SharedString, StatefulInteractiveElement, StyleRefinement, Styled, Window,
};
use olh_core::layout::{Shape, SlotCaps};
use olh_core::{
    ChainId, ControlTarget, HardwarePatch, PluginDescriptor, PluginFormat, SidechainPatch,
    SidechainSource, SlotId,
};

use super::drag::{self, Span};
use super::kit::{self, Glyph, Kind, Led, Pill};
use super::slot_menus::{self, item, submenu, Entry};
use super::widgets::{self, GainControls, GainModule, Opener, Power, Tip, GAIN_MODULE_HEIGHT};
use super::{
    channel_range_label, insert_refusal, latency_is_high, latency_text, new_plugin_caps,
    samples_text, shape_label, shape_refusal, sidechain_label, stereo_point_refusal, theme,
    width_label, Action, ChainView, HardwareView, MeterBars, PluginBars, Refusal, SlotView,
    UiState, HIGH_LATENCY_MS, MONO_IN_HINT, NEW_PLUGIN,
};

use crate::ui::act::{Act, Frame};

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
/// The strip's layout does this itself (the list is the part that grows,
/// and no less than [`MIN_LIST_HEIGHT`]); this is the rule it follows.
#[cfg(test)]
pub fn list_height(inner_height: f32) -> f32 {
    (inner_height - FIXED_HEIGHT).max(MIN_LIST_HEIGHT)
}

/// The space left under the strips for the scroll bar.
const SCROLLBAR_ROOM: f32 = 12.0;
/// The width of a strip's card: its contents, its padding and its edge.
const CARD_WIDTH: f32 = STRIP_WIDTH + 2.0 * theme::PAD + 2.0;
/// The add-plugin list.
const ADD_LIST_WIDTH: f32 = 280.0;
const ADD_LIST_HEIGHT: f32 = 340.0;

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
    /// `id` is the plugin's, `loaded` and `bypass` what its view says.
    pub fn power_action(self, id: SlotId, loaded: bool, bypass: bool) -> Option<Action> {
        match self {
            Self::Off => Some(Action::SetPluginOff(id, false)),
            _ if loaded => Some(Action::SetBypass(id, !bypass)),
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

// --- what the panel keeps between frames -----------------------------------------

/// What is being carried, and what letting it go would do.
struct Carry {
    carried: drag::Carried,
    ghost: Entity<drag::Ghost>,
    /// What letting go now would do, worked out when the panel was last
    /// drawn.
    pending: Option<Action>,
}

/// What the chains panel keeps between frames.
struct ChainsUi {
    /// The strips, scrolled sideways (and down, in a window too short).
    scroll: ScrollHandle,
    /// Each strip's plugin list.
    lists: HashMap<ChainId, ScrollHandle>,
    /// Where things were when the window was last laid out.
    geometry: Rc<RefCell<drag::Geometry>>,
    carry: Option<Carry>,
    /// Takes the keyboard while something is carried, for Escape.
    focus: FocusHandle,
    /// The strip whose "Add plugin" list is open.
    add_open: Option<ChainId>,
    /// The chain whose name is being edited, and whether its field has had
    /// the keyboard yet.
    rename: Option<(ChainId, bool)>,
    /// Around the name field, to tell when it loses the keyboard.
    rename_focus: FocusHandle,
}

impl ChainsUi {
    fn new(cx: &mut Gpui) -> Self {
        Self {
            scroll: ScrollHandle::new(),
            lists: HashMap::new(),
            geometry: Rc::default(),
            carry: None,
            focus: cx.focus_handle(),
            add_open: None,
            rename: None,
            rename_focus: cx.focus_handle(),
        }
    }
}

/// The bar that shows where what is carried would land, in window
/// coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Bar {
    vertical: bool,
    refused: bool,
    /// Where it stands across, and where it runs along.
    at: f32,
    from: f32,
    to: f32,
}

/// What carrying something over the strips comes to, worked out from where
/// everything was last drawn.
#[derive(Debug, Default, PartialEq)]
struct CarryOver {
    target: Option<drag::DropTarget>,
    bar: Option<Bar>,
    /// Scrolling the strips sideways, held near either edge.
    strip_speed: f32,
    /// Scrolling a plugin list, held near its top or bottom.
    list_speed: Option<(ChainId, f32)>,
}

/// Where `carried` would land with the pointer at `pointer`, and the bar
/// that says so. A chain lands in the gap between strips it is over; a
/// plugin over a strip, in the gap of its list it is over, or after the
/// last plugin when it is anywhere else on the strip.
fn carry_over(
    carried: &drag::Carried,
    chains: &[ChainView],
    geometry: &drag::Geometry,
    pointer: Point<Pixels>,
    copying: bool,
) -> CarryOver {
    let mut out = CarryOver::default();
    let Some(viewport) = geometry.viewport else {
        return out;
    };
    let (x, y) = (f32::from(pointer.x), f32::from(pointer.y));
    let (seen_x, seen_y) = (Span::horizontal(viewport), Span::vertical(viewport));
    if seen_y.contains(y) {
        out.strip_speed = drag::strip_scroll_speed(x, seen_x);
    }
    let strips: Vec<(&ChainView, Bounds<Pixels>)> = chains
        .iter()
        .filter_map(|chain| geometry.strips.get(&chain.id).map(|b| (chain, *b)))
        .collect();
    // Not drawn yet: nothing to go by.
    if strips.len() != chains.len() {
        return out;
    }
    match carried {
        drag::Carried::Chain { id, .. } => {
            if !viewport.contains(&pointer) {
                return out;
            }
            let spans: Vec<Span> = strips.iter().map(|(_, b)| Span::horizontal(*b)).collect();
            let gap = drag::gap_for(spans.iter().map(|s| s.center()), x);
            let from = chains.iter().position(|c| c.id == *id);
            if drag::landing(from, gap).is_none() {
                return out;
            }
            out.target = Some(drag::DropTarget::Chain { gap });
            let top = strips
                .iter()
                .map(|(_, b)| f32::from(b.top()))
                .fold(f32::INFINITY, f32::min)
                .max(seen_y.start);
            let bottom = strips
                .iter()
                .map(|(_, b)| f32::from(b.bottom()))
                .fold(f32::NEG_INFINITY, f32::max)
                .min(seen_y.end);
            out.bar = drag::bar_position(&spans, gap, theme::GAP, seen_x, 2.0).map(|at| Bar {
                vertical: true,
                refused: false,
                at,
                from: top,
                to: bottom,
            });
        }
        drag::Carried::Plugin { slot, .. } => {
            for (chain, bounds) in &strips {
                let Some(list) = geometry.lists.get(&chain.id) else {
                    continue;
                };
                let (list_x, list_y) = (Span::horizontal(*list), Span::vertical(*list));
                if list_x.contains(x) {
                    let speed = drag::list_scroll_speed(y, list_y);
                    if speed != 0.0 {
                        out.list_speed = Some((chain.id, speed));
                    }
                }
                if !bounds.contains(&pointer) || !viewport.contains(&pointer) {
                    continue;
                }
                let rows: Vec<Span> = chain
                    .slots
                    .iter()
                    .filter_map(|s| geometry.rows.get(&s.id))
                    .map(|b| Span::vertical(*b))
                    .collect();
                if rows.len() != chain.slots.len() {
                    break;
                }
                let gap = if list.contains(&pointer) {
                    drag::gap_for(rows.iter().map(|r| r.center()), y)
                } else {
                    rows.len()
                };
                let from = chain.slots.iter().position(|s| s.id == *slot);
                // Moved beside itself it would stay put; a copy can go there.
                if !copying && drag::landing(from, gap).is_none() {
                    break;
                }
                out.target = Some(drag::DropTarget::Plugin {
                    chain: chain.id,
                    gap,
                });
                let at = drag::bar_position(&rows, gap, SLOT_GAP, list_y, 2.0)
                    .unwrap_or(list_y.start + 2.0);
                let inset = 6.0;
                out.bar = Some(Bar {
                    vertical: false,
                    refused: plugin_refusal(carried, chain, gap, copying).is_some(),
                    at,
                    from: list_x.start + inset,
                    to: list_x.end - inset,
                });
                break;
            }
        }
    }
    out
}

/// Move a scrolled area by `delta`, within what it can scroll.
fn scroll_by(handle: &ScrollHandle, delta: Point<Pixels>) {
    let offset = handle.offset();
    let max = handle.max_offset();
    handle.set_offset(point(
        (offset.x + delta.x).clamp(-max.x.max(px(0.0)), px(0.0)),
        (offset.y + delta.y).clamp(-max.y.max(px(0.0)), px(0.0)),
    ));
}

/// Keeps a press on a control from also selecting the chain under it.
fn own(element: impl IntoElement) -> Div {
    div()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(element)
}

/// The builder of a drag: the ghost that follows the pointer, and the
/// panel told what is carried. It takes the keyboard, so that Escape can
/// put it back.
fn carry_builder(
    ui: &Entity<ChainsUi>,
) -> impl Fn(&drag::Carried, Point<Pixels>, &mut Window, &mut Gpui) -> Entity<drag::Ghost> + 'static
{
    let ui = ui.clone();
    move |carried, grab, window, cx| {
        let ghost = cx.new(|_| drag::Ghost::new(carried.name()).grabbed_at(grab));
        let focus = ui.update(cx, |ui, _| {
            ui.carry = Some(Carry {
                carried: carried.clone(),
                ghost: ghost.clone(),
                pending: None,
            });
            ui.focus.clone()
        });
        focus.focus(window, cx);
        ghost
    }
}

// --- the panel -------------------------------------------------------------------

/// The chains, side by side.
pub fn chains_panel(
    chains: &[ChainView],
    plugins: &[PluginDescriptor],
    hardware: HardwareView,
    state: &mut UiState,
    f: &mut Frame,
) -> AnyElement {
    let ui = f
        .window
        .use_keyed_state("chains-panel", f.cx, |_, cx| ChainsUi::new(cx));

    // A drag that has ended, wherever it was let go, is over.
    if !f.cx.has_active_drag() {
        let focus = ui.update(f.cx, |ui, _| {
            ui.carry = None;
            ui.focus.clone()
        });
        state.drop_target = None;
        if focus.is_focused(f.window) {
            f.window.blur(f.cx);
        }
    }
    if state.renaming_chain.is_none() {
        ui.update(f.cx, |ui, _| ui.rename = None);
    }
    ui.update(f.cx, |ui, _| {
        ui.lists.retain(|id, _| chains.iter().any(|c| c.id == *id));
        if ui
            .add_open
            .is_some_and(|id| !chains.iter().any(|c| c.id == id))
        {
            ui.add_open = None;
        }
    });

    if chains.is_empty() {
        return empty(f);
    }

    // Where what is carried would land, from where everything was drawn.
    let geometry = ui.read(f.cx).geometry.clone();
    let carried = ui.read(f.cx).carry.as_ref().map(|c| c.carried.clone());
    let mut bar = None;
    if let Some(carried) = &carried {
        let copying = matches!(carried, drag::Carried::Plugin { .. }) && f.window.modifiers().alt;
        let over = carry_over(
            carried,
            chains,
            &geometry.borrow(),
            f.window.mouse_position(),
            copying,
        );
        state.drop_target = over.target;
        let ui_state = ui.read(f.cx);
        if over.strip_speed != 0.0 {
            scroll_by(&ui_state.scroll, point(px(over.strip_speed), px(0.0)));
        }
        if let Some((chain, speed)) = over.list_speed {
            if let Some(list) = ui_state.lists.get(&chain) {
                scroll_by(list, point(px(0.0), px(speed)));
            }
        }
        let refusal = drop_refusal(carried, state.drop_target, chains, copying).map(|r| r.reason);
        let pending = state
            .drop_target
            .and_then(|target| drop_action(carried, target, chains, copying));
        ui.update(f.cx, |ui, cx| {
            if let Some(carry) = &mut ui.carry {
                carry.pending = pending;
                carry.ghost.update(cx, |ghost, cx| {
                    if ghost.copying != copying || ghost.refusal != refusal {
                        ghost.copying = copying;
                        ghost.refusal = refusal;
                        cx.notify();
                    }
                });
            }
        });
        let panel = geometry.borrow().panel;
        bar = over.bar.zip(panel);
    }
    geometry.borrow_mut().clear();

    // Room under the cards for the sideways scrollbar, only while there is
    // something to scroll to: otherwise the cards reach as far down as the
    // columns beside them.
    let sideways = f32::from(ui.read(f.cx).scroll.max_offset().x) > 0.0;
    let room = if sideways { SCROLLBAR_ROOM } else { 0.0 };
    let mut strips = div()
        .flex()
        .flex_row()
        .flex_none()
        .gap(px(theme::GAP))
        .h_full()
        .min_h(px(MIN_INNER_HEIGHT + 2.0 * theme::PAD + 2.0 + room))
        .pb(px(room));
    for (index, chain) in chains.iter().enumerate() {
        let strip = Strip {
            chain,
            chains,
            index,
        };
        strips = strips.child(strip_card(
            &strip,
            plugins,
            hardware,
            &ui,
            carried.as_ref(),
            state,
            f,
        ));
    }

    let (scroll, focus) = {
        let ui = ui.read(f.cx);
        (ui.scroll.clone(), ui.focus.clone())
    };
    if let Some(index) = state
        .reveal_chain
        .take()
        .and_then(|id| chains.iter().position(|c| c.id == id))
    {
        let max = f32::from(scroll.max_offset().x);
        let x = (index as f32 * (CARD_WIDTH + theme::GAP)).min(max);
        let y = scroll.offset().y;
        scroll.set_offset(point(px(-x), y));
    }
    let pinned = chains
        .iter()
        .find(|c| c.pinned)
        .map(|chain| pinned_card(chain, state, f));
    let viewport = div()
        .relative()
        .flex_1()
        .min_w_0()
        .h_full()
        .child(
            div()
                .id("chains-scroll")
                .size_full()
                .flex()
                .flex_row()
                .overflow_scroll()
                .track_scroll(&scroll)
                .child(strips),
        )
        .child(drag::measure({
            let geometry = geometry.clone();
            move |bounds| geometry.borrow_mut().viewport = Some(bounds)
        }))
        .scrollbar(&scroll, ScrollbarAxis::Both);

    let escape = {
        let ui = ui.clone();
        let act = f.act.clone();
        move |event: &KeyDownEvent, window: &mut Window, cx: &mut Gpui| {
            if event.keystroke.key != "escape" || ui.read(cx).carry.is_none() {
                return;
            }
            // Put it back where it was.
            cx.stop_active_drag(window);
            ui.update(cx, |ui, _| ui.carry = None);
            act.state(cx, |state| state.drop_target = None);
            window.blur(cx);
            cx.stop_propagation();
        }
    };
    let drop = {
        let ui = ui.clone();
        let act = f.act.clone();
        move |_: &drag::Carried, window: &mut Window, cx: &mut Gpui| {
            let pending = ui.update(cx, |ui, _| ui.carry.take().and_then(|c| c.pending));
            act.update(cx, move |state, actions| {
                state.drop_target = None;
                actions.extend(pending);
            });
            window.blur(cx);
        }
    };

    div()
        .id("chains")
        .relative()
        .size_full()
        .track_focus(&focus)
        .on_key_down(escape)
        .on_drop(drop)
        .child(drag::measure({
            let geometry = geometry.clone();
            move |bounds| geometry.borrow_mut().panel = Some(bounds)
        }))
        .child(
            kit::row()
                .size_full()
                .gap(px(theme::GAP))
                .child(viewport)
                .children(pinned),
        )
        .when_some(bar, |this, (bar, panel)| {
            let (left, top) = (f32::from(panel.left()), f32::from(panel.top()));
            let line = drag::drop_bar(bar.vertical, bar.refused).absolute();
            this.child(if bar.vertical {
                line.left(px(bar.at - left - 1.5))
                    .top(px(bar.from - top))
                    .h(px((bar.to - bar.from).max(0.0)))
            } else {
                line.top(px(bar.at - top - 1.5))
                    .left(px(bar.from - left))
                    .w(px((bar.to - bar.from).max(0.0)))
            })
        })
        .into_any_element()
}

/// What the panel shows before there is a chain.
fn empty(f: &mut Frame) -> AnyElement {
    kit::column()
        .size_full()
        .items_center()
        .gap(px(6.0))
        .child(
            div()
                .flex_none()
                .h(gpui_kit::relative(0.28))
                .min_h(px(24.0)),
        )
        .child(kit::title("No chains yet"))
        .child(kit::soft(
            "A chain is a row of plugins with a gain at each end. Patch an input, add \
             plugins, patch an output.",
        ))
        .child(
            kit::row()
                .pt(px(8.0))
                .gap(px(theme::GAP))
                .child(
                    Pill::new("add-stereo-chain", "Add stereo chain")
                        .kind(Kind::Glass)
                        .min_width(170.0)
                        .on_click(f.click(|| Action::AddChain(Shape::even(2)))),
                )
                .child(
                    Pill::new("add-mono-chain", "Add mono chain")
                        .min_width(160.0)
                        .on_click(f.click(|| Action::AddChain(Shape::even(1)))),
                ),
        )
        .into_any_element()
}

// --- a strip ---------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn strip_card(
    strip: &Strip<'_>,
    plugins: &[PluginDescriptor],
    hardware: HardwareView,
    ui: &Entity<ChainsUi>,
    carried: Option<&drag::Carried>,
    state: &mut UiState,
    f: &mut Frame,
) -> AnyElement {
    let chain = strip.chain;
    let id = chain.id;
    let selected = state.selected_chain == Some(id);
    // The selected chain is where plugins from the browser go: a ring, and
    // a slightly lighter card, say which one it is.
    let (fill, edge, edge_color) = if selected {
        (theme::ROW_QUIET, 1.5, theme::RING_LOUD)
    } else {
        (theme::CARD, 1.0, theme::HAIRLINE)
    };
    let geometry = ui.read(f.cx).geometry.clone();
    let lifted = matches!(carried, Some(drag::Carried::Chain { id: c, .. }) if *c == id);

    let header = header(strip, ui, state, f);
    let input = end_module(End::Input, strip, hardware, state, f);
    let list = plugin_list(strip, plugins, hardware, ui, carried, state, f);
    let output = end_module(End::Output, strip, hardware, state, f);

    kit::column()
        .id(("strip", id.0))
        .relative()
        .flex_none()
        .w(px(CARD_WIDTH))
        .p(px(theme::PAD))
        .gap(px(SECTION_GAP))
        .bg(fill)
        .border(px(edge))
        .border_color(edge_color)
        .rounded(px(theme::RADIUS_CARD))
        // Its colour: a band across the top of the card, inside its edge
        // or ring, following the rounded corners.
        .when_some(chain.color, |card, color| {
            card.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(theme::CHAIN_BAND))
                    .overflow_hidden()
                    .child(
                        div()
                            .w_full()
                            .h(px(theme::RADIUS_CARD * 2.0 + theme::CHAIN_BAND))
                            .rounded(px(theme::RADIUS_CARD - edge))
                            .bg(theme::chain_color(color)),
                    ),
            )
        })
        .child(header)
        .child(own(input))
        .child(list)
        .child(latency_total(chain, hardware))
        .child(own(output))
        .child(own(switches(chain, f)))
        .child(drag::measure(move |bounds| {
            geometry.borrow_mut().strips.insert(id, bounds);
        }))
        .when(lifted, |card| {
            card.child(drag::lifted_veil(theme::RADIUS_CARD))
        })
        // A press on the card itself, away from its controls, selects the
        // chain.
        .on_click(f.click_with(move |state, _| state.selected_chain = Some(id)))
        .into_any_element()
}

/// Where a mono-in chain turns stereo: before a plugin, or after the last.
fn stereo_rule(chain: ChainId, at_output: bool) -> impl IntoElement {
    let (text, hint) = if at_output {
        (
            "Stereo at the output",
            "Every plugin runs mono; the signal is copied to both sides after the last one. \
             Choose Stereo from here in a plugin's menu to turn stereo there instead.",
        )
    } else {
        (
            "Stereo from here",
            "The plugins above run mono, this one and those below stereo. A plugin here that \
             takes mono in and gives stereo out widens the signal itself; otherwise it is \
             copied to both sides first.",
        )
    };
    kit::labeled_rule(text)
        .flex_none()
        .id(("stereo-rule", chain.0))
        .tooltip(kit::tooltip_text(hint))
}

fn header(
    strip: &Strip<'_>,
    ui: &Entity<ChainsUi>,
    state: &mut UiState,
    f: &mut Frame,
) -> AnyElement {
    let chain = strip.chain;
    let id = chain.id;
    let entries = Rc::new(chain_menu(strip));
    let act = f.act.clone();
    let more = kit::IconButton::new(("chain-menu", id.0), Glyph::More, "Chain actions")
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, window, cx| {
            slot_menus::build(menu.min_w(px(200.0)), &entries, &act, window, cx)
        });

    let renaming = match &state.renaming_chain {
        Some((renamed, text)) if *renamed == id => Some(text.clone()),
        _ => None,
    };
    let body = match renaming {
        Some(text) => own(rename_field(id, &text, ui, state, f))
            .flex_1()
            .min_w_0(),
        None => grip(chain, ui, state, f),
    };
    kit::row()
        .flex_none()
        .h(px(HEADER_HEIGHT))
        .child(body)
        .child(more)
        .into_any_element()
}

/// The name over a line of facts about the chain: also what the chain is
/// dragged by.
fn grip(chain: &ChainView, ui: &Entity<ChainsUi>, state: &UiState, f: &mut Frame) -> Div {
    let id = chain.id;
    let name = chain.name.clone();
    div().flex_1().min_w_0().h_full().child(
        kit::column()
            .id(("chain-grip", id.0))
            .size_full()
            .pt(px(3.0))
            .cursor_grab()
            .child(
                kit::heading(chain.name.clone())
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .id(("chain-name", id.0))
                    .tooltip(kit::tooltip_text(
                        "Press to select · drag to move · Rename is in the menu",
                    )),
            )
            .child(facts(chain, state))
            .on_click({
                let act = f.act.clone();
                move |event, _, cx| {
                    let rename = (event.click_count() == 2).then(|| name.clone());
                    act.state(cx, move |state| {
                        state.selected_chain = Some(id);
                        if let Some(name) = rename {
                            state.renaming_chain = Some((id, name));
                        }
                    });
                }
            })
            .on_drag(
                drag::Carried::Chain {
                    id,
                    name: chain.name.clone(),
                },
                carry_builder(ui),
            ),
    )
}

/// The chain's name being edited in place: Return or pressing elsewhere
/// keeps it, Escape leaves the name as it was.
fn rename_field(
    id: ChainId,
    text: &str,
    ui: &Entity<ChainsUi>,
    state: &mut UiState,
    f: &mut Frame,
) -> AnyElement {
    let field = kit::text_field(
        f,
        ("rename-chain", id.0),
        text,
        "Chain name",
        |state, text| {
            if let Some((_, typed)) = &mut state.renaming_chain {
                *typed = text;
            }
        },
    )
    .on_enter(f, |state, actions, _| finish_rename(state, actions));
    let (started, focus) = {
        let ui = ui.read(f.cx);
        (ui.rename, ui.rename_focus.clone())
    };
    let field = match started {
        Some((renamed, had_focus)) if renamed == id => {
            let inside = focus.contains_focused(f.window, f.cx);
            if inside && !had_focus {
                ui.update(f.cx, |ui, _| ui.rename = Some((id, true)));
            } else if !inside && had_focus {
                // Pressed elsewhere: the name as typed is kept.
                let mut actions = Vec::new();
                finish_rename(state, &mut actions);
                let act = f.act.clone();
                f.window.defer(f.cx, move |_, cx| {
                    act.update(cx, move |_, queued| queued.extend(actions));
                });
            }
            field
        }
        _ => {
            ui.update(f.cx, |ui, _| ui.rename = Some((id, false)));
            field.focus(f)
        }
    };
    let act = f.act.clone();
    div()
        .flex_1()
        .min_w_0()
        .track_focus(&focus)
        .capture_key_down(move |event: &KeyDownEvent, window, cx| {
            if event.keystroke.key == "escape" {
                act.state(cx, |state| state.renaming_chain = None);
                window.blur(cx);
                cx.stop_propagation();
            }
        })
        .child(
            field
                .element(f.cx)
                .w_full()
                .text_size(px(theme::SIZE_HEADING))
                .font_weight(theme::SEMIBOLD),
        )
        .into_any_element()
}

/// The end of renaming a chain: the name typed, if there is one, is its
/// new name.
fn finish_rename(state: &mut UiState, actions: &mut Vec<Action>) {
    if let Some((id, text)) = state.renaming_chain.take() {
        let text = text.trim().to_string();
        if !text.is_empty() {
            actions.push(Action::RenameChain(id, text));
        }
    }
}

/// The line under a chain's name: its width, and what is unusual about it.
fn facts(chain: &ChainView, state: &UiState) -> Div {
    let id = chain.id.0;
    let faults = state.meters.get(&chain.id).map_or(0, |m| m.faults);
    let row = kit::text_row().gap(px(5.0)).min_w_0().overflow_hidden();
    if faults > 0 {
        // Trouble replaces the small print: it is what matters now.
        return row.child(kit::led(Led::Alert)).child(
            kit::caption("Plugin fault")
                .text_color(theme::INK)
                .id(("chain-fault", id))
                .tooltip(kit::tooltip_text(format!(
                    "A plugin produced invalid audio {faults} times. The chain was \
                     silenced for those buffers instead of passing it on."
                ))),
        );
    }
    let shape = chain.shape();
    row.child(
        kit::caption(shape_label(shape))
            .whitespace_nowrap()
            .id(("chain-shape", id))
            .when(shape.widens(), |this| {
                this.tooltip(kit::tooltip_text(MONO_IN_HINT))
            }),
    )
    .when(chain.bypass, |row| {
        row.child(kit::caption("·"))
            .child(kit::led(Led::Caution))
            .child(
                kit::caption("Bypassed")
                    .text_color(theme::INK)
                    .id(("chain-bypassed", id))
                    .tooltip(kit::tooltip_text("Every plugin of this chain is bypassed")),
            )
    })
    .when(chain.snapshot_safe, |row| {
        row.child(
            kit::caption("· Safe")
                .text_color(theme::INK_SOFT)
                .whitespace_nowrap()
                .id(("chain-safe", id))
                .tooltip(kit::tooltip_text(
                    "Snapshots leave this chain and its plugins alone",
                )),
        )
    })
}

/// Under the plugin list: what the plugins in play add up to, right under
/// the column of their own figures.
fn latency_total(chain: &ChainView, hardware: HardwareView) -> impl IntoElement {
    let rate = hardware.sample_rate;
    let total = latency_text(chain.latency, rate);
    let late = latency_text(chain.timing.output, rate);
    // 10 ms or more is worth a look: amber.
    let total_color = if latency_is_high(chain.latency, rate) {
        theme::CAUTION
    } else if chain.latency == 0 {
        theme::INK_FAINT
    } else {
        theme::INK
    };
    let late_color = if chain.timing.output == 0 {
        theme::INK_FAINT
    } else {
        theme::INK_SOFT
    };
    let line = |top: f32| {
        kit::row()
            .absolute()
            .left(px(LATENCY_INSET))
            .right(px(LATENCY_INSET))
            .top(px(top - 9.0))
            .h(px(18.0))
    };

    div()
        .id(("latency", chain.id.0))
        .relative()
        .flex_none()
        .w_full()
        .h(px(TOTAL_HEIGHT))
        // A rule, as under a column of figures that is added up.
        .child(
            div()
                .absolute()
                .top_0()
                .left(px(LATENCY_INSET))
                .right(px(LATENCY_INSET))
                .h(px(1.0))
                .bg(theme::HAIRLINE),
        )
        .child(
            line(13.0)
                .child(kit::caption("Plugin latency"))
                .child(kit::fill())
                .child(
                    kit::figure_strong(total)
                        .text_color(total_color)
                        .whitespace_nowrap(),
                ),
        )
        // How late the chain's output is after the hardware inputs: what
        // feeds it, any line-up delay at its input, and its own plugins.
        .child(
            line(31.0)
                .child(kit::caption("From the input"))
                .child(kit::fill())
                .child(
                    div()
                        .font_family(theme::MONO)
                        .text_size(px(theme::SIZE_SMALL))
                        .text_color(late_color)
                        .whitespace_nowrap()
                        .child(late),
                ),
        )
        .tooltip(latency_tip(chain, hardware).build())
}

/// What the latency of a chain comes to, in words.
fn latency_tip(chain: &ChainView, hardware: HardwareView) -> Tip {
    let rate = hardware.sample_rate;
    let mut tip = Tip::new().strong("Latency").text(format!(
        "The plugins on this chain add {} ({}). A bypassed plugin keeps its latency, so \
         bypassing never shifts the timing.",
        latency_text(chain.latency, rate),
        samples_text(chain.latency)
    ));
    if latency_is_high(chain.latency, rate) {
        tip = tip.light(
            Led::Caution,
            format!(
                "{HIGH_LATENCY_MS:.0} ms or more: someone singing or playing through this \
                 chain can feel it. Look for a plugin with a lot of latency (a linear-phase \
                 or look-ahead mode)."
            ),
        );
    }
    tip = tip.text(format!(
        "Its output is {} after the hardware inputs: what feeds it, then its own plugins.",
        latency_text(chain.timing.output, rate)
    ));
    if chain.input_delay > 0 {
        tip = tip.text(format!(
            "Lined up at its input: signals that arrive early are held back by up to {} so \
             they meet the latest together.",
            latency_text(chain.input_delay, rate)
        ));
    }
    for (into, delay) in &chain.delayed_into {
        tip = tip.text(format!(
            "Held back {} on its way into {into}, to meet the others there.",
            latency_text(*delay, rate)
        ));
    }
    if hardware.round_trip_ms > 0.0 && rate > 0.0 {
        let after = f64::from(chain.timing.output) / rate * 1000.0;
        tip = tip.text(format!(
            "From the microphone to the speaker: {:.2} ms. The interface's input takes {:.2}, \
             the chains up to here {:.2}, its output {:.2}.",
            hardware.input_ms + after + hardware.output_ms,
            hardware.input_ms,
            after,
            hardware.output_ms
        ));
    }
    tip
}

/// How wide the card of the chain kept in view is.
pub const PINNED_WIDTH: f32 = 168.0;

/// What may be wrong with the chain kept in view, worst first.
pub fn pinned_alerts(chain: &ChainView, meters: Option<&super::MeterState>) -> Vec<(Led, String)> {
    let mut alerts = Vec::new();
    let faults = meters.map_or(0, |m| m.faults);
    if faults > 0 {
        alerts.push((Led::Alert, format!("Plugin faults: {faults}")));
    }
    if meters.is_some_and(|m| m.output.hold.iter().any(|h| *h >= 1.0)) {
        alerts.push((Led::Alert, "Clipping at the output".to_string()));
    }
    if chain.output == HardwarePatch::None {
        alerts.push((Led::Caution, "Plays to no output".to_string()));
    }
    alerts
}

/// The chain kept in view: beside the strips, so its output can be watched
/// however far they are scrolled. Looking at it cannot open the output: a
/// muted chain is unmuted on its own strip.
fn pinned_card(chain: &ChainView, state: &UiState, f: &mut Frame) -> AnyElement {
    let id = chain.id;
    let meters = state.meters.get(&id);
    let silent = MeterBars::default();
    let bars = meters.map_or(&silent, |m| &m.output);
    let alerts = pinned_alerts(chain, meters);
    let name = div()
        .id(("pinned-name", id.0))
        .role(gpui_kit::Role::Button)
        .aria_label(format!(
            "{}, kept in view: show it in the chains",
            chain.name
        ))
        .min_h(px(theme::TOUCH))
        .flex()
        .items_center()
        .rounded(px(theme::RADIUS_ROW))
        .cursor_pointer()
        .hover(|s| s.bg(theme::ROW_HOVER))
        .child(
            kit::heading(chain.name.clone())
                .min_w_0()
                .line_clamp(2)
                .text_ellipsis(),
        )
        .on_click(f.click(move || Action::ShowChain(id)));
    let meter = widgets::meter_bars(chain.channels, bars.level.clone(), bars.hold.clone())
        .w_full()
        .h(px((6.0 * chain.channels.min(8) as f32).max(12.0)));
    let patch = if chain.output == HardwarePatch::None {
        "Out: none".to_string()
    } else {
        format!("Out: {}", patch_label(chain.output, chain.channels))
    };
    let mute = if chain.mute {
        kit::row()
            .id(("pinned-muted", id.0))
            .role(gpui_kit::Role::Status)
            .aria_label(format!("{} is muted; unmute it on its strip", chain.name))
            .h(px(theme::TOUCH))
            .px(px(theme::PAD))
            .gap(px(6.0))
            .rounded(px(theme::RADIUS_ROW))
            .border_1()
            .border_color(theme::ALERT)
            .child(kit::led(Led::Alert))
            .child(kit::status_word("Muted"))
            .into_any_element()
    } else {
        Pill::new(("pinned-mute", id.0), format!("Mute {}", chain.name))
            .kind(Kind::Glass)
            .tooltip("Mute this chain. To unmute, use its own strip.")
            .on_click(f.click(move || Action::SetMute(id, true)))
            .into_any_element()
    };
    kit::card()
        .id(("pinned", id.0))
        .relative()
        .flex_none()
        .w(px(PINNED_WIDTH))
        .h_full()
        .gap(px(theme::GAP))
        .overflow_hidden()
        .when_some(chain.color, |card, color| {
            card.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(theme::CHAIN_BAND))
                    .bg(theme::chain_color(color)),
            )
        })
        .child(kit::caption("Kept in view"))
        .child(name)
        .child(meter)
        .child(kit::soft(patch))
        .child(mute)
        .children(alerts.into_iter().map(|(light, words)| {
            kit::row()
                .gap(px(6.0))
                .child(kit::led(light))
                .child(kit::body(words).min_w_0())
        }))
        .into_any_element()
}

fn chain_menu(strip: &Strip<'_>) -> Vec<Entry> {
    let chain = strip.chain;
    let id = chain.id;
    let name = chain.name.clone();
    let mut entries: Vec<Entry> = vec![
        item("Rename")
            .on_click(move |state, _| state.renaming_chain = Some((id, name.clone())))
            .into(),
        item("Duplicate")
            .hint(
                "A copy right after it: the same plugins and settings, fed from and playing \
                 to the same places. It starts muted, so nothing changes until you unmute it.",
            )
            .action(move || Action::DuplicateChain(id))
            .into(),
    ];

    let mut colours: Vec<Entry> = olh_core::ChainColor::ALL
        .into_iter()
        .map(|color| {
            item(color.label())
                .swatch(Some(theme::chain_color(color)))
                .checked(chain.color == Some(color))
                .action(move || Action::SetChainColor(id, Some(color)))
                .into()
        })
        .collect();
    colours.push(
        item("No colour")
            .swatch(None)
            .checked(chain.color.is_none())
            .action(move || Action::SetChainColor(id, None))
            .into(),
    );
    entries.push(submenu("Colour", colours).into());

    let widths: Vec<Entry> = [
        Shape::even(1),
        Shape::even(2),
        Shape::mono_in(2),
        Shape::even(4),
        Shape::even(6),
        Shape::even(8),
    ]
    .into_iter()
    .map(|shape| {
        // A shape one of its plugins cannot run in is not offered.
        let current = chain.shape() == shape;
        let refusal = (!current).then(|| shape_refusal(chain, shape)).flatten();
        let label = if shape.widens() {
            "MONO IN, STEREO OUT".to_string()
        } else {
            width_label(shape.output)
        };
        item(label)
            .checked(current)
            .when(shape.widens(), |item| item.hint(MONO_IN_HINT))
            .refused(refusal)
            .action(move || Action::SetChainShape(id, shape))
            .into()
    })
    .collect();
    entries.push(submenu("Width", widths).into());

    if chain.shape().widens() && chain.stereo_from.is_some() {
        entries.push(
            item("Stereo at the output")
                .hint("Every plugin runs mono; the signal turns stereo after the last one")
                .refused(stereo_point_refusal(chain, None))
                .action(move || Action::SetStereoFrom(id, None))
                .into(),
        );
    }
    entries.push(Entry::Separator);
    entries.push(
        item("Move left")
            .enabled(strip.index > 0)
            .action(move || Action::MoveChain(id, -1))
            .into(),
    );
    entries.push(
        item("Move right")
            .enabled(strip.index + 1 < strip.chains.len())
            .action(move || Action::MoveChain(id, 1))
            .into(),
    );
    entries.push(Entry::Separator);
    let pinned = chain.pinned;
    entries.push(
        item("Keep in view")
            .checked(pinned)
            .hint(
                "Its output level, mute and alerts stay at the side of the chains, \
                 however far they are scrolled. One chain at a time; kept with the session.",
            )
            .action(move || Action::SetPinnedChain((!pinned).then_some(id)))
            .into(),
    );
    let bypassed = chain.bypass;
    entries.push(
        item("Bypass chain")
            .checked(bypassed)
            .hint("Bypass every plugin of this chain; the gains and the mute still apply")
            .action(move || Action::SetChainBypass(id, !bypassed))
            .into(),
    );
    let safe = chain.snapshot_safe;
    entries.push(
        item("Snapshot safe")
            .checked(safe)
            .hint("Snapshots leave this chain and its plugins alone")
            .action(move || Action::SetChainSafe(id, !safe))
            .into(),
    );
    let plays_midi = chain.slots.iter().any(|s| s.takes_midi);
    if plays_midi {
        let muted = chain.midi_mute;
        entries.push(
            item("MIDI mute")
                .checked(muted)
                .hint(
                    "MIDI routes start no new notes on this chain's plugins; notes already \
                     sounding ring on until their keys are let go",
                )
                .action(move || Action::SetChainMidiMute(id, !muted))
                .into(),
        );
    }
    let learn: Vec<Entry> = [
        ("Input gain", ControlTarget::ChainInputGain { chain: id }),
        ("Output gain", ControlTarget::ChainOutputGain { chain: id }),
        ("Bypass", ControlTarget::ChainBypass { chain: id }),
        ("Mute", ControlTarget::ChainMute { chain: id }),
        ("MIDI mute", ControlTarget::ChainMidiMute { chain: id }),
    ]
    .into_iter()
    .filter(|(label, _)| *label != "MIDI mute" || plays_midi)
    .map(|(label, target)| item(label).action(move || Action::Learn(target)).into())
    .collect();
    entries.push(submenu("MIDI learn", learn).into());
    entries.push(Entry::Separator);
    // Red is a light and a fill here, never a word: the ellipsis says a
    // question follows.
    // Named, so what goes is never in doubt; the question then says what
    // goes with it.
    entries.push(
        item(format!("Remove {}…", chain.name))
            .action(move || Action::RemoveChain(id))
            .into(),
    );
    entries
}

/// The part of a chain's input menu that feeds it from other chains: each
/// one ticked on or off, so several can feed it (a bus). A chain this one
/// already feeds is shown, greyed: feeding it back would make a loop.
fn feed_menu(chain: &ChainView, chains: &[ChainView]) -> Vec<Entry> {
    let others: Vec<&ChainView> = chains.iter().filter(|c| c.id != chain.id).collect();
    if others.is_empty() {
        return Vec::new();
    }
    let mut entries = vec![
        Entry::Separator,
        Entry::Caption("From another chain".into()),
    ];
    let into = chain.id;
    for other in others {
        let fed = chain.fed_by.contains(&other.id);
        let possible = fed || chain.key_sources.contains(&other.id);
        let from = other.id;
        entries.push(
            item(other.name.clone())
                .checked(fed)
                .enabled(possible)
                .hint(format!("Feed {} from {}", chain.name, other.name))
                .why_not(format!(
                    "{} is fed from {}: feeding it back would make a loop",
                    other.name, chain.name
                ))
                .action(move || Action::SetChainFeed(into, from, !fed))
                .into(),
        );
    }
    entries
}

/// The patch, gain and meter at one end of a chain.
fn end_module(
    end: End,
    strip: &Strip<'_>,
    hardware: HardwareView,
    state: &UiState,
    f: &mut Frame,
) -> AnyElement {
    let chain = strip.chain;
    let id = chain.id;
    let meters = state.meters.get(&id);
    let silent = MeterBars::default();
    let (label, what, gain_db, patch, bars, hardware_channels, channels) = match end {
        End::Input => (
            "IN",
            "input gain",
            chain.input_gain_db,
            chain.input,
            meters.map_or(&silent, |m| &m.input),
            hardware.inputs,
            chain.input_channels,
        ),
        End::Output => (
            "OUT",
            "output gain",
            chain.output_gain_db,
            chain.output,
            meters.map_or(&silent, |m| &m.output),
            hardware.outputs,
            chain.channels,
        ),
    };
    let name = format!("{} {what}", chain.name);
    let (text, patched) = match end {
        End::Input => (
            input_label(chain, strip.chains),
            patch != HardwarePatch::None || !chain.fed_by.is_empty(),
        ),
        End::Output => (patch_label(patch, channels), patch != HardwarePatch::None),
    };
    let mut entries = patch_menu(end, id, patch, hardware_channels, channels);
    if end == End::Input {
        entries.extend(feed_menu(chain, strip.chains));
    }
    let entries = Rc::new(entries);
    let act = f.act.clone();
    let controls = GainControls {
        key: match end {
            End::Input => ("gain-in", id.0).into(),
            End::Output => ("gain-out", id.0).into(),
        },
        set: Rc::new(move |db| match end {
            End::Input => Action::SetInputGain(id, db),
            End::Output => Action::SetOutputGain(id, db),
        }),
        learn: Rc::new(move || {
            Action::Learn(match end {
                End::Input => ControlTarget::ChainInputGain { chain: id },
                End::Output => ControlTarget::ChainOutputGain { chain: id },
            })
        }),
        patch_menu: Rc::new(move |menu, window, cx| {
            slot_menus::build(
                menu.max_h(px(420.0)).scrollable(true),
                &entries,
                &act,
                window,
                cx,
            )
        }),
        patch_hint: match (end, patch) {
            (_, HardwarePatch::Custom) => "Patched in the routing matrix (Setup → Routing matrix)",
            (End::Input, _) => "What this chain listens to: hardware inputs, other chains, or both",
            (End::Output, _) => "Hardware output this chain plays to",
        }
        .into(),
    };
    widgets::gain_module(
        GainModule {
            label,
            name: &name,
            gain_db,
            patch: &text,
            patched,
            channels,
            levels: &bars.level,
            holds: &bars.hold,
        },
        controls,
        f,
    )
}

/// The list that patches a chain 1:1 to consecutive hardware channels.
fn patch_menu(
    end: End,
    chain: ChainId,
    current: HardwarePatch,
    hardware_channels: usize,
    chain_channels: usize,
) -> Vec<Entry> {
    let set = move |first: Option<u32>| match end {
        End::Input => Action::SetChainInput(chain, first),
        End::Output => Action::SetChainOutput(chain, first),
    };
    let mut entries = vec![
        Entry::Caption(
            match end {
                End::Input => "Hardware input",
                End::Output => "Hardware output",
            }
            .into(),
        ),
        item("Not connected")
            .checked(current == HardwarePatch::None)
            .action(move || set(None))
            .into(),
    ];
    let mut first = 0;
    while chain_channels > 0 && first + chain_channels <= hardware_channels {
        let at = first as u32;
        entries.push(
            item(channel_range_label(at, chain_channels))
                .checked(current == HardwarePatch::Consecutive(at))
                .action(move || set(Some(at)))
                .into(),
        );
        first += chain_channels;
    }
    if hardware_channels < chain_channels {
        entries.push(Entry::Hint("The device has too few channels".into()));
    }
    if current == HardwarePatch::Custom {
        entries.push(Entry::Hint("Set in the routing matrix".into()));
    }
    entries
}

/// The chain's two switches, side by side at the foot of the strip, each
/// half its width: the bypass, amber while engaged, and the mute, red.
fn switches(chain: &ChainView, f: &mut Frame) -> impl IntoElement {
    let id = chain.id;
    let width = (STRIP_WIDTH - theme::TOUCH_GAP) / 2.0;
    let (label, kind, hint) = if chain.bypass {
        (
            "Bypassed",
            Kind::Caution,
            "Every plugin is bypassed — press to put them back in",
        )
    } else {
        (
            "Bypass",
            Kind::Glass,
            "Bypass every plugin of this chain. The gains and the mute still apply, and \
             each plugin keeps its own bypass for when the chain is put back in.",
        )
    };
    let bypassed = chain.bypass;
    let bypass = Pill::new(("chain-bypass", id.0), label)
        .kind(kind)
        .min_width(width)
        .tooltip(hint)
        .on_click(f.click(move || Action::SetChainBypass(id, !bypassed)));
    let (label, kind, hint) = if chain.mute {
        ("Muted", Kind::Alert, "Muted — press to unmute")
    } else {
        ("Mute", Kind::Glass, "Press to mute this chain")
    };
    let muted = chain.mute;
    let mute = Pill::new(("chain-mute", id.0), label)
        .kind(kind)
        .min_width(width)
        .tooltip(hint)
        .on_click(f.click(move || Action::SetMute(id, !muted)));
    kit::row()
        .flex_none()
        .gap(px(theme::TOUCH_GAP))
        .child(bypass)
        .child(mute)
}

// --- the plugins -----------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn plugin_list(
    strip: &Strip<'_>,
    plugins: &[PluginDescriptor],
    hardware: HardwareView,
    ui: &Entity<ChainsUi>,
    carried: Option<&drag::Carried>,
    state: &mut UiState,
    f: &mut Frame,
) -> AnyElement {
    let chain = strip.chain;
    let id = chain.id;
    let handle = ui.update(f.cx, |ui, _| ui.lists.entry(id).or_default().clone());
    let geometry = ui.read(f.cx).geometry.clone();
    let stereo_at = chain.stereo_index();
    let mut rows: Vec<AnyElement> = Vec::with_capacity(chain.slots.len() + 2);
    for (index, slot) in chain.slots.iter().enumerate() {
        if stereo_at == Some(index) {
            rows.push(stereo_rule(id, false).into_any_element());
        }
        let bars = state.meters.get(&id).and_then(|m| m.plugins.get(&slot.id));
        rows.push(slot_row(strip, slot, index, bars, hardware, ui, carried, f));
    }
    if stereo_at == Some(chain.slots.len()) {
        rows.push(stereo_rule(id, true).into_any_element());
    }
    rows.push(add_plugin(chain, plugins, ui, state, f));

    div()
        .relative()
        .flex_1()
        .min_h(px(MIN_LIST_HEIGHT))
        .w_full()
        .child(
            div()
                .id(("slots", id.0))
                .size_full()
                .flex()
                .flex_col()
                .gap(px(SLOT_GAP))
                .overflow_y_scroll()
                .track_scroll(&handle)
                .children(rows),
        )
        .child(drag::measure(move |bounds| {
            geometry.borrow_mut().lists.insert(id, bounds);
        }))
        .vertical_scrollbar(&handle)
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn slot_row(
    strip: &Strip<'_>,
    slot: &SlotView,
    index: usize,
    bars: Option<&PluginBars>,
    hardware: HardwareView,
    ui: &Entity<ChainsUi>,
    carried: Option<&drag::Carried>,
    f: &mut Frame,
) -> AnyElement {
    let id = slot.id;
    let state = SlotState::of(slot);
    let out_of_play = state != SlotState::Active;
    let (edge, edge_color) = if slot.error.is_some() {
        (1.0, theme::ALERT)
    } else if slot.editor_open {
        (1.5, theme::RING_LOUD)
    } else {
        (1.0, theme::TILE_EDGE)
    };
    let key = sidechain_label(slot.sidechain, slot.sidechain_inputs, strip.chains);
    let carry = drag::Carried::Plugin {
        slot: id,
        name: slot.name.clone(),
        widths: slot.widths,
        widens: slot.widens,
    };
    let lifted = matches!(carried, Some(drag::Carried::Plugin { slot: s, .. }) if *s == id);
    let geometry = ui.read(f.cx).geometry.clone();

    let power = {
        let act = f.act.clone();
        let (loaded, bypass) = (slot.loaded, slot.bypass);
        widgets::power_button(
            ("power", id.0),
            state.power(),
            state.hint(),
            state.bypass_switchable(),
            move |_, _, cx| {
                if let Some(action) = state.power_action(id, loaded, bypass) {
                    act.send(cx, action);
                }
            },
        )
    };
    let entries = Rc::new(slot_menu(strip, slot, index, hardware));
    let act = f.act.clone();
    let more = kit::IconButton::new(("slot-menu", id.0), Glyph::More, "Plugin actions")
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, window, cx| {
            slot_menus::build(menu.min_w(px(200.0)), &entries, &act, window, cx)
        });
    let second = match state.word() {
        Some(word) => Second::State(word),
        None if slot.mute => Second::State("Muted"),
        // An instrument without a route is silent.
        None if slot.is_instrument && slot.takes_midi && slot.midi_routes == 0 => {
            Second::State("No MIDI route")
        }
        None if slot.takes_midi && slot.midi_muted => Second::State("MIDI muted"),
        None => key.as_deref().map_or(Second::None, Second::Key),
    };
    let name = slot_name(slot, second, key.as_deref(), out_of_play, &carry, ui, f);

    let tile = kit::tile_frame(out_of_play)
        .id(("slot", id.0))
        .relative()
        .flex_none()
        .border(px(edge))
        .border_color(edge_color)
        .when_some(slot.thumbnail.clone(), |tile, (image, size)| {
            tile.child(thumbnail_band(
                slot,
                image,
                size,
                out_of_play,
                &carry,
                ui,
                f,
            ))
        })
        .child(
            kit::row()
                .flex_none()
                .h(px(SLOT_HEIGHT))
                .child(power)
                .child(name)
                .child(more),
        )
        .child(slot_meters(slot, state, bars, hardware))
        .child(div().flex_none().h(px(SLOT_PAD)))
        .child(drag::measure(move |bounds| {
            geometry.borrow_mut().rows.insert(id, bounds);
        }))
        .when(lifted, |tile| {
            tile.child(drag::lifted_veil(theme::RADIUS_ROW))
        });
    own(tile).flex_none().into_any_element()
}

/// A picture of a plugin's editor across the top of its card: the top of
/// the editor, where its name and maker usually are. Pressed, it opens the
/// editor; dragged, it moves the plugin, as the name does.
fn thumbnail_band(
    slot: &SlotView,
    image: std::sync::Arc<gpui_kit::RenderImage>,
    (width, height): (f32, f32),
    out_of_play: bool,
    carry: &drag::Carried,
    ui: &Entity<ChainsUi>,
    f: &mut Frame,
) -> impl IntoElement {
    let id = slot.id;
    // The picture at the band's width, its natural shape kept: the part of
    // it the band shows.
    let band = (STRIP_WIDTH - 2.0, THUMBNAIL_HEIGHT);
    let uv = crate::thumbnails::band_uv((width, height), band);
    let shown = (
        band.0 / (uv[2] - uv[0]).max(1e-3),
        band.1 / (uv[3] - uv[1]).max(1e-3),
    );
    let group: SharedString = format!("thumbnail-{}", id.0).into();
    // The whole picture, as big as a tooltip allows.
    let scale = (320.0 / width).min(240.0 / height).min(1.0);
    let tip = Tip::new()
        .strong(slot.name.clone())
        .picture(image.clone(), width * scale, height * scale)
        .hint("Press to open the editor · drag to move");
    div()
        .id(("thumbnail", id.0))
        .group(group.clone())
        .relative()
        .flex_none()
        .w_full()
        .h(px(THUMBNAIL_HEIGHT))
        .overflow_hidden()
        .cursor_pointer()
        .child(
            gpui_kit::img(image)
                .absolute()
                .left(px(-uv[0] * shown.0))
                .top(px(-uv[1] * shown.1))
                .w(px(shown.0))
                .h(px(shown.1))
                .rounded_t(px(theme::RADIUS_ROW - 1.0)),
        )
        // Out of play, it fades with the card; pressed, it darkens a little;
        // under the pointer, it gets a ring.
        .child(
            div()
                .id("veil")
                .absolute()
                .inset_0()
                .rounded_t(px(theme::RADIUS_ROW - 1.0))
                .border_1()
                .border_color(theme::with_alpha(theme::RING, 0.0))
                .when(out_of_play, |veil| {
                    veil.bg(theme::with_alpha(theme::rgb8(0, 0, 0), 0.62))
                })
                .group_hover(group.clone(), |s| s.border_color(theme::RING))
                .group_active(group, |s| {
                    s.bg(theme::with_alpha(theme::rgb8(0, 0, 0), 0.22))
                }),
        )
        .tooltip(tip.build())
        .on_click(f.click(move || Action::OpenEditor(id)))
        .on_drag(carry.clone(), carry_builder(ui))
}

/// The name of a plugin, as the button that opens its editor, over a word
/// about its state or the source of its sidechain.
fn slot_name(
    slot: &SlotView,
    second: Second<'_>,
    key: Option<&str>,
    out_of_play: bool,
    carry: &drag::Carried,
    ui: &Entity<ChainsUi>,
    f: &mut Frame,
) -> impl IntoElement {
    let id = slot.id;
    let mut tip = Tip::new().strong(slot.name.clone());
    let vendor = if slot.vendor.is_empty() {
        String::new()
    } else {
        format!("{} · ", slot.vendor)
    };
    tip = tip.text(format!("{vendor}{}", slot.format.label()));
    if let Some(key) = key {
        tip = tip.text(format!("Sidechain from {key}"));
    } else if slot.sidechain_inputs > 0 {
        tip = tip.text("Sidechain not connected: it listens to its own chain");
    }
    if slot.name != slot.plugin {
        tip = tip.text(format!("{} · named “{}”", slot.plugin, slot.name));
    }
    if slot.snapshot_safe {
        tip = tip.text("Snapshot safe");
    }
    if let Some((_, name)) = slot
        .active_snapshot
        .and_then(|id| slot.snapshots.iter().find(|(s, _)| *s == id))
    {
        tip = tip.text(format!("Plugin snapshot: {name}"));
    }
    if let Some(error) = &slot.error {
        tip = tip.trouble(error.clone());
    }
    tip = tip.hint("Press to open the editor · drag to move");

    let second_line = match second {
        Second::None => None,
        Second::Key(key) => Some(
            kit::row()
                .gap(px(4.0))
                .pl(px(2.0))
                .text_size(px(theme::SIZE_SMALL))
                .child(kit::glyph(Glyph::Sidechain, theme::INK_FAINT, 12.0).flex_none())
                .child(kit::line(key.to_string()).text_color(theme::INK_SOFT)),
        ),
        // A state is a word in ink: the power button carries the colour.
        Second::State(word) => Some(
            kit::row()
                .text_size(px(theme::SIZE_SMALL))
                .child(kit::line(word.to_string()).text_color(theme::INK)),
        ),
    };
    kit::column()
        .id(("slot-name", id.0))
        .flex_1()
        .min_w_0()
        .h_full()
        .justify_center()
        .rounded(px(6.0))
        .cursor_pointer()
        .text_color(if out_of_play {
            theme::INK_QUIET
        } else {
            theme::INK_BODY
        })
        .hover(|s| s.text_color(theme::INK))
        .active(|s| s.bg(theme::TILE_PRESS))
        .child(kit::line(slot.name.clone()).text_size(px(theme::SIZE_BODY)))
        .when_some(second_line, |name, line| name.child(line))
        .tooltip(tip.build())
        .on_click(f.click(move || Action::OpenEditor(id)))
        .on_drag(carry.clone(), carry_builder(ui))
}

/// Under a plugin's name: the level going into it and coming out of it, and
/// the latency it adds to the chain.
fn slot_meters(
    slot: &SlotView,
    state: SlotState,
    bars: Option<&PluginBars>,
    hardware: HardwareView,
) -> impl IntoElement {
    let latency = latency_text(slot.latency, hardware.sample_rate);
    let levels = |bars: Option<&MeterBars>| {
        bars.map_or((Vec::new(), Vec::new()), |bars| {
            (
                widgets::plugin_meter_levels(&bars.level),
                widgets::plugin_meter_levels(&bars.hold),
            )
        })
    };
    let (input, output) = (
        levels(bars.map(|b| &b.input)),
        levels(bars.map(|b| &b.output)),
    );
    let channels = if slot.channels > 2 { 1 } else { slot.channels };
    let meter = |y: f32, (level, hold): (Vec<f32>, Vec<f32>)| {
        widgets::meter_bars(channels, level, hold)
            .absolute()
            .left(px(theme::TOUCH))
            .right(px(LATENCY_INSET + LATENCY_WIDTH + 8.0))
            .top(px(y - 3.0))
            .h(px(6.0))
    };
    let caption = |y: f32, text: &str| {
        kit::caption(text)
            .absolute()
            .left_0()
            .w(px(theme::TOUCH - 6.0))
            .top(px(y - 7.0))
            .h(px(14.0))
            .flex()
            .items_center()
            .justify_end()
    };

    // The latency: faint when it is nothing, struck through when the
    // plugin is not running and so adds nothing. Bypassed, it still
    // counts: bypass keeps it.
    let counted = state.adds_latency();
    let color = if slot.latency > 0 && counted {
        theme::INK
    } else {
        theme::INK_FAINT
    };
    let figure = div()
        .font_family(theme::MONO)
        .text_size(px(theme::SIZE_SMALL))
        .text_color(color)
        .whitespace_nowrap()
        .when(slot.latency > 0 && !counted, |figure| figure.line_through())
        .child(latency);

    div()
        .id(("slot-meters", slot.id.0))
        .relative()
        .flex_none()
        .w_full()
        .h(px(SLOT_METERS))
        .child(caption(5.0, "IN"))
        .child(meter(5.0, input))
        .child(caption(17.0, "OUT"))
        .child(meter(17.0, output))
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .right(px(LATENCY_INSET))
                .flex()
                .items_center()
                .child(figure),
        )
        .tooltip(meter_tip(slot, state, hardware).build())
}

/// What the meters and latency of a plugin say, in words.
fn meter_tip(slot: &SlotView, state: SlotState, hardware: HardwareView) -> Tip {
    let samples = samples_text(slot.latency);
    let latency = latency_text(slot.latency, hardware.sample_rate);
    let mut tip = Tip::new()
        .strong(slot.name.clone())
        .text("IN is the level going into the plugin, OUT the level it hands on.");
    if slot.channels > 2 {
        tip = tip.hint("On a chain this wide, each shows its loudest channel.");
    }
    tip.text(match (slot.latency, state.adds_latency()) {
        (0, _) => "It adds no latency.".to_string(),
        (_, true) if slot.bypass || slot.chain_bypass => format!(
            "It adds {latency} ({samples}) of latency to the chain, bypassed too: what it \
             passes on is delayed by as much, so the timing never jumps."
        ),
        (_, true) => format!("It adds {latency} ({samples}) of latency to the chain."),
        (_, false) => {
            format!("It would add {latency} ({samples}); while it is not running it adds nothing.")
        }
    })
}

fn slot_menu(
    strip: &Strip<'_>,
    slot: &SlotView,
    index: usize,
    hardware: HardwareView,
) -> Vec<Entry> {
    let chain = strip.chain;
    let (id, chain_id) = (slot.id, chain.id);
    let mut entries: Vec<Entry> = vec![
        item("Open editor")
            .enabled(slot.loaded)
            .action(move || Action::OpenEditor(id))
            .into(),
        item("Parameters…")
            .enabled(slot.loaded)
            .action(move || Action::OpenParams(id))
            .into(),
    ];
    if crate::editor_window::EditorWindows::supported() && slot.format != PluginFormat::Builtin {
        entries.push(
            submenu(
                "Thumbnail",
                vec![
                    item("Take a new picture")
                        .enabled(slot.native_editor)
                        .hint("Of the editor as it is now; every copy of the plugin shows it")
                        .why_not(
                            "Open the editor first: the picture is of its window. One is taken \
                             when it opens, and again every 20 seconds while it stays open.",
                        )
                        .action(move || Action::TakeThumbnail(id))
                        .into(),
                    item("Remove the picture")
                        .enabled(slot.thumbnail.is_some())
                        .hint("Until the editor is opened again")
                        .action(move || Action::RemoveThumbnail(id))
                        .into(),
                ],
            )
            .into(),
        );
    }
    let bypassed = slot.bypass;
    entries.push(
        item("Bypass")
            .checked(bypassed)
            .enabled(slot.loaded && !slot.chain_bypass)
            .hint("Pass the signal around the plugin; its power button does the same")
            .why_not(
                "The whole chain is bypassed; its own bypass applies again when the chain is \
                 put back in",
            )
            .action(move || Action::SetBypass(id, !bypassed))
            .into(),
    );
    let off = slot.off;
    entries.push(
        item("Processing on")
            .checked(!off)
            .hint(
                "Off, it is taken out of the signal path and stops using the processor; the \
                 signal passes on unchanged. It takes a moment to start again.",
            )
            .action(move || Action::SetPluginOff(id, !off))
            .into(),
    );
    let muted = slot.mute;
    entries.push(
        item("Mute")
            .checked(muted)
            .hint("Silence what it hands on; it keeps running")
            .action(move || Action::SetPluginMute(id, !muted))
            .into(),
    );
    if chain.shape().widens() {
        let here = chain.stereo_from == Some(id);
        let refusal = (!here)
            .then(|| stereo_point_refusal(chain, Some(id)))
            .flatten();
        entries.push(
            item("Stereo from here")
                .checked(here)
                .hint(
                    "Turn the chain stereo at this plugin: those above run mono, this one and \
                     those below stereo",
                )
                .refused(refusal)
                .on_click(move |_, actions| {
                    if !here {
                        actions.push(Action::SetStereoFrom(chain_id, Some(id)));
                    }
                })
                .into(),
        );
    }
    if slot.sidechain_inputs > 0 {
        entries.push(
            submenu("Sidechain", sidechain_menu(strip, slot, hardware))
                .min_width(200.0)
                .max_height(400.0)
                .into(),
        );
    } else {
        entries.push(
            item("Sidechain")
                .enabled(false)
                .why_not("This plugin has no sidechain input")
                .into(),
        );
    }
    if slot.takes_midi {
        entries.extend(slot_menus::plugin_midi_menu(slot));
    }
    entries.push(Entry::Separator);
    entries.push(
        submenu("Snapshots", slot_menus::snapshots_menu(slot))
            .min_width(220.0)
            .into(),
    );
    if let Some(presets) = &slot.presets {
        entries.push(
            submenu("Presets", slot_menus::presets_menu(slot, presets))
                .min_width(240.0)
                .max_height(400.0)
                .into(),
        );
    }
    entries.push(
        submenu("Settings", slot_menus::settings_menu(slot, strip.chains))
            .min_width(220.0)
            .into(),
    );
    let name = slot.name.clone();
    entries.push(
        item("Rename…")
            .action(move || Action::StartRenamingPlugin(id, name.clone()))
            .into(),
    );
    entries.push(
        item("Replace…")
            .hint("Put another plugin in its place")
            .action(move || Action::StartReplacingPlugin(id))
            .into(),
    );
    entries.push(Entry::Separator);
    entries.push(
        item("Move up")
            .enabled(index > 0)
            .action(move || Action::MovePlugin(id, chain_id, index.saturating_sub(1)))
            .into(),
    );
    entries.push(
        item("Move down")
            .enabled(index + 1 < chain.slots.len())
            .action(move || Action::MovePlugin(id, chain_id, index + 1))
            .into(),
    );
    entries.push(
        item("Duplicate")
            .enabled(slot.loaded)
            .hint("A copy right after it, with the same settings (Option-drag copies too)")
            .action(move || Action::CopyPlugin(id, chain_id, index + 1))
            .into(),
    );
    entries.push(Entry::Separator);
    let safe = slot.snapshot_safe;
    entries.push(
        item("Snapshot safe")
            .checked(safe)
            .hint("Snapshots leave this plugin alone")
            .action(move || Action::SetSlotSafe(id, !safe))
            .into(),
    );
    let learn: Vec<Entry> = [
        ("Bypass", ControlTarget::SlotBypass { slot: id }),
        ("Processing on/off", ControlTarget::SlotOff { slot: id }),
        ("Mute", ControlTarget::SlotMute { slot: id }),
    ]
    .into_iter()
    .map(|(label, target)| item(label).action(move || Action::Learn(target)).into())
    .collect();
    entries.push(submenu("MIDI learn", learn).into());
    entries.push(
        item("Restart plugin")
            .enabled(slot.loaded)
            .action(move || Action::RestartPlugin(id))
            .into(),
    );
    entries.push(Entry::Separator);
    entries.push(
        item("Remove…")
            .action(move || Action::RemovePlugin(id))
            .into(),
    );
    entries
}

fn sidechain_menu(strip: &Strip<'_>, slot: &SlotView, hardware: HardwareView) -> Vec<Entry> {
    let id = slot.id;
    let mut entries: Vec<Entry> = vec![item("Not connected")
        .checked(slot.sidechain == SidechainPatch::None)
        .hint("The plugin listens to its own chain")
        .action(move || Action::SetSidechain(id, None))
        .into()];
    let choices = key_choices(
        strip.chain,
        strip.chains,
        slot.sidechain_inputs,
        hardware.inputs,
    );
    let mut heading = "";
    for choice in &choices {
        let group = match choice.source {
            SidechainSource::Chain(_) => "From a chain",
            SidechainSource::Hardware(_) => "From the hardware",
        };
        if group != heading {
            heading = group;
            entries.push(Entry::Caption(group.into()));
        }
        let source = choice.source;
        entries.push(
            item(choice.label.clone())
                .checked(slot.sidechain == SidechainPatch::From(source))
                .refused(choice.refused.clone())
                .action(move || Action::SetSidechain(id, Some(source)))
                .into(),
        );
    }
    if choices.is_empty() {
        entries.push(Entry::Hint(
            "Nothing to key from yet: add another chain or connect an audio device.".into(),
        ));
    }
    if slot.sidechain == SidechainPatch::Custom {
        entries.push(Entry::Hint("Set in the routing matrix".into()));
    }
    entries
}

/// A plugin in the add-plugin list, with what it shows at the end of its
/// line and why it cannot be added, if it cannot.
struct Addable {
    plugin: PluginDescriptor,
    note: String,
    refusal: Option<String>,
}

/// The row at the end of a chain's plugins: opens a searchable list right
/// there, so a plugin can be added without a trip to the browser.
fn add_plugin(
    chain: &ChainView,
    plugins: &[PluginDescriptor],
    ui: &Entity<ChainsUi>,
    state: &mut UiState,
    f: &mut Frame,
) -> AnyElement {
    let id = chain.id;
    let open = ui.read(f.cx).add_open == Some(id);
    let trigger = Opener::new(("add-plugin", id.0))
        .flex_none()
        .w_full()
        .h(px(SLOT_HEIGHT))
        .flex()
        .items_center()
        .rounded(px(theme::RADIUS_ROW))
        .border_1()
        .border_color(theme::HAIRLINE)
        .cursor_pointer()
        .text_color(theme::INK_QUIET)
        .text_size(px(theme::SIZE_BODY))
        .hover(|s| {
            s.bg(theme::ROW)
                .border_color(theme::ROW)
                .text_color(theme::INK)
        })
        .active(|s| s.bg(theme::ROW_HOVER))
        .when_open(|s| {
            s.bg(theme::ROW)
                .border_color(theme::ROW)
                .text_color(theme::INK)
        })
        // The plus sits where a plugin's light does, the words where its
        // name does.
        .child(
            div()
                .w(px(theme::TOUCH))
                .flex_none()
                .flex()
                .justify_center()
                .child(Icon::new(IconName::Plus).size(px(16.0))),
        )
        .child("Add plugin");

    let content = open.then(|| {
        let mut field = kit::text_field(
            f,
            ("add-plugin-search", id.0),
            &state.add_plugin_filter,
            "Search plugins",
            |state, text| state.add_plugin_filter = text,
        );
        // The list opens ready to be typed into.
        if std::mem::take(&mut state.focus_add_plugin) {
            field = field.focus(f);
        }
        let groups: Vec<(String, Vec<Addable>)> = grouped(plugins, None, &state.add_plugin_filter)
            .into_iter()
            .map(|(vendor, list)| {
                let list = list
                    .into_iter()
                    .map(|plugin| {
                        // A plugin that cannot go at the end of this chain is
                        // shown, greyed, with what it takes.
                        let refusal: Option<Refusal> =
                            insert_refusal(chain, &new_plugin_caps(plugin), None);
                        Addable {
                            plugin: plugin.clone(),
                            note: refusal
                                .as_ref()
                                .map_or(plugin.format.label().to_string(), |r| r.label.clone()),
                            refusal: refusal.map(|r| r.reason),
                        }
                    })
                    .collect();
                (vendor, list)
            })
            .collect();
        (Rc::new(field), Rc::new(groups))
    });

    let on_open = {
        let ui = ui.clone();
        let act = f.act.clone();
        move |open: &bool, _: &mut Window, cx: &mut Gpui| {
            let open = *open;
            ui.update(cx, |ui, _| ui.add_open = open.then_some(id));
            if open {
                act.state(cx, move |state| {
                    state.add_plugin_filter.clear();
                    state.selected_chain = Some(id);
                    state.focus_add_plugin = true;
                });
            }
        }
    };
    let ui = ui.clone();
    let act = f.act.clone();
    Popover::new(("add-plugin-list", id.0))
        .anchor(Anchor::TopLeft)
        .trigger(trigger)
        .trigger_style(StyleRefinement::default().w_full().flex_none())
        .open(open)
        .on_open_change(on_open)
        .when_some(content, |popover, (field, groups)| {
            popover.content(move |_, _, cx| add_list(id, &field, &groups, &ui, &act, cx))
        })
        .into_any_element()
}

/// The searchable list of plugins to add to the end of chain `id`.
fn add_list(
    id: ChainId,
    field: &kit::Field,
    groups: &[(String, Vec<Addable>)],
    ui: &Entity<ChainsUi>,
    act: &Act,
    cx: &mut Gpui,
) -> AnyElement {
    let mut list = kit::column()
        .id(("add-plugin-rows", id.0))
        .max_h(px(ADD_LIST_HEIGHT))
        .overflow_y_scroll();
    if groups.is_empty() {
        list = list.child(kit::empty_state(
            "No plugins match",
            "Try fewer letters, or press Rescan in the plugin list to look for newly \
             installed plugins.",
        ));
    }
    let mut row_index = 0usize;
    for (vendor, plugins) in groups {
        list = list.child(kit::caption(vendor).pt(px(8.0)).pb(px(2.0)));
        for addable in plugins {
            row_index += 1;
            let enabled = addable.refusal.is_none();
            let plugin = addable.plugin.clone();
            let act = act.clone();
            let ui = ui.clone();
            let row = kit::row()
                .id(("add-plugin-row", row_index))
                .flex_none()
                .h(px(theme::TOUCH))
                .px(px(8.0))
                .gap(px(8.0))
                .rounded(px(theme::RADIUS_ROW))
                .text_color(if enabled {
                    theme::INK_BODY
                } else {
                    theme::INK_GHOST
                })
                .child(kit::line(addable.plugin.name.clone()).flex_1())
                .child(kit::hint(addable.note.clone()).flex_none())
                .when_some(addable.refusal.clone(), |row, reason| {
                    row.tooltip(kit::tooltip_text(reason))
                })
                .when(enabled, |row| {
                    row.cursor_pointer()
                        .hover(|s| s.bg(theme::ROW_HOVER).text_color(theme::INK))
                        .on_click(move |_, _, cx| {
                            ui.update(cx, |ui, _| ui.add_open = None);
                            let plugin = plugin.clone();
                            act.send(cx, Action::AddPlugin(id, plugin));
                        })
                });
            list = list.child(row);
        }
    }
    kit::column()
        .w(px(ADD_LIST_WIDTH))
        .gap(px(2.0))
        .child(
            field
                .element(cx)
                .prefix(kit::glyph(Glyph::Search, theme::INK_FAINT, 14.0))
                .cleanable(true),
        )
        .child(list)
        .into_any_element()
}

#[cfg(test)]
pub(crate) mod tests {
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

    pub(crate) fn chain(id: u64, name: &str, key_sources: &[u64]) -> ChainView {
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
            pinned: false,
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

    pub(crate) fn slot(id: u64, name: &str) -> SlotView {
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

    use super::slot_menus::tests::press;
    use super::slot_menus::{find, Entry};

    fn labels(entries: &[Entry]) -> Vec<String> {
        entries
            .iter()
            .map(|e| match e {
                Entry::Item(i) => i.label.to_string(),
                Entry::Separator => "—".to_string(),
                Entry::Caption(c) => format!("[{c}]"),
                Entry::Hint(h) => format!("({h})"),
                Entry::Submenu(s) => format!("{} ›", s.label),
            })
            .collect()
    }

    fn strip<'a>(chains: &'a [ChainView], index: usize) -> Strip<'a> {
        Strip {
            chain: &chains[index],
            chains,
            index,
        }
    }

    #[test]
    fn the_power_button_switches_an_off_plugin_on_and_bypasses_the_others() {
        let id = SlotId(3);
        assert!(matches!(
            SlotState::Off.power_action(id, true, false),
            Some(Action::SetPluginOff(SlotId(3), false))
        ));
        assert!(matches!(
            SlotState::Active.power_action(id, true, false),
            Some(Action::SetBypass(SlotId(3), true))
        ));
        assert!(matches!(
            SlotState::Bypassed.power_action(id, true, true),
            Some(Action::SetBypass(SlotId(3), false))
        ));
        // A plugin missing on this computer has nothing to switch.
        assert!(SlotState::Missing.power_action(id, false, false).is_none());
    }

    #[test]
    fn the_chain_kept_in_view_says_what_is_wrong_with_its_output() {
        let mut main = chain(1, "Main", &[]);
        main.output = HardwarePatch::Consecutive(0);
        assert!(pinned_alerts(&main, None).is_empty());
        let mut meters = crate::ui::MeterState {
            faults: 2,
            ..Default::default()
        };
        meters.output.hold = vec![0.5, 1.0];
        let words: Vec<String> = pinned_alerts(&main, Some(&meters))
            .into_iter()
            .map(|(_, w)| w)
            .collect();
        assert_eq!(words, ["Plugin faults: 2", "Clipping at the output"]);
        main.output = HardwarePatch::None;
        assert_eq!(pinned_alerts(&main, None)[0].1, "Plays to no output");
    }

    #[test]
    fn the_chain_menu_has_every_item_and_says_what_cannot_be_done() {
        let mut vox = chain(1, "Vox", &[]);
        vox.slots = vec![slot(10, "EQ")];
        let chains = [vox, chain(2, "Keys", &[1])];
        let menu = chain_menu(&strip(&chains, 0));
        assert_eq!(
            labels(&menu),
            [
                "Rename",
                "Duplicate",
                "Colour ›",
                "Width ›",
                "—",
                "Move left",
                "Move right",
                "—",
                "Keep in view",
                "Bypass chain",
                "Snapshot safe",
                "MIDI learn ›",
                "—",
                "Remove Vox…"
            ]
        );
        // The first chain cannot go further left.
        assert!(!find(&menu, &["Move left"]).unwrap().enabled);
        // Kept in view: one press pins it, and on a pinned chain lets it go.
        assert!(matches!(
            press(find(&menu, &["Keep in view"]).unwrap())[..],
            [Action::SetPinnedChain(Some(ChainId(1)))]
        ));
        let mut vox = chain(1, "Vox", &[]);
        vox.slots = vec![slot(10, "EQ")];
        vox.pinned = true;
        let pinned = [vox, chain(2, "Keys", &[1])];
        let menu_pinned = chain_menu(&strip(&pinned, 0));
        let keep = find(&menu_pinned, &["Keep in view"]).unwrap();
        assert!(keep.checked);
        assert!(matches!(press(keep)[..], [Action::SetPinnedChain(None)]));
        assert!(matches!(
            press(find(&menu, &["Move right"]).unwrap())[..],
            [Action::MoveChain(ChainId(1), 1)]
        ));
        // Rename puts the name in a field.
        let mut state = UiState::default();
        let mut actions = Vec::new();
        let rename = find(&menu, &["Rename"]).unwrap().on_click.clone().unwrap();
        rename(&mut state, &mut actions);
        assert_eq!(state.renaming_chain, Some((ChainId(1), "Vox".to_string())));
        assert!(actions.is_empty());
        // Every colour, and none; the current width ticked.
        assert!(find(&menu, &["Colour", "Teal"]).is_some());
        assert!(find(&menu, &["Colour", "No colour"]).unwrap().checked);
        assert!(find(&menu, &["Width", "STEREO"]).unwrap().checked);
        let mono_in = find(&menu, &["Width", "MONO IN, STEREO OUT"]).unwrap();
        assert_eq!(mono_in.tooltip().map(|t| t.as_ref()), Some(MONO_IN_HINT));
        assert!(matches!(
            press(mono_in)[..],
            [Action::SetChainShape(ChainId(1), shape)] if shape == Shape::mono_in(2)
        ));
        // What can be learned: no MIDI mute on a chain that plays no MIDI.
        assert!(find(&menu, &["MIDI learn", "MIDI mute"]).is_none());
        assert!(matches!(
            press(find(&menu, &["MIDI learn", "Output gain"]).unwrap())[..],
            [Action::Learn(ControlTarget::ChainOutputGain {
                chain: ChainId(1)
            })]
        ));
    }

    #[test]
    fn a_chain_that_plays_midi_or_turns_stereo_has_more_in_its_menu() {
        use olh_core::Widths;
        let mut vox = chain(1, "Vox", &[]);
        vox.input_channels = 1;
        vox.slots = vec![slot(10, "Synth"), slot(11, "Verb")];
        vox.slots[0].takes_midi = true;
        vox.slots[1].widths = Some(Widths::of([2]));
        vox.stereo_from = Some(SlotId(11));
        vox.midi_mute = true;
        let chains = [vox];
        let menu = chain_menu(&strip(&chains, 0));
        let mute = find(&menu, &["MIDI mute"]).unwrap();
        assert!(mute.checked);
        assert!(matches!(
            press(mute)[..],
            [Action::SetChainMidiMute(ChainId(1), false)]
        ));
        assert!(find(&menu, &["MIDI learn", "MIDI mute"]).is_some());
        // Stereo from the output instead: the reverb takes two channels, so
        // it cannot run mono.
        let output = find(&menu, &["Stereo at the output"]).unwrap();
        assert!(!output.enabled && output.tooltip().is_some());
        // Alone, it cannot go further right either.
        assert!(!find(&menu, &["Move right"]).unwrap().enabled);
    }

    #[test]
    fn the_plugin_menu_has_every_item_and_says_what_cannot_be_done() {
        let mut keys = chain(2, "Keys", &[1]);
        keys.slots = vec![slot(10, "Tone"), slot(11, "Ducker")];
        let chains = [chain(1, "Vox", &[]), keys];
        let s = strip(&chains, 1);
        let hardware = HardwareView {
            inputs: 4,
            ..Default::default()
        };
        let menu = slot_menu(&s, &chains[1].slots[0], 0, hardware);
        let top = labels(&menu);
        for label in [
            "Open editor",
            "Parameters…",
            "Bypass",
            "Processing on",
            "Mute",
            "Sidechain",
            "Snapshots ›",
            "Settings ›",
            "Rename…",
            "Replace…",
            "Move up",
            "Move down",
            "Duplicate",
            "Snapshot safe",
            "MIDI learn ›",
            "Restart plugin",
            "Remove…",
        ] {
            assert!(top.iter().any(|l| l == label), "{label} in {top:?}");
        }
        // No presets, no MIDI, not a mono-in chain: none of their items.
        assert!(!top
            .iter()
            .any(|l| l == "Presets ›" || l == "Stereo from here"));
        assert!(!top
            .iter()
            .any(|l| l.contains("MIDI routing") || l == "MIDI mute"));
        // No sidechain input: the item says so.
        let sidechain = find(&menu, &["Sidechain"]).unwrap();
        assert!(!sidechain.enabled);
        assert_eq!(
            sidechain.tooltip().map(|t| t.as_ref()),
            Some("This plugin has no sidechain input")
        );
        assert!(!find(&menu, &["Move up"]).unwrap().enabled);
        assert!(matches!(
            press(find(&menu, &["Move down"]).unwrap())[..],
            [Action::MovePlugin(SlotId(10), ChainId(2), 1)]
        ));
        assert!(matches!(
            press(find(&menu, &["Duplicate"]).unwrap())[..],
            [Action::CopyPlugin(SlotId(10), ChainId(2), 1)]
        ));
        assert!(matches!(
            press(find(&menu, &["Processing on"]).unwrap())[..],
            [Action::SetPluginOff(SlotId(10), true)]
        ));
        assert!(matches!(
            press(find(&menu, &["Rename…"]).unwrap())[..],
            [Action::StartRenamingPlugin(SlotId(10), ref name)] if name == "Tone"
        ));
        assert!(matches!(
            press(find(&menu, &["MIDI learn", "Processing on/off"]).unwrap())[..],
            [Action::Learn(ControlTarget::SlotOff { slot: SlotId(10) })]
        ));
    }

    #[test]
    fn a_plugin_menu_follows_what_the_plugin_and_its_chain_can_do() {
        let mut keys = chain(2, "Keys", &[1]);
        keys.bypass = true;
        keys.slots = vec![slot(10, "Synth"), slot(11, "Ducker")];
        keys.slots[0].takes_midi = true;
        keys.slots[0].chain_bypass = true;
        keys.slots[0].presets = Some(std::sync::Arc::new(super::super::PresetList::default()));
        keys.slots[1].sidechain_inputs = 2;
        keys.slots[1].sidechain = SidechainPatch::From(SidechainSource::Chain(ChainId(1)));
        let chains = [chain(1, "Vox", &[]), keys, chain(3, "Main", &[])];
        let s = strip(&chains, 1);
        let hardware = HardwareView {
            inputs: 4,
            ..Default::default()
        };
        let synth = slot_menu(&s, &chains[1].slots[0], 0, hardware);
        // The chain's bypass overrides the plugin's own.
        let bypass = find(&synth, &["Bypass"]).unwrap();
        assert!(!bypass.enabled);
        assert!(bypass
            .tooltip()
            .unwrap()
            .contains("whole chain is bypassed"));
        // It takes MIDI and has presets.
        assert!(find(&synth, &["Play from all MIDI inputs"]).is_some());
        assert!(labels(&synth).iter().any(|l| l == "Presets ›"));

        let ducker = slot_menu(&s, &chains[1].slots[1], 1, hardware);
        let Some(Entry::Submenu(sidechain)) = ducker
            .iter()
            .find(|e| matches!(e, Entry::Submenu(s) if s.label.as_ref() == "Sidechain"))
        else {
            panic!("a plugin with a sidechain input has a Sidechain submenu");
        };
        assert_eq!(
            labels(&sidechain.entries),
            [
                "Not connected",
                "[From a chain]",
                "Vox",
                "Main",
                "[From the hardware]",
                "Input 1–2",
                "Input 3–4"
            ]
        );
        assert!(find(&ducker, &["Sidechain", "Vox"]).unwrap().checked);
        // Main is not a chain Keys can key from.
        let main = find(&ducker, &["Sidechain", "Main"]).unwrap();
        assert!(!main.enabled && main.tooltip().unwrap().contains("feedback loop"));
        assert!(matches!(
            press(find(&ducker, &["Sidechain", "Input 3–4"]).unwrap())[..],
            [Action::SetSidechain(
                SlotId(11),
                Some(SidechainSource::Hardware(2))
            )]
        ));
    }

    #[test]
    fn a_plugin_on_a_mono_in_chain_can_be_where_it_turns_stereo() {
        use olh_core::Widths;
        let mut vox = chain(1, "Vox", &[]);
        vox.input_channels = 1;
        vox.slots = vec![slot(10, "Gate"), slot(11, "Verb")];
        vox.slots[0].widths = Some(Widths::of([1]));
        let chains = [vox];
        let s = strip(&chains, 0);
        let verb = slot_menu(&s, &chains[0].slots[1], 1, HardwareView::default());
        let here = find(&verb, &["Stereo from here"]).unwrap();
        assert!(here.enabled && !here.checked);
        assert!(matches!(
            press(here)[..],
            [Action::SetStereoFrom(ChainId(1), Some(SlotId(11)))]
        ));
    }

    #[test]
    fn a_gain_is_patched_from_its_menu_and_fed_from_other_chains() {
        let menu = patch_menu(End::Input, ChainId(1), HardwarePatch::Consecutive(2), 5, 2);
        assert_eq!(
            labels(&menu),
            ["[Hardware input]", "Not connected", "1–2", "3–4"]
        );
        assert!(find(&menu, &["3–4"]).unwrap().checked);
        assert!(matches!(
            press(find(&menu, &["Not connected"]).unwrap())[..],
            [Action::SetChainInput(ChainId(1), None)]
        ));
        let out = patch_menu(End::Output, ChainId(1), HardwarePatch::Custom, 1, 2);
        assert_eq!(
            labels(&out),
            [
                "[Hardware output]",
                "Not connected",
                "(The device has too few channels)",
                "(Set in the routing matrix)"
            ]
        );

        // Main is fed by Vox; Main feeds Bus, so Bus cannot feed it back.
        let mut main = chain(3, "Main", &[1]);
        main.fed_by = vec![ChainId(1)];
        let chains = [chain(1, "Vox", &[]), chain(2, "Bus", &[]), main];
        let feeds = feed_menu(&chains[2], &chains);
        assert_eq!(labels(&feeds), ["—", "[From another chain]", "Vox", "Bus"]);
        let vox = find(&feeds, &["Vox"]).unwrap();
        assert!(vox.checked && vox.enabled);
        assert!(matches!(
            press(vox)[..],
            [Action::SetChainFeed(ChainId(3), ChainId(1), false)]
        ));
        let bus = find(&feeds, &["Bus"]).unwrap();
        assert!(!bus.enabled);
        assert_eq!(
            bus.tooltip().map(|t| t.as_ref()),
            Some("Bus is fed from Main: feeding it back would make a loop")
        );
        // A chain alone has nothing to be fed from.
        assert!(feed_menu(&chains[0], &chains[..1]).is_empty());
    }

    #[test]
    fn a_name_typed_in_place_is_kept_and_an_empty_one_is_not() {
        let mut state = UiState::default();
        let mut actions = Vec::new();
        state.renaming_chain = Some((ChainId(4), "  Pads  ".to_string()));
        finish_rename(&mut state, &mut actions);
        assert!(state.renaming_chain.is_none());
        assert!(matches!(
            actions[..],
            [Action::RenameChain(ChainId(4), ref name)] if name == "Pads"
        ));
        let mut actions = Vec::new();
        state.renaming_chain = Some((ChainId(4), "   ".to_string()));
        finish_rename(&mut state, &mut actions);
        assert!(actions.is_empty() && state.renaming_chain.is_none());
    }

    #[test]
    fn the_latency_tooltip_explains_the_timing_of_the_chain() {
        let hardware = HardwareView {
            sample_rate: 48_000.0,
            round_trip_ms: 6.0,
            input_ms: 3.0,
            output_ms: 3.0,
            ..Default::default()
        };
        let mut vox = chain(1, "Vox", &[]);
        vox.latency = 960;
        vox.timing.output = 1200;
        vox.input_delay = 240;
        vox.delayed_into = vec![("Main".to_string(), 96)];
        let texts = latency_tip(&vox, hardware).texts();
        assert_eq!(texts[0], "Latency");
        assert!(
            texts[1].starts_with("The plugins on this chain add 20"),
            "{texts:?}"
        );
        assert!(texts.iter().any(|t| t.starts_with("10 ms or more")));
        assert!(texts.iter().any(|t| t.starts_with("Lined up at its input")));
        assert!(texts.iter().any(|t| t.contains("on its way into Main")));
        assert!(texts
            .iter()
            .any(|t| t.starts_with("From the microphone to the speaker")));
        // Little latency, nothing in the way, no device: just the facts.
        let quiet = chain(2, "Keys", &[]);
        let texts = latency_tip(&quiet, HardwareView::default()).texts();
        assert_eq!(texts.len(), 3, "{texts:?}");
    }

    #[test]
    fn a_plugins_meters_say_how_much_latency_it_adds() {
        let hardware = HardwareView {
            sample_rate: 48_000.0,
            ..Default::default()
        };
        let mut eq = slot(1, "EQ");
        let last = |eq: &SlotView| {
            let texts = meter_tip(eq, SlotState::of(eq), hardware).texts();
            texts.last().cloned().unwrap()
        };
        assert_eq!(last(&eq), "It adds no latency.");
        eq.latency = 480;
        assert!(last(&eq).starts_with("It adds 10"));
        eq.bypass = true;
        assert!(last(&eq).contains("bypassed too"));
        eq.bypass = false;
        eq.active = false;
        assert!(last(&eq).starts_with("It would add"));
        // On a wide chain, the meters show the loudest channel.
        eq.channels = 6;
        let texts = meter_tip(&eq, SlotState::of(&eq), hardware).texts();
        assert!(texts.iter().any(|t| t.contains("loudest channel")));
    }

    /// Strips 226 wide and 8 apart, each list from 150 to 450, with rows
    /// 50 high and 4 apart, as if just drawn.
    fn drawn(chains: &[ChainView]) -> drag::Geometry {
        use gpui_kit::size;
        let rect =
            |x: f32, y: f32, w: f32, h: f32| Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
        let mut geometry = drag::Geometry {
            panel: Some(rect(0.0, 0.0, 800.0, 640.0)),
            viewport: Some(rect(0.0, 0.0, 800.0, 640.0)),
            ..Default::default()
        };
        for (i, chain) in chains.iter().enumerate() {
            let x = i as f32 * 234.0;
            geometry.strips.insert(chain.id, rect(x, 0.0, 226.0, 600.0));
            geometry
                .lists
                .insert(chain.id, rect(x + 13.0, 150.0, 200.0, 300.0));
            for (j, slot) in chain.slots.iter().enumerate() {
                let y = 150.0 + j as f32 * 54.0;
                geometry
                    .rows
                    .insert(slot.id, rect(x + 13.0, y, 200.0, 50.0));
            }
        }
        geometry
    }

    fn at(x: f32, y: f32) -> Point<Pixels> {
        point(px(x), px(y))
    }

    #[test]
    fn a_carried_chain_lands_in_the_gap_it_is_over() {
        let chains = [
            chain(1, "Vox", &[]),
            chain(2, "Keys", &[]),
            chain(3, "Main", &[]),
        ];
        let geometry = drawn(&chains);
        let carry = |id| drag::Carried::Chain {
            id: ChainId(id),
            name: String::new(),
        };
        // Main over the left half of Vox: to the front, the bar at the left
        // edge of what is seen, and the strips scroll back towards the start.
        let over = carry_over(&carry(3), &chains, &geometry, at(20.0, 300.0), false);
        assert_eq!(over.target, Some(drag::DropTarget::Chain { gap: 0 }));
        let bar = over.bar.unwrap();
        assert!(bar.vertical && !bar.refused);
        assert_eq!(bar.at, 2.0);
        assert_eq!((bar.from, bar.to), (0.0, 600.0));
        assert!(over.strip_speed > 0.0);
        // Vox over its own place: nowhere to go.
        let over = carry_over(&carry(1), &chains, &geometry, at(150.0, 300.0), false);
        assert_eq!(over.target, None);
        assert_eq!(over.bar, None);
        // Vox between Keys and Main.
        let over = carry_over(&carry(1), &chains, &geometry, at(400.0, 300.0), false);
        assert_eq!(over.target, Some(drag::DropTarget::Chain { gap: 2 }));
        assert_eq!(over.bar.unwrap().at, 464.0);
        // Out of sight of the strips: nothing.
        let over = carry_over(&carry(1), &chains, &geometry, at(400.0, 700.0), false);
        assert_eq!(over.target, None);
        // Before the strips have been drawn, nothing either.
        let over = carry_over(
            &carry(1),
            &chains,
            &drag::Geometry::default(),
            at(400.0, 300.0),
            false,
        );
        assert_eq!(over, CarryOver::default());
    }

    #[test]
    fn a_carried_plugin_lands_in_the_gap_of_the_list_it_is_over() {
        use olh_core::Widths;
        let mut keys = chain(2, "Keys", &[]);
        keys.slots = vec![slot(10, "Tone"), slot(11, "Ducker"), slot(12, "Trim")];
        let chains = [chain(1, "Vox", &[]), keys, chain(3, "Main", &[])];
        let geometry = drawn(&chains);
        let tone = drag::Carried::Plugin {
            slot: SlotId(10),
            name: "Tone".into(),
            widths: None,
            widens: None,
        };
        let keys_gap = |gap| {
            Some(drag::DropTarget::Plugin {
                chain: ChainId(2),
                gap,
            })
        };
        // Below the middle of the Ducker: between the Ducker and the Trim.
        let over = carry_over(&tone, &chains, &geometry, at(330.0, 240.0), false);
        assert_eq!(over.target, keys_gap(2));
        let bar = over.bar.unwrap();
        assert!(!bar.vertical && !bar.refused);
        assert_eq!(bar.at, 256.0);
        assert_eq!((bar.from, bar.to), (253.0, 441.0));
        // On the strip but not over its list: after the last plugin.
        let over = carry_over(&tone, &chains, &geometry, at(330.0, 520.0), false);
        assert_eq!(over.target, keys_gap(3));
        // Beside itself it would stay put; with Option a copy goes there.
        let over = carry_over(&tone, &chains, &geometry, at(330.0, 160.0), false);
        assert_eq!(over.target, None);
        let over = carry_over(&tone, &chains, &geometry, at(330.0, 160.0), true);
        assert_eq!(over.target, keys_gap(0));
        // Into an empty list: at its top.
        let over = carry_over(&tone, &chains, &geometry, at(560.0, 300.0), false);
        assert_eq!(over.bar.unwrap().at, 152.0);
        // Between the strips: nowhere.
        let over = carry_over(&tone, &chains, &geometry, at(230.0, 300.0), false);
        assert_eq!(over.target, None);
        // Held near the top of a list, the list scrolls.
        let over = carry_over(&tone, &chains, &geometry, at(330.0, 140.0), false);
        assert!(matches!(over.list_speed, Some((ChainId(2), s)) if s > 0.0));

        // A plugin that only runs mono, over a stereo chain: the bar is red,
        // and the ghost says why.
        let mono = drag::Carried::Plugin {
            slot: SlotId(99),
            name: "Gate".into(),
            widths: Some(Widths::of([1])),
            widens: Some(false),
        };
        let over = carry_over(&mono, &chains, &geometry, at(560.0, 300.0), false);
        assert!(over.bar.unwrap().refused);
        assert!(drop_refusal(&mono, over.target, &chains, false).is_some());
    }
}
