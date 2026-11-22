//! The Tempo and transport window: the time signature, following a MIDI
//! beat clock, and how tap tempo averages.

use eframe::egui::{self, ComboBox, Label, ScrollArea, Window};
use olh_core::transport::{MidiClockSettings, TapSettings, TimeSignature};

use super::kit::{self, Led, Pill, Tone};
use super::{theme, Action, UiState};

pub struct TransportInfo<'a> {
    pub clock: &'a MidiClockSettings,
    /// A clock is arriving from the source now.
    pub arriving: bool,
    pub tap: TapSettings,
    pub time_signature: TimeSignature,
    pub playing: bool,
    pub position: String,
    pub tempo: f64,
    /// The MIDI inputs there are.
    pub inputs: &'a [String],
}

/// The denominators a time signature may have.
pub const DENOMINATORS: [u16; 6] = [1, 2, 4, 8, 16, 32];

/// Time signatures offered first.
pub const COMMON_SIGNATURES: [(u16, u16); 8] = [
    (4, 4),
    (3, 4),
    (2, 4),
    (6, 8),
    (5, 4),
    (7, 8),
    (12, 8),
    (9, 8),
];

pub fn transport_window(
    ctx: &egui::Context,
    info: &TransportInfo<'_>,
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    if !state.show_transport {
        return;
    }
    let mut open = true;
    // Taller than a small screen: it scrolls rather than run off it.
    let height = (ctx.content_rect().height() - 160.0).clamp(240.0, 760.0);
    Window::new("Tempo and transport")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .min_height(height)
        .default_pos([380.0, 90.0])
        .show(ctx, |ui| {
            ScrollArea::vertical()
                .max_height(height)
                .show(ui, |ui| window_body(ui, info, actions));
        });
    if !open {
        state.show_transport = false;
    }
}

fn window_body(ui: &mut egui::Ui, info: &TransportInfo<'_>, actions: &mut Vec<Action>) {
    ui.set_width(500.0);
    ui.add(
        Label::new(kit::hint(
            "Plugins are told the tempo, the time signature, where the transport is \
             and whether it plays: arpeggiators, drum machines and loopers start and \
             stop with it. Space plays and stops it when no field is being typed in.",
        ))
        .wrap(),
    );
    ui.add_space(theme::GAP);
    transport_row(ui, info, actions);

    kit::section(ui, "Time signature", |ui| {
        signature_editor(ui, info.time_signature, actions);
        ui.label(kit::hint(
            "Saved with the session; snapshots with the tempo, and tempo cues, can \
             change it.",
        ));
    });

    kit::section(ui, "MIDI clock", |ui| clock_settings(ui, info, actions));

    kit::section(ui, "Tap tempo", |ui| {
        let tap = info.tap;
        ui.horizontal(|ui| {
            ui.label("Average the last");
            let mut average = tap.average as i32;
            if kit::stepper(
                ui,
                &mut average,
                2..=16,
                "the taps averaged",
                |n| n.to_string(),
                |t| t.parse().ok(),
            ) {
                actions.push(Action::SetTapSettings(TapSettings {
                    average: average as u8,
                    ..tap
                }));
            }
            ui.label("taps");
        });
        let mut wait = tap.wait;
        if kit::check(ui, &mut wait, "Change the tempo only once all have come")
            .on_hover_text(
                "Otherwise the tempo follows from the second tap on. Three seconds \
                 without a tap starts afresh.",
            )
            .changed()
        {
            actions.push(Action::SetTapSettings(TapSettings { wait, ..tap }));
        }
    });
}

fn transport_row(ui: &mut egui::Ui, info: &TransportInfo<'_>, actions: &mut Vec<Action>) {
    ui.horizontal(|ui| {
        let (word, kind) = if info.playing {
            ("Stop", kit::Kind::Signal)
        } else {
            ("Play", kit::Kind::Glass)
        };
        if Pill::new(word)
            .kind(kind)
            .show(ui)
            .on_hover_text("Start or stop the transport (Space)")
            .clicked()
        {
            actions.push(Action::TogglePlay);
        }
        if Pill::new("To zero")
            .show(ui)
            .on_hover_text("Put the transport back at the start")
            .clicked()
        {
            actions.push(Action::ReturnToZero);
        }
        ui.add_space(theme::GAP);
        ui.label(kit::figure(&info.position));
        ui.label(kit::hint(format!(
            "{} · {:.1} bpm",
            info.time_signature, info.tempo
        )));
    });
}

