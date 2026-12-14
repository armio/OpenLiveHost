//! The menus of a plugin on a chain that come from elsewhere: its
//! snapshots, its presets, its settings and its MIDI. Built into the slot's
//! menu in `chains`.
//!
//! Menus are written down as lists of [`Entry`]: what each item says, whether
//! it is ticked or can be used, what its tooltip explains, and what pressing
//! it does. [`build`] turns such a list into a menu when it is opened. The
//! chains' own menus (a chain's, a plugin's, a gain's patch) are written the
//! same way.

use std::rc::Rc;

use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    px, Context, InteractiveElement, IntoElement, ParentElement, Rgba, SharedString,
    StatefulInteractiveElement, Styled, Window,
};
use olh_core::ControlTarget;

use super::act::Act;
use super::kit;
use super::{Action, ChainView, PresetList, SlotView, UiState};

/// What pressing an item does: change the interface's state, ask for
/// actions, or both.
pub type Handler = Rc<dyn Fn(&mut UiState, &mut Vec<Action>)>;

/// One line of a menu.
pub enum Entry {
    Item(Item),
    Separator,
    /// A small heading over the items after it.
    Caption(SharedString),
    /// A line of explanation that cannot be pressed.
    Hint(SharedString),
    Submenu(Submenu),
}

/// An item that can be pressed.
pub struct Item {
    pub label: SharedString,
    pub checked: bool,
    pub enabled: bool,
    /// What it does, shown when the pointer rests on it.
    pub hint: Option<SharedString>,
    /// Why it cannot be used, shown instead while it cannot.
    pub why_not: Option<SharedString>,
    /// A colour before the label: `Some(None)` is the empty ring of "no
    /// colour".
    pub swatch: Option<Option<Rgba>>,
    pub on_click: Option<Handler>,
}

/// An item that opens a menu of its own.
pub struct Submenu {
    pub label: SharedString,
    pub entries: Rc<Vec<Entry>>,
    /// Why it cannot be opened, if it cannot: it is shown greyed, with this
    /// as its tooltip.
    pub why_not: Option<SharedString>,
    /// Taller than this, its items scroll.
    pub max_height: Option<f32>,
    pub min_width: Option<f32>,
}

/// An item that says `label`.
pub fn item(label: impl Into<SharedString>) -> Item {
    Item {
        label: label.into(),
        checked: false,
        enabled: true,
        hint: None,
        why_not: None,
        swatch: None,
        on_click: None,
    }
}

impl Item {
    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub fn hint(mut self, hint: impl Into<SharedString>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    /// Why it cannot be used: it is greyed while there is a reason.
    pub fn refused(mut self, why_not: Option<impl Into<SharedString>>) -> Self {
        if let Some(why_not) = why_not {
            self.enabled = false;
            self.why_not = Some(why_not.into());
        }
        self
    }

    /// What its tooltip says while it cannot be used.
    pub fn why_not(mut self, why_not: impl Into<SharedString>) -> Self {
        self.why_not = Some(why_not.into());
        self
    }

    pub fn swatch(mut self, color: Option<Rgba>) -> Self {
        self.swatch = Some(color);
        self
    }

    pub fn on_click(mut self, f: impl Fn(&mut UiState, &mut Vec<Action>) + 'static) -> Self {
        self.on_click = Some(Rc::new(f));
        self
    }

    /// Pressing it asks for the action `make` gives.
    pub fn action(self, make: impl Fn() -> Action + 'static) -> Self {
        self.on_click(move |_, actions| actions.push(make()))
    }

    /// What its tooltip says now: what it does while it can be used, why
    /// not while it cannot.
    pub fn tooltip(&self) -> Option<&SharedString> {
        if self.enabled {
            self.hint.as_ref()
        } else {
            self.why_not.as_ref()
        }
    }
}

impl FluentBuilder for Item {}

impl From<Item> for Entry {
    fn from(item: Item) -> Self {
        Entry::Item(item)
    }
}

/// An item that opens the menu `entries`.
pub fn submenu(label: impl Into<SharedString>, entries: Vec<Entry>) -> Submenu {
    Submenu {
        label: label.into(),
        entries: Rc::new(entries),
        why_not: None,
        max_height: None,
        min_width: None,
    }
}

impl Submenu {
    /// Why it cannot be opened: it is greyed while there is a reason.
    pub fn refused(mut self, why_not: Option<impl Into<SharedString>>) -> Self {
        self.why_not = why_not.map(Into::into);
        self
    }

