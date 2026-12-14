//! What is wrong now, one problem at a time: which chain, which plugin, what
//! it does to the signal, and what fixes it. The status line shows how many
//! there are; the Issues window lists them and is used from the keyboard as
//! well as by pointer.

use std::collections::HashMap;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, InteractiveElement, ParentElement, StatefulInteractiveElement, Styled,
};
use olh_core::{ChainId, SlotId};

use super::chains::SlotState;
use super::kit::{self, Kind, Led, Pill};
use super::{theme, Action, ChainView, MeterState, UiState};
use crate::ui::act::Frame;

/// What can be done about a problem.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fix {
    Replace(SlotId),
    Remove(SlotId),
    Restart(SlotId),
    ShowChain(ChainId),
    Dismiss,
}

impl Fix {
    pub fn label(self) -> &'static str {
        match self {
            Fix::Replace(_) => "Replace…",
            Fix::Remove(_) => "Remove…",
            Fix::Restart(_) => "Restart",
            Fix::ShowChain(_) => "Show chain",
            Fix::Dismiss => "Dismiss",
        }
    }

    pub fn action(self) -> Action {
        match self {
            Fix::Replace(id) => Action::StartReplacingPlugin(id),
            Fix::Remove(id) => Action::RemovePlugin(id),
            Fix::Restart(id) => Action::RestartPlugin(id),
            Fix::ShowChain(id) => Action::ShowChain(id),
            Fix::Dismiss => Action::DismissSessionNotes,
        }
    }
}

/// One problem.
#[derive(Clone, Debug, PartialEq)]
pub struct Issue {
    /// Where it is: the chain, if it is on one.
    pub chain: Option<(ChainId, String)>,
    /// The plugin, if it is about one.
    pub plugin: Option<(SlotId, String)>,
    /// What is wrong, in a few words.
    pub problem: String,
    /// What it does to what is heard.
    pub effect: String,
    /// What can be done about it, first the likeliest.
    pub fixes: Vec<Fix>,
}

impl Issue {
    /// "Lead Vox · Pro-Q 3", or what there is of it.
    pub fn place(&self) -> String {
        match (&self.chain, &self.plugin) {
            (Some((_, chain)), Some((_, plugin))) => format!("{chain} · {plugin}"),
            (Some((_, chain)), None) => chain.clone(),
            (None, Some((_, plugin))) => plugin.clone(),
            (None, None) => "Session".to_string(),
        }
    }
}

/// Every problem there is now: plugins missing or not running, chains
/// silenced for invalid audio, then what opening the session reported that
/// none of those covers.
pub fn issues(
    chains: &[ChainView],
    meters: &HashMap<ChainId, MeterState>,
    notes: &[String],
) -> Vec<Issue> {
    let mut found = Vec::new();
    for chain in chains {
        let at = Some((chain.id, chain.name.clone()));
        for slot in &chain.slots {
            let state = SlotState::of(slot);
            if !matches!(state, SlotState::Missing | SlotState::NotRunning) {
                continue;
            }
            let id = slot.id;
            let effect = if slot.is_instrument {
                "It plays nothing: this chain is silent from it".to_string()
            } else {
                "The signal passes it unprocessed".to_string()
            };
            let (problem, fixes) = if state == SlotState::Missing {
                (
                    if slot.name == slot.plugin {
                        "Missing on this computer".to_string()
                    } else {
                        format!("{} is missing on this computer", slot.plugin)
                    },
                    vec![Fix::Replace(id), Fix::Remove(id)],
                )
            } else {
                (
                    slot.error
                        .clone()
                        .unwrap_or_else(|| "Not running".to_string()),
                    vec![Fix::Restart(id), Fix::Replace(id)],
                )
            };
            found.push(Issue {
                chain: at.clone(),
                plugin: Some((id, slot.name.clone())),
                problem,
                effect,
                fixes,
            });
        }
        let faults = meters.get(&chain.id).map_or(0, |m| m.faults);
        if faults > 0 {
            found.push(Issue {
                chain: at,
                plugin: None,
                problem: format!("A plugin gave invalid audio {faults} times"),
                effect: "Each time, this chain's output was silenced to protect the speakers"
                    .to_string(),
                fixes: vec![Fix::ShowChain(chain.id)],
            });
        }
    }
    // What opening the session said about a plugin is already above, as it
    // is now.
    let named: Vec<&str> = chains
        .iter()
        .flat_map(|c| &c.slots)
        .filter(|s| matches!(SlotState::of(s), SlotState::Missing | SlotState::NotRunning))
        .map(|s| s.plugin.as_str())
        .collect();
    for note in notes {
        if named.iter().any(|plugin| note.starts_with(plugin)) {
            continue;
        }
        found.push(Issue {
            chain: None,
            plugin: None,
            problem: note.clone(),
            effect: "Reported when the session was opened".to_string(),
            fixes: vec![Fix::Dismiss],
        });
    }
    found
}

/// An issue's buttons: its fixes, then Show chain if it is on one.
fn issue_buttons(issue: &Issue) -> Vec<Fix> {
    let mut fixes = issue.fixes.clone();
    if let Some((id, _)) = &issue.chain {
        if !fixes.contains(&Fix::ShowChain(*id)) {
            fixes.push(Fix::ShowChain(*id));
        }
    }
    fixes
}

