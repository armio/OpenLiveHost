//! What the app asks before doing something that cannot be undone.
//!
//! Each question names the thing, says what is lost, and labels the button
//! that goes ahead with the action itself.

use super::kit::Confirmation;
use olh_core::ChainLinks;

fn count(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

/// What is about to replace a session with unsaved changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Leaving {
    /// A new, empty session.
    New,
    /// Another session, from a file.
    Open,
    /// Quitting: the window's close button, ⌘Q, or the menu.
    Quit,
}

/// Before a session with unsaved changes is left. Three ways out: save
/// and go on (the main button), go on without saving (`alternative`), or
/// stay (Cancel). Nothing is closed or stopped until one is chosen.
pub fn unsaved_changes(session: &str, leaving: Leaving) -> Confirmation {
    let name = if session.is_empty() {
        "This session".to_string()
    } else {
        format!("“{session}”")
    };
    let (title, then) = match leaving {
        Leaving::New => ("Save changes before a new session?", "Save"),
        Leaving::Open => ("Save changes before opening another session?", "Save"),
        Leaving::Quit => ("Save changes before quitting?", "Save and quit"),
    };
    Confirmation {
        title: title.to_string(),
        body: format!(
            "{name} has changes that were not saved. Without saving they are lost; \
             Cancel keeps the session open and the audio running."
        ),
        confirm: then.to_string(),
        alternative: Some(
            match leaving {
                Leaving::Quit => "Quit without saving",
                _ => "Don’t save",
            }
            .to_string(),
        ),
    }
}