    pub fn max_height(mut self, height: f32) -> Self {
        self.max_height = Some(height);
        self
    }

    pub fn min_width(mut self, width: f32) -> Self {
        self.min_width = Some(width);
        self
    }
}

impl From<Submenu> for Entry {
    fn from(submenu: Submenu) -> Self {
        Entry::Submenu(submenu)
    }
}

/// Every item of `entries`, those in submenus too, with the labels of the
/// submenus it is in: for finding one in a test.
#[cfg(test)]
pub fn flatten(entries: &[Entry]) -> Vec<(Vec<SharedString>, &Item)> {
    fn walk<'a>(
        entries: &'a [Entry],
        path: &mut Vec<SharedString>,
        out: &mut Vec<(Vec<SharedString>, &'a Item)>,
    ) {
        for entry in entries {
            match entry {
                Entry::Item(item) => out.push((path.clone(), item)),
                Entry::Submenu(submenu) => {
                    path.push(submenu.label.clone());
                    walk(&submenu.entries, path, out);
                    path.pop();
                }
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    walk(entries, &mut Vec::new(), &mut out);
    out
}

/// The item labelled `label` (in a submenu, give its path first), if any.
#[cfg(test)]
pub fn find<'a>(entries: &'a [Entry], path: &[&str]) -> Option<&'a Item> {
    let (label, menus) = path.split_last()?;
    flatten(entries).into_iter().find_map(|(at, item)| {
        (item.label.as_ref() == *label
            && at.len() == menus.len()
            && at.iter().zip(menus).all(|(a, b)| a.as_ref() == *b))
        .then_some(item)
    })
}

/// Put `entries` into `menu`, as it opens. Pressing an item runs its
/// handler through `act`, then closes the menu.
pub fn build(
    mut menu: PopupMenu,
    entries: &[Entry],
    act: &Act,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    for (index, entry) in entries.iter().enumerate() {
        menu = match entry {
            Entry::Separator => menu.separator(),
            Entry::Caption(text) => {
                let text = text.clone();
                menu.item(
                    PopupMenuItem::element(move |_, _| kit::caption(text.as_ref()).pt(px(4.0)))
                        .disabled(true),
                )
            }
            Entry::Hint(text) => {
                let text = text.clone();
                menu.item(
                    PopupMenuItem::element(move |_, _| kit::hint(text.clone()).max_w(px(280.0)))
                        .disabled(true),
                )
            }
            Entry::Item(item) => menu.item(menu_item(item, index, act)),
            Entry::Submenu(submenu) => match &submenu.why_not {
                Some(why_not) => menu.item(
                    labelled(submenu.label.clone(), None, Some(why_not.clone()), index)
                        .disabled(true),
                ),
                None => {
                    let entries = submenu.entries.clone();
                    let act = act.clone();
                    let (max_height, min_width) = (submenu.max_height, submenu.min_width);
                    menu.submenu(
                        submenu.label.clone(),
                        window,
                        cx,
                        move |menu, window, cx| {
                            let menu = menu
                                .when_some(min_width, |menu, width| menu.min_w(px(width)))
                                .when_some(max_height, |menu, height| {
                                    menu.max_h(px(height)).scrollable(true)
                                });
                            build(menu, &entries, &act, window, cx)
                        },
                    )
                }
            },
        };
    }
    menu
}

fn menu_item(item: &Item, index: usize, act: &Act) -> PopupMenuItem {
    let tooltip = item.tooltip().cloned();
    let plain = tooltip.is_none() && item.swatch.is_none();
    let entry = if plain {
        PopupMenuItem::new(item.label.clone())
    } else {
        labelled(item.label.clone(), item.swatch, tooltip, index)
    };
    let entry = entry.checked(item.checked).disabled(!item.enabled);
    match item.on_click.clone() {
        Some(handler) => {
            let act = act.clone();
            entry.on_click(move |_, _, cx| {
                let handler = handler.clone();
                act.update(cx, move |state, actions| handler(state, actions));
            })
        }
        None => entry,
    }
}

/// An item drawn by us: its label with a swatch before it, and a tooltip.
fn labelled(
    label: SharedString,
    swatch: Option<Option<Rgba>>,
    tooltip: Option<SharedString>,
    index: usize,
) -> PopupMenuItem {
    PopupMenuItem::element(move |_, _| {
        kit::row()
            .id(("menu-item", index))
            .flex_1()
            .min_h(px(20.0))
            .gap(px(8.0))
            .when_some(swatch, |row, color| row.child(kit::swatch(color)))
            .child(label.clone())
            .when_some(tooltip.clone(), |row, text| {
                row.tooltip(kit::tooltip_text(text))
            })
            .into_any_element()
    })
}

/// The plugin menu's *Snapshots*: recall one, store a new one, update the
/// active one, or open them all in their window.
pub fn snapshots_menu(slot: &SlotView) -> Vec<Entry> {
    let id = slot.id;
    let mut entries = Vec::new();
    if slot.snapshots.is_empty() {
        entries.push(Entry::Hint("No snapshots of this plugin yet".into()));
    }
    for (snapshot, name) in &slot.snapshots {
        let snapshot = *snapshot;
        entries.push(
            item(name.clone())
                .checked(slot.active_snapshot == Some(snapshot))
                .hint("Recall it")
                .action(move || Action::RecallPluginSnapshot(id, snapshot))
                .into(),
        );
    }
    entries.push(Entry::Separator);
    entries.push(
        item("Store new snapshot")
            .enabled(slot.loaded)
            .hint("Store what it is set to now")
            .action(move || Action::AddPluginSnapshot(id))
            .into(),
    );
    let active = slot
        .active_snapshot
        .and_then(|active| slot.snapshots.iter().find(|(s, _)| *s == active));
    let update = match active {
        Some((_, name)) => format!("Update “{name}”"),
        None => "Update".to_string(),
    };
    let active = active.map(|(snapshot, _)| *snapshot);
    entries.push(
        item(update)
            .enabled(slot.loaded && active.is_some())
            .hint("Store what it is set to now in the snapshot recalled or stored last")
            .on_click(move |_, actions| {
                if let Some(snapshot) = active {
                    actions.push(Action::UpdatePluginSnapshot(id, snapshot));
                }
            })
            .into(),
    );
    entries.push(
        item("All snapshots…")
            .action(move || Action::ShowPluginSnapshots(id))
            .into(),
    );
    entries
}

/// The plugin menu's *Presets*: those it comes with, the preset files
/// found for it, saving one, opening one from anywhere.
pub fn presets_menu(slot: &SlotView, presets: &PresetList) -> Vec<Entry> {
    let id = slot.id;
    let mut entries = Vec::new();
    if !presets.factory.is_empty() {
        entries.push(Entry::Caption("Comes with".into()));
        for (index, name) in presets.factory.iter().enumerate() {
            entries.push(
                item(name.clone())
                    .action(move || Action::LoadFactoryPreset(id, index))
                    .into(),
            );
        }
    }
    if !presets.files.is_empty() {
        entries.push(Entry::Caption("Saved".into()));
        for file in &presets.files {
            let label = match &file.category {
                Some(category) => format!("{category} / {}", file.name),
                None => file.name.clone(),
            };
            let path = file.path.clone();
            entries.push(
                item(label)
                    .hint(file.path.display().to_string())
                    .action(move || Action::LoadPresetFile(id, path.clone()))
                    .into(),
            );
        }
    }
    if presets.factory.is_empty() && presets.files.is_empty() {
        entries.push(Entry::Hint("No presets found for it yet".into()));
    }
    entries.push(Entry::Separator);
    entries.push(
        item("Save as preset…")
            .enabled(slot.loaded)
            .hint("Save what it is set to now where its format keeps presets")
            .action(move || Action::StartSavingPreset(id))
            .into(),
    );
    entries.push(
        item("Open preset file…")
            .enabled(slot.loaded)
            .action(move || Action::OpenPresetFile(id))
            .into(),
    );
    entries.push(
        item("Look again")
            .hint("Look for its presets again, after adding some")
            .action(move || Action::RefreshPresets(id))
            .into(),
    );
    entries
}

/// The plugin menu's *Settings*: copy them to another plugin of the same
/// kind, save them to a file, load them from one.
pub fn settings_menu(slot: &SlotView, chains: &[ChainView]) -> Vec<Entry> {
    let id = slot.id;
    let others: Vec<Entry> = chains
        .iter()
        .flat_map(|c| c.slots.iter().map(move |s| (c, s)))
        .filter(|(_, s)| s.id != slot.id && s.kind == slot.kind && s.loaded)
        .map(|(chain, other)| {
            let to = other.id;
            item(format!("{} · {}", other.name, chain.name))
                .action(move || Action::CopyPluginSettings(id, to))
                .into()
        })
        .collect();
    let refusal = (!slot.loaded || others.is_empty())
        .then(|| format!("There is no other {} to copy them to", slot.plugin));
    vec![
        submenu("Copy to", others).refused(refusal).into(),
        item("Save to a file…")
            .enabled(slot.loaded)
            .action(move || Action::SavePluginSettings(id))
            .into(),
        item("Load from a file…")
            .action(move || Action::LoadPluginSettings(id))
            .into(),
    ]
}

/// The MIDI part of the menu of a plugin that takes MIDI: what plays it,
/// its MIDI mute, and learning a control for that mute.
pub fn plugin_midi_menu(view: &SlotView) -> Vec<Entry> {
    let (slot, routes) = (view.id, view.midi_routes);
    let label = if routes == 0 {
        "Play from all MIDI inputs"
    } else {
        "MIDI routing…"
    };
    let hint = if routes == 0 {
        "Route every MIDI input to this plugin; change what it lets through in Setup → \
         MIDI routing"
    } else {
        "What MIDI reaches this plugin, and what is changed on the way"
    };
    let muted = view.midi_mute;
    let chain_muted = view.midi_muted && !view.midi_mute;
    vec![
        item(label)
            .hint(hint)
            .action(move || Action::ShowMidiRouting(Some(slot)))
            .into(),
        item("MIDI mute")
            .checked(muted)
            .enabled(!chain_muted)
            .hint(
                "MIDI routes start no new notes on it; notes already sounding ring on until \
                 their keys are let go",
            )
            .why_not("Its whole chain is MIDI muted")
            .action(move || Action::SetSlotMidiMute(slot, !muted))
            .into(),
        item("MIDI learn: MIDI mute")
            .action(move || Action::Learn(ControlTarget::SlotMidiMute { slot }))
            .into(),
    ]
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use olh_core::{ChainId, HardwarePatch, PluginFormat, SidechainPatch, SlotId};

    /// What pressing `item` asks for.
    pub fn press(item: &Item) -> Vec<Action> {
        let mut state = UiState::default();
        let mut actions = Vec::new();
        if let Some(handler) = &item.on_click {
            handler(&mut state, &mut actions);
        }
        actions
    }

    pub fn slot(id: u64, name: &str) -> SlotView {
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

    fn chain(id: u64, name: &str, slots: Vec<SlotView>) -> ChainView {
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
            key_sources: Vec::new(),
            fed_by: Vec::new(),
            timing: Default::default(),
            input_delay: 0,
            delayed_into: Vec::new(),
            slots,
        }
    }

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

    #[test]
    fn snapshots_are_recalled_stored_and_updated_from_the_menu() {
        let mut eq = slot(1, "EQ");
        assert_eq!(
            labels(&snapshots_menu(&eq)),
            [
                "(No snapshots of this plugin yet)",
                "—",
                "Store new snapshot",
                "Update",
                "All snapshots…"
            ]
        );
        // Nothing recalled yet: nothing to update.
        let menu = snapshots_menu(&eq);
        assert!(!find(&menu, &["Update"]).unwrap().enabled);

        let a = olh_core::session::PluginSnapshotId(7);
        let b = olh_core::session::PluginSnapshotId(8);
        eq.snapshots = vec![(a, "Soft".into()), (b, "Bright".into())];
        eq.active_snapshot = Some(b);
        let menu = snapshots_menu(&eq);
        let bright = find(&menu, &["Bright"]).unwrap();
        assert!(bright.checked && !find(&menu, &["Soft"]).unwrap().checked);
        assert_eq!(bright.tooltip().map(|t| t.as_ref()), Some("Recall it"));
        assert!(matches!(
            press(bright)[..],
            [Action::RecallPluginSnapshot(SlotId(1), id)] if id == b
        ));
        let update = find(&menu, &["Update “Bright”"]).unwrap();
        assert!(update.enabled);
        assert!(matches!(
            press(update)[..],
            [Action::UpdatePluginSnapshot(SlotId(1), id)] if id == b
        ));
        // A plugin that is not loaded cannot store what it is set to.
        eq.loaded = false;
        let menu = snapshots_menu(&eq);
        assert!(!find(&menu, &["Store new snapshot"]).unwrap().enabled);
        assert!(find(&menu, &["All snapshots…"]).unwrap().enabled);
    }

    #[test]
    fn presets_are_listed_by_where_they_come_from() {
        let eq = slot(1, "EQ");
        let none = presets_menu(&eq, &PresetList::default());
        assert_eq!(labels(&none)[0], "(No presets found for it yet)");

        let presets = PresetList {
            factory: vec!["Init".into(), "Warm".into()],
            files: vec![olh_plugins::presets::PresetFile {
                name: "Vocal".into(),
                category: Some("Mine".into()),
                path: "/tmp/Vocal.aupreset".into(),
            }],
        };
        let menu = presets_menu(&eq, &presets);
        assert_eq!(
            labels(&menu),
            [
                "[Comes with]",
                "Init",
                "Warm",
                "[Saved]",
                "Mine / Vocal",
                "—",
                "Save as preset…",
                "Open preset file…",
                "Look again"
            ]
        );
        assert!(matches!(
            press(find(&menu, &["Warm"]).unwrap())[..],
            [Action::LoadFactoryPreset(SlotId(1), 1)]
        ));
        let file = find(&menu, &["Mine / Vocal"]).unwrap();
        assert_eq!(
            file.tooltip().map(|t| t.as_ref()),
            Some("/tmp/Vocal.aupreset")
        );
    }

    #[test]
    fn settings_are_copied_only_to_plugins_of_the_same_kind() {
        let mut vox = chain(1, "Vox", vec![slot(1, "EQ"), slot(2, "Comp")]);
        let keys = chain(2, "Keys", vec![slot(3, "EQ")]);
        let chains = [chain(0, "", Vec::new()), keys];
        // Only one EQ in the whole show: nowhere to copy to, and why.
        let alone = settings_menu(&vox.slots[0], &[]);
        let Entry::Submenu(copy) = &alone[0] else {
            panic!("Copy to is a submenu")
        };
        assert_eq!(
            copy.why_not.as_deref(),
            Some("There is no other EQ to copy them to")
        );

        let menu = settings_menu(&vox.slots[0], &chains);
        let to_keys = find(&menu, &["Copy to", "EQ · Keys"]).unwrap();
        assert!(matches!(
            press(to_keys)[..],
            [Action::CopyPluginSettings(SlotId(1), SlotId(3))]
        ));
        assert!(find(&menu, &["Copy to", "Comp · Vox"]).is_none());

        vox.slots[0].loaded = false;
        let menu = settings_menu(&vox.slots[0], &chains);
        let Entry::Submenu(copy) = &menu[0] else {
            panic!("Copy to is a submenu")
        };
        assert!(copy.why_not.is_some());
        assert!(!find(&menu, &["Save to a file…"]).unwrap().enabled);
        assert!(find(&menu, &["Load from a file…"]).unwrap().enabled);
    }

    #[test]
    fn an_instrument_without_a_route_is_offered_every_input() {
        let mut synth = slot(4, "Synth");
        synth.takes_midi = true;
        let menu = plugin_midi_menu(&synth);
        assert_eq!(
            labels(&menu),
            [
                "Play from all MIDI inputs",
                "MIDI mute",
                "MIDI learn: MIDI mute"
            ]
        );
        assert!(matches!(
            press(find(&menu, &["Play from all MIDI inputs"]).unwrap())[..],
            [Action::ShowMidiRouting(Some(SlotId(4)))]
        ));
        synth.midi_routes = 2;
        assert_eq!(labels(&plugin_midi_menu(&synth))[0], "MIDI routing…");

        // Its chain is MIDI muted: its own mute is out of reach, and says why.
        synth.midi_muted = true;
        let menu = plugin_midi_menu(&synth);
        let mute = find(&menu, &["MIDI mute"]).unwrap();
        assert!(!mute.enabled);
        assert_eq!(
            mute.tooltip().map(|t| t.as_ref()),
            Some("Its whole chain is MIDI muted")
        );
        // Muted on its own, it can be unmuted.
        synth.midi_mute = true;
        let menu = plugin_midi_menu(&synth);
        let mute = find(&menu, &["MIDI mute"]).unwrap();
        assert!(mute.enabled && mute.checked);
        assert!(matches!(
            press(mute)[..],
            [Action::SetSlotMidiMute(SlotId(4), false)]
        ));
    }
}
