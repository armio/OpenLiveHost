//! OSC control end to end: a controller on this computer recalls a
//! snapshot, asks for the names, is told what changed, and a send-OSC cue
//! reaches its destination.

use std::net::{Ipv4Addr, UdpSocket};
use std::time::{Duration, Instant};

use olh_audio::osc_control::{OscControl, OscEvent};
use olh_core::builtin::BuiltinLoader;
use olh_core::osc::{self, OscArg, OscMessage};
use olh_core::{Cue, CueAction, CueId, Engine};

fn socket() -> UdpSocket {
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    socket
}

fn port(socket: &UdpSocket) -> u16 {
    socket.local_addr().unwrap().port()
}

/// Everything a socket gets until `done` says it has what it waits for (or
/// a few seconds pass), while the engine side keeps polling and sending.
fn gather(
    socket: &UdpSocket,
    done: impl Fn(&[OscMessage]) -> bool,
    control: &mut OscControl,
    engine: &mut Engine,
) -> (Vec<OscMessage>, Vec<String>) {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut got = Vec::new();
    let mut apps = Vec::new();
    let mut buffer = [0u8; 2048];
    while !done(&got) && Instant::now() < deadline {
        for event in control.poll(engine) {
            if let OscEvent::App(command) = event {
                apps.push(command);
            }
        }
        control.send(engine);
        if let Ok((len, _)) = socket.recv_from(&mut buffer) {
            got.extend(osc::decode(&buffer[..len]).unwrap());
        }
    }
    (got, apps)
}

#[test]
fn a_controller_drives_the_show_and_hears_back() {
    let mut engine = Engine::new(Box::new(BuiltinLoader));
    engine.add_chain("Vox", 1);
    engine.capture_snapshot("Verse");
    let chorus = engine.capture_snapshot("Chorus");
    let controller = socket();
    // The controller listens where it is told things.
    engine.set_osc_settings(true, 0, port(&controller));
    let mut control = OscControl::default();
    control.sync(&engine, None);
    let listening = control.status().unwrap().expect("listening");

    let send = |message: OscMessage| {
        controller
            .send_to(&message.encode(), (Ipv4Addr::LOCALHOST, listening))
            .unwrap();
    };

    // Before it has said anything, it is told nothing; then it asks for the
    // list and recalls the second snapshot.
    send(OscMessage::new("/GlobalSnapshots/Refresh", vec![]));
    let has = |address: &'static str, count: usize| {
        move |got: &[OscMessage]| got.iter().filter(|m| m.address == address).count() >= count
    };
    let (names, _) = gather(
        &controller,
        has("/GlobalSnapshots/Name", 2),
        &mut control,
        &mut engine,
    );
    let names: Vec<String> = names
        .iter()
        .filter(|m| m.address == "/GlobalSnapshots/Name")
        .filter_map(|m| m.args.first().and_then(OscArg::text))
        .collect();
    assert_eq!(names, ["Verse", "Chorus"]);

    send(OscMessage::new(
        "/GlobalSnapshots/Recall",
        vec![OscArg::Int(1)],
    ));
    let (told, _) = gather(
        &controller,
        has("/GlobalSnapshots/Recalled", 1),
        &mut control,
        &mut engine,
    );
    assert_eq!(engine.last_recalled_snapshot(), Some(chorus));
    assert!(
        told.iter().any(|m| m.address == "/GlobalSnapshots/Recalled"
            && m.args.first().and_then(OscArg::text).as_deref() == Some("Chorus")),
        "{told:?}"
    );

    // The DSP meter on request, and an application command for the
    // interface.
    send(OscMessage::new("/StatusPoll", vec![]));
    send(OscMessage::new("/Command/Project/SaveProject", vec![]));
    let (replies, apps) = gather(&controller, has("/DSPmeter", 1), &mut control, &mut engine);
    assert!(
        replies.iter().any(|m| m.address == "/DSPmeter"),
        "{replies:?}"
    );
    // The command may come in after the reply: keep polling a little.
    let mut apps = apps;
    let deadline = Instant::now() + Duration::from_secs(2);
    while apps.is_empty() && Instant::now() < deadline {
        for event in control.poll(&mut engine) {
            if let OscEvent::App(command) = event {
                apps.push(command);
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(apps, ["project/saveproject"]);
}

#[test]
fn a_send_osc_cue_reaches_its_destination() {
    let mut engine = Engine::new(Box::new(BuiltinLoader));
    let desk = socket();
    let destination = engine.add_osc_destination("Desk", "127.0.0.1", port(&desk));
    let list = engine.add_cue_list("Show");
    engine
        .add_cue(
            list,
            None,
            None,
            Cue::new(
                CueId(0),
                "",
                CueAction::SendOsc {
                    destination: Some(destination),
                    message: "/eos/cue/1/fire".into(),
                },
            ),
        )
        .unwrap();
    engine.set_osc_settings(true, 0, 9);
    let mut control = OscControl::default();
    control.sync(&engine, None);
    engine.go().unwrap();
    assert!(control.send(&mut engine).is_empty());
    let mut buffer = [0u8; 256];
    let (len, _) = desk.recv_from(&mut buffer).expect("the desk hears it");
    assert_eq!(
        osc::decode(&buffer[..len]).unwrap(),
        vec![OscMessage::new("/eos/cue/1/fire", vec![])]
    );

    // With OSC off, the cue says it could not send.
    engine.set_osc_settings(false, 0, 9);
    control.sync(&engine, None);
    engine.go_to_top();
    engine.go().unwrap();
    assert_eq!(control.send(&mut engine).len(), 1);
}