/// Before a chain that anything goes with is removed: its plugins, its
/// connections, MIDI routes and controls are named and counted.
pub fn remove_chain(name: &str, links: ChainLinks) -> Confirmation {
    let mut parts = Vec::new();
    if links.plugins > 0 {
        parts.push(count(links.plugins, "plugin", "plugins"));
    }
    if links.routes > 0 {
        parts.push(count(links.routes, "route", "routes"));
    }
    if links.midi_routes > 0 {
        parts.push(count(links.midi_routes, "MIDI route", "MIDI routes"));
    }
    if links.controls > 0 {
        parts.push(count(links.controls, "MIDI control", "MIDI controls"));
    }
    let what = match parts.as_slice() {
        [] => "nothing else".to_string(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    };
    Confirmation {
        title: format!("Remove {name}?"),
        body: format!(
            "Removing {name} affects {what}: they are removed with it{}. This cannot be \
             undone.",
            if links.plugins > 0 {
                ", and plugin settings are lost"
            } else {
                ""
            }
        ),
        confirm: format!("Remove {name}"),
        alternative: None,
    }
}

/// Before audio that is going out is restarted. `changes` says what the
/// restart changes, one line each.
pub fn restart_audio(device: &str, changes: &[String]) -> Confirmation {
    Confirmation {
        title: "Restart audio?".to_string(),
        body: format!(
            "Sound from {device} stops for a moment{}. If the new settings do not start, \
             nothing is heard until you go back to these, which are kept until then.",
            if changes.is_empty() {
                ", and starts again as it is".to_string()
            } else {
                format!(": {}", changes.join(" · "))
            }
        ),
        confirm: "Restart audio".to_string(),
        alternative: None,
    }
}

/// Before a plugin is removed from a chain.
pub fn remove_plugin(plugin: &str, chain: &str) -> Confirmation {
    Confirmation {
        title: format!("Remove {plugin}?"),
        body: format!(
            "It is taken out of {chain} and its settings are lost. Snapshots no \
             longer recall it. This cannot be undone."
        ),
        confirm: "Remove plugin".to_string(),
        alternative: None,
    }
}

/// Before a plugin is replaced with another.
pub fn replace_plugin(plugin: &str, with: &str, same_kind: bool) -> Confirmation {
    Confirmation {
        title: format!("Replace {plugin} with {with}?"),
        body: if same_kind {
            "It keeps its place, settings, snapshots and routing. This cannot be undone."
                .to_string()
        } else {
            format!(
                "{with} takes its place, name, bypass, mutes and routing, but starts with its \
                 own settings: those of {plugin}, its snapshots and controls of its \
                 parameters are lost. This cannot be undone."
            )
        },
        confirm: "Replace plugin".to_string(),
        alternative: None,
    }
}

/// Before a MIDI route is removed. `title` names it: `Keys → Piano`.
pub fn remove_midi_route(title: &str) -> Confirmation {
    Confirmation {
        title: format!("Remove {title}?"),
        body: "The route and what it lets through and changes are removed; notes it is \
               playing stop. This cannot be undone."
            .to_string(),
        confirm: "Remove route".to_string(),
        alternative: None,
    }
}

/// Before a cue is removed. `cues` is how many cues are inside it.
pub fn remove_cue(title: &str, cues: usize) -> Confirmation {
    Confirmation {
        title: format!("Remove {title}?"),
        body: match cues {
            0 => "Its settings are lost. This cannot be undone.".to_string(),
            1 => "It and the cue inside it are removed. This cannot be undone.".to_string(),
            n => format!("It and the {n} cues inside it are removed. This cannot be undone."),
        },
        confirm: "Remove cue".to_string(),
        alternative: None,
    }
}

/// Before a cue list is removed.
pub fn remove_cue_list(name: &str, cues: usize) -> Confirmation {
    Confirmation {
        title: format!("Remove the cue list {name}?"),
        body: format!(
            "It and its {} are removed. This cannot be undone.",
            count(cues, "cue", "cues")
        ),
        confirm: "Remove list".to_string(),
        alternative: None,
    }
}

/// Before a snapshot is deleted. `cues` is how many cues recall it.
pub fn delete_snapshot(name: &str, cues: usize) -> Confirmation {
    let consequence = if cues == 0 {
        "This cannot be undone.".to_string()
    } else {
        format!(
            "{} it; {} stay in the list and recall nothing. This cannot be undone.",
            if cues == 1 {
                "1 cue recalls".to_string()
            } else {
                format!("{cues} cues recall")
            },
            if cues == 1 { "it will" } else { "they will" }
        )
    };
    Confirmation {
        title: format!("Delete snapshot {name}?"),
        body: consequence,
        confirm: "Delete snapshot".to_string(),
        alternative: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn questions_name_the_thing_and_the_button_names_the_action() {
        let question = remove_chain(
            "Lead Vox",
            ChainLinks {
                plugins: 2,
                ..Default::default()
            },
        );
        assert_eq!(question.title, "Remove Lead Vox?");
        assert!(
            question.body.contains("affects 2 plugins:"),
            "{}",
            question.body
        );
        assert_eq!(question.confirm, "Remove Lead Vox");

        let question = remove_plugin("AUNBandEQ", "Lead Vox");
        assert_eq!(question.title, "Remove AUNBandEQ?");
        assert!(question.body.contains("Lead Vox"));
        assert_eq!(question.confirm, "Remove plugin");
    }

    #[test]
    fn removing_a_bus_counts_what_goes_with_it() {
        // A bus with no plugins: its routes and controls are still named.
        let question = remove_chain(
            "Main",
            ChainLinks {
                plugins: 0,
                routes: 3,
                midi_routes: 0,
                controls: 1,
            },
        );
        assert_eq!(question.title, "Remove Main?");
        assert!(
            question
                .body
                .starts_with("Removing Main affects 3 routes and 1 MIDI control:"),
            "{}",
            question.body
        );
        assert!(!question.body.contains("plugin"), "{}", question.body);
        assert_eq!(question.confirm, "Remove Main");

        let question = remove_chain(
            "Keys",
            ChainLinks {
                plugins: 1,
                routes: 1,
                midi_routes: 2,
                controls: 0,
            },
        );
        assert!(
            question
                .body
                .contains("1 plugin, 1 route and 2 MIDI routes:"),
            "{}",
            question.body
        );
    }

    #[test]
    fn restarting_audio_says_what_changes() {
        let question = restart_audio(
            "MacBook Pro Speakers",
            &["Output: MacBook Pro Speakers → Scarlett 2i2".to_string()],
        );
        assert_eq!(question.title, "Restart audio?");
        assert!(question
            .body
            .contains("Sound from MacBook Pro Speakers stops"));
        assert!(question.body.contains("→ Scarlett 2i2"));
        assert_eq!(question.confirm, "Restart audio");
    }

    #[test]
    fn leaving_unsaved_changes_offers_save_discard_and_cancel() {
        let quit = unsaved_changes("Friday show", Leaving::Quit);
        assert_eq!(quit.title, "Save changes before quitting?");
        assert!(quit.body.starts_with("“Friday show” has"));
        assert_eq!(quit.confirm, "Save and quit");
        assert_eq!(quit.alternative.as_deref(), Some("Quit without saving"));
        assert!(quit.body.contains("Cancel keeps"));

        let new = unsaved_changes("", Leaving::New);
        assert!(new.body.starts_with("This session has"));
        assert_eq!(new.confirm, "Save");
        assert_eq!(new.alternative.as_deref(), Some("Don’t save"));
        assert!(unsaved_changes("x", Leaving::Open)
            .title
            .contains("another session"));
    }

    #[test]
    fn removing_a_midi_route_names_it_and_its_notes() {
        let question = remove_midi_route("Keys → Piano");
        assert_eq!(question.title, "Remove Keys → Piano?");
        assert!(question.body.contains("notes it is playing stop"));
        assert_eq!(question.confirm, "Remove route");
    }

    #[test]
    fn deleting_a_snapshot_says_what_happens_to_its_cues() {
        let unused = delete_snapshot("Verse", 0);
        assert_eq!(unused.title, "Delete snapshot Verse?");
        assert_eq!(unused.body, "This cannot be undone.");

        let once = delete_snapshot("Verse", 1);
        assert!(
            once.body.starts_with("1 cue recalls it; it will stay"),
            "{}",
            once.body
        );
        let twice = delete_snapshot("Verse", 2);
        assert!(
            twice.body.starts_with("2 cues recall it; they will stay"),
            "{}",
            twice.body
        );
    }

    #[test]
    fn no_question_is_a_bare_are_you_sure() {
        for question in [
            unsaved_changes("A", Leaving::Quit),
            remove_chain(
                "A",
                ChainLinks {
                    plugins: 3,
                    ..Default::default()
                },
            ),
            restart_audio("A", &[]),
            remove_plugin("A", "B"),
            delete_snapshot("A", 2),
            remove_midi_route("Keys → Piano"),
            remove_cue("Verse", 2),
            remove_cue_list("Show", 0),
        ] {
            assert!(question.title.ends_with('?'));
            assert!(!question.title.to_lowercase().contains("are you sure"));
            assert!(!["OK", "Yes", "Confirm"].contains(&question.confirm.as_str()));
            assert!(
                question.body.contains("lost")
                    || question.body.contains("undone")
                    || question.body.contains("stops")
            );
        }
    }
}
