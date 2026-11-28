//! The plugin browser.

use std::rc::Rc;

use olh_core::layout::{self, Shape, SlotCaps};
use olh_core::{ChainId, PluginDescriptor, PluginFormat, SlotId, Widths};

use super::chains::grouped;
use super::kit::{self, Glyph, Kind, Pill};
use super::snapshots::{card_heading, hinted_item, menu_note, one_line, pill_input};
use super::{theme, Action, ChainView, UiState};

use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, uniform_list, Anchor, AnyElement, Entity, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, UniformList,
    UniformListScrollHandle,
};

use crate::ui::act::{Act, Frame};

const RESCAN_HINT: &str = "Look for newly installed plugins. Each new plugin is loaded once, in a \
                           separate process, to see what it contains. That can take a while; \
                           the show carries on meanwhile.";

/// The height of a line of the list (a vendor or a plugin) and the gap
/// under it: the list only builds the lines in view, which all have it.
const LINE: f32 = theme::ROW_HEIGHT;
const LINE_GAP: f32 = 2.0;

/// The plugin list: a search field, a choice of format, and the plugins by
/// vendor, each with the button that adds it.
pub fn browser_panel(
    plugins: &[PluginDescriptor],
    chains: &[ChainView],
    state: &mut UiState,
    f: &mut Frame,
) -> AnyElement {
    let count = plugins.len().to_string();
    let rescanning = state.rescan.is_some();
    let menu_act = f.act.clone();
    let menu = kit::IconButton::new("plugin-list-menu", Glyph::More, "Plugin list actions")
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
            menu.item(
                hinted_item(
                    "Rescan",
                    if rescanning {
                        "A rescan is running"
                    } else {
                        RESCAN_HINT
                    },
                )
                .disabled(rescanning)
                .on_click(menu_act.click(|| Action::RescanPlugins)),
            )
            .item(
                hinted_item("Hide plugin list", "Bring it back from the Setup menu")
                    .on_click(menu_act.click_with(|state, _| state.show_browser = false)),
            )
        });

    let search = kit::text_field(
        f,
        "plugin-search",
        &state.browser_filter,
        "Search plugins",
        |state, text| state.browser_filter = text,
    );
    let search = pill_input(
        search
            .element(f.cx)
            .prefix(kit::glyph(Glyph::Search, theme::INK_FAINT, 14.0))
            .cleanable(true),
    );
    let formats = kit::segmented(
        "plugin-format",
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
        &f.act,
        |state, _, format| state.browser_format = format,
    );

    let target = state
        .selected_chain
        .and_then(|id| chains.iter().find(|c| c.id == id));
    let note = match target {
        Some(chain) => format!("+ adds to {}", chain.name),
        None if chains.is_empty() => "Add a chain, then add plugins to it".to_string(),
        None => "+ asks which chain to add to".to_string(),
    };

    let groups = grouped(plugins, state.browser_format, &state.browser_filter);
    let searching = !state.browser_filter.trim().is_empty();
    let list = if groups.is_empty() {
        empty_list(searching, state, &f.act).into_any_element()
    } else {
        let fits: Rc<Vec<ChainFit>> = Rc::new(chains.iter().map(ChainFit::of).collect());
        let target = target.map(|chain| chain.id);
        let mut lines = Vec::new();
        for (vendor, list) in groups {
            let key = SharedString::from(format!("plugin-vendor:{vendor}"));
            let open_state: Entity<bool> = f.window.use_keyed_state(key, f.cx, |_, _| true);
            // Collapsed vendors would hide search hits.
            let open = searching || *open_state.read(f.cx);
            lines.push(Line::Vendor {
                title: format!("{vendor} · {}", list.len()),
                open,
                state: open_state,
            });
            if open {
                lines.extend(list.into_iter().map(|plugin| Line::Plugin(plugin.clone())));
            }
        }
        let scroll = f
            .window
            .use_keyed_state("plugin-list-scroll", f.cx, |_, _| {
                UniformListScrollHandle::new()
            })
            .read(f.cx)
            .clone();
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .child(plugin_lines(lines, fits, target, f.act.clone()).track_scroll(&scroll))
            .vertical_scrollbar(&scroll)
            .into_any_element()
    };

    kit::card()
        .size_full()
        .gap(px(theme::TOUCH_GAP))
        .child(card_heading("Plugins", Some(count), menu))
        .when_some(state.rescan.as_ref(), |this, progress| {
            this.child(rescan_progress(progress))
        })
        .child(search)
        .child(formats)
        .child(one_line(kit::hint(note)))
        .child(list)
        .into_any_element()
}

