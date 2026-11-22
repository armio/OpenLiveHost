//! The Cue lists window: lists on the left, the chosen list's cues in the
//! middle (groups and the cues in them), the chosen cue's settings on the
//! right. Every change applies as it is made.

use std::collections::HashSet;

use eframe::egui::{self, Align, Button, Label, Layout, RichText, ScrollArea, Sense, Ui, Window};
use olh_core::cues::{self, MuteSwitch, RouteSwitch};
use olh_core::session::{
    ControllerMapId, CueId, CueListId, MidiRouteId, OscDestinationId, PluginSnapshotId, SnapshotId,
};
use olh_core::transport::TimeSignature;
use olh_core::{ChainId, Cue, CueAction, CueList, CueTarget, GroupMode, PatchChange, SlotId};

use super::kit::{self, Icon, Kind, Led, Pill, Tone};
use super::{theme, Action, UiState};

/// A kind of cue to add.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NewCue {
    Group,
    Snapshot,
    PluginSnapshot,
    Gain,
    State,
    MidiMute,
    MidiRoutes,
    Tempo,
    AudioRoute,
    ControllerMap,
    SendOsc,
    SendMidi,
    Note,
}

impl NewCue {
    pub const ALL: [NewCue; 13] = [
        NewCue::Group,
        NewCue::Snapshot,
        NewCue::PluginSnapshot,
        NewCue::Gain,
        NewCue::State,
        NewCue::MidiMute,
        NewCue::MidiRoutes,
        NewCue::Tempo,
        NewCue::AudioRoute,
        NewCue::ControllerMap,
        NewCue::SendOsc,
        NewCue::SendMidi,
        NewCue::Note,
    ];

    pub fn label(self) -> &'static str {
        match self {
            NewCue::Group => "Group",
            NewCue::Snapshot => "Snapshot",
            NewCue::PluginSnapshot => "Plugin snapshot",
            NewCue::Gain => "Gain",
            NewCue::State => "Processing state",
            NewCue::MidiMute => "MIDI mute",
            NewCue::MidiRoutes => "MIDI routes",
            NewCue::Tempo => "Tempo",
            NewCue::AudioRoute => "Audio patch",
            NewCue::ControllerMap => "Controller map",
            NewCue::SendOsc => "Send OSC",
            NewCue::SendMidi => "Send MIDI",
            NewCue::Note => "Note",
        }
    }
}

/// What the window needs besides the lists: names to show and pick from.
pub struct CueInfo<'a> {
    pub lists: &'a [CueList],
    pub armed: Option<CueListId>,
    /// For each list: the step GO fires next, and the one fired last.
    pub places: Vec<(CueListId, Option<CueId>, Option<CueId>)>,
    pub running: HashSet<CueId>,
    pub chains: Vec<(ChainId, String)>,
    /// Plugins as `Plugin · Chain`.
    pub plugins: Vec<(SlotId, String)>,
    pub snapshots: Vec<(SnapshotId, String)>,
    /// Each plugin's own snapshots.
    pub plugin_snapshots: Vec<(SlotId, Vec<(PluginSnapshotId, String)>)>,
    /// The parameters of the plugin the chosen cue recalls a snapshot of.
    pub params: &'a [(u32, String)],
    /// MIDI routes as `Keys → Piano`.
    pub routes: Vec<(MidiRouteId, String)>,
    /// Where send-OSC cues can send to.
    pub osc_destinations: Vec<(OscDestinationId, String)>,
    pub controller_maps: Vec<(ControllerMapId, String)>,
    pub outputs: &'a [String],
}

impl CueInfo<'_> {
    fn chain_name(&self, id: ChainId) -> String {
        self.chains
            .iter()
            .find(|(c, _)| *c == id)
            .map_or("a chain that is gone".into(), |(_, n)| n.clone())
    }

    fn target_name(&self, target: CueTarget) -> String {
        match target {
            CueTarget::Chain { chain } => self.chain_name(chain),
            CueTarget::Plugin { slot } => self
                .plugins
                .iter()
                .find(|(s, _)| *s == slot)
                .map_or("a plugin that is gone".into(), |(_, n)| n.clone()),
        }
    }

    fn plugin_snapshot_name(&self, slot: SlotId, id: Option<PluginSnapshotId>) -> String {
        let Some(id) = id else {
            return "None".into();
        };
        self.plugin_snapshots
            .iter()
            .find(|(s, _)| *s == slot)
            .and_then(|(_, list)| list.iter().find(|(p, _)| *p == id))
            .map_or("a snapshot that is gone".into(), |(_, n)| n.clone())
    }

    fn snapshot_name(&self, id: Option<SnapshotId>) -> String {
        match id {
            None => "None".into(),
            Some(id) => self
                .snapshots
                .iter()
                .find(|(s, _)| *s == id)
                .map_or("a snapshot that is gone".into(), |(_, n)| n.clone()),
        }
    }
}

