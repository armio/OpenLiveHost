//! The chain strips: the main working area.

use std::collections::BTreeMap;

use eframe::egui::{
    self, Align, Align2, Button, CornerRadius, FontId, Label, Layout, Margin, Rect, RichText,
    ScrollArea, Sense, Stroke, Ui,
};
use olh_core::layout::{Shape, SlotCaps};
use olh_core::{
    ControlTarget, HardwarePatch, PluginDescriptor, PluginFormat, SidechainPatch, SidechainSource,
};

use super::drag;
use super::kit::{self, Icon, Kind, Led, Pill};
use super::widgets::{self, GainModule, Power, GAIN_MODULE_HEIGHT};
use super::{
    channel_range_label, insert_refusal, latency_is_high, latency_text, new_plugin_caps,
    samples_text, shape_label, shape_refusal, sidechain_label, stereo_point_refusal, theme,
    width_label, Action, ChainView, HardwareView, MeterBars, PluginBars, Refusal, SlotView,
    UiState, HIGH_LATENCY_MS, MONO_IN_HINT, NEW_PLUGIN,
};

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
    let carried = drag::carried(ui.ctx());
    if carried.is_none() {
        state.drop_target = None;
    }
    ScrollArea::both()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = theme::GAP;
                let mut rects = Vec::with_capacity(chains.len());
                for (index, chain) in chains.iter().enumerate() {
                    rects.push(strip(
                        ui,
                        Strip {
                            chain,
                            chains,
                            index,
                            inner_height,
                        },
                        plugins,
                        hardware,
                        carried.as_ref(),
                        state,
                        actions,
                    ));
                }
                if let Some(carried) = &carried {
                    carry_over_strips(ui, carried, chains, &rects, state);
                }
            });
        });

    let Some(carried) = carried else {
        return;
    };
    // Escape puts it back where it was.
    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        egui::DragAndDrop::clear_payload(ui.ctx());
        state.drop_target = None;
        return;
    }
    let copying = copying(ui, &carried);
    let refusal = drop_refusal(&carried, state.drop_target, chains, copying);
    drag::ghost(
        ui.ctx(),
        carried.name(),
        copying,
        refusal.as_ref().map(|r| r.reason.as_str()),
    );
    if ui.input(|i| i.pointer.any_released()) {
        egui::DragAndDrop::clear_payload(ui.ctx());
        if let Some(target) = state.drop_target.take() {
            if let Some(action) = drop_action(&carried, target, chains, copying) {
                actions.push(action);
            }
        }
    }
}

/// While something is carried over the strips: where a chain would land,
/// and scrolling when it is held near either edge.
fn carry_over_strips(
    ui: &mut Ui,
    carried: &drag::Carried,
    chains: &[ChainView],
    rects: &[Rect],
    state: &mut UiState,
) {
    // A finger that has just been lifted has no position: keep the last
    // target, which is where it was let go.
    let Some(pointer) = ui.ctx().pointer_latest_pos() else {
        return;
    };
    let visible = ui.clip_rect();
    let edge = 48.0;
    if visible.y_range().contains(pointer.y) {
        let speed = if pointer.x < visible.left() + edge {
            12.0
        } else if pointer.x > visible.right() - edge {
            -12.0
        } else {
            0.0
        };
        if speed != 0.0 {
            ui.scroll_with_delta(egui::vec2(speed, 0.0));
            ui.ctx().request_repaint();
        }
    }
    let drag::Carried::Chain { id, .. } = carried else {
        return;
    };
    if !visible.contains(pointer) {
        state.drop_target = None;
        return;
    }
    let gap = drag::gap_for(rects.iter().map(|r| r.center().x), pointer.x);
    let from = chains.iter().position(|c| c.id == *id);
    if drag::landing(from, gap).is_none() {
        state.drop_target = None;
        return;
    }
    state.drop_target = Some(drag::DropTarget::Chain { gap });
    // The bar stands in the gap between two strips.
    let x = match (
        gap.checked_sub(1).and_then(|i| rects.get(i)),
        rects.get(gap),
    ) {
        (Some(before), Some(after)) => (before.right() + after.left()) / 2.0,
        (Some(before), None) => before.right() + theme::GAP / 2.0,
        (None, Some(after)) => after.left() - theme::GAP / 2.0,
        (None, None) => return,
    }
    // At either end, inside what can be seen.
    .clamp(visible.left() + 2.0, visible.right() - 2.0);
    let top = rects.iter().map(|r| r.top()).fold(f32::INFINITY, f32::min);
    let bottom = rects.iter().map(|r| r.bottom()).fold(0.0, f32::max);
    drag::paint_bar(ui, egui::pos2(x, top), egui::pos2(x, bottom), false);
}

/// Whether letting go copies rather than moves: a plugin carried with
/// Option (Alt) held.
fn copying(ui: &Ui, carried: &drag::Carried) -> bool {
    matches!(carried, drag::Carried::Plugin { .. }) && ui.input(|i| i.modifiers.alt)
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

fn empty(ui: &mut Ui, actions: &mut Vec<Action>) {
    ui.vertical_centered(|ui| {
        ui.add_space((ui.available_height() * 0.28).max(24.0));
        ui.label(kit::title("No chains yet"));
        ui.label(
            RichText::new(
                "A chain is a row of plugins with a gain at each end. Patch an \
                 input, add plugins, patch an output.",
            )
            .color(theme::INK_SOFT),
        );
        ui.add_space(8.0);
        // Centred as a pair.
        let width = 170.0 + 160.0 + ui.spacing().item_spacing.x;
        ui.allocate_ui_with_layout(
            egui::vec2(width, theme::TOUCH),
            Layout::left_to_right(Align::Center),
            |ui| {
                if Pill::new("Add stereo chain")
                    .kind(Kind::Signal)
                    .min_width(170.0)
                    .show(ui)
                    .clicked()
                {
                    actions.push(Action::AddChain(Shape::even(2)));
                }
                if Pill::new("Add mono chain")
                    .min_width(160.0)
                    .show(ui)
                    .clicked()
                {
                    actions.push(Action::AddChain(Shape::even(1)));
                }
            },
        );
    });
}

struct Strip<'a> {
    chain: &'a ChainView,
    /// Every chain, this one included: what a sidechain can be fed from.
    chains: &'a [ChainView],
    index: usize,
    inner_height: f32,
}

