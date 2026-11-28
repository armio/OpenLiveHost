//! The OSC window: control from a network switched on, its ports, where to
//! send to, the places send-OSC cues send to, and what has arrived.

use std::net::{IpAddr, SocketAddr};

use olh_core::remote::{OscDestination, OscSettings};

use super::kit::{self, Kind, Led, Pill, Tone};
use super::transport::{live_field, typed_stepper};
use super::{theme, Action, UiState};

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, Div, InteractiveElement, ParentElement, StatefulInteractiveElement, Styled,
};

use crate::ui::act::Frame;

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

/// One line of the log: how long ago, from where, what.
pub fn log_line(ago: f64, from: &SocketAddr, text: &str) -> String {
    format!("{:>4.0} s  {:<15}  {text}", ago, from.ip())
}

/// What the window says about listening.
fn status_line(port: u16, addresses: &[IpAddr]) -> String {
    let addresses: Vec<String> = addresses.iter().map(|a| a.to_string()).collect();
    format!(
        "Listening on UDP port {port}. Send to {} on that port.",
        addresses.join(" or ")
    )
}

/// The OSC window, when open.
pub fn osc_window(
    info: &OscInfo<'_>,
    state: &mut UiState,
    f: &mut Frame,
) -> Option<(usize, AnyElement)> {
    if !state.show_osc {
        return None;
    }
    let settings = info.settings;
    let (enabled, input_port, output_port) =
        (settings.enabled, settings.input_port, settings.output_port);

    let on = kit::check(
        "osc-enabled",
        enabled,
        "OSC control on",
        &f.act,
        move |_, actions, enabled| actions.push(Action::SetOsc(enabled, input_port, output_port)),
    )
    .tooltip(kit::tooltip_text(
        "Listen for OSC, and tell controllers what changes. Saved with the session.",
    ));
    let listen = typed_stepper(
        f,
        "osc-input-port",
        input_port as i32,
        1..=65_535,
        "the port listened on",
        |n| n.to_string(),
        |t| t.parse().ok(),
        move |_, actions, port| actions.push(Action::SetOsc(enabled, port as u16, output_port)),
    );
    let reply = typed_stepper(
        f,
        "osc-output-port",
        output_port as i32,
        1..=65_535,
        "the port controllers are told things on",
        |n| n.to_string(),
        |t| t.parse().ok(),
        move |_, actions, port| actions.push(Action::SetOsc(enabled, input_port, port as u16)),
    );
    let ports = kit::row()
        .flex_wrap()
        .gap(px(theme::TOUCH_GAP))
        .child(kit::body("Listen on port"))
        .child(listen)
        .child(kit::body("Reply to port").pl(px(theme::GAP)))
        .child(reply);

    let status = match &info.status {
        Ok(Some(port)) => kit::notice(
            Tone::Neutral,
            kit::text_row()
                .child(kit::led(Led::On))
                .child(kit::body(status_line(*port, info.addresses)).flex_1()),
        ),
        Ok(None) => kit::hint("Off: nothing is listened for, and nothing sent."),
        Err(problem) => kit::notice(
            Tone::Alert,
            kit::text_row().child(kit::led(Led::Alert)).child(
                kit::body(format!(
                    "OSC is on but {problem}. Another program may be using the port: choose \
                     another."
                ))
                .flex_1(),
            ),
        ),
    };
    let clients = (!info.clients.is_empty()).then(|| {
        let clients: Vec<String> = info.clients.iter().map(|c| c.to_string()).collect();
        kit::hint(format!(
            "Heard from {}; they are told what changes on port {}.",
            clients.join(", "),
            output_port
        ))
    });

    let mut destinations = kit::column()
        .gap(px(theme::TOUCH_GAP))
        .child(kit::hint("Where send-OSC cues send to."));
    for destination in &settings.destinations {
        destinations = destinations.child(destination_row(destination, f));
    }
    destinations = destinations.child(
        kit::row().child(
            Pill::new("osc-add-destination", "Add destination")
                .on_click(f.click(|| Action::AddOscDestination)),
        ),
    );

    let log = kit::column()
        .gap(px(4.0))
        .when(info.log.is_empty(), |this| {
            this.child(kit::hint("Nothing has arrived yet."))
        })
        .when(!info.log.is_empty(), |this| {
            this.child(
                kit::column()
                    .id("osc-log")
                    .max_h(px(180.0))
                    .overflow_y_scroll()
                    .children(info.log.iter().map(|(ago, from, text)| {
                        div()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .font_family(theme::MONO)
                            .text_size(px(theme::SIZE_SMALL))
                            .text_color(theme::INK_BODY)
                            .child(log_line(*ago, from, text))
                    })),
            )
        });

    let content = kit::column()
        .w_full()
        .gap(px(theme::TOUCH_GAP))
        .child(kit::hint(
            "Control from the network: Bitfocus Companion (its LiveProfessor module), a Stream \
             Deck through it, QLab network cues, TouchOSC. They send the addresses \
             LiveProfessor documents, which this follows.",
        ))
        .child(on)
        .child(ports)
        .child(status)
        .children(clients)
        .child(kit::section("Destinations", destinations))
        .child(kit::section("Last messages", log));
    Some(
        kit::Panel::new("osc", "OSC")
            .width(552.0)
            .at(380.0, 90.0)
            .show(
                state,
                f.window,
                &f.act,
                |state| state.show_osc = false,
                content,
            ),
    )
}