/// What a cue does, in a few words: for the lists and tooltips.
pub fn cue_detail(cue: &Cue, info: &CueInfo<'_>) -> String {
    let what = match &cue.action {
        CueAction::Group { mode, cues } => match (mode, cues.len()) {
            (GroupMode::FireAll, 1) => "Fires 1 cue".to_string(),
            (GroupMode::FireAll, n) => format!("Fires {n} cues"),
            (GroupMode::StepInto, 1) => "1 cue, stepped through".to_string(),
            (GroupMode::StepInto, n) => format!("{n} cues, stepped through"),
        },
        CueAction::Snapshot { snapshot } => format!("Recalls {}", info.snapshot_name(*snapshot)),
        CueAction::PluginSnapshot {
            slot,
            snapshot,
            params,
        } => {
            let which = info.plugin_snapshot_name(*slot, *snapshot);
            let plugin = info.target_name(CueTarget::Plugin { slot: *slot });
            match params {
                Some(params) => format!(
                    "Recalls {which} on {plugin}, {} parameter{}",
                    params.len(),
                    if params.len() == 1 { "" } else { "s" }
                ),
                None => format!("Recalls {which} on {plugin}"),
            }
        }
        CueAction::Gain { chain, .. } => format!("Gain of {}", info.chain_name(*chain)),
        CueAction::State { target, .. } => format!("State of {}", info.target_name(*target)),
        CueAction::MidiMute { targets } => format!("MIDI mute of {}", targets.len()),
        CueAction::MidiRoutes { routes } => match routes.len() {
            1 => "Switches 1 MIDI route".to_string(),
            n => format!("Switches {n} MIDI routes"),
        },
        CueAction::Tempo {
            bpm,
            time_signature,
        } => match time_signature {
            Some(signature) => format!("Tempo {bpm:.1} bpm in {signature}"),
            None => format!("Tempo {bpm:.1} bpm"),
        },
        CueAction::AudioRoute { chain, .. } => format!("Patches {}", info.chain_name(*chain)),
        CueAction::SendMidi { port, .. } => format!("Sends MIDI to {port}"),
        CueAction::ControllerMap { map } => {
            match map.and_then(|id| info.controller_maps.iter().find(|(m, _)| *m == id)) {
                Some((_, name)) => format!("Controls follow {name}"),
                None => "Controls follow no map".to_string(),
            }
        }
        CueAction::SendOsc {
            destination,
            message,
        } => {
            let to = destination
                .and_then(|id| info.osc_destinations.iter().find(|(d, _)| *d == id))
                .map_or("nowhere".to_string(), |(_, name)| name.clone());
            let address = message.split_whitespace().next().unwrap_or("");
            format!("Sends {address} to {to}")
        }
        CueAction::Note => "A note".to_string(),
    };
    let mut times = Vec::new();
    if cue.pre_wait > 0.0 {
        times.push(format!("wait {}", seconds_text(cue.pre_wait)));
    }
    if cue.fade > 0.0 && cue.action.can_fade() {
        times.push(format!("fade {}", seconds_text(cue.fade)));
    }
    if cue.post_wait > 0.0 {
        times.push(format!("then {}", seconds_text(cue.post_wait)));
    }
    if times.is_empty() {
        what
    } else {
        format!("{what} · {}", times.join(" · "))
    }
}

/// `2.5 s`, `0 s`.
pub fn seconds_text(seconds: f64) -> String {
    let tenths = (seconds * 10.0).round() / 10.0;
    if tenths.fract() == 0.0 {
        format!("{tenths:.0} s")
    } else {
        format!("{tenths:.1} s")
    }
}

pub fn cue_lists_window(
    ctx: &egui::Context,
    info: &CueInfo<'_>,
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    if !state.show_cue_lists {
        return;
    }
    // The chosen list: the one the chosen cue is in, else the one picked,
    // else the armed one.
    if let Some(cue) = state.selected_cue {
        match info
            .lists
            .iter()
            .find(|l| cues::find(&l.cues, cue).is_some())
        {
            Some(list) => state.selected_cue_list = Some(list.id),
            None => state.selected_cue = None,
        }
    }
    if state
        .selected_cue_list
        .is_none_or(|id| !info.lists.iter().any(|l| l.id == id))
    {
        state.selected_cue_list = info.armed.or(info.lists.first().map(|l| l.id));
    }

    let mut open = state.show_cue_lists;
    Window::new("Cue lists")
        .open(&mut open)
        .collapsible(false)
        .default_pos([220.0, 80.0])
        .default_size([1000.0, 640.0])
        .show(ctx, |ui| {
            let height = ui.available_height();
            ui.horizontal_top(|ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(200.0, height),
                    Layout::top_down(Align::Min),
                    |ui| lists_column(ui, info, state, actions),
                );
                ui.separator();
                let list = state
                    .selected_cue_list
                    .and_then(|id| info.lists.iter().find(|l| l.id == id));
                let Some(list) = list else {
                    kit::empty_state(
                        ui,
                        "No cue lists yet",
                        "A cue list is the running order of a show. Add one on the left.",
                    );
                    return;
                };
                ui.allocate_ui_with_layout(
                    egui::vec2(380.0, height),
                    Layout::top_down(Align::Min),
                    |ui| list_column(ui, info, list, state, actions),
                );
                ui.separator();
                ui.vertical(|ui| {
                    let chosen = state.selected_cue.and_then(|id| cues::find(&list.cues, id));
                    match chosen {
                        Some(cue) => {
                            ScrollArea::vertical()
                                .id_salt("cue-editor")
                                .auto_shrink([false, false])
                                .show(ui, |ui| cue_editor(ui, info, list, cue, actions));
                        }
                        None => kit::empty_state(
                            ui,
                            "Choose a cue",
                            "Choose a cue in the list to change what it does and when.",
                        ),
                    }
                });
            });
        });
    state.show_cue_lists = open;
}

