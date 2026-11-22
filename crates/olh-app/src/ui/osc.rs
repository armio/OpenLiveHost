//! The OSC window: control from a network switched on, its ports, where to
//! send to, the places send-OSC cues send to, and what has arrived.

use std::net::{IpAddr, SocketAddr};

use eframe::egui::{self, Label, RichText, ScrollArea, Window};
use olh_core::remote::{OscDestination, OscSettings};

use super::kit::{self, Kind, Led, Pill, Tone};
use super::{theme, Action, UiState};

pub struct OscInfo<'a> {
    pub settings: &'a OscSettings,
    /// The port being listened on, or why none is.
    pub status: Result<Option<u16>, String>,
    /// This computer's addresses.
    pub addresses: &'a [IpAddr],
    /// Controllers that have sent something.
    pub clients: Vec<IpAddr>,
    /// The last messages: seconds ago, from where, what.
    pub log: Vec<(f64, SocketAddr, String)>,
}

pub fn osc_window(
    ctx: &egui::Context,
    info: &OscInfo<'_>,
    state: &mut UiState,
    actions: &mut Vec<Action>,
) {
    if !state.show_osc {
        return;
    }
    let settings = info.settings;
    let mut open = true;
    Window::new("OSC")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_pos([380.0, 90.0])
        .show(ctx, |ui| {
            ui.set_width(520.0);
            ui.add(
                Label::new(kit::hint(
                    "Control from the network: Bitfocus Companion (its LiveProfessor module), a \
                     Stream Deck through it, QLab network cues, TouchOSC. They send the \
                     addresses LiveProfessor documents, which this follows.",
                ))
                .wrap(),
            );
            ui.add_space(theme::GAP);
            let mut enabled = settings.enabled;
            if kit::check(ui, &mut enabled, "OSC control on")
                .on_hover_text(
                    "Listen for OSC, and tell controllers what changes. Saved with the session.",
                )
                .changed()
            {
                actions.push(Action::SetOsc(
                    enabled,
                    settings.input_port,
                    settings.output_port,
                ));
            }
            ui.horizontal(|ui| {
                ui.label("Listen on port");
                let mut input = settings.input_port as i32;
                if kit::stepper(
                    ui,
                    &mut input,
                    1..=65_535,
                    "the port listened on",
                    |n| n.to_string(),
                    |t| t.trim().parse().ok(),
                ) {
                    actions.push(Action::SetOsc(
                        settings.enabled,
                        input as u16,
                        settings.output_port,
                    ));
                }
                ui.add_space(theme::GAP);
                ui.label("Reply to port");
                let mut output = settings.output_port as i32;
                if kit::stepper(
                    ui,
                    &mut output,
                    1..=65_535,
                    "the port controllers are told things on",
                    |n| n.to_string(),
                    |t| t.trim().parse().ok(),
                ) {
                    actions.push(Action::SetOsc(
                        settings.enabled,
                        settings.input_port,
                        output as u16,
                    ));
                }
            });
            match &info.status {
                Ok(Some(port)) => kit::notice(ui, Tone::Neutral, |ui| {
                    kit::text_row(ui, |ui| {
                        kit::led(ui, Led::On);
                        let addresses: Vec<String> =
                            info.addresses.iter().map(|a| a.to_string()).collect();
                        ui.label(format!(
                            "Listening on UDP port {port}. Send to {} on that port.",
                            addresses.join(" or ")
                        ));
                    });
                }),
                Ok(None) => {
                    ui.label(kit::hint("Off: nothing is listened for, and nothing sent."));
                }
                Err(problem) => kit::notice(ui, Tone::Alert, |ui| {
                    kit::text_row(ui, |ui| {
                        kit::led(ui, Led::Alert);
                        ui.label(format!(
                            "OSC is on but {problem}. Another program may be using the port: \
                             choose another."
                        ));
                    });
                }),
            }
            if !info.clients.is_empty() {
                let clients: Vec<String> = info.clients.iter().map(|c| c.to_string()).collect();
                ui.label(kit::hint(format!(
                    "Heard from {}; they are told what changes on port {}.",
                    clients.join(", "),
                    settings.output_port
                )));
            }

            kit::section(ui, "Destinations", |ui| {
                ui.label(kit::hint("Where send-OSC cues send to."));
                for destination in &settings.destinations {
                    destination_row(ui, destination, actions);
                }
                if Pill::new("Add destination").show(ui).clicked() {
                    actions.push(Action::AddOscDestination);
                }
            });

            kit::section(ui, "Last messages", |ui| {
                if info.log.is_empty() {
                    ui.label(kit::hint("Nothing has arrived yet."));
                }
                ScrollArea::vertical()
                    .id_salt("osc-log")
                    .max_height(180.0)
                    .show(ui, |ui| {
                        for (ago, from, text) in &info.log {
                            ui.label(
                                RichText::new(format!("{:>4.0} s  {:<15}  {text}", ago, from.ip()))
                                    .font(theme::mono(theme::SIZE_SMALL))
                                    .color(theme::INK_BODY),
                            );
                        }
                    });
            });
        });
    if !open {
        state.show_osc = false;
    }
}

fn destination_row(ui: &mut egui::Ui, destination: &OscDestination, actions: &mut Vec<Action>) {
    ui.horizontal(|ui| {
        let mut changed = destination.clone();
        let mut edited = false;
        edited |= ui
            .add(kit::text_field(&mut changed.name, "Name").desired_width(120.0))
            .changed();
        edited |= ui
            .add(kit::text_field(&mut changed.host, "Address").desired_width(140.0))
            .on_hover_text("An IP address or a host name")
            .changed();
        let mut port = changed.port as i32;
        if kit::stepper(
            ui,
            &mut port,
            1..=65_535,
            "the destination's port",
            |n| n.to_string(),
            |t| t.trim().parse().ok(),
        ) {
            changed.port = port as u16;
            edited = true;
        }
        if edited {
            actions.push(Action::UpdateOscDestination(changed));
        }
        if Pill::new("Remove")
            .kind(Kind::Ghost)
            .show(ui)
            .on_hover_text("Cues that send here then send nowhere")
            .clicked()
        {
            actions.push(Action::RemoveOscDestination(destination.id));
        }
    });
}