/// The buttons of the Issues window in the order the keyboard goes
/// through them.
pub fn buttons(issues: &[Issue]) -> Vec<Fix> {
    issues.iter().flat_map(issue_buttons).collect()
}

/// "1 issue", "3 issues".
pub fn count_label(count: usize) -> String {
    if count == 1 {
        "1 issue".to_string()
    } else {
        format!("{count} issues")
    }
}

/// The Issues window.
pub fn issues_window(
    issues: &[Issue],
    state: &mut UiState,
    f: &mut Frame,
) -> Option<(usize, AnyElement)> {
    if !state.show_issues {
        return None;
    }
    let focused = state.issue_focus;
    let mut index = 0usize;
    let mut rows = Vec::new();
    for (n, issue) in issues.iter().enumerate() {
        let mut buttons = kit::row().gap(px(theme::TOUCH_GAP)).flex_wrap();
        for fix in issue_buttons(issue) {
            let ring = focused == Some(index);
            let label = fix.label();
            let what = format!("{label} — {}", issue.place());
            buttons = buttons.child(
                div()
                    .rounded(px(theme::RADIUS_ROW + 2.0))
                    .p(px(2.0))
                    .when(ring, |this| this.border_2().border_color(theme::RING_LOUD))
                    .child(
                        Pill::new(("issue-fix", index), label)
                            .kind(Kind::Glass)
                            .tooltip(what)
                            .on_click(f.click(move || fix.action())),
                    ),
            );
            index += 1;
        }
        rows.push(
            kit::column()
                .id(("issue", n))
                .role(gpui_kit::Role::Group)
                .aria_label(format!(
                    "{}: {}. {}",
                    issue.place(),
                    issue.problem,
                    issue.effect
                ))
                .gap(px(4.0))
                .py(px(8.0))
                .border_t_1()
                .border_color(theme::HAIRLINE)
                .child(
                    kit::row()
                        .gap(px(6.0))
                        .child(kit::led(Led::Alert))
                        .child(kit::strong(issue.place())),
                )
                .child(kit::body(issue.problem.clone()))
                .child(kit::soft(issue.effect.clone()))
                .child(buttons),
        );
    }
    let content = kit::column()
        .gap(px(4.0))
        .child(kit::hint(
            "Tab moves between the buttons, Return presses one, Escape closes.",
        ))
        .when(issues.is_empty(), |this| {
            this.child(kit::body("Nothing is wrong right now."))
        })
        .children(rows);
    let title = if issues.is_empty() {
        "Issues".to_string()
    } else {
        format!("Issues · {}", issues.len())
    };
    Some(
        kit::Panel::new("issues", title)
            .width(420.0)
            .at(300.0, 140.0)
            .show(
                state,
                f.window,
                &f.act,
                |state| {
                    state.show_issues = false;
                    state.issue_focus = None;
                },
                content,
            ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::chains::tests::{chain, slot};

    #[test]
    fn each_issue_says_where_it_is_what_it_does_and_how_to_fix_it() {
        let mut vox = chain(1, "Lead Vox", &[]);
        let mut missing = slot(10, "Pro-Q 3");
        missing.loaded = false;
        let mut stuck = slot(11, "Comp");
        stuck.active = false;
        stuck.error = Some("Not running: it is stereo only".to_string());
        vox.slots = vec![missing, stuck, slot(12, "EQ")];
        let notes = vec![
            "Pro-Q 3: not found".to_string(),
            "a route was dropped: no such chain".to_string(),
        ];
        let found = issues(&[vox], &HashMap::new(), &notes);
        assert_eq!(found.len(), 3, "{found:#?}");
        assert_eq!(found[0].place(), "Lead Vox · Pro-Q 3");
        assert_eq!(found[0].problem, "Missing on this computer");
        assert_eq!(found[0].effect, "The signal passes it unprocessed");
        assert_eq!(found[0].fixes[0], Fix::Replace(SlotId(10)));
        assert!(matches!(
            found[0].fixes[0].action(),
            Action::StartReplacingPlugin(SlotId(10))
        ));
        assert_eq!(found[1].problem, "Not running: it is stereo only");
        assert_eq!(found[1].fixes[0], Fix::Restart(SlotId(11)));
        // What opening said about Pro-Q 3 is already there; the rest is not.
        assert_eq!(found[2].place(), "Session");
        assert_eq!(found[2].problem, "a route was dropped: no such chain");
        // The keyboard goes through every button, Show chain included.
        let order = buttons(&found);
        assert_eq!(order.len(), 2 + 1 + 2 + 1 + 1);
        assert_eq!(order[2], Fix::ShowChain(ChainId(1)));
        assert_eq!(order[6], Fix::Dismiss);
        assert_eq!(count_label(1), "1 issue");
        assert_eq!(count_label(3), "3 issues");
    }

    #[test]
    fn invalid_audio_is_an_issue_of_its_chain() {
        let main = chain(2, "Main", &[]);
        let mut meters = HashMap::new();
        meters.insert(
            ChainId(2),
            MeterState {
                faults: 4,
                ..Default::default()
            },
        );
        let found = issues(&[main], &meters, &[]);
        assert_eq!(found.len(), 1);
        assert!(found[0].effect.contains("silenced"));
        assert_eq!(found[0].fixes, [Fix::ShowChain(ChainId(2))]);
    }
}