fn destination_row(destination: &OscDestination, f: &mut Frame) -> Div {
    let id = destination.id;
    let name = {
        let destination = destination.clone();
        live_field(
            f,
            ("osc-destination-name", id.0),
            &destination.name.clone(),
            "Name",
            move |_, actions, name| {
                actions.push(Action::UpdateOscDestination(OscDestination {
                    name,
                    ..destination.clone()
                }))
            },
        )
    };
    let host = {
        let destination = destination.clone();
        live_field(
            f,
            ("osc-destination-host", id.0),
            &destination.host.clone(),
            "Address",
            move |_, actions, host| {
                actions.push(Action::UpdateOscDestination(OscDestination {
                    host,
                    ..destination.clone()
                }))
            },
        )
    };
    let port = {
        let destination = destination.clone();
        typed_stepper(
            f,
            format!("osc-destination-port-{}", id.0),
            destination.port as i32,
            1..=65_535,
            "the destination's port",
            |n| n.to_string(),
            |t| t.parse().ok(),
            move |_, actions, port| {
                actions.push(Action::UpdateOscDestination(OscDestination {
                    port: port as u16,
                    ..destination.clone()
                }))
            },
        )
    };
    kit::row()
        .flex_wrap()
        .gap(px(theme::TOUCH_GAP))
        .child(name.element(f.cx).w(px(110.0)))
        .child(
            div()
                .id(("osc-destination-host-tip", id.0))
                .tooltip(kit::tooltip_text("An IP address or a host name"))
                .child(host.element(f.cx).w(px(130.0))),
        )
        .child(port)
        .child(
            Pill::new(("osc-destination-remove", id.0), "Remove")
                .kind(Kind::Ghost)
                .tooltip("Cues that send here then send nowhere")
                .on_click(f.click(move || Action::RemoveOscDestination(id))),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_lines_up_its_columns() {
        let from: SocketAddr = "192.168.1.20:53000".parse().unwrap();
        assert_eq!(log_line(3.2, &from, "/go"), "   3 s  192.168.1.20     /go");
    }

    #[test]
    fn listening_says_where_to_send() {
        let addresses: Vec<IpAddr> = vec!["10.0.0.2".parse().unwrap(), "::1".parse().unwrap()];
        assert_eq!(
            status_line(53000, &addresses),
            "Listening on UDP port 53000. Send to 10.0.0.2 or ::1 on that port."
        );
    }
}