fn lists_column(ui: &mut Ui, info: &CueInfo<'_>, state: &mut UiState, actions: &mut Vec<Action>) {
    ui.label(kit::caption("Lists"));
    ui.add_space(2.0);
    if Pill::new("Add list").show(ui).clicked() {
        actions.push(Action::AddCueList);
    }
    ui.add_space(theme::GAP);
    ScrollArea::vertical()
        .id_salt("cue-lists")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            for list in info.lists {
                let selected = state.selected_cue_list == Some(list.id);
                let armed = info.armed == Some(list.id);
                let frame = kit::row_frame(selected, false).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.set_min_height(theme::ROW_HEIGHT);
                    ui.spacing_mut().item_spacing.y = 0.0;
                    kit::text_row(ui, |ui| {
                        kit::led(ui, if armed { Led::On } else { Led::Off });
                        ui.add(
                            Label::new(kit::strong(&list.name))
                                .truncate()
                                .selectable(false),
                        );
                    });
                    let word = match (armed, list.cues.len()) {
                        (true, 1) => format!("{} · armed · 1 cue", list.number),
                        (true, n) => format!("{} · armed · {n} cues", list.number),
                        (false, 1) => format!("{} · 1 cue", list.number),
                        (false, n) => format!("{} · {n} cues", list.number),
                    };
                    ui.label(kit::hint(word));
                });
                let row = frame.response.interact(Sense::click());
                if row.clicked() {
                    state.selected_cue_list = Some(list.id);
                    state.selected_cue = None;
                }
            }
        });
}

fn list_column(
    ui: &mut Ui,
    info: &CueInfo<'_>,
    list: &CueList,
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    // The list's own settings.
    ui.horizontal(|ui| {
        let mut name = list.name.clone();
        if ui
            .add(kit::text_field(&mut name, "List name").desired_width(170.0))
            .changed()
        {
            actions.push(Action::RenameCueList(list.id, name));
        }
        let mut number = list.number as i32;
        if kit::stepper(
            ui,
            &mut number,
            0..=999,
            "the list number",
            |n| n.to_string(),
            |t| t.parse().ok(),
        ) {
            actions.push(Action::SetCueListNumber(list.id, number as u32));
        }
    });
    ui.horizontal(|ui| {
        let armed = info.armed == Some(list.id);
        let mut arm = armed;
        if kit::check(ui, &mut arm, "Armed")
            .on_hover_text("GO, the keyboard and MIDI controls act on the armed list")
            .changed()
            && arm
        {
            actions.push(Action::ArmCueList(list.id));
        }
        let mut only_armed = list.triggers_when_armed;
        if kit::check(ui, &mut only_armed, "Triggers only when armed")
            .on_hover_text(
                "Cues fire from their own MIDI and OSC triggers only while this list is \
                 armed; off, they fire whenever their trigger comes",
            )
            .changed()
        {
            actions.push(Action::SetTriggersWhenArmed(list.id, only_armed));
        }
    });
    ui.horizontal(|ui| {
        let add = Pill::new("Add cue").show(ui);
        kit::menu(&add, |ui| {
            for kind in NewCue::ALL {
                if ui.button(kind.label()).clicked() {
                    actions.push(Action::NewCue(list.id, kind));
                    ui.close();
                }
            }
        });
        let more = kit::icon_button(ui, Icon::More, "List actions");
        kit::menu(&more, |ui| {
            if ui.button("Remove list…").clicked() {
                actions.push(Action::RemoveCueList(list.id));
                ui.close();
            }
        });
    });
    ui.label(kit::hint(
        "A new cue goes into the chosen group, or after the chosen cue; a cue that is \
         not a group goes into a group of its own.",
    ));
    ui.add_space(4.0);

    let (_, next, last) = info
        .places
        .iter()
        .find(|(id, _, _)| *id == list.id)
        .copied()
        .unwrap_or((list.id, None, None));
    let steps: HashSet<CueId> = cues::steps(&list.cues).iter().map(|s| s.cue).collect();
    ScrollArea::vertical()
        .id_salt("cue-tree")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            if list.cues.is_empty() {
                kit::empty_state(ui, "No cues yet", "Add cues with Add cue above.");
            }
            let mut rows = Vec::new();
            flatten(&list.cues, 0, None, &mut rows);
            for (cue, depth, parent, index, siblings) in rows {
                let ctx = RowContext {
                    is_next: next == Some(cue.id),
                    is_last: last == Some(cue.id),
                    is_step: steps.contains(&cue.id),
                    running: info.running.contains(&cue.id),
                };
                tree_row(
                    ui,
                    info,
                    list,
                    cue,
                    depth,
                    (parent, index, siblings),
                    ctx,
                    state,
                    actions,
                );
            }
        });
}

