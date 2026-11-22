//! OSC over UDP: a port listened on, and messages sent to controllers and
//! to the places send-OSC cues name.
//!
//! A thread waits for packets and hands every message in them over, with
//! where it came from; the control thread takes them when it next looks
//! (the waker tells it to look). Sending is done from the control thread on
//! the same socket, so replies come from the port controllers send to.

use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use olh_core::osc::{self, OscMessage};

type Waker = Arc<dyn Fn() + Send + Sync>;

/// A message as it arrived.
#[derive(Clone, Debug, PartialEq)]
pub struct Received {
    pub from: SocketAddr,
    pub message: OscMessage,
}

/// Listening for OSC on a UDP port.
pub struct OscServer {
    socket: Arc<UdpSocket>,
    incoming: Receiver<Received>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    port: u16,
}

impl OscServer {
    /// Listen on `port` on every network interface (0 picks a free port).
    pub fn open(port: u16, waker: Option<Waker>) -> io::Result<Self> {
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port))?;
        // Waking up now and then lets the thread see it is to stop.
        socket.set_read_timeout(Some(Duration::from_millis(200)))?;
        let port = socket.local_addr()?.port();
        let socket = Arc::new(socket);
        let (tx, incoming) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let socket = socket.clone();
            let stop = stop.clone();
            std::thread::Builder::new()
                .name("osc-in".into())
                .spawn(move || {
                    let mut buffer = vec![0u8; 65_536];
                    while !stop.load(Ordering::Relaxed) {
                        let (len, from) = match socket.recv_from(&mut buffer) {
                            Ok(got) => got,
                            Err(err)
                                if matches!(
                                    err.kind(),
                                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                                ) =>
                            {
                                continue
                            }
                            // A reply to a closed port elsewhere (ICMP) is
                            // reported here on some systems: not ours.
                            Err(_) => continue,
                        };
                        match osc::decode(&buffer[..len]) {
                            Ok(messages) => {
                                for message in messages {
                                    if tx.send(Received { from, message }).is_err() {
                                        return;
                                    }
                                }
                                if let Some(wake) = &waker {
                                    wake();
                                }
                            }
                            Err(err) => log::debug!("OSC from {from} not understood: {err}"),
                        }
                    }
                })?
        };
        log::info!("listening for OSC on UDP port {port}");
        Ok(Self {
            socket,
            incoming,
            stop,
            thread: Some(thread),
            port,
        })
    }

    /// The port it listens on.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Every message that arrived since this was last asked.
    pub fn take(&self) -> Vec<Received> {
        self.incoming.try_iter().collect()
    }

    /// Send a message to an address.
    pub fn send_to(&self, to: SocketAddr, message: &OscMessage) -> io::Result<()> {
        self.socket.send_to(&message.encode(), to).map(|_| ())
    }

    /// Send a message to a host (a name or an address) and port.
    pub fn send_host(&self, host: &str, port: u16, message: &OscMessage) -> io::Result<()> {
        let to = (host.trim(), port)
            .to_socket_addrs()?
            .find(SocketAddr::is_ipv4)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no IPv4 address"))?;
        self.send_to(to, message)
    }
}

impl Drop for OscServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// This computer's addresses on the network, for a controller to send to:
/// the one its traffic leaves by, and the loopback address for a
/// controller on the same computer. Found without sending anything.
pub fn local_addresses() -> Vec<IpAddr> {
    let mut found = Vec::new();
    if let Ok(socket) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)) {
        // Connecting a UDP socket only chooses a route.
        if socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).is_ok() {
            if let Ok(local) = socket.local_addr() {
                if !local.ip().is_unspecified() {
                    found.push(local.ip());
                }
            }
        }
    }
    found.push(IpAddr::V4(Ipv4Addr::LOCALHOST));
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use olh_core::osc::OscArg;
    use std::sync::atomic::AtomicUsize;
    use std::time::Instant;

    fn wait_for(server: &OscServer, count: usize) -> Vec<Received> {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut got = Vec::new();
        while got.len() < count && Instant::now() < deadline {
            got.extend(server.take());
            std::thread::sleep(Duration::from_millis(10));
        }
        got
    }

    #[test]
    fn messages_arrive_and_replies_go_back() {
        let woken = Arc::new(AtomicUsize::new(0));
        let counter = woken.clone();
        let server = OscServer::open(
            0,
            Some(Arc::new(move || {
                counter.fetch_add(1, Ordering::Relaxed);
            })),
        )
        .unwrap();
        let controller = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        controller
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let message = OscMessage::new("/GlobalSnapshots/Recall", vec![OscArg::Int(2)]);
        controller
            .send_to(&message.encode(), (Ipv4Addr::LOCALHOST, server.port()))
            .unwrap();
        // Something that is not OSC is passed over.
        controller
            .send_to(b"hello", (Ipv4Addr::LOCALHOST, server.port()))
            .unwrap();
        let got = wait_for(&server, 1);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].message, message);
        assert_eq!(got[0].from, controller.local_addr().unwrap());
        assert!(woken.load(Ordering::Relaxed) >= 1);

        // A reply reaches the controller.
        let reply = OscMessage::new("/DSPmeter", vec![OscArg::Float(0.25)]);
        server.send_to(got[0].from, &reply).unwrap();
        let mut buffer = [0u8; 256];
        let (len, _) = controller.recv_from(&mut buffer).unwrap();
        assert_eq!(osc::decode(&buffer[..len]).unwrap(), vec![reply.clone()]);
        server
            .send_host("localhost", controller.local_addr().unwrap().port(), &reply)
            .unwrap();
        let (len, _) = controller.recv_from(&mut buffer).unwrap();
        assert_eq!(osc::decode(&buffer[..len]).unwrap(), vec![reply]);
    }

    #[test]
    fn a_port_in_use_is_reported() {
        let first = OscServer::open(0, None).unwrap();
        assert!(OscServer::open(first.port(), None).is_err());
    }

    #[test]
    fn the_loopback_address_is_always_offered() {
        assert!(local_addresses().contains(&IpAddr::V4(Ipv4Addr::LOCALHOST)));
    }
}