#[allow(clippy::too_many_arguments)]
fn strip(
    ui: &mut Ui,
    strip: Strip<'_>,
    plugins: &[PluginDescriptor],
    hardware: HardwareView,
    carried: Option<&drag::Carried>,
    state: &mut UiState,
    actions: &mut Vec<Action>,
) -> Rect {
    let chain = strip.chain;
    // Where each plugin row is, and the list they are in, for dropping a
    // plugin between them.
    let mut rows: Vec<Rect> = Vec::with_capacity(chain.slots.len());
    let mut list_rect = Rect::NOTHING;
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
                        ui.spacing_mut().item_spacing.y = SECTION_GAP;
                        header(ui, &strip, state, actions);
                        end_module(ui, End::Input, &strip, hardware, state, actions);

                        let list = list_height(strip.inner_height);
                        list_rect = ui
                            .allocate_ui(egui::vec2(STRIP_WIDTH, list), |ui| {
                                ScrollArea::vertical()
                                    .id_salt(("slots", chain.id))
                                    .min_scrolled_height(SLOT_HEIGHT)
                                    .auto_shrink([false, false])
                                    .show(ui, |ui| {
                                        ui.spacing_mut().item_spacing.y = SLOT_GAP;
                                        let meters = state.meters.get(&chain.id);
                                        let stereo_at = chain.stereo_index();
                                        for (slot_index, slot) in chain.slots.iter().enumerate() {
                                            if stereo_at == Some(slot_index) {
                                                stereo_rule(ui, false);
                                            }
                                            let bars = meters.and_then(|m| m.plugins.get(&slot.id));
                                            rows.push(slot_row(
                                                ui, &strip, slot, slot_index, bars, hardware,
                                                carried, actions,
                                            ));
                                        }
                                        if stereo_at == Some(chain.slots.len()) {
                                            stereo_rule(ui, true);
                                        }
                                        add_plugin(ui, chain, plugins, state, actions);
                                        if matches!(carried, Some(drag::Carried::Plugin { .. })) {
                                            scroll_near_ends(ui);
                                        }
                                    });
                            })
                            .response
                            .rect;
                        latency_total(ui, chain, hardware);

                        end_module(ui, End::Output, &strip, hardware, state, actions);
                        switches(ui, chain, actions);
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
    // Its colour: a band across the top of the card, inside its edge or
    // ring, following the rounded corners.
    if let Some(color) = chain.color {
        let edge = stroke.width;
        let inner = response.rect.shrink(edge);
        let band = Rect::from_min_max(
            inner.min,
            egui::pos2(inner.max.x, inner.min.y + theme::CHAIN_BAND),
        );
        ui.painter().with_clip_rect(band).rect_filled(
            inner,
            CornerRadius::same(theme::RADIUS_CARD.saturating_sub(edge.ceil() as u8)),
            theme::chain_color(color),
        );
    }
    // A click on the card itself, away from its controls, selects the chain.
    if response.clicked() {
        state.selected_chain = Some(chain.id);
    }
    match carried {
        Some(drag::Carried::Chain { id, .. }) if *id == chain.id => {
            drag::paint_lifted(ui, response.rect, f32::from(theme::RADIUS_CARD));
        }
        Some(carried @ drag::Carried::Plugin { .. }) => {
            carry_over_plugins(ui, chain, carried, (response.rect, list_rect), &rows, state);
        }
        _ => {}
    }
    response.rect
}

/// While a plugin is carried over a strip: where it would land among the
/// strip's plugins. Over the list, in the gap it is over; anywhere else on
/// the strip, after the last.
fn carry_over_plugins(
    ui: &Ui,
    chain: &ChainView,
    carried: &drag::Carried,
    (strip_rect, list_rect): (Rect, Rect),
    rows: &[Rect],
    state: &mut UiState,
) {
    let drag::Carried::Plugin { slot, .. } = carried else {
        return;
    };
    let slot = *slot;
    let Some(pointer) = ui.ctx().pointer_latest_pos() else {
        return;
    };
    let over_strip = strip_rect.contains(pointer) && ui.clip_rect().contains(pointer);
    let here = matches!(state.drop_target, Some(drag::DropTarget::Plugin { chain: c, .. }) if c == chain.id);
    if !over_strip {
        // Only the strip that set the target clears it.
        if here {
            state.drop_target = None;
        }
        return;
    }
    let gap = if list_rect.contains(pointer) {
        drag::gap_for(rows.iter().map(|r| r.center().y), pointer.y)
    } else {
        rows.len()
    };
    let from = chain.slots.iter().position(|s| s.id == slot);
    // Moved beside itself it would stay put; a copy can go there.
    let copying = ui.input(|i| i.modifiers.alt);
    if !copying && drag::landing(from, gap).is_none() {
        state.drop_target = None;
        return;
    }
    state.drop_target = Some(drag::DropTarget::Plugin {
        chain: chain.id,
        gap,
    });
    let refused = plugin_refusal(carried, chain, gap, copying).is_some();
    // The bar lies in the gap between two plugins, kept inside the list.
    let y = match (gap.checked_sub(1).and_then(|i| rows.get(i)), rows.get(gap)) {
        (Some(above), Some(below)) => (above.bottom() + below.top()) / 2.0,
        (Some(above), None) => above.bottom() + SLOT_GAP / 2.0,
        (None, Some(below)) => below.top() - SLOT_GAP / 2.0,
        (None, None) => list_rect.top() + SLOT_GAP / 2.0,
    }
    .clamp(list_rect.top() + 2.0, list_rect.bottom() - 2.0);
    let inset = 6.0;
    drag::paint_bar(
        ui,
        egui::pos2(list_rect.left() + inset, y),
        egui::pos2(list_rect.right() - inset, y),
        refused,
    );
}

/// Where a mono-in chain turns stereo: before a plugin, or after the last.
fn stereo_rule(ui: &mut Ui, at_output: bool) {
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
    kit::labeled_rule(ui, text).on_hover_text(hint);
}

/// Scroll a list while something is held near its top or bottom.
fn scroll_near_ends(ui: &mut Ui) {
    let Some(pointer) = ui.ctx().pointer_latest_pos() else {
        return;
    };
    let visible = ui.clip_rect();
    if !visible.x_range().contains(pointer.x) {
        return;
    }
    let edge = 28.0;
    let speed = if pointer.y < visible.top() + edge && pointer.y > visible.top() - edge {
        8.0
    } else if pointer.y > visible.bottom() - edge && pointer.y < visible.bottom() + edge {
        -8.0
    } else {
        return;
    };
    ui.scroll_with_delta(egui::vec2(0.0, speed));
    ui.ctx().request_repaint();
}