type Row<'a> = (&'a Cue, usize, Option<CueId>, usize, usize);

fn flatten<'a>(cues: &'a [Cue], depth: usize, parent: Option<CueId>, out: &mut Vec<Row<'a>>) {
    for (index, cue) in cues.iter().enumerate() {
        out.push((cue, depth, parent, index, cues.len()));
        flatten(cue.children(), depth + 1, Some(cue.id), out);
    }
}

struct RowContext {
    is_next: bool,
    is_last: bool,
    is_step: bool,
    running: bool,
}

#[allow(clippy::too_many_arguments)]
fn tree_row(
    ui: &mut Ui,
    info: &CueInfo<'_>,
    list: &CueList,
    cue: &Cue,
    depth: usize,
    (parent, index, siblings): (Option<CueId>, usize, usize),
    ctx: RowContext,
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    let selected = state.selected_cue == Some(cue.id);
    let frame = kit::row_frame(selected, false).inner_margin(egui::Margin {
        left: 6 + 14 * depth.min(5) as i8,
        right: 0,
        top: 1,
        bottom: 1,
    });
    let response = frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.set_min_height(theme::ROW_HEIGHT);
            let light = if ctx.running {
                Some(Led::Pending)
            } else if ctx.is_last {
                Some(Led::On)
            } else if ctx.is_next {
                Some(Led::Off)
            } else {
                None
            };
            match light {
                Some(light) => {
                    kit::led(ui, light);
                }
                None => {
                    ui.add_space(14.0);
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let more = kit::icon_button(ui, Icon::More, "Cue actions");
                kit::menu(&more, |ui| {
                    if ui.button("Fire now").clicked() {
                        actions.push(Action::GoCue(cue.id));
                        ui.close();
                    }
                    if ui
                        .add_enabled(ctx.is_step && !ctx.is_next, Button::new("Set as next"))
                        .clicked()
                    {
                        actions.push(Action::SetNextCue(cue.id));
                        ui.close();
                    }
                    ui.separator();
                    if ui.add_enabled(index > 0, Button::new("Move up")).clicked() {
                        actions.push(Action::MoveCue(cue.id, list.id, parent, index - 1));
                        ui.close();
                    }
                    if ui
                        .add_enabled(index + 1 < siblings, Button::new("Move down"))
                        .clicked()
                    {
                        actions.push(Action::MoveCue(cue.id, list.id, parent, index + 1));
                        ui.close();
                    }
                    if ui.button("Duplicate").clicked() {
                        actions.push(Action::CopyCue(cue.id, list.id, parent, index + 1));
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Remove cue…").clicked() {
                        actions.push(Action::RemoveCue(cue.id));
                        ui.close();
                    }
                });
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let title = if cue.action.is_group() {
                        kit::strong(cue.title())
                    } else {
                        RichText::new(cue.title()).color(theme::INK_BODY)
                    };
                    ui.add(Label::new(title).truncate().selectable(false));
                    ui.add(
                        Label::new(kit::hint(cue_detail(cue, info)))
                            .truncate()
                            .selectable(false),
                    );
                });
            });
        });
    });
    let row = response.response.interact(Sense::click());
    if row.clicked() {
        state.selected_cue = Some(cue.id);
    }
    if row.double_clicked() {
        actions.push(Action::GoCue(cue.id));
    }
}

fn tenths_stepper(ui: &mut Ui, value: &mut f64, max: f64, spoken: &str) -> bool {
    let mut tenths = (*value * 10.0).round() as i32;
    let changed = kit::stepper(
        ui,
        &mut tenths,
        0..=(max * 10.0) as i32,
        spoken,
        |t| seconds_text(t as f64 / 10.0),
        |text| {
            text.trim_end_matches('s')
                .trim()
                .replace(',', ".")
                .parse::<f64>()
                .ok()
                .map(|s| (s * 10.0).round() as i32)
        },
    );
    if changed {
        *value = tenths as f64 / 10.0;
    }
    changed
}

fn label(ui: &mut Ui, text: &str) {
    ui.allocate_ui_with_layout(
        egui::vec2(120.0, theme::TOUCH),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.set_min_width(120.0);
            ui.label(text);
        },
    );
}

/// Leave as it is, or set on or off.
fn tri_state(ui: &mut Ui, value: &mut Option<bool>, on: &str, off: &str) -> bool {
    match kit::segmented(
        ui,
        *value,
        &[
            (None, "Leave", "Leave it as it is"),
            (Some(true), on, ""),
            (Some(false), off, ""),
        ],
    ) {
        Some(picked) => {
            *value = picked;
            true
        }
        None => false,
    }
}

fn db_stepper(ui: &mut Ui, value: &mut f32, spoken: &str) -> bool {
    let mut tenths = (*value * 10.0).round() as i32;
    let changed = kit::stepper(
        ui,
        &mut tenths,
        -1440..=240,
        spoken,
        |t| {
            let db = t as f32 / 10.0;
            if db < 0.0 {
                format!("−{:.1}", -db)
            } else {
                format!("{db:.1}")
            }
        },
        |text| {
            text.replace('−', "-")
                .trim_end_matches("dB")
                .trim()
                .parse::<f32>()
                .ok()
                .map(|d| (d * 10.0).round() as i32)
        },
    );
    if changed {
        *value = tenths as f32 / 10.0;
    }
    changed
}