/// What the list says when it shows nothing: why, and what to do about it.
fn empty_list(searching: bool, state: &UiState, act: &Act) -> gpui_kit::Div {
    if searching {
        return kit::empty_state("No plugins match", "Try fewer letters or another format.");
    }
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
    kit::empty_state(title, body)
        .gap(px(theme::TOUCH_GAP))
        // What to do about it is right here, not in a menu.
        .when(state.rescan.is_none(), |this| {
            this.child(
                kit::row().child(
                    Pill::new("plugin-list-rescan", "Rescan")
                        .kind(Kind::Glass)
                        .on_click(act.click(|| Action::RescanPlugins)),
                ),
            )
        })
}

/// How far the rescan has got: what it is loading, and a bar.
fn rescan_progress(progress: &olh_plugins::scanner::Progress) -> gpui_kit::Div {
    let total = progress.total.max(progress.done);
    let counted = if total == 0 {
        "Rescanning…".to_string()
    } else {
        format!("Rescanning {} of {total}", (progress.done + 1).min(total))
    };
    let fraction = if total == 0 {
        0.0
    } else {
        progress.done as f32 / total as f32
    };
    kit::column()
        .gap(px(4.0))
        .pb(px(theme::GAP / 2.0))
        .child(one_line(kit::strong(counted)))
        .when_some(progress.current.clone(), |this, current| {
            this.child(one_line(kit::hint(current)))
        })
        .child(kit::progress_bar(fraction))
}

/// A line of the list.
enum Line {
    /// A vendor's heading, which opens and closes its plugins.
    Vendor {
        title: String,
        open: bool,
        state: Entity<bool>,
    },
    Plugin(PluginDescriptor),
}

/// What adding a plugin at the end of a chain is checked against, kept so
/// that the list can check the lines in view, and a menu when it opens.
pub struct ChainFit {
    pub id: ChainId,
    pub name: String,
    slots: Vec<SlotCaps>,
    shape: Shape,
    stereo_from: Option<SlotId>,
}

impl ChainFit {
    pub fn of(chain: &ChainView) -> Self {
        Self {
            id: chain.id,
            name: chain.name.clone(),
            slots: chain.caps(),
            shape: chain.shape(),
            stereo_from: chain.stereo_from,
        }
    }

    /// Why `plugin` can't go at the end of the chain, in a sentence for a
    /// tooltip; `None` if it can. The same check and words as
    /// [`super::insert_refusal`].
    pub fn refusal(&self, plugin: &PluginDescriptor) -> Option<String> {
        let added = super::new_plugin_caps(plugin);
        let misfit = layout::check_insert(
            &self.slots,
            self.shape,
            self.stereo_from,
            &added,
            self.slots.len(),
        )
        .err()?;
        Some(if misfit.id == added.id {
            format!("{} {}", added.name, misfit.problem)
        } else {
            format!(
                "{} can't go there: {} {}",
                added.name, misfit.name, misfit.problem
            )
        })
    }
}

/// The vendors and their plugins. Only the lines in view are built.
fn plugin_lines(
    lines: Vec<Line>,
    fits: Rc<Vec<ChainFit>>,
    target: Option<ChainId>,
    act: Act,
) -> UniformList {
    let lines = Rc::new(lines);
    let count = lines.len();
    uniform_list("plugin-list", count, move |range, _window, _cx| {
        range
            .map(|index| {
                let line = match &lines[index] {
                    Line::Vendor { title, open, state } => {
                        vendor_line(index, title, *open, state.clone()).into_any_element()
                    }
                    Line::Plugin(plugin) => {
                        plugin_line(plugin, &fits, target, &act).into_any_element()
                    }
                };
                div().h(px(LINE + LINE_GAP)).pb(px(LINE_GAP)).child(line)
            })
            .collect()
    })
    .size_full()
}