fn header(ui: &mut Ui, strip: &Strip<'_>, state: &mut UiState, actions: &mut Vec<Action>) {
    let chain = strip.chain;
    ui.allocate_ui_with_layout(
        egui::vec2(STRIP_WIDTH, HEADER_HEIGHT),
        Layout::right_to_left(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let more = kit::icon_button(ui, Icon::More, "Chain actions");
            kit::menu(&more, |ui| chain_menu(ui, strip, state, actions));

            let renaming = matches!(&state.renaming_chain, Some((id, _)) if *id == chain.id);
            if renaming {
                let mut finished = false;
                if let Some((_, text)) = state.renaming_chain.as_mut() {
                    let edit = ui.add(
                        kit::text_field(text, "Chain name")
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
                return;
            }

            // The name over a line of facts about the chain: also what the
            // chain is dragged by.
            let grip = ui
                .scope_builder(
                    egui::UiBuilder::new()
                        .id_salt(("chain-grip", chain.id))
                        .layout(Layout::top_down(Align::Min))
                        .sense(Sense::click_and_drag()),
                    |ui| {
                        ui.set_min_size(ui.available_size());
                        ui.spacing_mut().item_spacing.y = 0.0;
                        ui.add_space(3.0);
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
                        name.on_hover_text(
                            "Press to select · drag to move · Rename is in the menu",
                        );
                        facts(ui, chain, state);
                    },
                )
                .response;
            if grip.clicked() {
                state.selected_chain = Some(chain.id);
            }
            drag::pick_up(
                &grip,
                drag::Carried::Chain {
                    id: chain.id,
                    name: chain.name.clone(),
                },
            );
        },
    );
}

/// The line under a chain's name: its width, and what is unusual about it.
fn facts(ui: &mut Ui, chain: &ChainView, state: &UiState) {
    kit::text_row(ui, |ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        let faults = state.meters.get(&chain.id).map_or(0, |m| m.faults);
        if faults > 0 {
            // Trouble replaces the small print: it is what matters now.
            kit::led(ui, Led::Alert);
            ui.label(kit::caption("Plugin fault").color(theme::INK))
                .on_hover_text(format!(
                    "A plugin produced invalid audio {faults} times. The chain was \
                     silenced for those buffers instead of passing it on."
                ));
            return;
        }
        ui.label(kit::caption(shape_label(chain.shape())))
            .on_hover_text(if chain.shape().widens() {
                MONO_IN_HINT
            } else {
                ""
            });
        if chain.bypass {
            ui.label(kit::caption("·"));
            kit::led(ui, Led::Caution);
            ui.label(kit::caption("Bypassed").color(theme::INK))
                .on_hover_text("Every plugin of this chain is bypassed");
        }
        if chain.snapshot_safe {
            ui.label(kit::caption("· Safe").color(theme::INK_SOFT))
                .on_hover_text("Snapshots leave this chain and its plugins alone");
        }
    });
}

/// Under the plugin list: what the plugins in play add up to, right under
/// the column of their own figures.
fn latency_total(ui: &mut Ui, chain: &ChainView, hardware: HardwareView) {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(STRIP_WIDTH, TOTAL_HEIGHT), Sense::hover());
    let rate = hardware.sample_rate;
    let total = latency_text(chain.latency, rate);
    let late = latency_text(chain.timing.output, rate);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::Label,
            true,
            format!("Plugin latency {total}, {late} after the input"),
        )
    });
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        // A rule, as under a column of figures that is added up.
        painter.hline(
            egui::Rangef::new(rect.left() + LATENCY_INSET, rect.right() - LATENCY_INSET),
            rect.top(),
            Stroke::new(1.0, theme::HAIRLINE),
        );
        let caption = |y: f32, text: &str| {
            painter.text(
                egui::pos2(rect.left() + LATENCY_INSET, y),
                Align2::LEFT_CENTER,
                text,
                theme::semibold(theme::SIZE_CAPTION),
                theme::INK_FAINT,
            );
        };
        let first = rect.top() + 13.0;
        caption(first, "PLUGIN LATENCY");
        painter.text(
            egui::pos2(rect.right() - LATENCY_INSET, first),
            Align2::RIGHT_CENTER,
            total,
            theme::mono_medium(theme::SIZE_BODY),
            // 10 ms or more is worth a look: amber.
            if latency_is_high(chain.latency, rate) {
                theme::CAUTION
            } else if chain.latency == 0 {
                theme::INK_FAINT
            } else {
                theme::INK
            },
        );
        // How late the chain's output is after the hardware inputs: what
        // feeds it, any line-up delay at its input, and its own plugins.
        let second = rect.top() + 31.0;
        caption(second, "FROM THE INPUT");
        painter.text(
            egui::pos2(rect.right() - LATENCY_INSET, second),
            Align2::RIGHT_CENTER,
            late,
            theme::mono(theme::SIZE_SMALL),
            if chain.timing.output == 0 {
                theme::INK_FAINT
            } else {
                theme::INK_SOFT
            },
        );
    }
    response.on_hover_ui(|ui| {
        kit::tooltip_spacing(ui);
        ui.label(kit::strong("Latency"));
        ui.label(format!(
            "The plugins on this chain add {} ({}). A bypassed plugin keeps its \
             latency, so bypassing never shifts the timing.",
            latency_text(chain.latency, rate),
            samples_text(chain.latency)
        ));
        if latency_is_high(chain.latency, rate) {
            kit::text_row(ui, |ui| {
                kit::led(ui, Led::Caution);
                ui.label(format!(
                    "{HIGH_LATENCY_MS:.0} ms or more: someone singing or playing through \
                     this chain can feel it. Look for a plugin with a lot of latency \
                     (a linear-phase or look-ahead mode)."
                ));
            });
        }
        ui.label(format!(
            "Its output is {} after the hardware inputs: what feeds it, then its \
             own plugins.",
            latency_text(chain.timing.output, rate)
        ));
        if chain.input_delay > 0 {
            ui.label(format!(
                "Lined up at its input: signals that arrive early are held back by up \
                 to {} so they meet the latest together.",
                latency_text(chain.input_delay, rate)
            ));
        }
        for (into, delay) in &chain.delayed_into {
            ui.label(format!(
                "Held back {} on its way into {into}, to meet the others there.",
                latency_text(*delay, rate)
            ));
        }
        if hardware.round_trip_ms > 0.0 && rate > 0.0 {
            let after = f64::from(chain.timing.output) / rate * 1000.0;
            ui.label(format!(
                "From the microphone to the speaker: {:.2} ms. The interface's input \
                 takes {:.2}, the chains up to here {:.2}, its output {:.2}.",
                hardware.input_ms + after + hardware.output_ms,
                hardware.input_ms,
                after,
                hardware.output_ms
            ));
        }
    });
}