fn chain_picker(ui: &mut Ui, info: &CueInfo<'_>, chain: &mut ChainId) {
    let pick = Pill::new(&info.chain_name(*chain)).show(ui);
    kit::menu(&pick, |ui| {
        for (id, name) in &info.chains {
            if ui.add(Button::selectable(*id == *chain, name)).clicked() {
                *chain = *id;
                ui.close();
            }
        }
    });
}

fn target_picker(ui: &mut Ui, info: &CueInfo<'_>, target: &mut CueTarget) {
    let pick = Pill::new(&info.target_name(*target)).show(ui);
    kit::menu(&pick, |ui| {
        ui.label(kit::caption("Chains"));
        for (id, name) in &info.chains {
            let here = *target == CueTarget::Chain { chain: *id };
            if ui.add(Button::selectable(here, name)).clicked() {
                *target = CueTarget::Chain { chain: *id };
                ui.close();
            }
        }
        if !info.plugins.is_empty() {
            ui.label(kit::caption("Plugins"));
        }
        for (id, name) in &info.plugins {
            let here = *target == CueTarget::Plugin { slot: *id };
            if ui.add(Button::selectable(here, name)).clicked() {
                *target = CueTarget::Plugin { slot: *id };
                ui.close();
            }
        }
    });
}

fn patch_editor(ui: &mut Ui, name: &str, patch: &mut PatchChange) {
    ui.horizontal(|ui| {
        label(ui, name);
        let kind = match patch {
            PatchChange::Unchanged => 0,
            PatchChange::Off => 1,
            PatchChange::Channel(_) => 2,
        };
        if let Some(picked) = kit::segmented(
            ui,
            kind,
            &[(0, "Leave", ""), (1, "None", ""), (2, "From channel", "")],
        ) {
            *patch = match picked {
                0 => PatchChange::Unchanged,
                1 => PatchChange::Off,
                _ => PatchChange::Channel(0),
            };
        }
        if let PatchChange::Channel(first) = patch {
            let mut n = *first as i32 + 1;
            if kit::stepper(
                ui,
                &mut n,
                1..=256,
                "the first channel",
                |n| n.to_string(),
                |t| t.parse().ok(),
            ) {
                *first = (n - 1) as u32;
            }
        }
    });
}

