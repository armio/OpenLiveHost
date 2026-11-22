//! The engine's side of network control: OSC settings and destinations,
//! commands from controllers, what a controller is told, and cues fired by
//! their own OSC triggers.

use super::{Engine, EngineError};
use crate::osc::OscMessage;
use crate::remote::{EngineCommand, OscDestination, OscSettings, ShowState};
use crate::session::{CueId, OscDestinationId};

impl Engine {
    pub fn osc_settings(&self) -> &OscSettings {
        &self.osc_settings
    }

    /// Change whether OSC control is on, and its ports. Destinations are
    /// changed one by one.
    pub fn set_osc_settings(&mut self, enabled: bool, input_port: u16, output_port: u16) {
        let settings = &mut self.osc_settings;
        settings.enabled = enabled;
        settings.input_port = input_port;
        settings.output_port = output_port;
        self.modified = true;
    }

    /// A new place to send OSC to.
    pub fn add_osc_destination(
        &mut self,
        name: impl Into<String>,
        host: impl Into<String>,
        port: u16,
    ) -> OscDestinationId {
        let id = OscDestinationId(self.alloc_id());
        self.osc_settings.destinations.push(OscDestination {
            id,
            name: name.into(),
            host: host.into(),
            port,
        });
        self.modified = true;
        id
    }

    pub fn update_osc_destination(&mut self, destination: OscDestination) {
        if let Some(d) = self
            .osc_settings
            .destinations
            .iter_mut()
            .find(|d| d.id == destination.id)
        {
            *d = destination;
            self.modified = true;
        }
    }

    /// Remove a destination. Cues that sent to it send nowhere.
    pub fn remove_osc_destination(&mut self, id: OscDestinationId) {
        self.osc_settings.destinations.retain(|d| d.id != id);
        fn forget(cues: &mut [crate::cues::Cue], id: OscDestinationId) {
            for cue in cues {
                match &mut cue.action {
                    crate::cues::CueAction::SendOsc { destination, .. }
                        if *destination == Some(id) =>
                    {
                        *destination = None
                    }
                    crate::cues::CueAction::Group { cues, .. } => forget(cues, id),
                    _ => {}
                }
            }
        }
        for list in &mut self.cue_lists {
            forget(&mut list.cues, id);
        }
        self.modified = true;
    }

    /// The OSC messages send-OSC cues have fired since this was last asked,
    /// with where each goes.
    pub fn take_osc_out(&mut self) -> Vec<(OscDestination, OscMessage)> {
        std::mem::take(&mut self.osc_out)
    }

    /// What a controller shows: the snapshots, the one recalled, the next
    /// and the active cue, the tempo, whether the transport plays.
    pub fn show_state(&self) -> ShowState {
        let armed = self.armed_cue_list();
        let title = |id: Option<CueId>| id.and_then(|id| self.cue(id)).map(|(_, c)| c.title());
        ShowState {
            snapshots: self
                .snapshots
                .iter()
                .map(|s| (s.id, s.name.clone()))
                .collect(),
            recalled: self.last_recalled.map(|id| (id, self.snapshot_recalls)),
            next_cue: armed.and_then(|list| title(self.next_cue(list))),
            active_cue: armed.and_then(|list| title(self.last_fired_cue(list))),
            tempo: self.tempo(),
            playing: self.is_playing(),
        }
    }

    /// A cue by its number, or failing that its name, in the list with
    /// the given number (or name), or else in the armed list. In a list
    /// whose cues have no numbers, a number is a step's place, from 1.
    pub fn find_cue(&self, list: Option<&str>, cue: &str) -> Option<CueId> {
        let list = match list {
            Some(wanted) => self.cue_lists.iter().find(|l| {
                l.number.to_string() == wanted.trim() || l.name.eq_ignore_ascii_case(wanted.trim())
            })?,
            None => {
                let armed = self.armed_cue_list()?;
                self.cue_lists.iter().find(|l| l.id == armed)?
            }
        };
        let wanted = cue.trim();
        let mut by_number = None;
        let mut by_name = None;
        for top in &list.cues {
            top.walk(&mut |c| {
                if by_number.is_none() && c.number.trim() == wanted {
                    by_number = Some(c.id);
                }
                if by_name.is_none() && c.name.trim().eq_ignore_ascii_case(wanted) {
                    by_name = Some(c.id);
                }
            });
        }
        // `12` also finds the cue numbered `12.0`.
        if by_number.is_none() {
            if let Ok(number) = wanted.parse::<f64>() {
                for top in &list.cues {
                    top.walk(&mut |c| {
                        if by_number.is_none() && c.number.trim().parse::<f64>() == Ok(number) {
                            by_number = Some(c.id);
                        }
                    });
                }
            }
        }
        // A list whose cues have no numbers: `2` is its second step.
        let by_place = || {
            let place = wanted.parse::<usize>().ok()?.checked_sub(1)?;
            let numbered = list.cues.iter().any(|c| !c.number.trim().is_empty());
            if numbered {
                return None;
            }
            crate::cues::steps(&list.cues)
                .get(place)
                .map(|step| step.cue)
        };
        by_number.or(by_name).or_else(by_place)
    }