fn chain_menu(ui: &mut Ui, strip: &Strip<'_>, state: &mut UiState, actions: &mut Vec<Action>) {
    let chain = strip.chain;
    if ui.button("Rename").clicked() {
        state.renaming_chain = Some((chain.id, chain.name.clone()));
        ui.close();
    }
    if ui
        .button("Duplicate")
        .on_hover_text(
            "A copy right after it: the same plugins and settings, fed from and playing \
             to the same places. It starts muted, so nothing changes until you unmute it.",
        )
        .clicked()
    {
        actions.push(Action::DuplicateChain(chain.id));
        ui.close();
    }
    ui.menu_button("Colour", |ui| {
        kit::menu_spacing(ui);
        for color in olh_core::ChainColor::ALL {
            let chosen = chain.color == Some(color);
            if kit::swatch_choice(ui, chosen, Some(theme::chain_color(color)), color.label())
                .clicked()
            {
                actions.push(Action::SetChainColor(chain.id, Some(color)));
                ui.close();
            }
        }
        if kit::swatch_choice(ui, chain.color.is_none(), None, "No colour").clicked() {
            actions.push(Action::SetChainColor(chain.id, None));
            ui.close();
        }
    });
    ui.menu_button("Width", |ui| {
        kit::menu_spacing(ui);
        for shape in [
            Shape::even(1),
            Shape::even(2),
            Shape::mono_in(2),
            Shape::even(4),
            Shape::even(6),
            Shape::even(8),
        ] {
            // A shape one of its plugins cannot run in is not offered.
            let current = chain.shape() == shape;
            let refusal = (!current).then(|| shape_refusal(chain, shape)).flatten();
            let label = if shape.widens() {
                "MONO IN, STEREO OUT".to_string()
            } else {
                width_label(shape.output)
            };
            let choice = ui
                .add_enabled(refusal.is_none(), egui::Button::selectable(current, label))
                .on_disabled_hover_text(refusal.unwrap_or_default());
            let choice = if shape.widens() {
                choice.on_hover_text(MONO_IN_HINT)
            } else {
                choice
            };
            if choice.clicked() {
                actions.push(Action::SetChainShape(chain.id, shape));
                ui.close();
            }
        }
    });
    if chain.shape().widens() && chain.stereo_from.is_some() {
        let refusal = stereo_point_refusal(chain, None);
        let at_output = ui
            .add_enabled(refusal.is_none(), Button::new("Stereo at the output"))
            .on_hover_text("Every plugin runs mono; the signal turns stereo after the last one")
            .on_disabled_hover_text(refusal.unwrap_or_default());
        if at_output.clicked() {
            actions.push(Action::SetStereoFrom(chain.id, None));
            ui.close();
        }
    }
    ui.separator();
    if ui
        .add_enabled(strip.index > 0, Button::new("Move left"))
        .clicked()
    {
        actions.push(Action::MoveChain(chain.id, -1));
        ui.close();
    }
    if ui
        .add_enabled(
            strip.index + 1 < strip.chains.len(),
            Button::new("Move right"),
        )
        .clicked()
    {
        actions.push(Action::MoveChain(chain.id, 1));
        ui.close();
    }
    ui.separator();
    let mut bypassed = chain.bypass;
    if kit::check(ui, &mut bypassed, "Bypass chain")
        .on_hover_text("Bypass every plugin of this chain; the gains and the mute still apply")
        .changed()
    {
        actions.push(Action::SetChainBypass(chain.id, bypassed));
    }
    let mut safe = chain.snapshot_safe;
    if kit::check(ui, &mut safe, "Snapshot safe")
        .on_hover_text("Snapshots leave this chain and its plugins alone")
        .changed()
    {
        actions.push(Action::SetChainSafe(chain.id, safe));
    }
    let plays_midi = chain.slots.iter().any(|s| s.takes_midi);
    if plays_midi {
        let mut muted = chain.midi_mute;
        if kit::check(ui, &mut muted, "MIDI mute")
            .on_hover_text(
                "MIDI routes start no new notes on this chain's plugins; notes already \
                 sounding ring on until their keys are let go",
            )
            .changed()
        {
            actions.push(Action::SetChainMidiMute(chain.id, muted));
        }
    }
    ui.menu_button("MIDI learn", |ui| {
        kit::menu_spacing(ui);
        for (label, target) in [
            (
                "Input gain",
                ControlTarget::ChainInputGain { chain: chain.id },
            ),
            (
                "Output gain",
                ControlTarget::ChainOutputGain { chain: chain.id },
            ),
            ("Bypass", ControlTarget::ChainBypass { chain: chain.id }),
            ("Mute", ControlTarget::ChainMute { chain: chain.id }),
            (
                "MIDI mute",
                ControlTarget::ChainMidiMute { chain: chain.id },
            ),
        ] {
            if label == "MIDI mute" && !plays_midi {
                continue;
            }
            if ui.button(label).clicked() {
                actions.push(Action::Learn(target));
                ui.close();
            }
        }
    });
    ui.separator();
    // Red is a light and a fill here, never a word: the ellipsis says a
    // question follows.
    if ui.button("Remove chain…").clicked() {
        actions.push(Action::RemoveChain(chain.id));
        ui.close();
    }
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

/// The part of a chain's input menu that feeds it from other chains: each
/// one ticked on or off, so several can feed it (a bus). A chain this one
/// already feeds is shown, greyed: feeding it back would make a loop.
fn feed_menu(ui: &mut Ui, chain: &ChainView, chains: &[ChainView], actions: &mut Vec<Action>) {
    let others: Vec<&ChainView> = chains.iter().filter(|c| c.id != chain.id).collect();
    if others.is_empty() {
        return;
    }
    ui.separator();
    ui.label(kit::caption("From another chain"));
    for other in others {
        let fed = chain.fed_by.contains(&other.id);
        let possible = fed || chain.key_sources.contains(&other.id);
        let mut on = fed;
        let response = ui
            .add_enabled_ui(possible, |ui| kit::check(ui, &mut on, &other.name))
            .inner;
        let response = if possible {
            response.on_hover_text(format!("Feed {} from {}", chain.name, other.name))
        } else {
            response.on_disabled_hover_text(format!(
                "{} is fed from {}: feeding it back would make a loop",
                other.name, chain.name
            ))
        };
        if response.changed() {
            actions.push(Action::SetChainFeed(chain.id, other.id, on));
        }
    }
}

/// The patch, gain and meter at one end of a chain.
fn end_module(
    ui: &mut Ui,
    end: End,
    strip: &Strip<'_>,
    hardware: HardwareView,
    state: &UiState,
    actions: &mut Vec<Action>,
) {
    let chain = strip.chain;
    let meters = state.meters.get(&chain.id);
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
    ui.push_id((label, chain.id), |ui| {
        let response = widgets::gain_module(
            ui,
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
        );
        if let Some(db) = response.gain {
            actions.push(match end {
                End::Input => Action::SetInputGain(chain.id, db),
                End::Output => Action::SetOutputGain(chain.id, db),
            });
        }
        if response.learn {
            actions.push(Action::Learn(match end {
                End::Input => ControlTarget::ChainInputGain { chain: chain.id },
                End::Output => ControlTarget::ChainOutputGain { chain: chain.id },
            }));
        }
        kit::menu(&response.patch, |ui| {
            if let Some(first) = patch_menu(ui, end, patch, hardware_channels, channels) {
                actions.push(match end {
                    End::Input => Action::SetChainInput(chain.id, first),
                    End::Output => Action::SetChainOutput(chain.id, first),
                });
                ui.close();
            }
            if end == End::Input {
                feed_menu(ui, chain, strip.chains, actions);
            }
        });
        response.patch.on_hover_text(match (end, patch) {
            (_, HardwarePatch::Custom) => "Patched in the routing matrix (Setup → Routing matrix)",
            (End::Input, _) => "What this chain listens to: hardware inputs, other chains, or both",
            (End::Output, _) => "Hardware output this chain plays to",
        });
    });
}

/// The list that patches a chain 1:1 to consecutive hardware channels.
/// Returns `Some(new_first_channel)` when something was picked.
fn patch_menu(
    ui: &mut Ui,
    end: End,
    current: HardwarePatch,
    hardware_channels: usize,
    chain_channels: usize,
) -> Option<Option<u32>> {
    let mut picked = None;
    ui.set_min_width(180.0);
    ui.label(kit::caption(match end {
        End::Input => "Hardware input",
        End::Output => "Hardware output",
    }));
    if ui
        .selectable_label(current == HardwarePatch::None, "Not connected")
        .clicked()
    {
        picked = Some(None);
    }
    ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
        let mut first = 0;
        while first + chain_channels <= hardware_channels {
            let selected = current == HardwarePatch::Consecutive(first as u32);
            let label = channel_range_label(first as u32, chain_channels);
            if ui.selectable_label(selected, label).clicked() {
                picked = Some(Some(first as u32));
            }
            first += chain_channels;
        }
    });
    if hardware_channels < chain_channels {
        ui.label(kit::hint("The device has too few channels"));
    }
    if current == HardwarePatch::Custom {
        ui.label(kit::hint("Set in the routing matrix"));
    }
    picked
}