fn cue_editor(
    ui: &mut Ui,
    info: &CueInfo<'_>,
    _list: &CueList,
    original: &Cue,
    actions: &mut Vec<Action>,
) {
    let mut cue = original.clone();

    ui.horizontal(|ui| {
        ui.label(kit::heading(cue.action.kind_label()));
    });
    kit::section(ui, "Cue", |ui| {
        ui.horizontal(|ui| {
            label(ui, "Number");
            ui.add(kit::text_field(&mut cue.number, "None").desired_width(80.0));
        });
        ui.horizontal(|ui| {
            label(ui, "Name");
            ui.add(kit::text_field(&mut cue.name, "No name").desired_width(ui.available_width()));
        });
    });
    kit::section(ui, "When", |ui| {
        ui.horizontal(|ui| {
            label(ui, "Wait first");
            tenths_stepper(ui, &mut cue.pre_wait, 3600.0, "the wait before it fires");
        });
        if cue.action.can_fade() {
            ui.horizontal(|ui| {
                label(ui, "Fade over");
                tenths_stepper(ui, &mut cue.fade, 3600.0, "the fade");
            });
        }
        ui.horizontal(|ui| {
            label(ui, "Then hold for");
            tenths_stepper(ui, &mut cue.post_wait, 3600.0, "the wait after it");
        });
        ui.label(kit::hint(
            "Its wait counts from when its group fires. With a hold, the cues after it in \
             its group wait until its wait, fade and hold are over.",
        ));
    });

    kit::section(ui, "Does", |ui| match &mut cue.action {
        CueAction::Group { mode, .. } => {
            if let Some(picked) = kit::segmented(
                ui,
                *mode,
                &[
                    (
                        GroupMode::FireAll,
                        "Fire all",
                        "One step: every cue in it fires",
                    ),
                    (
                        GroupMode::StepInto,
                        "Step into",
                        "Each cue in it is a step of its own",
                    ),
                ],
            ) {
                *mode = picked;
            }
        }
        CueAction::Snapshot { snapshot } => {
            ui.horizontal(|ui| {
                label(ui, "Recalls");
                let pick = Pill::new(&info.snapshot_name(*snapshot)).show(ui);
                kit::menu(&pick, |ui| {
                    for (id, name) in &info.snapshots {
                        if ui
                            .add(Button::selectable(*snapshot == Some(*id), name))
                            .clicked()
                        {
                            *snapshot = Some(*id);
                            ui.close();
                        }
                    }
                });
            });
            ui.label(kit::hint(
                "With a fade, parameters and gains glide there; bypasses, mutes and MIDI \
                 change at once.",
            ));
        }
        CueAction::Gain {
            chain,
            input_gain_db,
            output_gain_db,
            mute,
        } => {
            ui.horizontal(|ui| {
                label(ui, "Chain");
                chain_picker(ui, info, chain);
            });
            for (name, value) in [
                ("Input gain", input_gain_db),
                ("Output gain", output_gain_db),
            ] {
                ui.horizontal(|ui| {
                    let mut set = value.is_some();
                    if kit::check(ui, &mut set, name).changed() {
                        *value = set.then_some(0.0);
                    }
                    if let Some(db) = value.as_mut() {
                        db_stepper(ui, db, &name.to_lowercase());
                        ui.label(kit::hint("dB"));
                    }
                });
            }
            ui.horizontal(|ui| {
                label(ui, "Mute");
                tri_state(ui, mute, "Mute", "Unmute");
            });
        }
        CueAction::PluginSnapshot {
            slot,
            snapshot,
            params,
        } => {
            ui.horizontal(|ui| {
                label(ui, "Plugin");
                let mut target = CueTarget::Plugin { slot: *slot };
                let pick = Pill::new(&info.target_name(target)).show(ui);
                kit::menu(&pick, |ui| {
                    for (id, name) in &info.plugins {
                        if ui.add(Button::selectable(*slot == *id, name)).clicked() {
                            target = CueTarget::Plugin { slot: *id };
                            ui.close();
                        }
                    }
                });
                if let CueTarget::Plugin { slot: picked } = target {
                    if picked != *slot {
                        *slot = picked;
                        *snapshot = None;
                        *params = None;
                    }
                }
            });
            let own: &[(PluginSnapshotId, String)] = info
                .plugin_snapshots
                .iter()
                .find(|(s, _)| *s == *slot)
                .map_or(&[], |(_, list)| list.as_slice());
            ui.horizontal(|ui| {
                label(ui, "Recalls");
                let pick = Pill::new(&info.plugin_snapshot_name(*slot, *snapshot)).show(ui);
                kit::menu(&pick, |ui| {
                    if own.is_empty() {
                        ui.label(kit::hint(
                            "This plugin has no snapshots: store one from its menu",
                        ));
                    }
                    for (id, name) in own {
                        if ui
                            .add(Button::selectable(*snapshot == Some(*id), name))
                            .clicked()
                        {
                            *snapshot = Some(*id);
                            ui.close();
                        }
                    }
                });
            });
            ui.horizontal(|ui| {
                label(ui, "Parameters");
                if let Some(some) = kit::segmented(
                    ui,
                    params.is_some(),
                    &[
                        (false, "All", "Everything the snapshot holds"),
                        (true, "Some", "Only the parameters ticked below"),
                    ],
                ) {
                    *params = some.then(Vec::new);
                }
            });
            if let Some(chosen) = params.as_mut() {
                if info.params.is_empty() {
                    ui.label(kit::hint("The plugin is missing or has no parameters."));
                }
                ScrollArea::vertical()
                    .id_salt("cue-params")
                    .max_height(220.0)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        for (id, name) in info.params {
                            let mut on = chosen.contains(id);
                            if kit::check(ui, &mut on, name).changed() {
                                if on {
                                    chosen.push(*id);
                                    chosen.sort_unstable();
                                } else {
                                    chosen.retain(|p| p != id);
                                }
                            }
                        }
                    });
            }
            ui.label(kit::hint(
                "With a fade, parameters glide there. With only some parameters, the \
                 plugin's full state is never loaded.",
            ));
        }
        CueAction::State {
            target,
            bypass,
            off,
            mute,
            midi_mute,
        } => {
            ui.horizontal(|ui| {
                label(ui, "Of");
                target_picker(ui, info, target);
            });
            ui.horizontal(|ui| {
                label(ui, "Bypass");
                tri_state(ui, bypass, "Bypass", "In");
            });
            if matches!(target, CueTarget::Plugin { .. }) {
                ui.horizontal(|ui| {
                    label(ui, "Processing");
                    tri_state(ui, off, "Off", "On");
                });
            }
            ui.horizontal(|ui| {
                label(ui, "Mute");
                tri_state(ui, mute, "Mute", "Unmute");
            });
            ui.horizontal(|ui| {
                label(ui, "MIDI mute");
                tri_state(ui, midi_mute, "Mute", "Unmute");
            });
        }
        CueAction::MidiMute { targets } => {
            ui.label(kit::hint(
                "Held notes ring on: a keyboard player moves from one sound to another.",
            ));
            let mut remove = None;
            for (index, switch) in targets.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    target_picker(ui, info, &mut switch.target);
                    let mut value = Some(switch.mute);
                    if kit::segmented(
                        ui,
                        value,
                        &[(Some(true), "Mute", ""), (Some(false), "Unmute", "")],
                    )
                    .map(|v| value = v)
                    .is_some()
                    {
                        switch.mute = value.unwrap_or(true);
                    }
                    if Pill::new("Remove").kind(Kind::Ghost).show(ui).clicked() {
                        remove = Some(index);
                    }
                });
            }
            if let Some(index) = remove {
                targets.remove(index);
            }
            let add = Pill::new("Add chain or plugin").show(ui);
            kit::menu(&add, |ui| {
                for (id, name) in &info.chains {
                    if ui.button(name).clicked() {
                        targets.push(MuteSwitch {
                            target: CueTarget::Chain { chain: *id },
                            mute: true,
                        });
                        ui.close();
                    }
                }
                for (id, name) in &info.plugins {
                    if ui.button(name).clicked() {
                        targets.push(MuteSwitch {
                            target: CueTarget::Plugin { slot: *id },
                            mute: true,
                        });
                        ui.close();
                    }
                }
            });
        }
        CueAction::MidiRoutes { routes } => {
            let mut remove = None;
            for (index, switch) in routes.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    let name = info
                        .routes
                        .iter()
                        .find(|(id, _)| *id == switch.route)
                        .map_or("a route that is gone".to_string(), |(_, n)| n.clone());
                    kit::check(ui, &mut switch.enabled, &name)
                        .on_hover_text("Ticked: switched on; not ticked: switched off");
                    if Pill::new("Remove").kind(Kind::Ghost).show(ui).clicked() {
                        remove = Some(index);
                    }
                });
            }
            if let Some(index) = remove {
                routes.remove(index);
            }
            let add = Pill::new("Add MIDI route")
                .enabled(!info.routes.is_empty())
                .show(ui)
                .on_disabled_hover_text("There are no MIDI routes yet (Setup → MIDI routing)");
            kit::menu(&add, |ui| {
                for (id, name) in &info.routes {
                    if ui.button(name).clicked() {
                        routes.push(RouteSwitch {
                            route: *id,
                            enabled: true,
                        });
                        ui.close();
                    }
                }
            });
        }
        CueAction::Tempo {
            bpm,
            time_signature,
        } => {
            ui.horizontal(|ui| {
                label(ui, "Tempo");
                let mut tenths = (*bpm * 10.0).round() as i32;
                if kit::stepper(
                    ui,
                    &mut tenths,
                    200..=4000,
                    "the tempo",
                    |t| format!("{:.1}", t as f64 / 10.0),
                    |text| {
                        text.trim()
                            .parse::<f64>()
                            .ok()
                            .map(|b| (b * 10.0).round() as i32)
                    },
                ) {
                    *bpm = tenths as f64 / 10.0;
                }
                ui.label(kit::hint("bpm"));
            });
            let mut sets = time_signature.is_some();
            if kit::check(ui, &mut sets, "Also set the time signature").changed() {
                *time_signature = sets.then(TimeSignature::default);
            }
            if let Some(signature) = time_signature {
                ui.horizontal(|ui| {
                    label(ui, "Time signature");
                    let mut num = signature.num as i32;
                    if kit::stepper(
                        ui,
                        &mut num,
                        1..=32,
                        "beats in a bar",
                        |n| n.to_string(),
                        |t| t.parse().ok(),
                    ) {
                        signature.num = num as u16;
                    }
                    ui.label("over");
                    for den in super::transport::DENOMINATORS {
                        let text = den.to_string();
                        if kit::toggle_chip(
                            ui,
                            den == signature.den,
                            &text,
                            &format!("{text} to a beat"),
                        )
                        .clicked()
                        {
                            signature.den = den;
                        }
                    }
                });
            }
        }
        CueAction::AudioRoute {
            chain,
            input,
            output,
        } => {
            ui.horizontal(|ui| {
                label(ui, "Chain");
                chain_picker(ui, info, chain);
            });
            patch_editor(ui, "Input", input);
            patch_editor(ui, "Output", output);
        }
        CueAction::ControllerMap { map } => {
            ui.horizontal(|ui| {
                label(ui, "Controls follow");
                let current = map
                    .and_then(|id| info.controller_maps.iter().find(|(m, _)| *m == id))
                    .map_or("No map".to_string(), |(_, n)| n.clone());
                let pick = Pill::new(&current).show(ui);
                kit::menu(&pick, |ui| {
                    if ui
                        .add(Button::selectable(map.is_none(), "No map"))
                        .clicked()
                    {
                        *map = None;
                        ui.close();
                    }
                    for (id, name) in &info.controller_maps {
                        if ui
                            .add(Button::selectable(*map == Some(*id), name))
                            .clicked()
                        {
                            *map = Some(*id);
                            ui.close();
                        }
                    }
                });
            });
            ui.label(kit::hint(
                "The same hardware drives something else from here on: maps are made in \
                 Setup → Controllers.",
            ));
        }
        CueAction::SendOsc {
            destination,
            message,
        } => {
            ui.horizontal(|ui| {
                label(ui, "To");
                let current = destination
                    .and_then(|id| info.osc_destinations.iter().find(|(d, _)| *d == id))
                    .map_or("Choose a destination".to_string(), |(_, n)| n.clone());
                let pick = Pill::new(&current).show(ui);
                kit::menu(&pick, |ui| {
                    if info.osc_destinations.is_empty() {
                        ui.label(kit::hint("Add destinations in Setup → OSC"));
                    }
                    for (id, name) in &info.osc_destinations {
                        if ui
                            .add(Button::selectable(*destination == Some(*id), name))
                            .clicked()
                        {
                            *destination = Some(*id);
                            ui.close();
                        }
                    }
                });
            });
            ui.add(
                kit::text_field(message, "/address 1 0.5 \"text\"")
                    .desired_width(ui.available_width())
                    .font(egui::TextStyle::Monospace),
            );
            ui.label(match olh_core::osc::parse_message(message) {
                Ok(parsed) => kit::hint(format!(
                    "Sends {parsed}. 1 is a whole number, 1.0 a decimal, \"text\" text."
                )),
                Err(err) => RichText::new(err).color(theme::ALERT),
            });
        }
        CueAction::SendMidi { port, messages } => {
            ui.horizontal(|ui| {
                label(ui, "To");
                let pick = Pill::new(if port.is_empty() {
                    "Choose an output"
                } else {
                    port.as_str()
                })
                .show(ui);
                kit::menu(&pick, |ui| {
                    for name in info.outputs {
                        if ui.add(Button::selectable(port == name, name)).clicked() {
                            *port = name.clone();
                            ui.close();
                        }
                    }
                });
            });
            ui.add(
                egui::TextEdit::multiline(messages)
                    .hint_text("C0 05; B0 07 64")
                    .desired_rows(3)
                    .desired_width(ui.available_width())
                    .font(egui::TextStyle::Monospace),
            );
            match cues::parse_midi_messages(messages) {
                Ok(parsed) => {
                    ui.label(kit::hint(match parsed.len() {
                        1 => "1 message, in hexadecimal; separate messages with ;".to_string(),
                        n => format!("{n} messages, in hexadecimal; separate messages with ;"),
                    }));
                }
                Err(problem) => {
                    kit::notice(ui, Tone::Caution, |ui| {
                        kit::text_row(ui, |ui| {
                            kit::led(ui, Led::Caution);
                            ui.label(problem);
                        });
                    });
                }
            }
        }
        CueAction::Note => {
            ui.label(kit::hint(
                "A note does nothing: its name is a reminder for whoever runs the show.",
            ));
        }
    });

    kit::section(ui, "Triggers", |ui| {
        ui.horizontal(|ui| {
            label(ui, "OSC address");
            let mut address = cue.osc_trigger.clone().unwrap_or_default();
            let edit = ui.add(
                kit::text_field(&mut address, "None")
                    .desired_width(ui.available_width())
                    .font(egui::TextStyle::Monospace),
            );
            if edit.changed() {
                let trimmed = address.trim();
                cue.osc_trigger = (!trimmed.is_empty()).then(|| trimmed.to_string());
            }
        });
        let hint = match cue.osc_trigger.as_deref() {
            Some(address) if !address.starts_with('/') => {
                RichText::new("An OSC address starts with /").color(theme::ALERT)
            }
            _ => kit::hint(
                "A message to this address fires the cue, whatever it carries (with OSC \
                 control on, Setup → OSC). Its menu's MIDI learn does the same for MIDI.",
            ),
        };
        ui.label(hint);
    });

    if cue != *original {
        actions.push(Action::UpdateCue(cue));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seconds_read_simply() {
        assert_eq!(seconds_text(0.0), "0 s");
        assert_eq!(seconds_text(2.5), "2.5 s");
        assert_eq!(seconds_text(3.04), "3 s");
        assert_eq!(seconds_text(12.0), "12 s");
    }

    #[test]
    fn cues_describe_what_they_do_and_when() {
        let info = CueInfo {
            lists: &[],
            armed: None,
            places: Vec::new(),
            running: HashSet::new(),
            chains: vec![(ChainId(1), "Vox".into())],
            plugins: vec![(SlotId(4), "Comp · Vox".into())],
            snapshots: vec![(SnapshotId(2), "Verse".into())],
            plugin_snapshots: vec![(SlotId(4), vec![(PluginSnapshotId(5), "Soft".into())])],
            params: &[],
            routes: Vec::new(),
            osc_destinations: Vec::new(),
            controller_maps: Vec::new(),
            outputs: &[],
        };
        let plugin = Cue::new(
            CueId(6),
            "",
            CueAction::PluginSnapshot {
                slot: SlotId(4),
                snapshot: Some(PluginSnapshotId(5)),
                params: Some(vec![0, 1]),
            },
        );
        assert_eq!(
            cue_detail(&plugin, &info),
            "Recalls Soft on Comp · Vox, 2 parameters"
        );
        let mut cue = Cue::new(
            CueId(3),
            "",
            CueAction::Snapshot {
                snapshot: Some(SnapshotId(2)),
            },
        );
        assert_eq!(cue_detail(&cue, &info), "Recalls Verse");
        cue.pre_wait = 1.0;
        cue.fade = 2.5;
        cue.post_wait = 3.0;
        assert_eq!(
            cue_detail(&cue, &info),
            "Recalls Verse · wait 1 s · fade 2.5 s · then 3 s"
        );
        let gone = Cue::new(
            CueId(4),
            "",
            CueAction::Gain {
                chain: ChainId(9),
                input_gain_db: None,
                output_gain_db: Some(-3.0),
                mute: None,
            },
        );
        assert_eq!(cue_detail(&gone, &info), "Gain of a chain that is gone");
    }
}