    /// Whether a cue's own trigger (MIDI or OSC) may fire it: always,
    /// unless its list says triggers work only while it is armed.
    pub(super) fn trigger_allowed(&self, cue: CueId) -> bool {
        match self.cue(cue) {
            Some((list, _)) => self
                .cue_list(list)
                .is_none_or(|l| !l.triggers_when_armed || self.armed_cue_list() == Some(list)),
            None => false,
        }
    }

    /// Fire every cue whose OSC trigger is this message's address. Returns
    /// the cues fired.
    pub fn fire_osc_triggers(&mut self, message: &OscMessage) -> Vec<CueId> {
        let mut wanted = Vec::new();
        for list in &self.cue_lists {
            for top in &list.cues {
                top.walk(&mut |c| {
                    if c.osc_trigger
                        .as_deref()
                        .is_some_and(|a| message.is(a.trim()))
                    {
                        wanted.push(c.id);
                    }
                });
            }
        }
        wanted.retain(|&cue| self.trigger_allowed(cue));
        for &cue in &wanted {
            let _ = self.fire_cue(cue);
        }
        wanted
    }

    /// Carry out what a controller asked for. Returns a word on what was
    /// done, for the status line.
    pub fn run_remote(&mut self, command: &EngineCommand) -> Result<Option<String>, EngineError> {
        let snapshot_name = |engine: &Engine, id| {
            engine
                .snapshot(id)
                .map(|s| format!("Recalled snapshot “{}”", s.name))
        };
        Ok(match command {
            EngineCommand::RecallSnapshotAt(index) => {
                let id = self
                    .snapshots
                    .get(*index)
                    .map(|s| s.id)
                    .ok_or_else(|| EngineError::NotFound(format!("snapshot {index}")))?;
                self.recall_snapshot(id)?;
                snapshot_name(self, id)
            }
            EngineCommand::RecallSnapshotNamed(name) => {
                let id = self
                    .snapshots
                    .iter()
                    .find(|s| s.name.trim().eq_ignore_ascii_case(name.trim()))
                    .map(|s| s.id)
                    .ok_or_else(|| EngineError::NotFound(format!("snapshot “{name}”")))?;
                self.recall_snapshot(id)?;
                snapshot_name(self, id)
            }
            EngineCommand::AddSnapshot => {
                let name = format!("Snapshot {}", self.snapshots.len() + 1);
                self.capture_snapshot(name.clone());
                Some(format!("Stored snapshot “{name}”"))
            }
            EngineCommand::UpdateSnapshot => self
                .update_last_snapshot()
                .and_then(|id| self.snapshot(id))
                .map(|s| format!("Updated snapshot “{}”", s.name)),
            EngineCommand::NextSnapshot => self
                .recall_next_snapshot()
                .and_then(|id| snapshot_name(self, id)),
            EngineCommand::PreviousSnapshot => self
                .recall_previous_snapshot()
                .and_then(|id| snapshot_name(self, id)),
            EngineCommand::RecallCue { list, cue } => {
                let id = self
                    .find_cue(list.as_deref(), cue)
                    .ok_or_else(|| EngineError::NotFound(format!("cue {cue}")))?;
                self.fire_cue(id)?;
                None
            }
            EngineCommand::NextCue => {
                self.go()?;
                None
            }
            EngineCommand::PreviousCue => {
                self.go_back()?;
                None
            }
            EngineCommand::StepUp => {
                self.step_cue(-1);
                None
            }
            EngineCommand::StepDown => {
                self.step_cue(1);
                None
            }
            EngineCommand::GoToTop => {
                self.go_to_top();
                None
            }
            EngineCommand::StopAllCues => {
                self.stop_all_cues();
                None
            }
            EngineCommand::TapTempo => {
                self.tap_tempo();
                None
            }
            EngineCommand::Tempo(bpm) => {
                self.set_tempo(*bpm);
                None
            }
            EngineCommand::StartStopTransport => {
                self.toggle_transport();
                None
            }
            EngineCommand::ReturnToZero => {
                self.return_to_zero();
                None
            }
            EngineCommand::ClockSyncOnOff => {
                self.toggle_clock_sync();
                Some(if self.midi_clock().sync {
                    "Following the MIDI clock".into()
                } else {
                    "Not following the MIDI clock".into()
                })
            }
            EngineCommand::StopAllNotes => {
                self.stop_all_notes();
                Some("Stopped all notes".into())
            }
        })
    }
}
