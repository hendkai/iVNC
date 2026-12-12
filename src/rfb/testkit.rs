//! Synthetic loopback RFB server for tests. It only ever listens on 127.0.0.1
//! with an OS-assigned port, speaks a scripted RFB 3.8 (or 3.3) handshake with
//! "None" security and records the client messages it receives. No real Mac,
//! credentials or screen content are involved.
//!
//! Test isolation: starting a server registers its port for the calling test
//! thread. `spawn_session` (test builds only) refuses every target that is not
//! a registered loopback port, so no test can reach a LAN host, resolve a name
//! or touch a service that happens to listen on a well-known local port.

use std::{
    cell::RefCell,
    io::{Read, Write},
    net::{IpAddr, TcpListener, TcpStream},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

thread_local! {
    static REGISTERED_PORTS: RefCell<Vec<u16>> = const { RefCell::new(Vec::new()) };
}

/// Panics unless `host:port` is a loopback address literal on a port that a
/// `MockServer` started by the current test thread listens on.
pub(crate) fn assert_isolated_test_target(host: &str, port: u16) {
    let loopback = host
        .trim()
        .parse::<IpAddr>()
        .is_ok_and(|address| address.is_loopback());
    assert!(
        loopback,
        "test isolation: {host:?} is not a loopback IP literal (no name resolution, no LAN)"
    );
    let registered = REGISTERED_PORTS.with(|ports| ports.borrow().contains(&port));
    assert!(
        registered,
        "test isolation: port {port} does not belong to a MockServer of this test"
    );
}

/// Holds the session writer thread back until a test opens the gate, so a test
/// controls exactly when queued input is written to the socket.
pub(crate) struct WriterGate {
    open: Mutex<bool>,
    changed: Condvar,
}

impl WriterGate {
    pub(crate) fn closed() -> Arc<Self> {
        Arc::new(Self {
            open: Mutex::new(false),
            changed: Condvar::new(),
        })
    }

    pub(crate) fn open(&self) {
        *self.open.lock().unwrap() = true;
        self.changed.notify_all();
    }

    /// Blocks until opened; gives up after a generous bound so a broken test
    /// cannot hang the suite.
    pub(crate) fn wait_open(&self) {
        let guard = self.open.lock().unwrap();
        let _ = self
            .changed
            .wait_timeout_while(guard, Duration::from_secs(30), |open| !*open)
            .unwrap();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Script {
    /// Full handshake, then record client messages until the client leaves.
    Complete,
    /// Full handshake and the client's first update request, then close the
    /// connection (a "dropped session").
    HangUpAfterInit,
    /// Send the banner, read the client's version, then stay silent.
    StallAfterVersion,
    /// RFB 3.8: announce zero security types and close without a reason.
    RejectWithoutReason,
    /// RFB 3.3: demand an unsupported security type.
    Rfb33UnsupportedType,
    /// RFB 3.3: demand this security type (type 2 also sends a challenge), then
    /// only count whatever the client sends.
    Rfb33Offers(u32),
    /// RFB 3.8: offer exactly these security types, then only count whatever the
    /// client sends.
    Rfb38Offers(&'static [u8]),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClientMessage {
    SetPixelFormat,
    SetEncodings,
    UpdateRequest,
    Key { keysym: u32, down: bool },
    Pointer { x: u16, y: u16, buttons: u8 },
    CutText(usize),
    Other(u8),
}

impl ClientMessage {
    /// True for every message a user could cause (as opposed to protocol setup).
    pub fn is_input(&self) -> bool {
        matches!(
            self,
            Self::Key { .. } | Self::Pointer { .. } | Self::CutText(_) | Self::Other(_)
        )
    }
}

#[derive(Debug, Default)]
pub struct Outcome {
    pub messages: Vec<ClientMessage>,
    /// The client closed (or reset) the connection instead of the server giving up.
    pub peer_closed: bool,
    /// Bytes received after the handshake step the script stopped at.
    pub bytes_after_version: usize,
}

impl Outcome {
    pub fn input(&self) -> Vec<ClientMessage> {
        self.messages
            .iter()
            .filter(|message| message.is_input())
            .cloned()
            .collect()
    }
}

#[derive(Default)]
struct Shared {
    accepted: AtomicUsize,
    active: AtomicUsize,
    ready: AtomicUsize,
    closed_by_peer: AtomicUsize,
    frames_to_push: AtomicUsize,
    stop: AtomicBool,
    log: Mutex<Vec<ClientMessage>>,
}

pub struct MockServer {
    pub port: u16,
    shared: Arc<Shared>,
    handle: Option<JoinHandle<Vec<Outcome>>>,
}

enum Fill {
    Done,
    Eof,
    Stopped,
}

fn is_timeout(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
    )
}

/// Writes the scripted framebuffer updates a test asked for. A zero-rectangle
/// update is a complete, valid message; the client answers it with a full frame
/// the first time, which is all the tests need.
fn push_frames(socket: &mut TcpStream, shared: &Shared) {
    for _ in 0..shared.frames_to_push.swap(0, Ordering::SeqCst) {
        let _ = socket.write_all(&[0, 0, 0, 0]);
    }
}

fn fill(socket: &mut TcpStream, buffer: &mut [u8], shared: &Shared, deadline: Instant) -> Fill {
    let mut filled = 0;
    while filled < buffer.len() {
        if shared.stop.load(Ordering::SeqCst) || Instant::now() > deadline {
            return Fill::Stopped;
        }
        match socket.read(&mut buffer[filled..]) {
            Ok(0) => return Fill::Eof,
            Ok(count) => filled += count,
            Err(error) if is_timeout(&error) => push_frames(socket, shared),
            Err(_) => return Fill::Eof,
        }
    }
    Fill::Done
}

impl MockServer {
    /// Serves one scripted connection per entry, in order.
    pub fn start(scripts: Vec<Script>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        REGISTERED_PORTS.with(|ports| ports.borrow_mut().push(port));
        let shared = Arc::new(Shared::default());
        let handle = {
            let shared = shared.clone();
            thread::spawn(move || {
                let mut outcomes = Vec::new();
                for script in scripts {
                    let socket = loop {
                        match listener.accept() {
                            Ok((socket, _)) => break Some(socket),
                            Err(_) if shared.stop.load(Ordering::SeqCst) => break None,
                            Err(_) => thread::sleep(Duration::from_millis(2)),
                        }
                    };
                    let Some(socket) = socket else { break };
                    shared.accepted.fetch_add(1, Ordering::SeqCst);
                    shared.active.fetch_add(1, Ordering::SeqCst);
                    let outcome = serve(socket, script, &shared);
                    if outcome.peer_closed {
                        shared.closed_by_peer.fetch_add(1, Ordering::SeqCst);
                    }
                    shared.active.fetch_sub(1, Ordering::SeqCst);
                    outcomes.push(outcome);
                }
                outcomes
            })
        };
        Self {
            port,
            shared,
            handle: Some(handle),
        }
    }

    pub fn accepted(&self) -> usize {
        self.shared.accepted.load(Ordering::SeqCst)
    }

    /// Connections the client has already closed or reset.
    pub fn closed_by_peer(&self) -> usize {
        self.shared.closed_by_peer.load(Ordering::SeqCst)
    }

    /// Asks the server to send one (zero-rectangle) framebuffer update to the
    /// connected client at its next opportunity.
    pub fn push_empty_frame(&self) {
        self.shared.frames_to_push.fetch_add(1, Ordering::SeqCst);
    }

    /// Waits until `count` connections finished the handshake (or stalled by script).
    pub fn wait_ready(&self, count: usize) -> bool {
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.shared.ready.load(Ordering::SeqCst) < count {
            if Instant::now() > deadline {
                return false;
            }
            thread::sleep(Duration::from_millis(2));
        }
        true
    }

    /// Every message received so far (all connections), without stopping.
    pub fn input_so_far(&self) -> Vec<ClientMessage> {
        self.shared
            .log
            .lock()
            .unwrap()
            .iter()
            .filter(|message| message.is_input())
            .cloned()
            .collect()
    }

    /// Waits until at least `count` input messages arrived (bounded; false on timeout).
    pub fn wait_for_input(&self, count: usize) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.input_so_far().len() < count {
            if Instant::now() > deadline {
                return false;
            }
            thread::sleep(Duration::from_millis(2));
        }
        true
    }

    /// Waits until the connections that were accepted have all ended (the client
    /// closed them), then stops the server and returns one outcome per served
    /// connection. Never waits for a connection that was not made; bounded.
    pub fn finish(mut self) -> Vec<Outcome> {
        let deadline = Instant::now() + Duration::from_secs(5);
        let grace = Instant::now() + Duration::from_millis(150);
        loop {
            let ended = self.shared.accepted.load(Ordering::SeqCst) > 0
                && self.shared.active.load(Ordering::SeqCst) == 0;
            let nothing_came =
                self.shared.accepted.load(Ordering::SeqCst) == 0 && Instant::now() > grace;
            if ended || nothing_came || Instant::now() > deadline {
                break;
            }
            thread::sleep(Duration::from_millis(2));
        }
        self.shared.stop.store(true, Ordering::SeqCst);
        self.handle.take().unwrap().join().expect("mock server")
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Reads and counts whatever the client still sends, until it closes, the
/// server is stopped or the connection deadline passes.
fn count_remaining_bytes(
    socket: &mut TcpStream,
    shared: &Shared,
    deadline: Instant,
    outcome: &mut Outcome,
) {
    let mut scratch = [0_u8; 64];
    loop {
        if shared.stop.load(Ordering::SeqCst) || Instant::now() > deadline {
            break;
        }
        match socket.read(&mut scratch) {
            Ok(0) => {
                outcome.peer_closed = true;
                break;
            }
            Ok(count) => outcome.bytes_after_version += count,
            Err(error) if is_timeout(&error) => {}
            Err(_) => {
                outcome.peer_closed = true;
                break;
            }
        }
    }
}

fn serve(mut socket: TcpStream, script: Script, shared: &Shared) -> Outcome {
    let deadline = Instant::now() + Duration::from_secs(30);
    socket
        .set_read_timeout(Some(Duration::from_millis(20)))
        .unwrap();
    let mut outcome = Outcome::default();
    let banner: &[u8] = if matches!(
        script,
        Script::Rfb33UnsupportedType | Script::Rfb33Offers(_)
    ) {
        b"RFB 003.003\n"
    } else {
        b"RFB 003.008\n"
    };
    socket.write_all(banner).unwrap();
    let mut version = [0_u8; 12];
    if !matches!(
        fill(&mut socket, &mut version, shared, deadline),
        Fill::Done
    ) {
        outcome.peer_closed = true;
        return outcome;
    }
    match script {
        Script::StallAfterVersion => {
            shared.ready.fetch_add(1, Ordering::SeqCst);
            count_remaining_bytes(&mut socket, shared, deadline, &mut outcome);
            return outcome;
        }
        Script::RejectWithoutReason => {
            socket.write_all(&[0]).unwrap();
            shared.ready.fetch_add(1, Ordering::SeqCst);
            return outcome;
        }
        Script::Rfb33UnsupportedType => {
            socket.write_all(&7_u32.to_be_bytes()).unwrap();
            shared.ready.fetch_add(1, Ordering::SeqCst);
            return outcome;
        }
        Script::Rfb33Offers(security_type) => {
            socket.write_all(&security_type.to_be_bytes()).unwrap();
            if security_type == 2 {
                socket.write_all(&[0x5a; 16]).unwrap();
            }
            shared.ready.fetch_add(1, Ordering::SeqCst);
            count_remaining_bytes(&mut socket, shared, deadline, &mut outcome);
            return outcome;
        }
        Script::Rfb38Offers(types) => {
            socket.write_all(&[types.len() as u8]).unwrap();
            socket.write_all(types).unwrap();
            shared.ready.fetch_add(1, Ordering::SeqCst);
            count_remaining_bytes(&mut socket, shared, deadline, &mut outcome);
            return outcome;
        }
        Script::Complete | Script::HangUpAfterInit => {}
    }

    // Security: exactly one type, "None" (1); SecurityResult OK; ClientInit.
    socket.write_all(&[1, 1]).unwrap();
    let mut selected = [0_u8; 1];
    if !matches!(
        fill(&mut socket, &mut selected, shared, deadline),
        Fill::Done
    ) {
        outcome.peer_closed = true;
        return outcome;
    }
    socket.write_all(&0_u32.to_be_bytes()).unwrap();
    let mut client_init = [0_u8; 1];
    if !matches!(
        fill(&mut socket, &mut client_init, shared, deadline),
        Fill::Done
    ) {
        outcome.peer_closed = true;
        return outcome;
    }
    // ServerInit: 8x6 desktop, zeroed pixel format, name "mock".
    socket.write_all(&8_u16.to_be_bytes()).unwrap();
    socket.write_all(&6_u16.to_be_bytes()).unwrap();
    socket.write_all(&[0; 16]).unwrap();
    socket.write_all(&4_u32.to_be_bytes()).unwrap();
    socket.write_all(b"mock").unwrap();
    shared.ready.fetch_add(1, Ordering::SeqCst);

    loop {
        let mut kind = [0_u8; 1];
        match fill(&mut socket, &mut kind, shared, deadline) {
            Fill::Done => {}
            Fill::Eof => {
                outcome.peer_closed = true;
                return outcome;
            }
            Fill::Stopped => return outcome,
        }
        let (message, rest) = match kind[0] {
            0 => (ClientMessage::SetPixelFormat, 19),
            2 => {
                let mut header = [0_u8; 3];
                if !matches!(fill(&mut socket, &mut header, shared, deadline), Fill::Done) {
                    outcome.peer_closed = true;
                    return outcome;
                }
                let count = u16::from_be_bytes([header[1], header[2]]) as usize;
                (ClientMessage::SetEncodings, count * 4)
            }
            3 => (ClientMessage::UpdateRequest, 9),
            4 => (
                ClientMessage::Key {
                    keysym: 0,
                    down: false,
                },
                7,
            ),
            5 => (
                ClientMessage::Pointer {
                    x: 0,
                    y: 0,
                    buttons: 0,
                },
                5,
            ),
            6 => (ClientMessage::CutText(0), 7),
            other => (ClientMessage::Other(other), 0),
        };
        let mut body = vec![0_u8; rest];
        if !matches!(fill(&mut socket, &mut body, shared, deadline), Fill::Done) {
            outcome.peer_closed = true;
            return outcome;
        }
        let message = match message {
            ClientMessage::Key { .. } => ClientMessage::Key {
                down: body[0] != 0,
                keysym: u32::from_be_bytes([body[3], body[4], body[5], body[6]]),
            },
            ClientMessage::Pointer { .. } => ClientMessage::Pointer {
                buttons: body[0],
                x: u16::from_be_bytes([body[1], body[2]]),
                y: u16::from_be_bytes([body[3], body[4]]),
            },
            ClientMessage::CutText(_) => {
                let length = u32::from_be_bytes([body[3], body[4], body[5], body[6]]) as usize;
                let mut text = vec![0_u8; length];
                if !matches!(fill(&mut socket, &mut text, shared, deadline), Fill::Done) {
                    outcome.peer_closed = true;
                    return outcome;
                }
                ClientMessage::CutText(length)
            }
            other => other,
        };
        shared.log.lock().unwrap().push(message.clone());
        let handshake_finished = message == ClientMessage::UpdateRequest;
        outcome.messages.push(message);
        if script == Script::HangUpAfterInit && handshake_finished {
            // The client has completed its setup (it reports Connected right after
            // its first update request); now the connection drops.
            return outcome;
        }
    }
}
