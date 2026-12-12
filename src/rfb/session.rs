use super::auth::vnc_response;
use super::zrle::{Cursor as ZrleCursor, ZrleStream};
use aes::{
    Aes128,
    cipher::{BlockEncrypt, KeyInit, generic_array::GenericArray},
};
use anyhow::{Context, Result, bail, ensure};
use eframe::egui::Color32;
use md5::{Digest, Md5};
use num_bigint::BigUint;
use rand::{RngCore, rngs::OsRng};
use socket2::{SockRef, TcpKeepalive};
use std::{
    io::{Read, Write},
    net::{Shutdown, TcpStream, ToSocketAddrs},
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, RecvTimeoutError, SendError, Sender, SyncSender, TrySendError},
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Clone)]
pub struct ConnectionOptions {
    pub host: String,
    pub port: u16,
    pub password: String,
    pub username: Option<String>,
    pub color_mode: ColorMode,
    pub performance_mode: PerformanceMode,
    pub view_only: bool,
    /// Set by automatic reconnects: the login method the Mac confirmed earlier.
    /// A different method aborts the attempt before any credential is used.
    pub expected_authentication: Option<AuthenticationMethod>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PerformanceMode {
    #[default]
    Auto,
    BestCompression,
    LowestLatency,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ColorMode {
    #[default]
    FullColor,
    FastRgb565,
}

impl ColorMode {
    fn bytes_per_pixel(self) -> usize {
        match self {
            Self::FullColor => 4,
            Self::FastRgb565 => 2,
        }
    }

    fn cpixel_bytes(self) -> usize {
        match self {
            Self::FullColor => 3,
            Self::FastRgb565 => 2,
        }
    }

    fn read_color<R: Read>(self, reader: &mut R) -> Result<[u8; 4]> {
        match self {
            Self::FullColor => {
                let mut bytes = [0_u8; 4];
                reader.read_exact(&mut bytes)?;
                Ok([bytes[0], bytes[1], bytes[2], 255])
            }
            Self::FastRgb565 => {
                let mut bytes = [0_u8; 2];
                reader.read_exact(&mut bytes)?;
                Ok(rgb565_to_rgba(u16::from_le_bytes(bytes)))
            }
        }
    }

    fn read_cpixel(self, cursor: &mut ZrleCursor<'_>) -> Result<[u8; 4]> {
        let bytes = cursor.take(self.cpixel_bytes())?;
        Ok(match self {
            Self::FullColor => [bytes[0], bytes[1], bytes[2], 255],
            Self::FastRgb565 => rgb565_to_rgba(u16::from_le_bytes([bytes[0], bytes[1]])),
        })
    }

    fn decode_wire_row(self, wire: &[u8], rgba: &mut [u8]) {
        debug_assert_eq!(wire.len(), rgba.len() / 4 * self.bytes_per_pixel());
        match self {
            Self::FullColor => {
                rgba.copy_from_slice(wire);
                for alpha in rgba[3..].iter_mut().step_by(4) {
                    *alpha = 255;
                }
            }
            Self::FastRgb565 => decode_rgb565_row(wire, rgba),
        }
    }

    fn decode_cpixel_row(self, wire: &[u8], rgba: &mut [u8]) {
        debug_assert_eq!(wire.len(), rgba.len() / 4 * self.cpixel_bytes());
        match self {
            Self::FullColor => {
                for (source, target) in wire
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .zip(rgba.as_chunks_mut::<4>().0.iter_mut())
                {
                    *target = [source[0], source[1], source[2], 255];
                }
            }
            Self::FastRgb565 => decode_rgb565_row(wire, rgba),
        }
    }
}

fn decode_rgb565_row(wire: &[u8], rgba: &mut [u8]) {
    for (source, target) in wire
        .as_chunks::<2>()
        .0
        .iter()
        .zip(rgba.as_chunks_mut::<4>().0.iter_mut())
    {
        *target = rgb565_to_rgba(u16::from_le_bytes(*source));
    }
}

fn rgb565_to_rgba(value: u16) -> [u8; 4] {
    let red = ((value >> 11) & 0x1f) as u32;
    let green = ((value >> 5) & 0x3f) as u32;
    let blue = (value & 0x1f) as u32;
    [
        ((red * 255 + 15) / 31) as u8,
        ((green * 255 + 31) / 63) as u8,
        ((blue * 255 + 15) / 31) as u8,
        255,
    ]
}

#[derive(Debug, PartialEq, Eq)]
pub enum ClientCommand {
    Pointer {
        x: u16,
        y: u16,
        buttons: u8,
    },
    Key {
        keysym: u32,
        down: bool,
    },
    Scroll {
        x: u16,
        y: u16,
        horizontal: i8,
        vertical: i8,
        /// Buttons held down while scrolling; scrolling must not release them.
        buttons: u8,
    },
    Clipboard(String),
    Disconnect,
}

#[derive(Clone, Debug)]
pub struct FrameUpdate {
    pub surface_width: usize,
    pub surface_height: usize,
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<Color32>,
    pub queued_at: Instant,
}

#[derive(Clone, Debug)]
pub struct CursorShape {
    pub width: usize,
    pub height: usize,
    pub hotspot_x: usize,
    pub hotspot_y: usize,
    pub rgba: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct PerformanceStats {
    pub frames_per_second: f64,
    pub megabits_per_second: f64,
    pub megapixels_per_second: f64,
    pub average_frame_milliseconds: f64,
    pub average_network_milliseconds: f64,
    pub p95_frame_milliseconds: f64,
    pub p95_network_milliseconds: f64,
    pub total_bytes_received: u64,
    pub dropped_frame_updates: u64,
    pub latency_encoding: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthenticationMethod {
    None,
    VncPassword,
    MacAccount,
}

impl AuthenticationMethod {
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "No authentication",
            Self::VncPassword => "VNC password",
            Self::MacAccount => "Mac account (ARD)",
        }
    }
}

#[derive(Debug)]
pub enum ServerEvent {
    Connected {
        name: String,
        width: usize,
        height: usize,
        authentication: AuthenticationMethod,
    },
    Frames(Vec<FrameUpdate>),
    DesktopSize {
        width: usize,
        height: usize,
    },
    CursorShape(Option<CursorShape>),
    CursorPosition {
        x: usize,
        y: usize,
    },
    Performance(PerformanceStats),
    Clipboard(String),
    Disconnected,
    Error(String),
}

pub struct SessionHandle {
    pub commands: ClientSender,
    pub events: Receiver<ServerEvent>,
}

#[derive(Clone)]
pub struct ClientSender {
    inner: Sender<WriterCommand>,
    pointer: Arc<Mutex<PointerQueue>>,
    abort: Arc<ConnectionAbort>,
}

/// Coordinates a disconnect request with the phase the session is in.
///
/// * While connecting or authenticating there is no writer thread yet, so the
///   request aborts the attempt immediately by closing the socket. Nothing
///   further is sent to the Mac.
/// * Once the session is established the request is only queued behind every
///   earlier command (key and button releases included); the writer thread then
///   closes the socket, so nothing the user sent before disconnecting is lost.
///
/// All transitions happen under one mutex, so a request can never fall between
/// the two phases.
#[derive(Default)]
struct ConnectionAbort {
    state: Mutex<AbortState>,
}

#[derive(Default)]
struct AbortState {
    /// The user asked to disconnect; errors caused by the closing socket are expected.
    requested: bool,
    /// The attempt was aborted before it was established.
    cancelled: bool,
    established: bool,
    stream: Option<TcpStream>,
}

impl ConnectionAbort {
    fn state(&self) -> std::sync::MutexGuard<'_, AbortState> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Records a disconnect request. Returns true when it aborted a session that
    /// was not established yet; false when it must be handled in order by the writer.
    fn request_disconnect(&self) -> bool {
        let mut state = self.state();
        state.requested = true;
        if state.established {
            return false;
        }
        state.cancelled = true;
        if let Some(stream) = state.stream.take() {
            let _ = stream.shutdown(Shutdown::Both);
        }
        true
    }

    fn is_cancelled(&self) -> bool {
        self.state().cancelled
    }

    /// Errors after a disconnect request are the closing socket, not news for the UI.
    fn disconnect_requested(&self) -> bool {
        self.state().requested
    }

    fn register(&self, stream: &TcpStream) -> Result<()> {
        let clone = stream.try_clone().context("cannot track connection")?;
        let mut state = self.state();
        if state.cancelled {
            let _ = stream.shutdown(Shutdown::Both);
        }
        state.stream = Some(clone);
        Ok(())
    }

    /// Marks the handshake as finished. False when the attempt was cancelled first.
    fn establish(&self) -> bool {
        let mut state = self.state();
        if state.cancelled {
            return false;
        }
        state.established = true;
        state.stream = None;
        true
    }

    fn release(&self) {
        self.state().stream = None;
    }
}

#[derive(Default)]
struct PointerQueue {
    latest: Option<(u16, u16, u8)>,
    queued: bool,
    buttons: u8,
    generation: u64,
}

enum WriterCommand {
    Reliable(ClientCommand),
    PointerPending(u64),
}

impl ClientSender {
    pub fn send(&self, command: ClientCommand) -> bool {
        if matches!(command, ClientCommand::Disconnect) {
            // Aborts a still-connecting attempt; an established session instead
            // processes the queued Disconnect after every earlier command.
            self.abort.request_disconnect();
        }
        let mut pointer = self
            .pointer
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        match command {
            ClientCommand::Pointer { x, y, buttons } if buttons == pointer.buttons => {
                pointer.latest = Some((x, y, buttons));
                if pointer.queued {
                    true
                } else {
                    pointer.queued = true;
                    pointer.generation = pointer.generation.wrapping_add(1);
                    let generation = pointer.generation;
                    if self
                        .inner
                        .send(WriterCommand::PointerPending(generation))
                        .is_ok()
                    {
                        true
                    } else {
                        pointer.queued = false;
                        pointer.latest = None;
                        false
                    }
                }
            }
            ClientCommand::Pointer { x, y, buttons } => {
                pointer.latest = None;
                pointer.queued = false;
                pointer.generation = pointer.generation.wrapping_add(1);
                pointer.buttons = buttons;
                self.inner
                    .send(WriterCommand::Reliable(ClientCommand::Pointer {
                        x,
                        y,
                        buttons,
                    }))
                    .is_ok()
            }
            reliable => {
                let latest = pointer.latest.take();
                pointer.queued = false;
                pointer.generation = pointer.generation.wrapping_add(1);
                if let Some((x, y, buttons)) = latest
                    && self
                        .inner
                        .send(WriterCommand::Reliable(ClientCommand::Pointer {
                            x,
                            y,
                            buttons,
                        }))
                        .is_err()
                {
                    return false;
                }
                self.inner.send(WriterCommand::Reliable(reliable)).is_ok()
            }
        }
    }
}

/// A sender whose commands go nowhere; lets UI tests hold a "live" session handle.
#[cfg(test)]
pub(crate) fn detached_sender() -> (ClientSender, Box<dyn std::any::Any>) {
    let (sender, receiver, pointer) = command_channel();
    (sender, Box::new((receiver, pointer)))
}

fn command_channel() -> (
    ClientSender,
    Receiver<WriterCommand>,
    Arc<Mutex<PointerQueue>>,
) {
    let (inner, receiver) = mpsc::channel();
    let pointer = Arc::new(Mutex::new(PointerQueue::default()));
    (
        ClientSender {
            inner,
            pointer: Arc::clone(&pointer),
            abort: Arc::default(),
        },
        receiver,
        pointer,
    )
}

fn resolve_writer_command(
    command: WriterCommand,
    pointer: &Arc<Mutex<PointerQueue>>,
) -> Option<ClientCommand> {
    match command {
        WriterCommand::Reliable(command) => Some(command),
        WriterCommand::PointerPending(generation) => {
            let mut pointer = pointer.lock().unwrap_or_else(|error| error.into_inner());
            if !pointer.queued || pointer.generation != generation {
                return None;
            }
            pointer.queued = false;
            pointer
                .latest
                .take()
                .map(|(x, y, buttons)| ClientCommand::Pointer { x, y, buttons })
        }
    }
}

/// Test-only seams of a session; empty (and free) in release builds.
#[derive(Clone, Default)]
struct SessionHooks {
    /// Holds the writer thread back until the test opens the gate.
    #[cfg(test)]
    writer_gate: Option<Arc<super::testkit::WriterGate>>,
}

pub fn spawn_session<F>(options: ConnectionOptions, notify: F) -> SessionHandle
where
    F: Fn() + Send + Sync + 'static,
{
    #[cfg(test)]
    super::testkit::assert_isolated_test_target(&options.host, options.port);
    spawn_session_with_hooks(options, notify, SessionHooks::default())
}

/// Like `spawn_session`, but the writer waits for `gate` before it writes the
/// first command, so a test controls the writer's lag deterministically.
#[cfg(test)]
pub(crate) fn spawn_session_gated<F>(
    options: ConnectionOptions,
    notify: F,
    gate: Arc<super::testkit::WriterGate>,
) -> SessionHandle
where
    F: Fn() + Send + Sync + 'static,
{
    super::testkit::assert_isolated_test_target(&options.host, options.port);
    spawn_session_with_hooks(
        options,
        notify,
        SessionHooks {
            writer_gate: Some(gate),
        },
    )
}

fn spawn_session_with_hooks<F>(
    options: ConnectionOptions,
    notify: F,
    hooks: SessionHooks,
) -> SessionHandle
where
    F: Fn() + Send + Sync + 'static,
{
    let (command_tx, command_rx, pointer_queue) = command_channel();
    let abort = Arc::clone(&command_tx.abort);
    // Keep latency and memory bounded if rendering temporarily falls behind.
    let (event_tx, event_rx) = mpsc::sync_channel(4);
    let event_tx = EventSender {
        inner: event_tx,
        notify: Arc::new(notify),
    };
    thread::Builder::new()
        .name("ivnc-rfb-reader".into())
        .spawn(move || {
            let result = run(
                options,
                command_rx,
                pointer_queue,
                &event_tx,
                &abort,
                &hooks,
            );
            abort.release();
            // A session the user cancelled ends quietly instead of reporting the
            // read error caused by closing its own socket.
            if let Err(error) = result
                && !abort.disconnect_requested()
            {
                let _ = event_tx.send(ServerEvent::Error(describe_session_error(&error)));
            }
        })
        .expect("failed to start RFB reader thread");
    SessionHandle {
        commands: command_tx,
        events: event_rx,
    }
}

fn describe_session_error(error: &anyhow::Error) -> String {
    use std::io::ErrorKind;
    match error
        .root_cause()
        .downcast_ref::<std::io::Error>()
        .map(std::io::Error::kind)
    {
        Some(
            ErrorKind::UnexpectedEof
            | ErrorKind::ConnectionReset
            | ErrorKind::ConnectionAborted
            | ErrorKind::BrokenPipe,
        ) => "Connection to the Mac was lost (the Mac closed the connection)".into(),
        Some(ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
            "Connection timed out while waiting for the Mac to answer".into()
        }
        _ => format!("{error:#}"),
    }
}

fn run(
    options: ConnectionOptions,
    commands: Receiver<WriterCommand>,
    pointer_queue: Arc<Mutex<PointerQueue>>,
    events: &EventSender,
    abort: &ConnectionAbort,
    #[cfg_attr(not(test), allow(unused_variables))] hooks: &SessionHooks,
) -> Result<()> {
    let mut stream = connect_with_timeout(options.host.trim(), options.port, abort)?;
    abort.register(&stream)?;
    if abort.is_cancelled() {
        // Cancelled while the TCP connection was being established: send nothing.
        return Ok(());
    }
    configure_transport(&stream)?;
    let authentication = handshake(
        &mut stream,
        options.username.as_deref(),
        &options.password,
        options.expected_authentication,
    )?;
    let (width, height, name) = server_init(&mut stream)?;
    ensure_safe_dimensions(width, height)?;
    set_pixel_format(&mut stream, options.color_mode)?;
    let initial_encoding = EncodingPreference::for_mode(options.performance_mode);
    set_encodings(&mut stream, initial_encoding)?;
    request_update(&mut stream, false, width, height)?;
    if !abort.establish() {
        // Cancelled during the final handshake steps: close without reporting.
        return Ok(());
    }
    events
        .send(ServerEvent::Connected {
            name,
            width,
            height,
            authentication,
        })
        .ok();

    // A framebuffer update request may legitimately remain unanswered while the
    // Mac screen is idle. Keep the timeout for negotiation only; shutdown on the
    // cloned writer socket still interrupts this blocking reader on disconnect.
    stream.set_read_timeout(None)?;

    let writer = SerializedWriter::new(stream.try_clone()?);
    let input_writer = writer.clone();
    #[cfg(test)]
    let writer_gate = hooks.writer_gate.clone();
    // Dropped when the writer thread ends; the reader waits for that on a requested
    // disconnect instead of closing the socket under the writer's queued input.
    let (writer_done_signal, writer_done) = mpsc::channel::<()>();
    let _writer_thread = thread::Builder::new()
        .name("ivnc-rfb-writer".into())
        .spawn(move || {
            let _writer_done_signal = writer_done_signal;
            #[cfg(test)]
            if let Some(gate) = &writer_gate {
                gate.wait_open();
            }
            while let Ok(command) = commands.recv() {
                let Some(command) = resolve_writer_command(command, &pointer_queue) else {
                    continue;
                };
                let result = match command {
                    ClientCommand::Disconnect => {
                        let _ = input_writer.with_lock(|writer| {
                            writer.shutdown(Shutdown::Both)?;
                            Ok(())
                        });
                        break;
                    }
                    command => input_writer.with_lock(|writer| match command {
                        ClientCommand::Pointer { x, y, buttons } => pointer(writer, x, y, buttons),
                        ClientCommand::Key { keysym, down } => key(writer, keysym, down),
                        ClientCommand::Scroll {
                            x,
                            y,
                            horizontal,
                            vertical,
                            buttons,
                        } => scroll(writer, x, y, horizontal, vertical, buttons),
                        ClientCommand::Clipboard(text) => clipboard(writer, &text),
                        ClientCommand::Disconnect => unreachable!(),
                    }),
                };
                if result.is_err() {
                    let _ = input_writer.with_lock(|writer| Ok(writer.shutdown(Shutdown::Both)?));
                    break;
                }
            }
        })?;

    let mut framebuffer = Framebuffer::new_with_mode(width, height, options.color_mode)?;
    let mut reader = TrackedStream {
        inner: stream,
        received: 0,
        read_duration: Duration::ZERO,
    };
    let result = read_loop(
        &mut reader,
        &mut framebuffer,
        events,
        options.view_only,
        options.performance_mode,
        initial_encoding,
        &writer,
    );
    if abort.disconnect_requested() {
        // The UI already dropped this session (and may have dropped its event
        // receiver, which makes the reader fail). The writer still owes the Mac the
        // queued releases and then closes the socket itself; do not cut it off.
        let _ = wait_for_writer(&writer_done, DISCONNECT_DRAIN_LIMIT);
    }
    let _ = reader.inner.shutdown(Shutdown::Both);
    events.send(ServerEvent::Disconnected).ok();
    result
}

/// Longest an orderly disconnect may take to hand queued input to the Mac before
/// the session closes the socket anyway. Equals the per-write socket timeout.
const DISCONNECT_DRAIN_LIMIT: Duration = Duration::from_secs(10);

/// Waits until the writer thread has ended (true) or `limit` has passed (false).
fn wait_for_writer(writer_done: &Receiver<()>, limit: Duration) -> bool {
    matches!(
        writer_done.recv_timeout(limit),
        Err(RecvTimeoutError::Disconnected) | Ok(())
    )
}

fn configure_transport(stream: &TcpStream) -> Result<()> {
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(Duration::from_secs(20)))?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    let keepalive = TcpKeepalive::new()
        .with_time(Duration::from_secs(15))
        .with_interval(Duration::from_secs(5))
        .with_retries(3);
    SockRef::from(stream)
        .set_tcp_keepalive(&keepalive)
        .context("cannot configure TCP keepalive")?;
    Ok(())
}

fn connect_with_timeout(host: &str, port: u16, abort: &ConnectionAbort) -> Result<TcpStream> {
    let addresses: Vec<_> = (host, port)
        .to_socket_addrs()
        .with_context(|| format!("cannot resolve Mac address {host}"))?
        .collect();
    ensure!(
        !addresses.is_empty(),
        "Mac address resolved to no endpoints"
    );
    let started = Instant::now();
    let timeout = Duration::from_secs(8);
    let mut last_error = None;
    for (index, address) in addresses.iter().enumerate() {
        // Name resolution and a single endpoint attempt cannot be interrupted, but
        // no further endpoint is tried once the user has cancelled.
        ensure!(!abort.is_cancelled(), "connection attempt cancelled");
        let remaining = timeout.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            break;
        }
        let endpoints_left = (addresses.len() - index) as u32;
        let attempt_timeout = remaining / endpoints_left;
        match TcpStream::connect_timeout(address, attempt_timeout) {
            Ok(stream) => return Ok(stream),
            Err(error) => last_error = Some(error),
        }
    }
    Err(describe_connect_failure(host, port, last_error))
}