/// The chain's two switches, side by side at the foot of the strip, each
/// half its width: the bypass, amber while engaged, and the mute, red.
fn switches(ui: &mut Ui, chain: &ChainView, actions: &mut Vec<Action>) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme::TOUCH_GAP;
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
                "Bypass every plugin of this chain. The gains and the mute still apply, \
                 and each plugin keeps its own bypass for when the chain is put back in.",
            )
        };
        let bypass = Pill::new(label)
            .kind(kind)
            .min_width(width)
            .show(ui)
            .on_hover_text(hint);
        if bypass.clicked() {
            actions.push(Action::SetChainBypass(chain.id, !chain.bypass));
        }

        let (label, kind, hint) = if chain.mute {
            ("Muted", Kind::Alert, "Muted — press to unmute")
        } else {
            ("Mute", Kind::Glass, "Press to mute this chain")
        };
        let mute = Pill::new(label)
            .kind(kind)
            .min_width(width)
            .show(ui)
            .on_hover_text(hint);
        if mute.clicked() {
            actions.push(Action::SetMute(chain.id, !chain.mute));
        }
    });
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

#[allow(clippy::too_many_arguments)]
fn slot_row(
    ui: &mut Ui,
    strip: &Strip<'_>,
    slot: &SlotView,
    index: usize,
    bars: Option<&PluginBars>,
    hardware: HardwareView,
    carried: Option<&drag::Carried>,
    actions: &mut Vec<Action>,
) -> Rect {
    let state = SlotState::of(slot);
    let out_of_play = state != SlotState::Active;
    let stroke = if slot.error.is_some() {
        Stroke::new(1.0, theme::ALERT)
    } else if slot.editor_open {
        Stroke::new(1.5, theme::RING_LOUD)
    } else {
        Stroke::new(1.0, theme::TILE_EDGE)
    };
    let key = sidechain_label(slot.sidechain, slot.sidechain_inputs, strip.chains);
    let row = kit::tile_frame(out_of_play)
        .stroke(stroke)
        .inner_margin(Margin::ZERO)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let width = ui.available_width();
            if let Some((texture, size)) = slot.thumbnail {
                let band = thumbnail_band(ui, slot, texture, size, out_of_play);
                if band.clicked() {
                    actions.push(Action::OpenEditor(slot.id));
                }
                drag::pick_up(
                    &band,
                    drag::Carried::Plugin {
                        slot: slot.id,
                        name: slot.name.clone(),
                        widths: slot.widths,
                        widens: slot.widens,
                    },
                );
            }
            ui.allocate_ui_with_layout(
                egui::vec2(width, SLOT_HEIGHT),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    let power = widgets::power_button(
                        ui,
                        state.power(),
                        state.hint(),
                        state.bypass_switchable(),
                    );
                    if power.clicked() {
                        if let Some(action) = state.power_action(slot) {
                            actions.push(action);
                        }
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let more = kit::icon_button(ui, Icon::More, "Plugin actions");
                        kit::menu(&more, |ui| {
                            slot_menu(ui, strip, slot, index, hardware, actions)
                        });
                        let second = match state.word() {
                            Some(word) => Second::State(word),
                            None if slot.mute => Second::State("Muted"),
                            // An instrument without a route is silent.
                            None if slot.is_instrument
                                && slot.takes_midi
                                && slot.midi_routes == 0 =>
                            {
                                Second::State("No MIDI route")
                            }
                            None if slot.takes_midi && slot.midi_muted => {
                                Second::State("MIDI muted")
                            }
                            None => key.as_deref().map_or(Second::None, Second::Key),
                        };
                        let name = slot_name(ui, slot, second, key.as_deref(), out_of_play);
                        if name.clicked() {
                            actions.push(Action::OpenEditor(slot.id));
                        }
                        drag::pick_up(
                            &name,
                            drag::Carried::Plugin {
                                slot: slot.id,
                                name: slot.name.clone(),
                                widths: slot.widths,
                                widens: slot.widens,
                            },
                        );
                    });
                },
            );
            slot_meters(ui, slot, state, bars, hardware);
            ui.add_space(SLOT_PAD);
        })
        .response;
    if matches!(carried, Some(drag::Carried::Plugin { slot: s, .. }) if *s == slot.id) {
        drag::paint_lifted(ui, row.rect, f32::from(theme::RADIUS_ROW));
    }
    row.rect
}