/// A vendor's heading: pressed, it opens or closes the vendor's plugins.
fn vendor_line(index: usize, title: &str, open: bool, state: Entity<bool>) -> impl IntoElement {
    kit::row()
        .id(("plugin-vendor", index))
        .h(px(LINE))
        .gap(px(6.0))
        .px(px(4.0))
        .cursor_pointer()
        .child(kit::glyph(
            if open { Glyph::Chevron } else { Glyph::Right },
            theme::INK_FAINT,
            12.0,
        ))
        .child(kit::caption(title))
        .on_click(move |_, _, cx| {
            state.update(cx, |open, cx| {
                *open = !*open;
                cx.notify();
            })
        })
}

/// One plugin, with the button that adds it: to the selected chain, or to
/// one chosen from a list if none is selected. Double-clicking the name is
/// a shortcut for the same.
fn plugin_line(
    plugin: &PluginDescriptor,
    fits: &Rc<Vec<ChainFit>>,
    target: Option<ChainId>,
    act: &Act,
) -> impl IntoElement {
    let key = format!("{}:{}", plugin.format.label(), plugin.id);
    let target = target.and_then(|id| fits.iter().find(|fit| fit.id == id));
    // Not offered for a chain it cannot run on, at the end.
    let refusal = target.and_then(|chain| chain.refusal(plugin));
    let add: AnyElement = match (target, refusal.clone()) {
        (Some(_), Some(reason)) => kit::IconButton::new(
            SharedString::from(format!("plugin-add:{key}")),
            Glyph::Plus,
            reason,
        )
        .enabled(false)
        .into_any_element(),
        (Some(chain), None) => {
            let (id, plugin) = (chain.id, plugin.clone());
            kit::IconButton::new(
                SharedString::from(format!("plugin-add:{key}")),
                Glyph::Plus,
                format!("Add {} to {}", plugin.name, chain.name),
            )
            .on_click(act.click(move || Action::AddPlugin(id, plugin.clone())))
            .into_any_element()
        }
        (None, _) => {
            let (fits, plugin, act) = (fits.clone(), plugin.clone(), act.clone());
            kit::IconButton::new(
                SharedString::from(format!("plugin-add:{key}")),
                Glyph::Plus,
                format!("Add {} to a chain", plugin.name),
            )
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                add_to_menu(menu, &plugin, &fits, &act)
            })
            .into_any_element()
        }
    };

    let shortcut = target
        .filter(|_| refusal.is_none())
        .map(|chain| (chain.id, plugin.clone()));
    let tip = PluginTip::of(plugin);
    let name = div()
        .id(SharedString::from(format!("plugin-name:{key}")))
        .flex_1()
        .min_w_0()
        .h_full()
        .flex()
        .items_center()
        .pl(px(8.0))
        .pr(px(4.0))
        .rounded(px(theme::RADIUS_ROW))
        .text_color(theme::INK_BODY)
        .cursor_pointer()
        .hover(|s| s.bg(theme::ROW).text_color(theme::INK))
        .active(|s| s.bg(theme::ROW_HOVER))
        .child(kit::line(plugin.name.clone()))
        .tooltip(move |window, cx| {
            let tip = tip.clone();
            Tooltip::element(move |_, _| tip.element()).build(window, cx)
        })
        .when_some(shortcut, |this, (chain, plugin)| {
            let act = act.clone();
            this.on_click(move |event, _, cx| {
                if event.click_count() >= 2 {
                    act.send(cx, Action::AddPlugin(chain, plugin.clone()));
                }
            })
        });
    kit::row()
        .h(px(LINE))
        .w_full()
        .text_size(px(theme::SIZE_BODY))
        .font_family(theme::SANS)
        .child(name)
        .child(add)
}