/// The error shown when no endpoint could be reached. Built from the last OS
/// error so a refused port, a timeout and other failures stay distinguishable.
fn describe_connect_failure(
    host: &str,
    port: u16,
    last_error: Option<std::io::Error>,
) -> anyhow::Error {
    use std::io::ErrorKind;
    match last_error {
        Some(error) if error.kind() == ErrorKind::ConnectionRefused => {
            anyhow::anyhow!("cannot connect to {host}:{port}: connection refused ({error})")
        }
        Some(error) if error.kind() != ErrorKind::TimedOut => {
            anyhow::anyhow!("cannot connect to {host}:{port}: {error}")
        }
        Some(error) => {
            anyhow::anyhow!("cannot connect to {host}:{port} within 8 seconds: {error}")
        }
        None => {
            anyhow::anyhow!(
                "cannot connect to {host}:{port} within 8 seconds: connection timed out"
            )
        }
    }
}

struct TrackedStream {
    inner: TcpStream,
    received: u64,
    read_duration: Duration,
}

struct SerializedWriter<W> {
    inner: Arc<Mutex<W>>,
}

impl<W> Clone for SerializedWriter<W> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<W> SerializedWriter<W> {
    fn new(writer: W) -> Self {
        Self {
            inner: Arc::new(Mutex::new(writer)),
        }
    }

    fn with_lock<T>(&self, action: impl FnOnce(&mut W) -> Result<T>) -> Result<T> {
        let mut writer = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        action(&mut writer)
    }
}

#[derive(Clone)]
struct EventSender {
    inner: SyncSender<ServerEvent>,
    notify: Arc<dyn Fn() + Send + Sync>,
}

impl EventSender {
    fn send(&self, event: ServerEvent) -> std::result::Result<(), SendError<ServerEvent>> {
        self.inner.send(event)?;
        (self.notify)();
        Ok(())
    }

    fn try_send(&self, event: ServerEvent) -> std::result::Result<(), TrySendError<ServerEvent>> {
        self.inner.try_send(event)?;
        (self.notify)();
        Ok(())
    }
}

impl Read for TrackedStream {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let started = Instant::now();
        let result = self.inner.read(buffer);
        self.read_duration += started.elapsed();
        let count = result?;
        self.received = self.received.saturating_add(count as u64);
        Ok(count)
    }
}

fn handshake(
    stream: &mut TcpStream,
    username: Option<&str>,
    password: &str,
    expected: Option<AuthenticationMethod>,
) -> Result<AuthenticationMethod> {
    let mut banner = [0_u8; 12];
    stream.read_exact(&mut banner)?;
    ensure!(&banner[..8] == b"RFB 003.", "server does not speak RFB");
    let minor = std::str::from_utf8(&banner[8..11])?.parse::<u16>()?;
    let authentication = if minor >= 7 {
        let has_failure_reason = minor >= 8;
        stream.write_all(if has_failure_reason {
            b"RFB 003.008\n"
        } else {
            b"RFB 003.007\n"
        })?;
        let count = read_u8(stream)? as usize;
        if count == 0 {
            bail!("server rejected connection: {}", rejection_reason(stream));
        }
        let mut types = vec![0; count];
        stream.read_exact(&mut types)?;
        let selected = choose_security_type(&types, username, password)?;
        // Nothing is written (so no credential-derived answer is ever produced) if
        // the Mac no longer offers the login method the session was confirmed with.
        ensure_expected_authentication(security_method(selected), expected)?;
        stream.write_all(&[selected])?;
        match selected {
            2 => authenticate(stream, password)?,
            30 => authenticate_ard(stream, username.unwrap(), password)?,
            _ => (),
        }
        let status = read_u32(stream)?;
        if status != 0 {
            let reason = if has_failure_reason {
                read_reason(stream).unwrap_or_else(|_| "wrong password".into())
            } else {
                "wrong password or account access denied".into()
            };
            bail!("VNC authentication failed: {reason}");
        }
        match selected {
            1 => AuthenticationMethod::None,
            2 => AuthenticationMethod::VncPassword,
            30 => AuthenticationMethod::MacAccount,
            _ => unreachable!(),
        }
    } else {
        stream.write_all(b"RFB 003.003\n")?;
        let security_type = read_u32(stream)?;
        if security_type == 0 {
            bail!("server rejected connection: {}", rejection_reason(stream));
        }
        // The same rules as RFB 3.7+: the chosen login mode decides, never the
        // server, and nothing is answered if the method is not the selected one.
        let method = rfb33_security_method(security_type, username, password)?;
        ensure_expected_authentication(method, expected)?;
        match security_type {
            2 => authenticate(stream, password)?,
            30 => authenticate_ard(
                stream,
                username.context("server requires a Mac account username")?,
                password,
            )?,
            _ => (),
        }
        if security_type == 2 || security_type == 30 {
            let status = read_u32(stream)?;
            ensure!(status == 0, "VNC authentication failed");
        }
        match security_type {
            1 => AuthenticationMethod::None,
            2 => AuthenticationMethod::VncPassword,
            30 => AuthenticationMethod::MacAccount,
            _ => unreachable!(),
        }
    };
    stream.write_all(&[1])?;
    Ok(authentication)
}

fn security_method(security_type: u8) -> AuthenticationMethod {
    match security_type {
        2 => AuthenticationMethod::VncPassword,
        30 => AuthenticationMethod::MacAccount,
        _ => AuthenticationMethod::None,
    }
}

/// Validates the single security type an RFB 3.3 server dictates against the
/// login mode the user selected (a user name means Mac-account mode).
fn rfb33_security_method(
    security_type: u32,
    username: Option<&str>,
    password: &str,
) -> Result<AuthenticationMethod> {
    let method = match security_type {
        1 | 2 | 30 => security_method(security_type as u8),
        _ => bail!("unsupported RFB 3.3 security type"),
    };
    if username.is_some() && method != AuthenticationMethod::MacAccount {
        bail!(
            "Mac account authentication is not enabled by this server; use VNC password mode or enable account access on the Mac (offered type: {security_type})"
        );
    }
    if username.is_none() && method == AuthenticationMethod::MacAccount {
        bail!("server requires a Mac account username");
    }
    if method == AuthenticationMethod::VncPassword && password.is_empty() {
        bail!("server offers no supported VNC security type (a VNC password is required)");
    }
    Ok(method)
}