/// A picture of a plugin's editor across the top of its row: the top of
/// the editor, where its name and maker usually are. Pressed, it opens the
/// editor; dragged, it moves the plugin, as the name does.
fn thumbnail_band(
    ui: &mut Ui,
    slot: &SlotView,
    texture: egui::TextureId,
    size: egui::Vec2,
    out_of_play: bool,
) -> egui::Response {
    let width = ui.available_width();
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(width, THUMBNAIL_HEIGHT), Sense::click_and_drag());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::Button,
            true,
            format!("Picture of the editor of {}: open the editor", slot.name),
        )
    });
    if ui.is_rect_visible(rect) {
        let radius = theme::RADIUS_ROW;
        let corners = CornerRadius {
            nw: radius,
            ne: radius,
            sw: 0,
            se: 0,
        };
        // Out of play, it fades with the row.
        let tint = if out_of_play {
            egui::Color32::from_gray(96)
        } else if response.is_pointer_button_down_on() && !response.dragged() {
            egui::Color32::from_gray(200)
        } else {
            egui::Color32::WHITE
        };
        egui::Image::from_texture(egui::load::SizedTexture::new(texture, size))
            .uv(crate::thumbnails::band_uv(size, rect.size()))
            .corner_radius(corners)
            .tint(tint)
            .paint_at(ui, rect);
        if response.hovered() {
            ui.painter().rect_stroke(
                rect.shrink(0.5),
                corners,
                Stroke::new(1.0, theme::RING),
                egui::StrokeKind::Inside,
            );
        }
    }
    kit::focus_ring(ui, &response, f32::from(theme::RADIUS_ROW));
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_ui(|ui| {
            kit::tooltip_spacing(ui);
            ui.label(kit::strong(&slot.name));
            // The whole picture, as big as a tooltip allows.
            let scale = (320.0 / size.x).min(240.0 / size.y).min(1.0);
            ui.add(
                egui::Image::from_texture(egui::load::SizedTexture::new(texture, size * scale))
                    .corner_radius(6),
            );
            ui.label(kit::hint("Press to open the editor · drag to move"));
        })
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

/// The name of a plugin, as the button that opens its editor, over a word
/// about its state or the source of its sidechain.
fn slot_name(
    ui: &mut Ui,
    slot: &SlotView,
    second: Second<'_>,
    key: Option<&str>,
    out_of_play: bool,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::Button,
            true,
            format!("Open the editor of {}", slot.name),
        )
    });
    if ui.is_rect_visible(rect) {
        let color = if response.hovered() {
            theme::INK
        } else if out_of_play {
            theme::INK_QUIET
        } else {
            theme::INK_BODY
        };
        let painter = ui.painter();
        if response.is_pointer_button_down_on() && !response.dragged() {
            painter.rect_filled(rect, 6.0, theme::TILE_PRESS);
        }
        let width = rect.width() - 2.0;
        let name = kit::truncated(
            painter,
            &slot.name,
            FontId::proportional(theme::SIZE_BODY),
            color,
            width,
        );
        if matches!(second, Second::None) {
            painter.galley(
                egui::pos2(rect.left(), rect.center().y - name.size().y / 2.0),
                name,
                color,
            );
        } else {
            painter.galley(
                egui::pos2(rect.left(), rect.center().y - name.size().y + 1.0),
                name,
                color,
            );
            let y = rect.center().y + 10.0;
            let (indent, text, text_color) = match second {
                Second::Key(key) => {
                    kit::paint_icon(
                        painter,
                        egui::pos2(rect.left() + 6.0, y - 2.0),
                        Icon::Sidechain,
                        theme::INK_FAINT,
                    );
                    (18.0, key, theme::INK_SOFT)
                }
                // A state is a word in ink: the power button carries the
                // colour.
                Second::State(word) => (0.0, word, theme::INK),
                Second::None => (0.0, "", theme::INK_SOFT),
            };
            let line = kit::truncated(
                painter,
                text,
                FontId::proportional(theme::SIZE_SMALL),
                text_color,
                width - indent,
            );
            painter.galley(
                egui::pos2(rect.left() + indent, y - line.size().y / 2.0),
                line,
                text_color,
            );
        }
    }
    kit::focus_ring(ui, &response, 6.0);
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_ui(|ui| {
            kit::tooltip_spacing(ui);
            ui.label(kit::strong(&slot.name));
            let vendor = if slot.vendor.is_empty() {
                String::new()
            } else {
                format!("{} · ", slot.vendor)
            };
            ui.label(format!("{vendor}{}", slot.format.label()));
            if let Some(key) = key {
                ui.label(format!("Sidechain from {key}"));
            } else if slot.sidechain_inputs > 0 {
                ui.label("Sidechain not connected: it listens to its own chain");
            }
            if slot.name != slot.plugin {
                ui.label(format!("{} · named “{}”", slot.plugin, slot.name));
            }
            if slot.snapshot_safe {
                ui.label("Snapshot safe");
            }
            if let Some((_, name)) = slot
                .active_snapshot
                .and_then(|id| slot.snapshots.iter().find(|(s, _)| *s == id))
            {
                ui.label(format!("Plugin snapshot: {name}"));
            }
            if let Some(error) = &slot.error {
                kit::text_row(ui, |ui| {
                    kit::led(ui, Led::Alert);
                    ui.label(kit::strong(error));
                });
            }
            ui.label(kit::hint("Press to open the editor · drag to move"));
        })
}

