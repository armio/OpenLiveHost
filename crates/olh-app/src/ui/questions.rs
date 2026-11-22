//! What the app asks before doing something that cannot be undone.
//!
//! Each question names the thing, says what is lost, and labels the button
//! that goes ahead with the action itself.

use super::kit::Confirmation;

fn count(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

/// Before a new or another session replaces one with unsaved changes.
pub fn discard_changes(session: &str) -> Confirmation {
    let name = if session.is_empty() {
        "This session".to_string()
    } else {
        format!("“{session}”")
    };
    Confirmation {
        title: "Discard unsaved changes?".to_string(),
        body: format!("{name} has changes that were not saved. They are lost if you continue."),
        confirm: "Discard changes".to_string(),
    }
}

/// Before a chain that holds plugins is removed.
pub fn remove_chain(name: &str, plugins: usize) -> Confirmation {
    Confirmation {
        title: format!("Remove {name}?"),
        body: format!(
            "The chain, its {} and its routing are removed. Plugin settings \
             are lost, and this cannot be undone.",
            count(plugins, "plugin", "plugins")
        ),
        confirm: "Remove chain".to_string(),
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn questions_name_the_thing_and_the_button_names_the_action() {
        let question = remove_chain("Lead Vox", 2);
        assert_eq!(question.title, "Remove Lead Vox?");
        assert!(question.body.contains("2 plugins"), "{}", question.body);
        assert_eq!(question.confirm, "Remove chain");

        let question = remove_chain("Keys", 1);
        assert!(
            question.body.contains("its 1 plugin and"),
            "{}",
            question.body
        );

        let question = remove_plugin("AUNBandEQ", "Lead Vox");
        assert_eq!(question.title, "Remove AUNBandEQ?");
        assert!(question.body.contains("Lead Vox"));
        assert_eq!(question.confirm, "Remove plugin");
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
    fn unsaved_changes_are_named_after_the_session() {
        assert!(discard_changes("Friday show")
            .body
            .starts_with("“Friday show” has"));
        assert!(discard_changes("").body.starts_with("This session has"));
        assert_eq!(discard_changes("x").confirm, "Discard changes");
    }

    #[test]
    fn no_question_is_a_bare_are_you_sure() {
        for question in [
            discard_changes("A"),
            remove_chain("A", 3),
            remove_plugin("A", "B"),
            delete_snapshot("A", 2),
            remove_midi_route("Keys → Piano"),
            remove_cue("Verse", 2),
            remove_cue_list("Show", 0),
        ] {
            assert!(question.title.ends_with('?'));
            assert!(!question.title.to_lowercase().contains("are you sure"));
            assert!(!["OK", "Yes", "Confirm"].contains(&question.confirm.as_str()));
            assert!(question.body.contains("lost") || question.body.contains("undone"));
        }
    }
}