/// An automatic reconnect must use the login method the Mac confirmed earlier;
/// anything else ends the attempt before a credential-derived answer is sent.
fn ensure_expected_authentication(
    actual: AuthenticationMethod,
    expected: Option<AuthenticationMethod>,
) -> Result<()> {
    if let Some(expected) = expected {
        ensure!(
            actual == expected,
            "login method changed (confirmed: {}, now offered: {}) - press Connect to sign in again",
            expected.label(),
            actual.label()
        );
    }
    Ok(())
}

/// The server explicitly refused the connection; keep that fact even when its
/// reason text cannot be read, so the refusal is never mistaken for a network loss.
fn rejection_reason(stream: &mut impl Read) -> String {
    read_reason(stream).unwrap_or_else(|_| "no reason given by the server".into())
}

fn choose_security_type(types: &[u8], username: Option<&str>, password: &str) -> Result<u8> {
    if username.is_some() && types.contains(&30) {
        Ok(30)
    } else if username.is_some() {
        bail!(
            "Mac account authentication is not enabled by this server; use VNC password mode or enable account access on the Mac (offered types: {types:?})"
        )
    } else if !password.is_empty() && types.contains(&2) {
        Ok(2)
    } else if types.contains(&1) {
        Ok(1)
    } else {
        bail!("server offers no supported VNC security type (offered: {types:?})")
    }
}

fn authenticate(stream: &mut TcpStream, password: &str) -> Result<()> {
    let mut challenge = [0; 16];
    stream.read_exact(&mut challenge)?;
    stream.write_all(&vnc_response(&challenge, password)?)?;
    Ok(())
}

fn authenticate_ard(stream: &mut TcpStream, username: &str, password: &str) -> Result<()> {
    let mut generator = [0_u8; 2];
    stream.read_exact(&mut generator)?;
    let key_length = read_u16(stream)? as usize;
    ensure!(
        (16..=512).contains(&key_length),
        "unsafe ARD key length {key_length}"
    );
    let mut prime_bytes = vec![0; key_length];
    let mut server_public_bytes = vec![0; key_length];
    stream.read_exact(&mut prime_bytes)?;
    stream.read_exact(&mut server_public_bytes)?;

    let prime = BigUint::from_bytes_be(&prime_bytes);
    let generator = BigUint::from_bytes_be(&generator);
    let server_public = BigUint::from_bytes_be(&server_public_bytes);
    ensure!(prime.bits() >= 128, "ARD prime is too small");
    ensure!(generator > BigUint::from(1_u8), "invalid ARD generator");
    ensure!(
        server_public > BigUint::from(1_u8) && server_public < prime,
        "invalid ARD server public key"
    );

    let mut private_bytes = vec![0; key_length];
    OsRng.fill_bytes(&mut private_bytes);
    let private = BigUint::from_bytes_be(&private_bytes);
    let client_public = generator.modpow(&private, &prime);
    let shared = server_public.modpow(&private, &prime);
    let client_public = padded_big_endian(&client_public, key_length)?;
    let shared = padded_big_endian(&shared, key_length)?;

    let key = Md5::digest(&shared);
    let cipher = Aes128::new_from_slice(&key).context("invalid ARD AES key")?;
    let mut credentials = [0_u8; 128];
    OsRng.fill_bytes(&mut credentials);
    write_ard_credential(&mut credentials[..64], username, "Mac username")?;
    write_ard_credential(&mut credentials[64..], password, "Mac login password")?;
    for block in credentials.as_chunks_mut::<16>().0 {
        cipher.encrypt_block(GenericArray::from_mut_slice(block));
    }

    stream.write_all(&credentials)?;
    stream.write_all(&client_public)?;
    Ok(())
}

fn padded_big_endian(value: &BigUint, length: usize) -> Result<Vec<u8>> {
    let bytes = value.to_bytes_be();
    ensure!(
        bytes.len() <= length,
        "ARD integer exceeds negotiated key length"
    );
    let mut padded = vec![0; length];
    padded[length - bytes.len()..].copy_from_slice(&bytes);
    Ok(padded)
}

fn write_ard_credential(target: &mut [u8], value: &str, label: &str) -> Result<()> {
    let bytes = value.as_bytes();
    ensure!(!target.is_empty(), "invalid ARD credential field");
    ensure!(
        bytes.len() < target.len(),
        "{label} is too long for Apple ARD (maximum {} UTF-8 bytes)",
        target.len() - 1
    );
    target[..bytes.len()].copy_from_slice(bytes);
    target[bytes.len()] = 0;
    Ok(())
}

fn server_init(stream: &mut TcpStream) -> Result<(usize, usize, String)> {
    let width = read_u16(stream)? as usize;
    let height = read_u16(stream)? as usize;
    let mut pixel_format = [0; 16];
    stream.read_exact(&mut pixel_format)?;
    let length = read_u32(stream)? as usize;
    ensure!(length <= 1_048_576, "server name is too large");
    let mut name = vec![0; length];
    stream.read_exact(&mut name)?;
    Ok((width, height, String::from_utf8_lossy(&name).into_owned()))
}