/// Under a plugin's name: the level going into it and coming out of it, and
/// the latency it adds to the chain.
fn slot_meters(
    ui: &mut Ui,
    slot: &SlotView,
    state: SlotState,
    bars: Option<&PluginBars>,
    hardware: HardwareView,
) {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, SLOT_METERS), Sense::hover());
    let latency = latency_text(slot.latency, hardware.sample_rate);
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let bars_left = rect.left() + theme::TOUCH;
        let latency_right = rect.right() - LATENCY_INSET;
        let bars_right = latency_right - LATENCY_WIDTH - 8.0;
        let rows = [
            ("IN", rect.top() + 5.0, bars.map(|b| &b.input)),
            ("OUT", rect.top() + 17.0, bars.map(|b| &b.output)),
        ];
        for (caption, y, levels) in rows {
            painter.text(
                egui::pos2(bars_left - 6.0, y),
                Align2::RIGHT_CENTER,
                caption,
                theme::semibold(theme::SIZE_CAPTION),
                theme::INK_FAINT,
            );
            let meter = Rect::from_min_max(
                egui::pos2(bars_left, y - 3.0),
                egui::pos2(bars_right, y + 3.0),
            );
            let (level, hold) = levels.map_or((Vec::new(), Vec::new()), |bars| {
                (
                    widgets::plugin_meter_levels(&bars.level),
                    widgets::plugin_meter_levels(&bars.hold),
                )
            });
            let channels = if slot.channels > 2 { 1 } else { slot.channels };
            widgets::meter_bars(painter, meter, channels, &level, &hold);
        }

        // The latency: faint when it is nothing, struck through when the
        // plugin is not running and so adds nothing. Bypassed, it still
        // counts: bypass keeps it.
        let counted = state.adds_latency();
        let color = if slot.latency > 0 && counted {
            theme::INK
        } else {
            theme::INK_FAINT
        };
        let figure = painter.layout_no_wrap(latency, theme::mono(theme::SIZE_SMALL), color);
        let size = figure.size();
        let pos = egui::pos2(latency_right - size.x, rect.center().y - size.y / 2.0);
        let figure_rect = Rect::from_min_size(pos, size);
        painter.galley(pos, figure, color);
        if slot.latency > 0 && !counted {
            painter.hline(
                figure_rect.x_range(),
                figure_rect.center().y,
                Stroke::new(1.0, theme::INK_FAINT),
            );
        }
    }
    response.on_hover_ui(|ui| {
        kit::tooltip_spacing(ui);
        ui.label(kit::strong(&slot.name));
        ui.label("IN is the level going into the plugin, OUT the level it hands on.");
        if slot.channels > 2 {
            ui.label(kit::hint(
                "On a chain this wide, each shows its loudest channel.",
            ));
        }
        let latency = latency_text(slot.latency, hardware.sample_rate);
        let samples = samples_text(slot.latency);
        ui.label(match (slot.latency, state.adds_latency()) {
            (0, _) => "It adds no latency.".to_string(),
            (_, true) if slot.bypass || slot.chain_bypass => format!(
                "It adds {latency} ({samples}) of latency to the chain, bypassed too: \
                 what it passes on is delayed by as much, so the timing never jumps."
            ),
            (_, true) => format!("It adds {latency} ({samples}) of latency to the chain."),
            (_, false) => format!(
                "It would add {latency} ({samples}); while it is not running it adds \
                 nothing."
            ),
        });
    });
}