/// Every chain the plugin could be added to.
fn add_to_menu(
    mut menu: gpui_kit::component::menu::PopupMenu,
    plugin: &PluginDescriptor,
    fits: &[ChainFit],
    act: &Act,
) -> gpui_kit::component::menu::PopupMenu {
    for chain in fits {
        let refusal = chain.refusal(plugin);
        let label = format!("Add to {}", chain.name);
        let item = match &refusal {
            Some(reason) => hinted_item(label, reason.clone()).disabled(true),
            None => PopupMenuItem::new(label),
        };
        let (id, plugin) = (chain.id, plugin.clone());
        menu = menu.item(item.on_click(act.click(move || Action::AddPlugin(id, plugin.clone()))));
    }
    if fits.is_empty() {
        menu = menu.item(menu_note("Add a chain first"));
    }
    menu
}

/// What the tooltip of a plugin's name says: its name, format, category and
/// version, the widths it runs at, and its id.
#[derive(Clone)]
struct PluginTip {
    name: SharedString,
    line: SharedString,
    widths: Option<SharedString>,
    id: SharedString,
}

impl PluginTip {
    fn of(plugin: &PluginDescriptor) -> Self {
        Self {
            name: plugin.name.clone().into(),
            line: plugin_line_text(plugin).into(),
            widths: plugin.widths.map(|w| Widths::describe(w).into()),
            id: plugin.id.clone().into(),
        }
    }

    fn element(&self) -> gpui_kit::Div {
        kit::column()
            .gap(px(2.0))
            .child(kit::strong(self.name.clone()))
            .child(kit::body(self.line.clone()))
            .when_some(self.widths.clone(), |this, widths| {
                this.child(kit::body(widths))
            })
            .child(kit::hint(self.id.clone()))
    }
}

/// `VST3 · Fx|Delay · v1.2`: a plugin's format, then its category and
/// version where known.
pub fn plugin_line_text(plugin: &PluginDescriptor) -> String {
    let mut line = plugin.format.label().to_string();
    if !plugin.category.is_empty() {
        line.push_str(&format!(" · {}", plugin.category));
    }
    if !plugin.version.is_empty() {
        line.push_str(&format!(" · v{}", plugin.version));
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plugin(name: &str, category: &str, version: &str) -> PluginDescriptor {
        PluginDescriptor {
            format: PluginFormat::Vst3,
            id: format!("id-{name}"),
            name: name.to_string(),
            vendor: String::new(),
            version: version.to_string(),
            category: category.to_string(),
            path: Default::default(),
            is_instrument: false,
            widths: None,
            widens: None,
        }
    }

    #[test]
    fn a_plugin_that_cannot_run_on_a_chain_says_why() {
        let eight = ChainFit {
            id: ChainId(1),
            name: "Bus".into(),
            slots: Vec::new(),
            shape: Shape::even(8),
            stereo_from: None,
        };
        let mut saturn = plugin("Saturn", "", "");
        saturn.widths = Some(Widths::of([2]));
        assert_eq!(
            eight.refusal(&saturn).as_deref(),
            Some("Saturn is stereo only, and the chain has 8 channels")
        );
        // Not known: offered, and trying it decides.
        assert_eq!(eight.refusal(&plugin("Mystery", "", "")), None);
        let stereo = ChainFit {
            shape: Shape::even(2),
            ..eight
        };
        assert_eq!(stereo.refusal(&saturn), None);
    }

    #[test]
    fn a_plugins_line_says_only_what_is_known() {
        assert_eq!(plugin_line_text(&plugin("A", "", "")), "VST3");
        assert_eq!(
            plugin_line_text(&plugin("A", "Fx|Delay", "1.2")),
            "VST3 · Fx|Delay · v1.2"
        );
        assert_eq!(plugin_line_text(&plugin("A", "", "3")), "VST3 · v3");
    }
}