fn set_pixel_format<W: Write>(stream: &mut W, mode: ColorMode) -> Result<()> {
    let mut message = vec![0, 0, 0, 0];
    match mode {
        ColorMode::FullColor => {
            message.extend_from_slice(&[32, 24, 0, 1]);
            message.extend_from_slice(&255_u16.to_be_bytes());
            message.extend_from_slice(&255_u16.to_be_bytes());
            message.extend_from_slice(&255_u16.to_be_bytes());
            message.extend_from_slice(&[0, 8, 16, 0, 0, 0]);
        }
        ColorMode::FastRgb565 => {
            message.extend_from_slice(&[16, 16, 0, 1]);
            message.extend_from_slice(&31_u16.to_be_bytes());
            message.extend_from_slice(&63_u16.to_be_bytes());
            message.extend_from_slice(&31_u16.to_be_bytes());
            message.extend_from_slice(&[11, 5, 0, 0, 0, 0]);
        }
    }
    stream.write_all(&message)?;
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EncodingPreference {
    Compression,
    Latency,
}

impl EncodingPreference {
    fn for_mode(mode: PerformanceMode) -> Self {
        match mode {
            PerformanceMode::Auto | PerformanceMode::BestCompression => Self::Compression,
            PerformanceMode::LowestLatency => Self::Latency,
        }
    }
}

fn set_encodings<W: Write>(stream: &mut W, preference: EncodingPreference) -> Result<()> {
    let encodings = match preference {
        EncodingPreference::Compression => [16_i32, 5, 1, 0, -239, -232, -223],
        EncodingPreference::Latency => [5_i32, 16, 1, 0, -239, -232, -223],
    };
    let mut message = vec![2, 0];
    message.extend_from_slice(&(encodings.len() as u16).to_be_bytes());
    for encoding in encodings {
        message.extend_from_slice(&encoding.to_be_bytes());
    }
    stream.write_all(&message)?;
    Ok(())
}

fn read_loop(
    stream: &mut TrackedStream,
    framebuffer: &mut Framebuffer,
    events: &EventSender,
    _view_only: bool,
    performance_mode: PerformanceMode,
    mut encoding_preference: EncodingPreference,
    outbound: &SerializedWriter<TcpStream>,
) -> Result<()> {
    let mut needs_full_frame = true;
    let mut zrle_stream = ZrleStream::new();
    let mut interval_start = Instant::now();
    let mut interval_bytes = stream.received;
    let mut interval_frames = 0_u64;
    let mut interval_pixels = 0_u64;
    let mut interval_frame_time = Duration::ZERO;
    let mut interval_network_time = Duration::ZERO;
    let mut interval_frame_samples = Vec::with_capacity(256);
    let mut interval_network_samples = Vec::with_capacity(256);
    let mut dropped_frame_updates = 0_u64;
    let mut gui_needs_full_frame = false;
    let mut adaptive_policy = AdaptiveEncodingPolicy::default();
    loop {
        match read_u8(stream)? {
            0 => {
                let frame_started = Instant::now();
                let frame_read_started = stream.read_duration;
                let mut padding = [0; 1];
                stream.read_exact(&mut padding)?;
                let rectangles = read_u16(stream)? as usize;
                ensure!(rectangles <= 16_384, "unsafe rectangle count");
                let mut resized = false;
                let mut dirty = DirtyRegions::default();
                for _ in 0..rectangles {
                    let x = read_u16(stream)? as usize;
                    let y = read_u16(stream)? as usize;
                    let width = read_u16(stream)? as usize;
                    let height = read_u16(stream)? as usize;
                    let encoding = read_i32(stream)?;
                    match encoding {
                        -239 => {
                            let shape =
                                read_cursor(stream, framebuffer.color_mode, x, y, width, height)?;
                            events.send(ServerEvent::CursorShape(shape)).ok();
                        }
                        -232 => {
                            ensure!(width == 0 && height == 0, "invalid PointerPos rectangle");
                            events.send(ServerEvent::CursorPosition { x, y }).ok();
                        }
                        0 => {
                            framebuffer.raw(stream, x, y, width, height)?;
                            dirty.add(Rect {
                                x,
                                y,
                                width,
                                height,
                            });
                        }
                        1 => {
                            let source_x = read_u16(stream)? as usize;
                            let source_y = read_u16(stream)? as usize;
                            framebuffer.copy_rect(source_x, source_y, x, y, width, height)?;
                            dirty.add(Rect {
                                x,
                                y,
                                width,
                                height,
                            });
                        }
                        5 => {
                            framebuffer.hextile(stream, x, y, width, height)?;
                            dirty.add(Rect {
                                x,
                                y,
                                width,
                                height,
                            });
                        }
                        16 => {
                            framebuffer.zrle(&mut zrle_stream, stream, x, y, width, height)?;
                            dirty.add(Rect {
                                x,
                                y,
                                width,
                                height,
                            });
                        }
                        -223 => {
                            ensure!(x == 0 && y == 0, "invalid DesktopSize");
                            *framebuffer =
                                Framebuffer::new_with_mode(width, height, framebuffer.color_mode)?;
                            dirty = DirtyRegions::default();
                            resized = true;
                            needs_full_frame = false;
                            gui_needs_full_frame = false;
                            events.send(ServerEvent::DesktopSize { width, height }).ok();
                        }
                        _ => bail!("server sent unrequested encoding {encoding}"),
                    }
                }
                let full_frame = needs_full_frame || gui_needs_full_frame;
                let (changed_pixels, updates) = if full_frame {
                    (
                        framebuffer.width * framebuffer.height,
                        vec![framebuffer.snapshot(Rect {
                            x: 0,
                            y: 0,
                            width: framebuffer.width,
                            height: framebuffer.height,
                        })],
                    )
                } else {
                    let pixels = dirty
                        .rects
                        .iter()
                        .map(|region| region.width * region.height)
                        .sum();
                    let updates = dirty
                        .rects
                        .into_iter()
                        .map(|region| framebuffer.snapshot(region))
                        .collect();
                    (pixels, updates)
                };
                if !updates.is_empty() {
                    let delivered = try_publish_frames(events, updates)?;
                    if !delivered {
                        dropped_frame_updates += 1;
                        gui_needs_full_frame = true;
                    } else if full_frame {
                        gui_needs_full_frame = false;
                    }
                }
                needs_full_frame = false;
                outbound.with_lock(|writer| {
                    request_update(
                        writer,
                        !resized && !gui_needs_full_frame,
                        framebuffer.width,
                        framebuffer.height,
                    )
                })?;
                if changed_pixels > 0 {
                    let (processing_time, network_time) = split_frame_time(
                        frame_started.elapsed(),
                        stream.read_duration.saturating_sub(frame_read_started),
                    );
                    interval_frames += 1;
                    interval_pixels += changed_pixels as u64;
                    interval_frame_time += processing_time;
                    interval_network_time += network_time;
                    interval_frame_samples.push(processing_time.as_secs_f64() * 1000.0);
                    interval_network_samples.push(network_time.as_secs_f64() * 1000.0);
                }
                let elapsed = interval_start.elapsed();
                if elapsed >= Duration::from_secs(1) {
                    let seconds = elapsed.as_secs_f64();
                    let bytes = stream.received - interval_bytes;
                    let average_frame_milliseconds = if interval_frames == 0 {
                        0.0
                    } else {
                        interval_frame_time.as_secs_f64() * 1000.0 / interval_frames as f64
                    };
                    let average_network_milliseconds = if interval_frames == 0 {
                        0.0
                    } else {
                        interval_network_time.as_secs_f64() * 1000.0 / interval_frames as f64
                    };
                    let p95_frame_milliseconds = percentile_95(&mut interval_frame_samples);
                    let p95_network_milliseconds = percentile_95(&mut interval_network_samples);
                    let _ = events.try_send(ServerEvent::Performance(PerformanceStats {
                        frames_per_second: interval_frames as f64 / seconds,
                        megabits_per_second: bytes as f64 * 8.0 / seconds / 1_000_000.0,
                        megapixels_per_second: interval_pixels as f64 / seconds / 1_000_000.0,
                        average_frame_milliseconds,
                        average_network_milliseconds,
                        p95_frame_milliseconds,
                        p95_network_milliseconds,
                        total_bytes_received: stream.received,
                        dropped_frame_updates,
                        latency_encoding: encoding_preference == EncodingPreference::Latency,
                    }));
                    if performance_mode == PerformanceMode::Auto {
                        let next = adaptive_policy.observe(
                            encoding_preference,
                            average_frame_milliseconds,
                            gui_needs_full_frame,
                        );
                        if next != encoding_preference {
                            outbound.with_lock(|writer| set_encodings(writer, next))?;
                            encoding_preference = next;
                        }
                    }
                    interval_start = Instant::now();
                    interval_bytes = stream.received;
                    interval_frames = 0;
                    interval_pixels = 0;
                    interval_frame_time = Duration::ZERO;
                    interval_network_time = Duration::ZERO;
                    interval_frame_samples.clear();
                    interval_network_samples.clear();
                }
            }
            2 => (),
            3 => {
                let mut padding = [0; 3];
                stream.read_exact(&mut padding)?;
                let length = read_u32(stream)? as usize;
                ensure!(length <= 16_777_216, "clipboard message too large");
                let mut text = vec![0; length];
                stream.read_exact(&mut text)?;
                events
                    .send(ServerEvent::Clipboard(decode_clipboard_text(&text)))
                    .ok();
            }
            message => bail!("unknown server message {message}"),
        }
    }
}

fn split_frame_time(total: Duration, network: Duration) -> (Duration, Duration) {
    let network = network.min(total);
    (total - network, network)
}

fn percentile_95(samples: &mut [f64]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    samples.sort_unstable_by(f64::total_cmp);
    let index = (samples.len() * 95).div_ceil(100).saturating_sub(1);
    samples[index]
}

#[derive(Default)]
struct AdaptiveEncodingPolicy {
    stressed_intervals: u8,
    healthy_intervals: u8,
}

impl AdaptiveEncodingPolicy {
    fn observe(
        &mut self,
        current: EncodingPreference,
        decode_milliseconds: f64,
        render_queue_stressed: bool,
    ) -> EncodingPreference {
        let stressed = render_queue_stressed || decode_milliseconds >= 22.0;
        let healthy =
            !render_queue_stressed && decode_milliseconds > 0.0 && decode_milliseconds <= 10.0;
        self.stressed_intervals = if stressed {
            self.stressed_intervals.saturating_add(1)
        } else {
            0
        };
        self.healthy_intervals = if healthy {
            self.healthy_intervals.saturating_add(1)
        } else {
            0
        };

        match current {
            EncodingPreference::Compression if self.stressed_intervals >= 2 => {
                self.stressed_intervals = 0;
                self.healthy_intervals = 0;
                EncodingPreference::Latency
            }
            EncodingPreference::Latency if self.healthy_intervals >= 8 => {
                self.stressed_intervals = 0;
                self.healthy_intervals = 0;
                EncodingPreference::Compression
            }
            _ => current,
        }
    }
}

fn try_publish_frames(events: &EventSender, frames: Vec<FrameUpdate>) -> Result<bool> {
    debug_assert!(!frames.is_empty());
    match events.try_send(ServerEvent::Frames(frames)) {
        Ok(()) => Ok(true),
        Err(TrySendError::Full(_)) => Ok(false),
        Err(TrySendError::Disconnected(_)) => bail!("render event receiver disconnected"),
    }
}

struct Framebuffer {
    width: usize,
    height: usize,
    pixels: Vec<u8>,
    color_mode: ColorMode,
}
impl Framebuffer {
    #[cfg(test)]
    fn new(width: usize, height: usize) -> Result<Self> {
        Self::new_with_mode(width, height, ColorMode::FullColor)
    }
    fn new_with_mode(width: usize, height: usize, color_mode: ColorMode) -> Result<Self> {
        ensure_safe_dimensions(width, height)?;
        Ok(Self {
            width,
            height,
            pixels: vec![0; width * height * 4],
            color_mode,
        })
    }
    fn raw<R: Read>(
        &mut self,
        stream: &mut R,
        x: usize,
        y: usize,
        width: usize,
        height: usize,
    ) -> Result<()> {
        self.check(x, y, width, height)?;
        if width == 0 || height == 0 {
            // An empty rectangle carries no pixel data.
            return Ok(());
        }
        let mut wire_row = (self.color_mode == ColorMode::FastRgb565)
            .then(|| vec![0_u8; width * self.color_mode.bytes_per_pixel()]);
        for target_y in y..y + height {
            let offset = (target_y * self.width + x) * 4;
            let row = &mut self.pixels[offset..offset + width * 4];
            match &mut wire_row {
                None => {
                    stream.read_exact(row)?;
                    for alpha in row[3..].iter_mut().step_by(4) {
                        *alpha = 255;
                    }
                }
                Some(wire) => {
                    stream.read_exact(wire)?;
                    self.color_mode.decode_wire_row(wire, row);
                }
            }
        }
        Ok(())
    }
    fn hextile<R: Read>(
        &mut self,
        stream: &mut R,
        x: usize,
        y: usize,
        width: usize,
        height: usize,
    ) -> Result<()> {
        self.check(x, y, width, height)?;
        let mut background: Option<[u8; 4]> = None;
        let mut foreground: Option<[u8; 4]> = None;
        for tile_y in (0..height).step_by(16) {
            for tile_x in (0..width).step_by(16) {
                let tile_width = 16.min(width - tile_x);
                let tile_height = 16.min(height - tile_y);
                let flags = read_byte(stream)?;
                ensure!(flags & 0xE0 == 0, "invalid Hextile flags");
                if flags & 1 != 0 {
                    ensure!(flags == 1, "Hextile raw flag must be exclusive");
                    self.raw(stream, x + tile_x, y + tile_y, tile_width, tile_height)?;
                    continue;
                }
                if flags & 2 != 0 {
                    background = Some(self.color_mode.read_color(stream)?);
                }
                let background = background.context("Hextile tile has no background")?;
                if flags & 4 != 0 {
                    foreground = Some(self.color_mode.read_color(stream)?);
                }
                self.fill_rect(x + tile_x, y + tile_y, tile_width, tile_height, background)?;
                if flags & 8 != 0 {
                    let count = read_byte(stream)? as usize;
                    let colored = flags & 16 != 0;
                    ensure!(
                        colored || foreground.is_some(),
                        "Hextile tile has no foreground"
                    );
                    for _ in 0..count {
                        let color = if colored {
                            self.color_mode.read_color(stream)?
                        } else {
                            foreground.unwrap()
                        };
                        let xy = read_byte(stream)?;
                        let wh = read_byte(stream)?;
                        let sx = (xy >> 4) as usize;
                        let sy = (xy & 0x0F) as usize;
                        let sw = (wh >> 4) as usize + 1;
                        let sh = (wh & 0x0F) as usize + 1;
                        ensure!(
                            sx + sw <= tile_width && sy + sh <= tile_height,
                            "Hextile subrectangle outside tile"
                        );
                        self.fill_rect(x + tile_x + sx, y + tile_y + sy, sw, sh, color)?;
                    }
                } else {
                    ensure!(flags & 16 == 0, "colored Hextile tile has no subrectangles");
                }
            }
        }
        Ok(())
    }
    fn zrle<R: Read>(
        &mut self,
        decoder: &mut ZrleStream,
        stream: &mut R,
        x: usize,
        y: usize,
        width: usize,
        height: usize,
    ) -> Result<()> {
        self.check(x, y, width, height)?;
        let compressed_length = read_u32_from(stream)? as usize;
        ensure!(
            compressed_length <= 64 * 1024 * 1024,
            "ZRLE payload too large"
        );
        let mut compressed = vec![0_u8; compressed_length];
        stream.read_exact(&mut compressed)?;
        let area = width
            .checked_mul(height)
            .context("ZRLE rectangle overflow")?;
        let tiles = width
            .div_ceil(64)
            .checked_mul(height.div_ceil(64))
            .context("ZRLE tile count overflow")?;
        let maximum = area
            .checked_mul(self.color_mode.cpixel_bytes() + 2)
            .and_then(|value| value.checked_add(tiles * 512))
            .context("ZRLE output limit overflow")?;
        let decoded = decoder.decode(&compressed, maximum)?;
        self.zrle_tiles(&decoded, x, y, width, height)
    }

    fn zrle_tiles(
        &mut self,
        data: &[u8],
        x: usize,
        y: usize,
        width: usize,
        height: usize,
    ) -> Result<()> {
        self.check(x, y, width, height)?;
        let mut cursor = ZrleCursor::new(data);
        for tile_y in (0..height).step_by(64) {
            for tile_x in (0..width).step_by(64) {
                let tile_width = 64.min(width - tile_x);
                let tile_height = 64.min(height - tile_y);
                let pixel_count = tile_width * tile_height;
                let mode = cursor.byte()?;
                match mode {
                    0 => {
                        let row_bytes = tile_width * self.color_mode.cpixel_bytes();
                        for row in 0..tile_height {
                            let wire = cursor.take(row_bytes)?;
                            let start = ((y + tile_y + row) * self.width + x + tile_x) * 4;
                            self.color_mode.decode_cpixel_row(
                                wire,
                                &mut self.pixels[start..start + tile_width * 4],
                            );
                        }
                    }
                    1 => {
                        let color = self.color_mode.read_cpixel(&mut cursor)?;
                        self.fill_rect(x + tile_x, y + tile_y, tile_width, tile_height, color)?;
                    }
                    2..=16 => {
                        let palette = zrle_palette(&mut cursor, self.color_mode, mode as usize)?;
                        let bits = if mode <= 2 {
                            1
                        } else if mode <= 4 {
                            2
                        } else {
                            4
                        };
                        let mask = (1_u8 << bits) - 1;
                        for row in 0..tile_height {
                            let packed = cursor.take((tile_width * bits as usize).div_ceil(8))?;
                            for column in 0..tile_width {
                                let bit_offset = column * bits as usize;
                                let shift = 8 - bits - (bit_offset & 7) as u8;
                                let index = ((packed[bit_offset / 8] >> shift) & mask) as usize;
                                let color = *palette
                                    .get(index)
                                    .context("ZRLE palette index out of bounds")?;
                                self.zrle_put(
                                    x + tile_x,
                                    y + tile_y,
                                    tile_width,
                                    row * tile_width + column,
                                    color,
                                );
                            }
                        }
                    }
                    128 => {
                        let mut written = 0;
                        while written < pixel_count {
                            let color = self.color_mode.read_cpixel(&mut cursor)?;
                            let run = zrle_run(&mut cursor, pixel_count - written)?;
                            for _ in 0..run {
                                self.zrle_put(x + tile_x, y + tile_y, tile_width, written, color);
                                written += 1;
                            }
                        }
                    }
                    130..=255 => {
                        let palette =
                            zrle_palette(&mut cursor, self.color_mode, mode as usize - 128)?;
                        let mut written = 0;
                        while written < pixel_count {
                            let encoded = cursor.byte()?;
                            let color = *palette
                                .get((encoded & 0x7f) as usize)
                                .context("ZRLE RLE palette index out of bounds")?;
                            let run = if encoded & 0x80 == 0 {
                                1
                            } else {
                                zrle_run(&mut cursor, pixel_count - written)?
                            };
                            ensure!(run <= pixel_count - written, "ZRLE run exceeds tile");
                            for _ in 0..run {
                                self.zrle_put(x + tile_x, y + tile_y, tile_width, written, color);
                                written += 1;
                            }
                        }
                    }
                    _ => bail!("unsupported ZRLE tile mode {mode}"),
                }
            }
        }
        ensure!(
            cursor.remaining() == 0,
            "ZRLE rectangle contains trailing data"
        );
        Ok(())
    }

    fn zrle_put(
        &mut self,
        tile_x: usize,
        tile_y: usize,
        tile_width: usize,
        index: usize,
        color: [u8; 4],
    ) {
        let px = tile_x + index % tile_width;
        let py = tile_y + index / tile_width;
        let offset = (py * self.width + px) * 4;
        self.pixels[offset..offset + 4].copy_from_slice(&color);
    }
    fn fill_rect(
        &mut self,
        x: usize,
        y: usize,
        width: usize,
        height: usize,
        color: [u8; 4],
    ) -> Result<()> {
        self.check(x, y, width, height)?;
        for row in y..y + height {
            let start = (row * self.width + x) * 4;
            for pixel in self.pixels[start..start + width * 4].as_chunks_mut::<4>().0 {
                *pixel = color;
            }
        }
        Ok(())
    }
    fn copy_rect(
        &mut self,
        sx: usize,
        sy: usize,
        x: usize,
        y: usize,
        width: usize,
        height: usize,
    ) -> Result<()> {
        self.check(sx, sy, width, height)?;
        self.check(x, y, width, height)?;
        let rows: Box<dyn Iterator<Item = usize>> = if y > sy {
            Box::new((0..height).rev())
        } else {
            Box::new(0..height)
        };
        for row in rows {
            let from = ((sy + row) * self.width + sx) * 4;
            let to = ((y + row) * self.width + x) * 4;
            self.pixels.copy_within(from..from + width * 4, to);
        }
        Ok(())
    }
    fn check(&self, x: usize, y: usize, width: usize, height: usize) -> Result<()> {
        ensure!(
            x.checked_add(width).is_some_and(|v| v <= self.width)
                && y.checked_add(height).is_some_and(|v| v <= self.height),
            "rectangle outside framebuffer"
        );
        Ok(())
    }
    fn snapshot(&self, rectangle: Rect) -> FrameUpdate {
        let mut pixels = Vec::with_capacity(rectangle.width * rectangle.height);
        for row in rectangle.y..rectangle.y + rectangle.height {
            let start = (row * self.width + rectangle.x) * 4;
            pixels.extend(
                self.pixels[start..start + rectangle.width * 4]
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|pixel| Color32::from_rgb(pixel[0], pixel[1], pixel[2])),
            );
        }
        FrameUpdate {
            surface_width: self.width,
            surface_height: self.height,
            x: rectangle.x,
            y: rectangle.y,
            width: rectangle.width,
            height: rectangle.height,
            pixels,
            queued_at: Instant::now(),
        }
    }
}