fn slot_menu(
    ui: &mut Ui,
    strip: &Strip<'_>,
    slot: &SlotView,
    index: usize,
    hardware: HardwareView,
    actions: &mut Vec<Action>,
) {
    let chain = strip.chain;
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
    if crate::editor_window::EditorWindows::supported() && slot.format != PluginFormat::Builtin {
        ui.menu_button("Thumbnail", |ui| {
            kit::menu_spacing(ui);
            if ui
                .add_enabled(slot.native_editor, Button::new("Take a new picture"))
                .on_hover_text("Of the editor as it is now; every copy of the plugin shows it")
                .on_disabled_hover_text(
                    "Open the editor first: the picture is of its window. One is taken \
                     when it opens, and again every 20 seconds while it stays open.",
                )
                .clicked()
            {
                actions.push(Action::TakeThumbnail(slot.id));
                ui.close();
            }
            if ui
                .add_enabled(slot.thumbnail.is_some(), Button::new("Remove the picture"))
                .on_hover_text("Until the editor is opened again")
                .clicked()
            {
                actions.push(Action::RemoveThumbnail(slot.id));
                ui.close();
            }
        });
    }
    let mut bypassed = slot.bypass;
    if ui
        .add_enabled_ui(slot.loaded && !slot.chain_bypass, |ui| {
            kit::check(ui, &mut bypassed, "Bypass")
        })
        .inner
        .on_hover_text("Pass the signal around the plugin; its power button does the same")
        .on_disabled_hover_text("The whole chain is bypassed; its own bypass applies again when the chain is put back in")
        .changed()
    {
        actions.push(Action::SetBypass(slot.id, bypassed));
    }
    let mut on = !slot.off;
    if kit::check(ui, &mut on, "Processing on")
        .on_hover_text(
            "Off, it is taken out of the signal path and stops using the processor; the \
             signal passes on unchanged. It takes a moment to start again.",
        )
        .changed()
    {
        actions.push(Action::SetPluginOff(slot.id, !on));
    }
    let mut muted = slot.mute;
    if kit::check(ui, &mut muted, "Mute")
        .on_hover_text("Silence what it hands on; it keeps running")
        .changed()
    {
        actions.push(Action::SetPluginMute(slot.id, muted));
    }
    if chain.shape().widens() {
        let here = chain.stereo_from == Some(slot.id);
        let refusal = (!here)
            .then(|| stereo_point_refusal(chain, Some(slot.id)))
            .flatten();
        let choice = ui
            .add_enabled(
                refusal.is_none(),
                Button::selectable(here, "Stereo from here"),
            )
            .on_hover_text(
                "Turn the chain stereo at this plugin: those above run mono, this one and \
                 those below stereo",
            )
            .on_disabled_hover_text(refusal.unwrap_or_default());
        if choice.clicked() {
            if !here {
                actions.push(Action::SetStereoFrom(chain.id, Some(slot.id)));
            }
            ui.close();
        }
    }
    if slot.sidechain_inputs > 0 {
        ui.menu_button("Sidechain", |ui| {
            kit::menu_spacing(ui);
            sidechain_menu(ui, strip, slot, hardware, actions);
        });
    } else {
        ui.add_enabled(false, Button::new("Sidechain"))
            .on_disabled_hover_text("This plugin has no sidechain input");
    }
    if slot.takes_midi {
        super::midi::plugin_midi_menu(ui, slot, actions);
    }
    ui.separator();
    ui.menu_button("Snapshots", |ui| {
        kit::menu_spacing(ui);
        super::plugin_tools::snapshots_menu(ui, slot, actions);
    });
    if let Some(presets) = &slot.presets {
        ui.menu_button("Presets", |ui| {
            kit::menu_spacing(ui);
            super::plugin_tools::presets_menu(ui, slot, presets, actions);
        });
    }
    ui.menu_button("Settings", |ui| {
        kit::menu_spacing(ui);
        super::plugin_tools::settings_menu(ui, slot, strip.chains, actions);
    });
    if ui.button("Rename…").clicked() {
        actions.push(Action::StartRenamingPlugin(slot.id, slot.name.clone()));
        ui.close();
    }
    if ui
        .button("Replace…")
        .on_hover_text("Put another plugin in its place")
        .clicked()
    {
        actions.push(Action::StartReplacingPlugin(slot.id));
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
    if ui
        .add_enabled(slot.loaded, Button::new("Duplicate"))
        .on_hover_text("A copy right after it, with the same settings (Option-drag copies too)")
        .clicked()
    {
        actions.push(Action::CopyPlugin(slot.id, chain.id, index + 1));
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
    ui.menu_button("MIDI learn", |ui| {
        kit::menu_spacing(ui);
        for (label, target) in [
            ("Bypass", ControlTarget::SlotBypass { slot: slot.id }),
            (
                "Processing on/off",
                ControlTarget::SlotOff { slot: slot.id },
            ),
            ("Mute", ControlTarget::SlotMute { slot: slot.id }),
        ] {
            if ui.button(label).clicked() {
                actions.push(Action::Learn(target));
                ui.close();
            }
        }
    });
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

fn sidechain_menu(
    ui: &mut Ui,
    strip: &Strip<'_>,
    slot: &SlotView,
    hardware: HardwareView,
    actions: &mut Vec<Action>,
) {
    ui.set_min_width(200.0);
    let mut pick = |ui: &mut Ui, source: Option<SidechainSource>| {
        actions.push(Action::SetSidechain(slot.id, source));
        ui.close();
    };
    if ui
        .selectable_label(slot.sidechain == SidechainPatch::None, "Not connected")
        .on_hover_text("The plugin listens to its own chain")
        .clicked()
    {
        pick(ui, None);
    }
    let choices = key_choices(
        strip.chain,
        strip.chains,
        slot.sidechain_inputs,
        hardware.inputs,
    );
    ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
        let mut heading = "";
        for choice in &choices {
            let group = match choice.source {
                SidechainSource::Chain(_) => "From a chain",
                SidechainSource::Hardware(_) => "From the hardware",
            };
            if group != heading {
                heading = group;
                ui.add_space(4.0);
                ui.label(kit::caption(group));
            }
            let selected = slot.sidechain == SidechainPatch::From(choice.source);
            let row = ui.add_enabled(
                choice.refused.is_none(),
                Button::selectable(selected, &choice.label),
            );
            let clicked = row.clicked();
            if let Some(reason) = &choice.refused {
                row.on_disabled_hover_text(reason);
            }
            if clicked {
                pick(ui, Some(choice.source));
            }
        }
    });
    if choices.is_empty() {
        ui.label(kit::hint(
            "Nothing to key from yet: add another chain or connect an audio device.",
        ));
    }
    if slot.sidechain == SidechainPatch::Custom {
        ui.label(kit::hint("Set in the routing matrix"));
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
        egui::vec2(ui.available_width(), SLOT_HEIGHT),
        Sense::click(),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Add plugin"));
    let popup_id = egui::Popup::default_response_id(&response);
    let open = egui::Popup::is_id_open(ui.ctx(), popup_id);
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let lifted = response.hovered() || open;
        if response.is_pointer_button_down_on() {
            painter.rect_filled(
                rect,
                CornerRadius::same(theme::RADIUS_ROW),
                theme::ROW_HOVER,
            );
        } else if lifted {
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
        // The plus sits where a plugin's light does, the words where its
        // name does.
        kit::paint_icon(
            painter,
            egui::pos2(rect.left() + theme::TOUCH / 2.0, rect.center().y),
            Icon::Plus,
            color,
        );
        painter.text(
            egui::pos2(rect.left() + theme::TOUCH, rect.center().y),
            Align2::LEFT_CENTER,
            "Add plugin",
            FontId::proportional(theme::SIZE_BODY),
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
        .width(280.0)
        .show(|ui| {
            ui.set_width(280.0);
            let search = kit::search_field(ui, &mut state.add_plugin_filter, "Search plugins");
            if std::mem::take(&mut state.focus_add_plugin) {
                search.request_focus();
            }
            ui.add_space(2.0);
            let groups = grouped(plugins, None, &state.add_plugin_filter);
            ScrollArea::vertical()
                .max_height(340.0)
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
                            // A plugin that cannot go at the end of this
                            // chain is shown, greyed, with what it takes.
                            let refusal = insert_refusal(chain, &new_plugin_caps(plugin), None);
                            let row = ui
                                .add_enabled(
                                    refusal.is_none(),
                                    Button::new(&plugin.name)
                                        .frame_when_inactive(false)
                                        .right_text(kit::hint(
                                            refusal
                                                .as_ref()
                                                .map_or(plugin.format.label(), |r| &r.label),
                                        ))
                                        .min_size(egui::vec2(ui.available_width(), theme::TOUCH)),
                                )
                                .on_disabled_hover_text(
                                    refusal.map(|r| r.reason).unwrap_or_default(),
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