/// The numerator stepped, the denominator chosen, and the common ones a
/// press away.
pub fn signature_editor(ui: &mut egui::Ui, signature: TimeSignature, actions: &mut Vec<Action>) {
    ui.horizontal(|ui| {
        let mut num = signature.num as i32;
        if kit::stepper(
            ui,
            &mut num,
            1..=32,
            "beats in a bar",
            |n| n.to_string(),
            |t| t.parse().ok(),
        ) {
            actions.push(Action::SetTimeSignature(TimeSignature {
                num: num as u16,
                ..signature
            }));
        }
        ui.label("over");
        // Chips, not a list: a fingertip each, and nothing to drop down
        // inside the header's popup.
        for den in DENOMINATORS {
            let text = den.to_string();
            if kit::toggle_chip(
                ui,
                den == signature.den,
                &text,
                &format!("{text} to a beat"),
            )
            .clicked()
            {
                actions.push(Action::SetTimeSignature(TimeSignature { den, ..signature }));
            }
        }
    });
    ui.horizontal_wrapped(|ui| {
        for (num, den) in COMMON_SIGNATURES {
            let candidate = TimeSignature { num, den };
            let text = candidate.to_string();
            if kit::toggle_chip(
                ui,
                candidate == signature,
                &text,
                &format!("Time signature {text}"),
            )
            .clicked()
            {
                actions.push(Action::SetTimeSignature(candidate));
            }
        }
    });
}

fn clock_settings(ui: &mut egui::Ui, info: &TransportInfo<'_>, actions: &mut Vec<Action>) {
    let clock = info.clock;
    let set = |actions: &mut Vec<Action>, settings: MidiClockSettings| {
        actions.push(Action::SetMidiClock(settings));
    };
    let mut sync = clock.sync;
    if kit::check(ui, &mut sync, "Follow a MIDI clock")
        .on_hover_text(
            "The tempo follows the clock's ticks; its start, stop and song position move the \
             transport. MIDI learn and OSC can switch this too.",
        )
        .changed()
    {
        set(
            actions,
            MidiClockSettings {
                sync,
                ..clock.clone()
            },
        );
    }
    ui.horizontal(|ui| {
        ui.label("From");
        let shown = clock.source.clone().unwrap_or_else(|| "Any input".into());
        ComboBox::from_id_salt("clock-source")
            .selected_text(shown)
            .width(220.0)
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(clock.source.is_none(), "Any input")
                    .clicked()
                {
                    set(
                        actions,
                        MidiClockSettings {
                            source: None,
                            ..clock.clone()
                        },
                    );
                }
                for name in info.inputs {
                    let chosen = clock.source.as_deref() == Some(name.as_str());
                    if ui.selectable_label(chosen, name).clicked() {
                        set(
                            actions,
                            MidiClockSettings {
                                source: Some(name.clone()),
                                ..clock.clone()
                            },
                        );
                    }
                }
                if let Some(missing) = clock.source.as_ref().filter(|s| !info.inputs.contains(s)) {
                    ui.label(kit::hint(format!("{missing} (not connected)")));
                }
            });
    });
    if clock.sync {
        kit::notice(
            ui,
            if info.arriving {
                Tone::Neutral
            } else {
                Tone::Caution
            },
            |ui| {
                kit::text_row(ui, |ui| {
                    kit::led(ui, if info.arriving { Led::On } else { Led::Caution });
                    ui.label(if info.arriving {
                        format!("A clock is arriving: {:.2} bpm.", info.tempo)
                    } else {
                        "No clock is arriving. The tempo stays as it is until one does.".into()
                    });
                });
            },
        );
    }
    ui.horizontal(|ui| {
        ui.label("Offset");
        let mut offset = clock.offset_ms.round() as i32;
        if kit::stepper(
            ui,
            &mut offset,
            -200..=200,
            "the clock offset",
            |n| format!("{n} ms"),
            |t| t.trim_end_matches("ms").trim().parse().ok(),
        ) {
            set(
                actions,
                MidiClockSettings {
                    offset_ms: offset as f64,
                    ..clock.clone()
                },
            );
        }
        ui.add_space(theme::GAP);
        ui.label("Average over");
        let mut averaging = clock.averaging as i32;
        if kit::stepper(
            ui,
            &mut averaging,
            6..=96,
            "the ticks averaged",
            |n| n.to_string(),
            |t| t.parse().ok(),
        ) {
            set(
                actions,
                MidiClockSettings {
                    averaging: averaging as u32,
                    ..clock.clone()
                },
            );
        }
        ui.label("ticks");
    });
    ui.label(kit::hint(
        "The offset tells plugins the transport is that much ahead of the clock (behind \
         if negative), making up for the time it takes to arrive. 24 ticks are a beat: more \
         are steadier, fewer follow a change sooner.",
    ));
    let mut ignore = clock.ignore_transport;
    if kit::check(ui, &mut ignore, "Tempo only")
        .on_hover_text("Ignore the clock's start, stop and song position")
        .changed()
    {
        set(
            actions,
            MidiClockSettings {
                ignore_transport: ignore,
                ..clock.clone()
            },
        );
    }
}