#[derive(Clone, Copy)]
struct Rect {
    x: usize,
    y: usize,
    width: usize,
    height: usize,
}

#[derive(Default)]
struct DirtyRegions {
    rects: Vec<Rect>,
}

impl DirtyRegions {
    fn add(&mut self, mut next: Rect) {
        if next.width == 0 || next.height == 0 {
            return;
        }
        let mut index = 0;
        while index < self.rects.len() {
            if self.rects[index].touches(next) {
                next = self.rects.swap_remove(index).union(next);
                index = 0;
            } else {
                index += 1;
            }
        }
        self.rects.push(next);
        if self.rects.len() > 64 {
            let merged = self
                .rects
                .drain(..)
                .reduce(Rect::union)
                .expect("nonempty regions");
            self.rects.push(merged);
        }
    }
}

impl Rect {
    fn union(self, other: Self) -> Self {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let right = (self.x + self.width).max(other.x + other.width);
        let bottom = (self.y + self.height).max(other.y + other.height);
        Self {
            x,
            y,
            width: right - x,
            height: bottom - y,
        }
    }
    fn touches(self, other: Self) -> bool {
        self.x <= other.x + other.width
            && other.x <= self.x + self.width
            && self.y <= other.y + other.height
            && other.y <= self.y + self.height
    }
}

fn read_byte<R: Read>(reader: &mut R) -> Result<u8> {
    let mut value = [0_u8; 1];
    reader.read_exact(&mut value)?;
    Ok(value[0])
}

fn read_cursor<R: Read>(
    reader: &mut R,
    color_mode: ColorMode,
    hotspot_x: usize,
    hotspot_y: usize,
    width: usize,
    height: usize,
) -> Result<Option<CursorShape>> {
    if width == 0 || height == 0 {
        ensure!(width == 0 && height == 0, "invalid cursor dimensions");
        return Ok(None);
    }
    ensure!(width <= 2048 && height <= 2048, "unsafe cursor dimensions");
    ensure!(
        hotspot_x < width && hotspot_y < height,
        "cursor hotspot outside image"
    );
    let pixels = width.checked_mul(height).context("cursor size overflow")?;
    ensure!(pixels <= 4_194_304, "cursor image too large");
    let mut wire = vec![0_u8; pixels * color_mode.bytes_per_pixel()];
    reader.read_exact(&mut wire)?;
    let mut rgba = vec![0_u8; pixels * 4];
    color_mode.decode_wire_row(&wire, &mut rgba);
    let mask_stride = width.div_ceil(8);
    let mut mask = vec![0_u8; mask_stride * height];
    reader.read_exact(&mut mask)?;
    for row in 0..height {
        for column in 0..width {
            let visible = mask[row * mask_stride + column / 8] & (0x80 >> (column & 7)) != 0;
            let offset = (row * width + column) * 4;
            rgba[offset + 3] = if visible { 255 } else { 0 };
            if !visible {
                rgba[offset..offset + 3].fill(0);
            }
        }
    }
    Ok(Some(CursorShape {
        width,
        height,
        hotspot_x,
        hotspot_y,
        rgba,
    }))
}

fn read_u32_from<R: Read>(reader: &mut R) -> Result<u32> {
    let mut bytes = [0_u8; 4];
    reader.read_exact(&mut bytes)?;
    Ok(u32::from_be_bytes(bytes))
}

fn zrle_palette(
    cursor: &mut ZrleCursor<'_>,
    color_mode: ColorMode,
    count: usize,
) -> Result<Vec<[u8; 4]>> {
    let mut palette = Vec::with_capacity(count);
    for _ in 0..count {
        palette.push(color_mode.read_cpixel(cursor)?);
    }
    Ok(palette)
}

fn zrle_run(cursor: &mut ZrleCursor<'_>, remaining: usize) -> Result<usize> {
    let mut length = 1_usize;
    loop {
        let byte = cursor.byte()? as usize;
        length = length
            .checked_add(byte)
            .context("ZRLE run length overflow")?;
        ensure!(length <= remaining, "ZRLE run exceeds tile");
        if byte != 255 {
            return Ok(length);
        }
    }
}

fn ensure_safe_dimensions(width: usize, height: usize) -> Result<()> {
    ensure!(
        width > 0 && height > 0 && width <= 16_384 && height <= 16_384,
        "unsafe framebuffer dimensions"
    );
    ensure!(
        width
            .checked_mul(height)
            .is_some_and(|pixels| pixels <= 67_108_864),
        "framebuffer is too large"
    );
    Ok(())
}
fn request_update<W: Write>(
    stream: &mut W,
    incremental: bool,
    width: usize,
    height: usize,
) -> Result<()> {
    let mut message = vec![3, incremental as u8, 0, 0, 0, 0];
    message.extend_from_slice(&(width as u16).to_be_bytes());
    message.extend_from_slice(&(height as u16).to_be_bytes());
    stream.write_all(&message)?;
    Ok(())
}
fn pointer<W: Write>(stream: &mut W, x: u16, y: u16, buttons: u8) -> Result<()> {
    let mut message = vec![5, buttons];
    message.extend_from_slice(&x.to_be_bytes());
    message.extend_from_slice(&y.to_be_bytes());
    stream.write_all(&message)?;
    Ok(())
}
fn key<W: Write>(stream: &mut W, keysym: u32, down: bool) -> Result<()> {
    let mut message = vec![4, down as u8, 0, 0];
    message.extend_from_slice(&keysym.to_be_bytes());
    stream.write_all(&message)?;
    Ok(())
}
/// Sends wheel steps as button-4..7 presses. `buttons` are the mouse buttons the
/// user holds down meanwhile; they stay pressed in every message, so scrolling
/// during a drag neither releases nor changes them.
fn scroll<W: Write>(
    stream: &mut W,
    x: u16,
    y: u16,
    horizontal: i8,
    vertical: i8,
    buttons: u8,
) -> Result<()> {
    for (count, bit) in [
        (
            vertical.unsigned_abs().min(12),
            if vertical > 0 { 8 } else { 16 },
        ),
        (
            horizontal.unsigned_abs().min(12),
            if horizontal > 0 { 32 } else { 64 },
        ),
    ] {
        for _ in 0..count {
            pointer(stream, x, y, buttons | bit)?;
            pointer(stream, x, y, buttons)?;
        }
    }
    Ok(())
}
fn clipboard<W: Write>(stream: &mut W, text: &str) -> Result<()> {
    const MAX_CLIPBOARD_BYTES: usize = 16 * 1024 * 1024;
    let encoded = encode_clipboard_text(text);
    ensure!(
        encoded.len() <= MAX_CLIPBOARD_BYTES,
        "clipboard text too large"
    );
    let mut message = Vec::with_capacity(8 + encoded.len());
    message.extend_from_slice(&[6, 0, 0, 0]);
    message.extend_from_slice(&(encoded.len() as u32).to_be_bytes());
    message.extend_from_slice(&encoded);
    stream.write_all(&message)?;
    Ok(())
}
fn encode_clipboard_text(text: &str) -> Vec<u8> {
    if text.chars().all(|scalar| scalar as u32 <= 0xff) {
        text.chars().map(|scalar| scalar as u8).collect()
    } else {
        text.as_bytes().to_vec()
    }
}
fn decode_clipboard_text(bytes: &[u8]) -> String {
    std::str::from_utf8(bytes).map_or_else(
        |_| bytes.iter().map(|byte| char::from(*byte)).collect(),
        str::to_owned,
    )
}
fn read_reason<R: Read>(stream: &mut R) -> Result<String> {
    let length = read_u32(stream)? as usize;
    ensure!(length <= 1_048_576, "reason string too large");
    let mut bytes = vec![0; length];
    stream.read_exact(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}
fn read_u8<R: Read>(stream: &mut R) -> Result<u8> {
    let mut b = [0; 1];
    stream.read_exact(&mut b)?;
    Ok(b[0])
}
fn read_u16<R: Read>(stream: &mut R) -> Result<u16> {
    let mut b = [0; 2];
    stream.read_exact(&mut b)?;
    Ok(u16::from_be_bytes(b))
}
fn read_u32<R: Read>(stream: &mut R) -> Result<u32> {
    let mut b = [0; 4];
    stream.read_exact(&mut b)?;
    Ok(u32::from_be_bytes(b))
}
fn read_i32<R: Read>(stream: &mut R) -> Result<i32> {
    Ok(read_u32(stream)? as i32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes::cipher::BlockDecrypt;
    use std::{hint::black_box, io::Cursor, net::TcpListener, sync::Barrier};

    struct CountingReader<R> {
        inner: R,
        reads: usize,
    }

    impl<R: Read> Read for CountingReader<R> {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            self.reads += 1;
            self.inner.read(buffer)
        }
    }

    fn one_row(values: &[u8]) -> Framebuffer {
        let mut framebuffer = Framebuffer::new(values.len(), 1).unwrap();
        for (index, value) in values.iter().enumerate() {
            framebuffer.pixels[index * 4..index * 4 + 4].copy_from_slice(&[*value, 0, 0, 255]);
        }
        framebuffer
    }

    #[test]
    fn serialized_writer_keeps_concurrent_protocol_messages_contiguous() {
        const MESSAGE_BYTES: usize = 4096;
        let writer = SerializedWriter::new(Vec::<u8>::new());
        let barrier = Arc::new(Barrier::new(3));
        let mut workers = Vec::new();
        for marker in [0xA5, 0x5A] {
            let writer = writer.clone();
            let barrier = Arc::clone(&barrier);
            workers.push(thread::spawn(move || {
                barrier.wait();
                writer
                    .with_lock(|output| {
                        for _ in 0..MESSAGE_BYTES {
                            output.push(marker);
                            thread::yield_now();
                        }
                        Ok(())
                    })
                    .unwrap();
            }));
        }
        barrier.wait();
        for worker in workers {
            worker.join().unwrap();
        }

        writer
            .with_lock(|output| {
                assert_eq!(output.len(), MESSAGE_BYTES * 2);
                let first = output[0];
                let second = if first == 0xA5 { 0x5A } else { 0xA5 };
                assert!(output[..MESSAGE_BYTES].iter().all(|byte| *byte == first));
                assert!(output[MESSAGE_BYTES..].iter().all(|byte| *byte == second));
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn copy_rect_handles_horizontal_overlap() {
        let mut framebuffer = one_row(&[1, 2, 3, 4]);
        framebuffer.copy_rect(0, 0, 1, 0, 3, 1).unwrap();
        let red: Vec<_> = framebuffer
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| p[0])
            .collect();
        assert_eq!(red, [1, 1, 2, 3]);
    }

    #[test]
    fn copy_rect_handles_vertical_overlap() {
        let mut framebuffer = Framebuffer::new(1, 4).unwrap();
        for (row, value) in [1, 2, 3, 4].into_iter().enumerate() {
            framebuffer.pixels[row * 4..row * 4 + 4].copy_from_slice(&[value, 0, 0, 255]);
        }
        framebuffer.copy_rect(0, 0, 0, 1, 1, 3).unwrap();
        let red: Vec<_> = framebuffer
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| p[0])
            .collect();
        assert_eq!(red, [1, 1, 2, 3]);
    }

    #[test]
    fn snapshot_contains_only_dirty_region() {
        let framebuffer = one_row(&[1, 2, 3, 4]);
        let update = framebuffer.snapshot(Rect {
            x: 1,
            y: 0,
            width: 2,
            height: 1,
        });
        assert_eq!((update.surface_width, update.surface_height), (4, 1));
        assert_eq!(
            (update.x, update.y, update.width, update.height),
            (1, 0, 2, 1)
        );
        assert_eq!(
            update.pixels,
            [Color32::from_rgb(2, 0, 0), Color32::from_rgb(3, 0, 0)]
        );
    }

    /// Repeatable local measurement of the hottest uncompressed 4K frame path.
    ///
    /// Run with:
    /// `cargo test --release benchmark_4k_raw_pipeline -- --ignored --nocapture`
    ///
    /// This is deliberately ignored in normal test runs and has no timing
    /// threshold: it is a tuning instrument, not a machine-speed-dependent gate.
    #[test]
    #[ignore = "manual release performance benchmark"]
    fn benchmark_4k_raw_pipeline() {
        const WIDTH: usize = 3840;
        const HEIGHT: usize = 2160;
        const PIXELS: usize = WIDTH * HEIGHT;
        const ITERATIONS: usize = 5;

        let mut wire = vec![0_u8; PIXELS * 4];
        for (index, pixel) in wire.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            pixel.copy_from_slice(&[index as u8, (index >> 8) as u8, (index >> 16) as u8, 0]);
        }
        let rectangle = Rect {
            x: 0,
            y: 0,
            width: WIDTH,
            height: HEIGHT,
        };
        let mut framebuffer = Framebuffer::new(WIDTH, HEIGHT).unwrap();

        // Warm caches and allocation paths before collecting the samples.
        framebuffer
            .raw(&mut Cursor::new(wire.as_slice()), 0, 0, WIDTH, HEIGHT)
            .unwrap();
        black_box(framebuffer.snapshot(rectangle));

        let mut raw_total = Duration::ZERO;
        let mut snapshot_total = Duration::ZERO;
        for _ in 0..ITERATIONS {
            let started = Instant::now();
            framebuffer
                .raw(&mut Cursor::new(wire.as_slice()), 0, 0, WIDTH, HEIGHT)
                .unwrap();
            raw_total += started.elapsed();

            let started = Instant::now();
            let frame = black_box(framebuffer.snapshot(rectangle));
            snapshot_total += started.elapsed();
            assert_eq!(frame.pixels.len(), PIXELS);
            assert_eq!(frame.pixels[0], Color32::from_rgb(0, 0, 0));
            black_box(frame);
        }

        let megapixels = PIXELS as f64 * ITERATIONS as f64 / 1_000_000.0;
        let raw_rate = megapixels / raw_total.as_secs_f64();
        let snapshot_rate = megapixels / snapshot_total.as_secs_f64();
        let pipeline_rate = megapixels / (raw_total + snapshot_total).as_secs_f64();
        println!(
            "4K FullColor Raw ({ITERATIONS} frames): raw {raw_rate:.1} MP/s, \
             snapshot {snapshot_rate:.1} MP/s, pipeline {pipeline_rate:.1} MP/s \
             ({:.2} ms/frame)",
            (raw_total + snapshot_total).as_secs_f64() * 1000.0 / ITERATIONS as f64
        );
    }

    #[test]
    fn hextile_solid_tile() {
        let mut framebuffer = Framebuffer::new(2, 2).unwrap();
        let mut wire = Cursor::new(vec![2, 10, 20, 30, 0]);
        framebuffer.hextile(&mut wire, 0, 0, 2, 2).unwrap();
        for pixel in framebuffer.pixels.as_chunks::<4>().0 {
            assert_eq!(*pixel, [10, 20, 30, 255]);
        }
    }

    #[test]
    fn hextile_foreground_subrectangle() {
        let mut framebuffer = Framebuffer::new(4, 4).unwrap();
        // Background black, foreground red, one 2x2 subrect at (1, 1).
        let mut wire = Cursor::new(vec![14, 0, 0, 0, 0, 200, 0, 0, 0, 1, 0x11, 0x11]);
        framebuffer.hextile(&mut wire, 0, 0, 4, 4).unwrap();
        for y in 0..4 {
            for x in 0..4 {
                let pixel = &framebuffer.pixels[(y * 4 + x) * 4..(y * 4 + x + 1) * 4];
                if (1..3).contains(&x) && (1..3).contains(&y) {
                    assert_eq!(pixel, [200, 0, 0, 255]);
                } else {
                    assert_eq!(pixel, [0, 0, 0, 255]);
                }
            }
        }
    }

    #[test]
    fn hextile_colored_subrectangle() {
        let mut framebuffer = Framebuffer::new(2, 2).unwrap();
        // Background, one individually colored 1x1 subrect at the origin.
        let mut wire = Cursor::new(vec![26, 0, 0, 0, 0, 1, 7, 8, 9, 0, 0, 0]);
        framebuffer.hextile(&mut wire, 0, 0, 2, 2).unwrap();
        assert_eq!(&framebuffer.pixels[0..4], [7, 8, 9, 255]);
    }

    #[test]
    fn hextile_rejects_subrectangle_outside_tile() {
        let mut framebuffer = Framebuffer::new(2, 2).unwrap();
        let mut wire = Cursor::new(vec![14, 0, 0, 0, 0, 1, 2, 3, 0, 1, 0x11, 0x11]);
        assert!(framebuffer.hextile(&mut wire, 0, 0, 2, 2).is_err());
    }

    #[test]
    fn zrle_raw_cpixel_expands_to_rgba() {
        let mut framebuffer = Framebuffer::new(2, 1).unwrap();
        framebuffer
            .zrle_tiles(&[0, 1, 2, 3, 4, 5, 6], 0, 0, 2, 1)
            .unwrap();
        assert_eq!(framebuffer.pixels, [1, 2, 3, 255, 4, 5, 6, 255]);
    }

    #[test]
    fn zrle_solid_tile() {
        let mut framebuffer = Framebuffer::new(2, 2).unwrap();
        framebuffer.zrle_tiles(&[1, 9, 8, 7], 0, 0, 2, 2).unwrap();
        for pixel in framebuffer.pixels.as_chunks::<4>().0 {
            assert_eq!(*pixel, [9, 8, 7, 255]);
        }
    }

    #[test]
    fn zrle_packed_palette_uses_high_bits_first() {
        let mut framebuffer = Framebuffer::new(3, 1).unwrap();
        let data = [2, 1, 2, 3, 4, 5, 6, 0b0100_0000];
        framebuffer.zrle_tiles(&data, 0, 0, 3, 1).unwrap();
        assert_eq!(
            framebuffer.pixels,
            [1, 2, 3, 255, 4, 5, 6, 255, 1, 2, 3, 255]
        );
    }

    #[test]
    fn zrle_plain_rle() {
        let mut framebuffer = Framebuffer::new(4, 1).unwrap();
        framebuffer
            .zrle_tiles(&[128, 7, 8, 9, 3], 0, 0, 4, 1)
            .unwrap();
        for pixel in framebuffer.pixels.as_chunks::<4>().0 {
            assert_eq!(*pixel, [7, 8, 9, 255]);
        }
    }

    #[test]
    fn zrle_palette_rle() {
        let mut framebuffer = Framebuffer::new(4, 1).unwrap();
        let data = [130, 1, 2, 3, 7, 8, 9, 0x81, 3];
        framebuffer.zrle_tiles(&data, 0, 0, 4, 1).unwrap();
        for pixel in framebuffer.pixels.as_chunks::<4>().0 {
            assert_eq!(*pixel, [7, 8, 9, 255]);
        }
    }

    #[test]
    fn zrle_rejects_run_beyond_tile() {
        let mut framebuffer = Framebuffer::new(4, 1).unwrap();
        assert!(
            framebuffer
                .zrle_tiles(&[128, 7, 8, 9, 4], 0, 0, 4, 1)
                .is_err()
        );
    }

    #[test]
    fn rich_cursor_applies_msb_first_visibility_mask() {
        let mut wire = [1_u8, 2, 3, 0].repeat(10);
        wire.extend_from_slice(&[0b1010_0000, 0b0100_0000]);
        let shape = read_cursor(&mut Cursor::new(wire), ColorMode::FullColor, 1, 0, 10, 1)
            .unwrap()
            .unwrap();
        assert_eq!((shape.width, shape.height, shape.hotspot_x), (10, 1, 1));
        let alpha: Vec<_> = shape
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .map(|pixel| pixel[3])
            .collect();
        assert_eq!(alpha, [255, 0, 255, 0, 0, 0, 0, 0, 0, 255]);
        assert_eq!(&shape.rgba[4..7], [0, 0, 0]);
    }

    #[test]
    fn zero_sized_cursor_hides_cursor() {
        assert!(
            read_cursor(
                &mut Cursor::new(Vec::<u8>::new()),
                ColorMode::FullColor,
                0,
                0,
                0,
                0,
            )
            .unwrap()
            .is_none()
        );
    }

    #[test]
    fn cursor_rejects_hotspot_outside_image() {
        assert!(
            read_cursor(
                &mut Cursor::new(vec![0; 5]),
                ColorMode::FullColor,
                1,
                0,
                1,
                1,
            )
            .is_err()
        );
    }

    #[test]
    fn dirty_regions_keep_distant_updates_separate() {
        let mut dirty = DirtyRegions::default();
        dirty.add(Rect {
            x: 0,
            y: 0,
            width: 4,
            height: 4,
        });
        dirty.add(Rect {
            x: 100,
            y: 100,
            width: 4,
            height: 4,
        });
        assert_eq!(dirty.rects.len(), 2);
    }

    #[test]
    fn dirty_regions_merge_touching_updates() {
        let mut dirty = DirtyRegions::default();
        dirty.add(Rect {
            x: 0,
            y: 0,
            width: 4,
            height: 4,
        });
        dirty.add(Rect {
            x: 4,
            y: 1,
            width: 3,
            height: 2,
        });
        assert_eq!(dirty.rects.len(), 1);
        let merged = dirty.rects[0];
        assert_eq!(
            (merged.x, merged.y, merged.width, merged.height),
            (0, 0, 7, 4)
        );
    }

    #[test]
    fn dirty_regions_collapse_when_region_limit_is_reached() {
        let mut dirty = DirtyRegions::default();
        for index in 0..65 {
            dirty.add(Rect {
                x: index * 3,
                y: 0,
                width: 1,
                height: 1,
            });
        }
        assert_eq!(dirty.rects.len(), 1);
        assert_eq!(dirty.rects[0].width, 193);
    }

    #[test]
    fn frame_publication_is_nonblocking_when_render_queue_is_full() {
        let (inner, _receiver) = mpsc::sync_channel(1);
        inner.send(ServerEvent::Disconnected).unwrap();
        let sender = EventSender {
            inner,
            notify: Arc::new(|| {}),
        };
        let frame = Framebuffer::new(1, 1).unwrap().snapshot(Rect {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        });
        assert!(!try_publish_frames(&sender, vec![frame]).unwrap());
    }

    #[test]
    fn pointer_motion_backlog_coalesces_to_latest_position() {
        let (sender, receiver, pointer) = command_channel();
        for x in 0..100 {
            assert!(sender.send(ClientCommand::Pointer {
                x,
                y: 7,
                buttons: 0,
            }));
        }
        let command = resolve_writer_command(receiver.recv().unwrap(), &pointer).unwrap();
        assert!(matches!(
            command,
            ClientCommand::Pointer {
                x: 99,
                y: 7,
                buttons: 0
            }
        ));
        assert!(receiver.try_recv().is_err());
    }

    #[test]
    fn pointer_button_transitions_invalidate_old_motion_tokens() {
        let (sender, receiver, pointer) = command_channel();
        assert!(sender.send(ClientCommand::Pointer {
            x: 10,
            y: 10,
            buttons: 0,
        }));
        assert!(sender.send(ClientCommand::Pointer {
            x: 11,
            y: 11,
            buttons: 1,
        }));
        assert!(sender.send(ClientCommand::Pointer {
            x: 12,
            y: 12,
            buttons: 1,
        }));
        assert!(sender.send(ClientCommand::Pointer {
            x: 13,
            y: 13,
            buttons: 0,
        }));

        let mut resolved = Vec::new();
        while let Ok(command) = receiver.try_recv() {
            if let Some(command) = resolve_writer_command(command, &pointer) {
                resolved.push(command);
            }
        }
        assert_eq!(resolved.len(), 2);
        assert!(matches!(
            resolved[0],
            ClientCommand::Pointer {
                x: 11,
                y: 11,
                buttons: 1
            }
        ));
        assert!(matches!(
            resolved[1],
            ClientCommand::Pointer {
                x: 13,
                y: 13,
                buttons: 0
            }
        ));
    }

    #[test]
    fn reliable_key_preserves_pointer_order_across_coalescing() {
        let (sender, receiver, pointer) = command_channel();
        assert!(sender.send(ClientCommand::Pointer {
            x: 20,
            y: 30,
            buttons: 0,
        }));
        assert!(sender.send(ClientCommand::Key {
            keysym: b'a' as u32,
            down: true,
        }));
        assert!(sender.send(ClientCommand::Pointer {
            x: 40,
            y: 50,
            buttons: 0,
        }));

        let commands: Vec<_> = std::iter::from_fn(|| receiver.try_recv().ok())
            .filter_map(|command| resolve_writer_command(command, &pointer))
            .collect();
        assert_eq!(commands.len(), 3);
        assert!(matches!(
            commands[0],
            ClientCommand::Pointer { x: 20, y: 30, .. }
        ));
        assert!(matches!(commands[1], ClientCommand::Key { .. }));
        assert!(matches!(
            commands[2],
            ClientCommand::Pointer { x: 40, y: 50, .. }
        ));
    }

    #[test]
    fn transport_enables_low_latency_keepalive_and_handshake_timeouts() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let _server = listener.accept().unwrap().0;
        configure_transport(&client).unwrap();

        assert!(client.nodelay().unwrap());
        assert!(SockRef::from(&client).keepalive().unwrap());
        assert_eq!(
            client.read_timeout().unwrap(),
            Some(Duration::from_secs(20))
        );
        assert_eq!(
            client.write_timeout().unwrap(),
            Some(Duration::from_secs(10))
        );
    }

    #[test]
    fn frame_publication_detects_closed_render_queue() {
        let (inner, receiver) = mpsc::sync_channel(1);
        drop(receiver);
        let sender = EventSender {
            inner,
            notify: Arc::new(|| {}),
        };
        let frame = Framebuffer::new(1, 1).unwrap().snapshot(Rect {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        });
        assert!(try_publish_frames(&sender, vec![frame]).is_err());
    }

    #[test]
    fn multiple_dirty_regions_consume_one_render_queue_slot() {
        let (inner, receiver) = mpsc::sync_channel(1);
        let sender = EventSender {
            inner,
            notify: Arc::new(|| {}),
        };
        let framebuffer = Framebuffer::new(2, 1).unwrap();
        let left = framebuffer.snapshot(Rect {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        });
        let right = framebuffer.snapshot(Rect {
            x: 1,
            y: 0,
            width: 1,
            height: 1,
        });
        assert!(try_publish_frames(&sender, vec![left, right]).unwrap());
        let ServerEvent::Frames(frames) = receiver.recv().unwrap() else {
            panic!("expected batched frames");
        };
        assert_eq!(frames.len(), 2);
    }

    #[test]
    fn successful_event_publication_notifies_the_ui() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let notifications = Arc::new(AtomicUsize::new(0));
        let observed = Arc::clone(&notifications);
        let (inner, _receiver) = mpsc::sync_channel(1);
        let sender = EventSender {
            inner,
            notify: Arc::new(move || {
                observed.fetch_add(1, Ordering::Relaxed);
            }),
        };
        sender.send(ServerEvent::Disconnected).unwrap();
        assert_eq!(notifications.load(Ordering::Relaxed), 1);
    }

    use crate::rfb::testkit::{ClientMessage, MockServer, Script, WriterGate};

    fn test_options(port: u16) -> ConnectionOptions {
        ConnectionOptions {
            host: "127.0.0.1".into(),
            port,
            password: "synthetic".into(),
            username: None,
            color_mode: ColorMode::FullColor,
            performance_mode: PerformanceMode::Auto,
            view_only: false,
            expected_authentication: None,
        }
    }

    #[test]
    fn cancelling_while_connecting_stops_the_attempt_before_credentials_are_sent() {
        let server = MockServer::start(vec![Script::StallAfterVersion]);
        let session = spawn_session(test_options(server.port), || {});
        // The client has sent its version and now waits inside the handshake.
        assert!(server.wait_ready(1));

        // Whether the command queue is still open is not part of the contract.
        let _ = session.commands.send(ClientCommand::Disconnect);

        // A cancelled attempt ends quietly: no error event, thread gone, socket closed.
        match session.events.recv_timeout(Duration::from_secs(5)) {
            Err(mpsc::RecvTimeoutError::Disconnected) => (),
            other => panic!("cancelled attempt must end without events, got {other:?}"),
        }
        let outcome = server.finish().remove(0);
        assert!(
            outcome.peer_closed,
            "the client must close the socket promptly"
        );
        assert_eq!(
            outcome.bytes_after_version, 0,
            "nothing may be sent after cancel"
        );
    }

    #[test]
    fn orderly_disconnect_delivers_every_queued_message_before_the_socket_ends() {
        let server = MockServer::start(vec![Script::Complete]);
        let session = spawn_session(test_options(server.port), || {});
        match session.events.recv_timeout(Duration::from_secs(5)) {
            Ok(ServerEvent::Connected { .. }) => (),
            other => panic!("expected Connected, got {other:?}"),
        }
        let key = |keysym, down| ClientCommand::Key { keysym, down };
        assert!(session.commands.send(key(0xff51, true)));
        for index in 0..4000_u32 {
            assert!(
                session
                    .commands
                    .send(key(0x41 + index % 20, index % 2 == 0))
            );
        }
        assert!(session.commands.send(key(0xff51, false)));
        let _ = session.commands.send(ClientCommand::Disconnect);
        // A second Disconnect must be harmless.
        let _ = session.commands.send(ClientCommand::Disconnect);

        let outcome = server.finish().remove(0);
        // The closing socket after a requested disconnect is not an error for the UI.
        while let Ok(event) = session.events.recv_timeout(Duration::from_secs(2)) {
            assert!(
                !matches!(event, ServerEvent::Error(_)),
                "unexpected error after disconnect: {event:?}"
            );
        }
        let input = outcome.input();
        assert_eq!(input.len(), 4002, "queued input was lost on disconnect");
        assert_eq!(
            input.last(),
            Some(&ClientMessage::Key {
                keysym: 0xff51,
                down: false
            })
        );
        assert!(outcome.peer_closed);
    }

    #[test]
    fn disconnect_request_aborts_before_establishment_and_queues_after_it() {
        // Requested while connecting: the attempt is cancelled and cannot establish.
        let connecting = ConnectionAbort::default();
        assert!(connecting.request_disconnect());
        assert!(connecting.is_cancelled());
        assert!(!connecting.establish());

        // Requested after establishment: nothing is aborted, the writer orders it.
        let established = ConnectionAbort::default();
        assert!(established.establish());
        assert!(!established.request_disconnect());
        assert!(!established.is_cancelled());
        assert!(established.disconnect_requested());

        // Requested twice is harmless.
        assert!(connecting.request_disconnect());
    }

    #[test]
    fn a_socket_registered_after_cancel_is_closed_at_once() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let abort = ConnectionAbort::default();
        assert!(abort.request_disconnect());
        let client = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let (mut accepted, _) = listener.accept().unwrap();
        abort.register(&client).unwrap();
        accepted
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut byte = [0_u8; 1];
        // The socket must really be closed: end of stream or a reset, never just
        // a read timeout.
        match accepted.read(&mut byte) {
            Ok(0) => (),
            Err(error) => assert!(
                matches!(
                    error.kind(),
                    std::io::ErrorKind::ConnectionReset
                        | std::io::ErrorKind::ConnectionAborted
                        | std::io::ErrorKind::BrokenPipe
                ),
                "the socket was not closed: {error:?}"
            ),
            Ok(count) => panic!("unexpected {count} bytes"),
        }
        assert!(!abort.establish());
    }

    #[test]
    fn a_cancelled_attempt_never_connects_to_the_endpoint() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let abort = ConnectionAbort::default();
        abort.request_disconnect();
        let error = connect_with_timeout("127.0.0.1", port, &abort).unwrap_err();
        assert!(error.to_string().contains("cancelled"), "{error:#}");
        assert!(listener.accept().is_err(), "a cancelled attempt connected");
    }

    #[test]
    fn zero_sized_raw_rectangles_are_accepted_without_panicking() {
        let mut framebuffer = Framebuffer::new(3, 2).unwrap();
        framebuffer
            .raw(&mut Cursor::new(Vec::<u8>::new()), 0, 0, 0, 1)
            .unwrap();
        framebuffer
            .raw(&mut Cursor::new(Vec::<u8>::new()), 1, 1, 2, 0)
            .unwrap();
        assert!(framebuffer.pixels.iter().all(|byte| *byte == 0));
    }

    #[test]
    fn closed_and_stalled_connections_get_understandable_messages() {
        use std::io::{Error, ErrorKind};
        let eof = anyhow::Error::from(Error::from(ErrorKind::UnexpectedEof));
        assert_eq!(
            describe_session_error(&eof),
            "Connection to the Mac was lost (the Mac closed the connection)"
        );
        let reset = anyhow::Error::from(Error::from(ErrorKind::ConnectionReset));
        assert!(describe_session_error(&reset).contains("the Mac closed the connection"));
        let stalled = anyhow::Error::from(Error::from(ErrorKind::WouldBlock));
        assert!(describe_session_error(&stalled).contains("timed out"));
        let other = anyhow::anyhow!("server does not speak RFB");
        assert_eq!(describe_session_error(&other), "server does not speak RFB");
    }

    #[test]
    fn complete_rfb_38_session_negotiates_vnc_auth_and_receives_pixels() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket.write_all(b"RFB 003.008\n").unwrap();
            let mut client_banner = [0; 12];
            socket.read_exact(&mut client_banner).unwrap();
            assert_eq!(&client_banner, b"RFB 003.008\n");

            socket.write_all(&[1, 2]).unwrap();
            assert_eq!(read_u8(&mut socket).unwrap(), 2);
            let challenge = [0x5a; 16];
            socket.write_all(&challenge).unwrap();
            let mut response = [0; 16];
            socket.read_exact(&mut response).unwrap();
            assert_eq!(response, vnc_response(&challenge, "secret").unwrap());
            socket.write_all(&0_u32.to_be_bytes()).unwrap();
            assert_eq!(read_u8(&mut socket).unwrap(), 1);

            socket.write_all(&2_u16.to_be_bytes()).unwrap();
            socket.write_all(&1_u16.to_be_bytes()).unwrap();
            socket.write_all(&[0; 16]).unwrap();
            socket.write_all(&4_u32.to_be_bytes()).unwrap();
            socket.write_all(b"mock").unwrap();

            let mut pixel_format = [0; 20];
            socket.read_exact(&mut pixel_format).unwrap();
            assert_eq!(
                &pixel_format[4..],
                &[32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 0, 8, 16, 0, 0, 0]
            );

            let mut encoding_header = [0; 4];
            socket.read_exact(&mut encoding_header).unwrap();
            assert_eq!(&encoding_header[..2], &[2, 0]);
            let encoding_count = u16::from_be_bytes([encoding_header[2], encoding_header[3]]);
            let mut encodings = vec![0; encoding_count as usize * 4];
            socket.read_exact(&mut encodings).unwrap();

            let mut update_request = [0; 10];
            socket.read_exact(&mut update_request).unwrap();
            assert_eq!(update_request, [3, 0, 0, 0, 0, 0, 0, 2, 0, 1]);

            let mut update = vec![0, 0, 0, 1];
            update.extend_from_slice(&0_u16.to_be_bytes());
            update.extend_from_slice(&0_u16.to_be_bytes());
            update.extend_from_slice(&2_u16.to_be_bytes());
            update.extend_from_slice(&1_u16.to_be_bytes());
            update.extend_from_slice(&0_i32.to_be_bytes());
            update.extend_from_slice(&[10, 20, 30, 0, 40, 50, 60, 0]);
            socket.write_all(&update).unwrap();

            socket.read_exact(&mut update_request).unwrap();
            assert_eq!(update_request[1], 1);

            let mut resize = vec![0, 0, 0, 1];
            resize.extend_from_slice(&0_u16.to_be_bytes());
            resize.extend_from_slice(&0_u16.to_be_bytes());
            resize.extend_from_slice(&3_u16.to_be_bytes());
            resize.extend_from_slice(&2_u16.to_be_bytes());
            resize.extend_from_slice(&(-223_i32).to_be_bytes());
            socket.write_all(&resize).unwrap();

            socket.read_exact(&mut update_request).unwrap();
            assert_eq!(update_request, [3, 0, 0, 0, 0, 0, 0, 3, 0, 2]);
            socket
                .write_all(&[3, 0, 0, 0, 0, 0, 0, 5, b'h', b'e', b'l', b'l', b'o'])
                .unwrap();
        });

        let (_command_tx, command_rx, pointer_queue) = command_channel();
        let (inner, event_rx) = mpsc::sync_channel(8);
        let events = EventSender {
            inner,
            notify: Arc::new(|| {}),
        };
        let result = run(
            ConnectionOptions {
                host: "127.0.0.1".into(),
                port,
                password: "secret".into(),
                username: None,
                color_mode: ColorMode::FullColor,
                performance_mode: PerformanceMode::Auto,
                view_only: false,
                expected_authentication: None,
            },
            command_rx,
            pointer_queue,
            &events,
            &ConnectionAbort::default(),
            &SessionHooks::default(),
        );
        assert!(result.is_err());
        server.join().unwrap();

        let ServerEvent::Connected {
            width,
            height,
            authentication,
            ..
        } = event_rx.recv().unwrap()
        else {
            panic!("expected connected event");
        };
        assert_eq!((width, height), (2, 1));
        assert_eq!(authentication, AuthenticationMethod::VncPassword);
        let ServerEvent::Frames(frames) = event_rx.recv().unwrap() else {
            panic!("expected framebuffer updates");
        };
        let frame = &frames[0];
        assert_eq!(
            frame.pixels,
            [Color32::from_rgb(10, 20, 30), Color32::from_rgb(40, 50, 60)]
        );
        let ServerEvent::DesktopSize { width, height } = event_rx.recv().unwrap() else {
            panic!("expected desktop size event");
        };
        assert_eq!((width, height), (3, 2));
        let ServerEvent::Clipboard(text) = event_rx.recv().unwrap() else {
            panic!("expected server clipboard text");
        };
        assert_eq!(text, "hello");
        assert!(matches!(
            event_rx.recv().unwrap(),
            ServerEvent::Disconnected
        ));
    }

    #[test]
    fn client_clipboard_message_has_rfb_cut_text_layout() {
        let mut wire = Vec::new();
        clipboard(&mut wire, "Grüße").unwrap();
        assert_eq!(&wire[..4], &[6, 0, 0, 0]);
        assert_eq!(u32::from_be_bytes(wire[4..8].try_into().unwrap()), 5);
        assert_eq!(&wire[8..], &[b'G', b'r', 0xfc, 0xdf, b'e']);
    }

    #[test]
    fn clipboard_decoder_accepts_utf8_and_legacy_latin1() {
        assert_eq!(
            decode_clipboard_text("\u{4f60}\u{597d}".as_bytes()),
            "\u{4f60}\u{597d}"
        );
        assert_eq!(
            decode_clipboard_text(&[b'G', b'r', 0xfc, 0xdf, b'e']),
            "Gr\u{fc}\u{df}e"
        );
    }

    #[test]
    fn ard_authentication_encrypts_mac_account_credentials() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let key_length = 16_usize;
            let prime_bytes = [0xff_u8; 16];
            let prime = BigUint::from_bytes_be(&prime_bytes);
            let server_private = BigUint::from(5_u8);
            let server_public = BigUint::from(2_u8).modpow(&server_private, &prime);
            socket.write_all(&[0, 2]).unwrap();
            socket
                .write_all(&(key_length as u16).to_be_bytes())
                .unwrap();
            socket.write_all(&prime_bytes).unwrap();
            socket
                .write_all(&padded_big_endian(&server_public, key_length).unwrap())
                .unwrap();

            let mut encrypted = [0_u8; 128];
            let mut client_public = [0_u8; 16];
            socket.read_exact(&mut encrypted).unwrap();
            socket.read_exact(&mut client_public).unwrap();
            let shared = BigUint::from_bytes_be(&client_public).modpow(&server_private, &prime);
            let shared = padded_big_endian(&shared, key_length).unwrap();
            let key = Md5::digest(shared);
            let cipher = Aes128::new_from_slice(&key).unwrap();
            for block in encrypted.as_chunks_mut::<16>().0 {
                cipher.decrypt_block(GenericArray::from_mut_slice(block));
            }
            assert_eq!(&encrypted[..6], b"hanna\0");
            assert_eq!(&encrypted[64..71], b"secret\0");
        });

        let mut client = TcpStream::connect(address).unwrap();
        authenticate_ard(&mut client, "hanna", "secret").unwrap();
        server.join().unwrap();
    }

    #[test]
    fn ard_credentials_are_rejected_instead_of_silently_truncated() {
        let mut field = [0xAA; 64];
        let maximum = "x".repeat(63);
        write_ard_credential(&mut field, &maximum, "test credential").unwrap();
        assert_eq!(&field[..63], maximum.as_bytes());
        assert_eq!(field[63], 0);

        let error =
            write_ard_credential(&mut field, &"x".repeat(64), "test credential").unwrap_err();
        assert!(error.to_string().contains("maximum 63 UTF-8 bytes"));
        assert!(write_ard_credential(&mut field, &"ä".repeat(32), "test",).is_err());
    }

    #[test]
    fn latency_encoding_preference_puts_hextile_before_zrle() {
        let mut wire = Vec::new();
        set_encodings(&mut wire, EncodingPreference::Latency).unwrap();
        assert_eq!(wire[0..4], [2, 0, 0, 7]);
        assert_eq!(i32::from_be_bytes(wire[4..8].try_into().unwrap()), 5);
        assert_eq!(i32::from_be_bytes(wire[8..12].try_into().unwrap()), 16);
    }

    #[test]
    fn adaptive_policy_uses_hysteresis_in_both_directions() {
        let mut policy = AdaptiveEncodingPolicy::default();
        let mut preference = EncodingPreference::Compression;
        preference = policy.observe(preference, 30.0, false);
        assert_eq!(preference, EncodingPreference::Compression);
        preference = policy.observe(preference, 30.0, false);
        assert_eq!(preference, EncodingPreference::Latency);

        for _ in 0..7 {
            preference = policy.observe(preference, 5.0, false);
            assert_eq!(preference, EncodingPreference::Latency);
        }
        preference = policy.observe(preference, 5.0, false);
        assert_eq!(preference, EncodingPreference::Compression);
    }

    #[test]
    fn frame_timing_excludes_network_wait_and_clamps_clock_noise() {
        assert_eq!(
            split_frame_time(Duration::from_millis(25), Duration::from_millis(18)),
            (Duration::from_millis(7), Duration::from_millis(18))
        );
        assert_eq!(
            split_frame_time(Duration::from_millis(5), Duration::from_millis(6)),
            (Duration::ZERO, Duration::from_millis(5))
        );
    }

    #[test]
    fn p95_uses_nearest_rank_and_handles_empty_intervals() {
        assert_eq!(percentile_95(&mut []), 0.0);
        assert_eq!(percentile_95(&mut [4.25]), 4.25);
        let mut samples: Vec<_> = (1..=20).rev().map(|value| value as f64).collect();
        assert_eq!(percentile_95(&mut samples), 19.0);
    }

    #[test]
    fn security_selection_distinguishes_mac_account_from_vnc_password() {
        assert_eq!(
            choose_security_type(&[1, 2, 30], Some("hanna"), "secret").unwrap(),
            30
        );
        assert_eq!(
            choose_security_type(&[1, 2, 30], None, "secret").unwrap(),
            2
        );
        assert!(choose_security_type(&[1, 2], Some("hanna"), "secret").is_err());
    }

    #[test]
    fn rfb_37_server_receives_a_37_client_banner() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket.write_all(b"RFB 003.007\n").unwrap();
            let mut banner = [0_u8; 12];
            socket.read_exact(&mut banner).unwrap();
            assert_eq!(&banner, b"RFB 003.007\n");
            socket.write_all(&[1, 1]).unwrap();
            assert_eq!(read_u8(&mut socket).unwrap(), 1);
            socket.write_all(&0_u32.to_be_bytes()).unwrap();
            assert_eq!(read_u8(&mut socket).unwrap(), 1);
        });

        let mut client = TcpStream::connect(address).unwrap();
        assert_eq!(
            handshake(&mut client, None, "", None).unwrap(),
            AuthenticationMethod::None
        );
        server.join().unwrap();
    }

    #[test]
    fn rgb565_raw_pixels_expand_to_full_rgba() {
        let mut framebuffer = Framebuffer::new_with_mode(2, 1, ColorMode::FastRgb565).unwrap();
        framebuffer
            .raw(&mut Cursor::new([0x00, 0xf8, 0xe0, 0x07]), 0, 0, 2, 1)
            .unwrap();
        assert_eq!(framebuffer.pixels, [255, 0, 0, 255, 0, 255, 0, 255]);
    }

    #[test]
    fn full_color_raw_reads_directly_and_forces_opaque_alpha() {
        let mut framebuffer = Framebuffer::new(3, 1).unwrap();
        framebuffer
            .raw(
                &mut Cursor::new([10, 20, 30, 0, 40, 50, 60, 17, 70, 80, 90, 255]),
                0,
                0,
                3,
                1,
            )
            .unwrap();
        assert_eq!(
            framebuffer.pixels,
            [10, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255]
        );
    }

    #[test]
    fn cursor_pixel_payload_is_read_in_bulk() {
        let width = 256;
        let mut wire = vec![0_u8; width * 4];
        wire.extend(std::iter::repeat_n(0xff, width.div_ceil(8)));
        let mut reader = CountingReader {
            inner: Cursor::new(wire),
            reads: 0,
        };
        let cursor = read_cursor(&mut reader, ColorMode::FullColor, 0, 0, width, 1)
            .unwrap()
            .unwrap();
        assert_eq!(cursor.rgba.len(), width * 4);
        assert_eq!(reader.reads, 2, "one pixel read plus one mask read");
    }

    #[test]
    fn rgb565_zrle_solid_tile_expands_to_rgba() {
        let mut framebuffer = Framebuffer::new_with_mode(2, 1, ColorMode::FastRgb565).unwrap();
        framebuffer
            .zrle_tiles(&[1, 0x1f, 0x00], 0, 0, 2, 1)
            .unwrap();
        assert_eq!(framebuffer.pixels, [0, 0, 255, 255, 0, 0, 255, 255]);
    }

    #[test]
    fn rgb565_cursor_uses_negotiated_pixel_width() {
        let shape = read_cursor(
            &mut Cursor::new([0x00, 0xf8, 0x80]),
            ColorMode::FastRgb565,
            0,
            0,
            1,
            1,
        )
        .unwrap()
        .unwrap();
        assert_eq!(shape.rgba, [255, 0, 0, 255]);
    }

    #[test]
    fn rgb565_pixel_format_is_negotiated_on_the_wire() {
        let mut wire = Vec::new();
        set_pixel_format(&mut wire, ColorMode::FastRgb565).unwrap();
        assert_eq!(wire.len(), 20);
        assert_eq!(&wire[4..8], &[16, 16, 0, 1]);
        assert_eq!(&wire[8..14], &[0, 31, 0, 63, 0, 31]);
        assert_eq!(&wire[14..17], &[11, 5, 0]);
    }

    // ---- Correction round 2: lifecycle, login-method binding, isolation ----

    fn wait_connected(session: &SessionHandle) {
        loop {
            match session.events.recv_timeout(Duration::from_secs(10)) {
                Ok(ServerEvent::Connected { .. }) => return,
                Ok(_) => (),
                Err(error) => panic!("session never connected: {error:?}"),
            }
        }
    }

    fn session_error(options: ConnectionOptions) -> String {
        let session = spawn_session(options, || {});
        loop {
            match session.events.recv_timeout(Duration::from_secs(10)) {
                Ok(ServerEvent::Error(text)) => return text,
                Ok(ServerEvent::Connected { .. }) => panic!("the session connected"),
                Ok(_) => (),
                Err(error) => panic!("no session error: {error:?}"),
            }
        }
    }

    fn key_message(keysym: u32, down: bool) -> ClientMessage {
        ClientMessage::Key { keysym, down }
    }

    #[test]
    fn a_frame_after_the_ui_dropped_its_receiver_cannot_cut_off_the_orderly_disconnect() {
        let server = MockServer::start(vec![Script::Complete]);
        let gate = WriterGate::closed();
        let session = spawn_session_gated(test_options(server.port), || {}, gate.clone());
        wait_connected(&session);

        // Exactly what the UI does on Disconnect: queue the releases, then the
        // Disconnect, then drop its event receiver.
        let queued = [
            ClientCommand::Key {
                keysym: 0xffe1,
                down: true,
            },
            ClientCommand::Pointer {
                x: 10,
                y: 10,
                buttons: 1,
            },
            ClientCommand::Pointer {
                x: 10,
                y: 10,
                buttons: 0,
            },
            ClientCommand::Key {
                keysym: 0xffe1,
                down: false,
            },
        ];
        for command in queued {
            assert!(session.commands.send(command));
        }
        assert!(session.commands.send(ClientCommand::Disconnect));
        drop(session.events);

        // The writer is held back; meanwhile the Mac sends a picture update that
        // the vanished UI cannot take any more.
        server.push_empty_frame();
        let deadline = Instant::now() + Duration::from_millis(400);
        while server.closed_by_peer() == 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            server.closed_by_peer(),
            0,
            "the reader closed the socket before the writer sent the queued releases"
        );

        gate.open();
        let outcome = server.finish().remove(0);
        assert_eq!(
            outcome.input(),
            [
                key_message(0xffe1, true),
                ClientMessage::Pointer {
                    x: 10,
                    y: 10,
                    buttons: 1
                },
                ClientMessage::Pointer {
                    x: 10,
                    y: 10,
                    buttons: 0
                },
                key_message(0xffe1, false),
            ]
        );
        assert!(outcome.peer_closed, "the session never closed its socket");
    }

    #[test]
    fn rfb33_password_login_is_refused_in_account_mode_without_sending_credentials() {
        let server = MockServer::start(vec![Script::Rfb33Offers(2)]);
        let mut options = test_options(server.port);
        options.username = Some("synthetic-user".into());
        let text = session_error(options);
        assert!(text.contains("not enabled"), "{text}");
        let outcome = server.finish().remove(0);
        assert_eq!(
            outcome.bytes_after_version, 0,
            "credential-derived bytes were sent"
        );
    }

    #[test]
    fn rfb33_password_login_without_a_password_answers_nothing() {
        let server = MockServer::start(vec![Script::Rfb33Offers(2)]);
        let mut options = test_options(server.port);
        options.password = String::new();
        let text = session_error(options);
        assert!(
            text.to_ascii_lowercase()
                .contains("no supported vnc security"),
            "{text}"
        );
        assert_eq!(server.finish().remove(0).bytes_after_version, 0);
    }

    #[test]
    fn a_changed_login_method_aborts_before_any_credential_is_used() {
        let server = MockServer::start(vec![Script::Rfb38Offers(&[2])]);
        let mut options = test_options(server.port);
        // The confirmed session used no authentication at all.
        options.expected_authentication = Some(AuthenticationMethod::None);
        let text = session_error(options);
        assert!(text.contains("login method changed"), "{text}");
        assert_eq!(
            server.finish().remove(0).bytes_after_version,
            0,
            "the client answered a login method it had not confirmed"
        );
    }

    #[test]
    fn a_downgraded_login_method_is_not_accepted_silently_either() {
        let server = MockServer::start(vec![Script::Complete]);
        let mut options = test_options(server.port);
        options.expected_authentication = Some(AuthenticationMethod::VncPassword);
        let text = session_error(options);
        assert!(text.contains("login method changed"), "{text}");
        drop(server);
    }

    #[test]
    fn the_confirmed_login_method_still_connects() {
        let server = MockServer::start(vec![Script::Complete]);
        let mut options = test_options(server.port);
        options.expected_authentication = Some(AuthenticationMethod::None);
        let session = spawn_session(options, || {});
        wait_connected(&session);
        session.commands.send(ClientCommand::Disconnect);
        drop(server);
    }

    #[test]
    #[should_panic(expected = "test isolation")]
    fn tests_cannot_target_names_or_unregistered_ports() {
        let _ = spawn_session(
            ConnectionOptions {
                host: "mac.local".into(),
                ..test_options(5900)
            },
            || {},
        );
    }

    #[test]
    #[should_panic(expected = "test isolation")]
    fn tests_cannot_target_a_loopback_port_no_mock_server_owns() {
        let _ = spawn_session(test_options(5900), || {});
    }

    #[test]
    fn connect_failures_are_described_from_the_os_error() {
        use std::io::{Error, ErrorKind};
        let refused = describe_connect_failure(
            "mac.example",
            5900,
            Some(Error::from(ErrorKind::ConnectionRefused)),
        )
        .to_string();
        assert!(refused.contains("connection refused"), "{refused}");
        assert!(!refused.contains("within 8 seconds"), "{refused}");
        let timed_out =
            describe_connect_failure("mac.example", 5900, Some(Error::from(ErrorKind::TimedOut)))
                .to_string();
        assert!(timed_out.contains("within 8 seconds"), "{timed_out}");
        let unreachable = describe_connect_failure(
            "mac.example",
            5900,
            Some(Error::from(ErrorKind::HostUnreachable)),
        )
        .to_string();
        assert!(!unreachable.contains("within 8 seconds"), "{unreachable}");
        let nothing = describe_connect_failure("mac.example", 5900, None).to_string();
        assert!(nothing.contains("within 8 seconds"), "{nothing}");
    }

    #[test]
    fn the_reader_waits_for_the_writer_but_never_longer_than_the_limit() {
        // Writer already finished (its signal sender dropped): no waiting.
        let (signal, done) = mpsc::channel::<()>();
        drop(signal);
        assert!(wait_for_writer(&done, Duration::from_secs(5)));
        // Writer still running: the wait ends at the limit instead of hanging.
        let (signal, done) = mpsc::channel::<()>();
        let started = Instant::now();
        assert!(!wait_for_writer(&done, Duration::from_millis(50)));
        assert!(started.elapsed() < Duration::from_secs(2));
        drop(signal);
    }
}
