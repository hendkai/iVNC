use crate::discovery::{DiscoveredMac, DiscoveryEvent, spawn_discovery};
use crate::rfb::{
    AuthenticationMethod, ClientCommand, ClientSender, ColorMode, ConnectionOptions, CursorShape,
    FrameUpdate, PerformanceMode, PerformanceStats, ServerEvent, spawn_session,
};
use eframe::egui::{self, Color32, Key, PointerButton, Sense, TextureHandle, TextureOptions, Vec2};
use serde::{Deserialize, Serialize};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

const SETTINGS_KEY: &str = "ivnc.settings.v1";

pub struct IVncApp {
    host: String,
    port: u16,
    username: String,
    password: String,
    authentication: AuthenticationMode,
    color_mode: ColorMode,
    performance_mode: PerformanceMode,
    view_only: bool,
    status: ConnectionStatus,
    last_error: Option<String>,
    commands: Option<ClientSender>,
    events: Option<Receiver<ServerEvent>>,
    texture: Option<TextureHandle>,
    remote_size: [usize; 2],
    last_pointer: Option<(u16, u16, u8)>,
    scroll_remainder: Vec2,
    cursor_texture: Option<TextureHandle>,
    cursor_size: [usize; 2],
    cursor_hotspot: [usize; 2],
    cursor_position: [f32; 2],
    performance: PerformanceStats,
    render_queue_milliseconds: f64,
    gpu_submit_milliseconds: f64,
    map_ctrl_to_command: bool,
    remote_modifiers: RemoteModifiers,
    clipboard_sync: bool,
    has_connected_once: bool,
    auto_retry_armed: bool,
    /// Target and credentials of the session the Mac last confirmed (in memory only).
    confirmed_session: Option<ConnectParams>,
    /// Parameters of the attempt in flight; becomes `confirmed_session` on success.
    pending_session: Option<ConnectParams>,
    /// The attempt in flight was started by automatic reconnect (not by Connect).
    automatic_attempt: bool,
    held_keys: Vec<u32>,
    auto_reconnect: bool,
    reconnect_at: Option<Instant>,
    reconnect_attempt: u8,
    discovery_events: Option<Receiver<DiscoveryEvent>>,
    discovered_macs: Vec<DiscoveredMac>,
    discovery_status: String,
    show_license: bool,
    display_scale_mode: DisplayScaleMode,
    custom_zoom: f32,
    show_password: bool,
    diagnostics_copied_at: Option<Instant>,
    active_session_options: Option<ActiveSessionOptions>,
}

impl IVncApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        configure_style(&cc.egui_ctx);
        let settings = cc
            .storage
            .and_then(|storage| eframe::get_value::<SavedSettings>(storage, SETTINGS_KEY))
            .unwrap_or_default();
        let discovery_repaint = cc.egui_ctx.clone();
        let discovery_events = spawn_discovery(move || discovery_repaint.request_repaint());
        Self::from_parts(settings, Some(discovery_events))
    }

    fn from_parts(
        settings: SavedSettings,
        discovery_events: Option<Receiver<DiscoveryEvent>>,
    ) -> Self {
        Self {
            host: settings.host,
            port: settings.port,
            username: settings.username,
            password: String::new(),
            authentication: settings.authentication.into(),
            color_mode: settings.color_mode.into(),
            performance_mode: settings.performance_mode.into(),
            view_only: settings.view_only,
            status: ConnectionStatus::NotConnected,
            last_error: None,
            commands: None,
            events: None,
            texture: None,
            remote_size: [0, 0],
            last_pointer: None,
            scroll_remainder: Vec2::ZERO,
            cursor_texture: None,
            cursor_size: [0, 0],
            cursor_hotspot: [0, 0],
            cursor_position: [0.0, 0.0],
            performance: PerformanceStats::default(),
            render_queue_milliseconds: 0.0,
            gpu_submit_milliseconds: 0.0,
            map_ctrl_to_command: settings.map_ctrl_to_command,
            remote_modifiers: RemoteModifiers::default(),
            clipboard_sync: settings.clipboard_sync,
            has_connected_once: false,
            auto_retry_armed: false,
            confirmed_session: None,
            pending_session: None,
            automatic_attempt: false,
            held_keys: Vec::new(),
            auto_reconnect: settings.auto_reconnect,
            reconnect_at: None,
            reconnect_attempt: 0,
            discovery_events,
            discovered_macs: Vec::new(),
            discovery_status: "Searching local network...".into(),
            show_license: false,
            display_scale_mode: settings.display_scale_mode.into(),
            custom_zoom: settings.custom_zoom.clamp(0.25, 2.0),
            show_password: false,
            diagnostics_copied_at: None,
            active_session_options: None,
        }
    }

    fn connect(&mut self, ctx: &egui::Context) {
        if self.host.trim().is_empty() {
            self.last_error = Some("Mac address is required".into());
            self.status = ConnectionStatus::Error;
            return;
        }
        if self.authentication == AuthenticationMode::MacAccount && self.username.trim().is_empty()
        {
            self.last_error = Some("Mac username is required for account authentication".into());
            self.status = ConnectionStatus::Error;
            return;
        }
        if self.authentication == AuthenticationMode::MacAccount
            && let Some(error) = ard_credential_error(self.username.trim(), &self.password)
        {
            self.last_error = Some(error);
            self.status = ConnectionStatus::Error;
            return;
        }
        let params = self.form_params();
        // Only an unchanged confirmed session may keep the automatic retry chain;
        // any other explicit connect starts fresh and must succeed before it retries.
        if !(self.auto_retry_armed
            && self
                .confirmed_session
                .as_ref()
                .is_some_and(|confirmed| confirmed.same_endpoint(&params)))
        {
            self.auto_retry_armed = false;
            self.confirmed_session = None;
        }
        self.start_session(ctx, params);
    }

    fn form_params(&self) -> ConnectParams {
        ConnectParams {
            host: self.host.trim().to_owned(),
            port: self.port,
            authentication: self.authentication,
            username: if self.authentication == AuthenticationMode::MacAccount {
                self.username.trim().to_owned()
            } else {
                String::new()
            },
            password: self.password.clone(),
            color_mode: self.color_mode,
            performance_mode: self.performance_mode,
            expected_authentication: None,
        }
    }

    fn start_session(&mut self, ctx: &egui::Context, params: ConnectParams) {
        let active_options = ActiveSessionOptions {
            color_mode: params.color_mode,
            performance_mode: params.performance_mode,
        };
        let repaint = ctx.clone();
        let session = spawn_session(
            ConnectionOptions {
                host: params.host.clone(),
                port: params.port,
                password: params.password.clone(),
                username: (params.authentication == AuthenticationMode::MacAccount)
                    .then(|| params.username.clone()),
                color_mode: params.color_mode,
                performance_mode: params.performance_mode,
                view_only: self.view_only,
                expected_authentication: params.expected_authentication,
            },
            move || repaint.request_repaint(),
        );
        self.commands = Some(session.commands);
        self.events = Some(session.events);
        self.active_session_options = Some(active_options);
        self.pending_session = Some(params);
        self.automatic_attempt = false;
        self.status = ConnectionStatus::Connecting;
        self.texture = None;
        self.cursor_texture = None;
        self.performance = PerformanceStats::default();
        self.render_queue_milliseconds = 0.0;
        self.gpu_submit_milliseconds = 0.0;
        self.forget_input_state();
        self.reconnect_at = None;
    }

    /// Drops everything remembered about input already sent; used when no session
    /// is left to release it on.
    fn forget_input_state(&mut self) {
        self.remote_modifiers = RemoteModifiers::default();
        self.held_keys.clear();
        self.last_pointer = None;
        self.scroll_remainder = Vec2::ZERO;
    }

    /// Automatic reconnect resumes only the confirmed session, and only while the
    /// target and credentials in the form are unchanged. Anything else needs a new,
    /// explicit Connect; credentials are never used for a different target.
    fn resume_confirmed_session(&mut self, ctx: &egui::Context) {
        match self.confirmed_session.clone() {
            Some(confirmed) if confirmed.same_endpoint(&self.form_params()) => {
                self.start_session(ctx, confirmed);
                self.automatic_attempt = true;
            }
            _ => self.reject_reconnect_after_change(),
        }
    }

    /// An automatic attempt targets only the confirmed session. If the form is
    /// edited while it is still connecting (even within the same UI frame in which
    /// it started), the attempt is cancelled before it can sign in anywhere.
    fn cancel_automatic_attempt_if_form_changed(&mut self) {
        if self.automatic_attempt
            && self.commands.is_some()
            && self.status == ConnectionStatus::Connecting
            && !self
                .pending_session
                .as_ref()
                .is_some_and(|pending| pending.same_endpoint(&self.form_params()))
        {
            self.disconnect();
            self.reject_reconnect_after_change();
        }
    }

    fn reject_reconnect_after_change(&mut self) {
        self.automatic_attempt = false;
        self.reconnect_at = None;
        self.reconnect_attempt = 0;
        self.auto_retry_armed = false;
        self.confirmed_session = None;
        self.last_error =
            Some("Connection settings changed - press Connect to use the new settings".into());
        self.status = ConnectionStatus::Error;
    }

    fn disconnect(&mut self) {
        // Release anything still held first so no key or button stays down on the Mac.
        self.release_all_input();
        if let Some(commands) = &self.commands {
            let _ = commands.send(ClientCommand::Disconnect);
        }
        self.auto_retry_armed = false;
        self.confirmed_session = None;
        self.pending_session = None;
        self.automatic_attempt = false;
        self.commands = None;
        self.events = None;
        self.active_session_options = None;
        self.texture = None;
        self.cursor_texture = None;
        self.remote_size = [0, 0];
        self.performance = PerformanceStats::default();
        self.render_queue_milliseconds = 0.0;
        self.gpu_submit_milliseconds = 0.0;
        self.forget_input_state();
        self.status = ConnectionStatus::NotConnected;
        self.last_error = None;
        self.reconnect_at = None;
        self.reconnect_attempt = 0;
    }

    fn schedule_reconnect(&mut self, ctx: &egui::Context) {
        if !self.auto_reconnect {
            // The session ended while the option was off: that retry chain ends
            // here and is not revived by switching the option on later.
            self.auto_retry_armed = false;
            self.confirmed_session = None;
            return;
        }
        if !self.auto_retry_armed || self.confirmed_session.is_none() || self.reconnect_at.is_some()
        {
            return;
        }
        let delay = reconnect_delay(self.reconnect_attempt);
        self.reconnect_attempt = self.reconnect_attempt.saturating_add(1);
        self.reconnect_at = Some(Instant::now() + delay);
        self.status = ConnectionStatus::Retrying;
        ctx.request_repaint_after(delay);
    }

    fn set_auto_reconnect(&mut self, enabled: bool) {
        self.auto_reconnect = enabled;
        // Unticking ends a pending countdown (and its chain). Without a pending
        // countdown only the preference changes: the confirmed session stays, so
        // ticking the option again in the same session works as shown.
        if !enabled && self.reconnect_at.is_some() {
            self.cancel_retry();
        }
    }

    /// Cancels the pending automatic retry once. Unlike unticking "Reconnect
    /// automatically" this leaves the saved preference alone, but it does end the
    /// retry chain until a new session has been confirmed.
    fn cancel_retry(&mut self) {
        cancel_pending_reconnect(
            &mut self.status,
            &mut self.reconnect_at,
            &mut self.reconnect_attempt,
        );
        self.auto_retry_armed = false;
        self.confirmed_session = None;
    }

    fn poll_network(&mut self, ctx: &egui::Context) {
        self.poll_discovery();
        self.cancel_automatic_attempt_if_form_changed();
        let mut pending = Vec::new();
        let mut closed = false;
        if let Some(events) = &self.events {
            loop {
                match events.try_recv() {
                    Ok(event) => pending.push(event),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        closed = true;
                        break;
                    }
                }
            }
        }
        for event in pending {
            self.handle_server_event(ctx, event);
        }
        if closed {
            // The session thread is gone. Events are drained until this point, so
            // a terminal error published after `Disconnected` is never lost.
            self.events = None;
            if self.commands.is_some() {
                self.handle_server_event(ctx, ServerEvent::Disconnected);
            }
        }
        if self.reconnect_at.is_some()
            && !self
                .confirmed_session
                .as_ref()
                .is_some_and(|confirmed| confirmed.same_endpoint(&self.form_params()))
        {
            self.reject_reconnect_after_change();
        }
        if self.commands.is_none()
            && self.events.is_none()
            && self
                .reconnect_at
                .is_some_and(|deadline| Instant::now() >= deadline)
        {
            self.reconnect_at = None;
            self.resume_confirmed_session(ctx);
        }
    }

    fn handle_server_event(&mut self, ctx: &egui::Context, event: ServerEvent) {
        match event {
            ServerEvent::Connected {
                name,
                width,
                height,
                authentication,
            } => {
                self.has_connected_once = true;
                self.auto_retry_armed = true;
                self.automatic_attempt = false;
                // Automatic reconnects may only repeat the login method the Mac
                // confirmed now; a different one ends the attempt unanswered.
                self.confirmed_session = self.pending_session.clone().map(|mut confirmed| {
                    confirmed.expected_authentication = Some(authentication);
                    confirmed
                });
                self.reconnect_at = None;
                self.reconnect_attempt = 0;
                self.remote_size = [width, height];
                self.status = ConnectionStatus::Connected(format!(
                    "Connected to {name} via {}",
                    authentication.label()
                ));
                self.last_error = None;
            }
            ServerEvent::Frames(frames) => {
                for frame in frames {
                    self.update_texture(ctx, frame);
                }
            }
            ServerEvent::DesktopSize { width, height } => {
                self.remote_size = [width, height];
                // A resize must not forget a held button: keep its state and only
                // clamp the position into the new desktop, so the release still
                // reaches the Mac later.
                let limit = |size: usize| size.saturating_sub(1).min(u16::MAX as usize) as u16;
                self.last_pointer = self
                    .last_pointer
                    .map(|(x, y, buttons)| (x.min(limit(width)), y.min(limit(height)), buttons));
                self.scroll_remainder = Vec2::ZERO;
                self.cursor_position[0] =
                    self.cursor_position[0].min(width.saturating_sub(1) as f32);
                self.cursor_position[1] =
                    self.cursor_position[1].min(height.saturating_sub(1) as f32);
            }
            ServerEvent::CursorShape(shape) => self.update_cursor(ctx, shape),
            ServerEvent::CursorPosition { x, y } => {
                self.cursor_position = [x as f32, y as f32];
            }
            ServerEvent::Performance(stats) => self.performance = stats,
            ServerEvent::Clipboard(text) => {
                if self.clipboard_sync {
                    ctx.copy_text(text);
                }
            }
            ServerEvent::Disconnected => {
                // Keep the receiver: the terminal `Error` may still follow.
                self.commands = None;
                self.active_session_options = None;
                self.forget_input_state();
                if self.reconnect_at.is_none()
                    && !matches!(
                        &self.status,
                        ConnectionStatus::Error | ConnectionStatus::Retrying
                    )
                {
                    self.status = ConnectionStatus::Disconnected;
                }
                self.schedule_reconnect(ctx);
            }
            ServerEvent::Error(error) => {
                let retryable = is_retryable_session_error(&error);
                self.last_error = Some(error);
                if !retryable {
                    // Repeating rejected credentials cannot succeed and may lock the
                    // Mac account, so stop any pending or future automatic attempt.
                    self.auto_retry_armed = false;
                    self.confirmed_session = None;
                    self.reconnect_at = None;
                    self.reconnect_attempt = 0;
                    self.status = ConnectionStatus::Error;
                } else if self.reconnect_at.is_none() {
                    self.status = ConnectionStatus::Error;
                    self.schedule_reconnect(ctx);
                }
                // Otherwise the preceding Disconnected event already scheduled a
                // retry: keep its countdown and only refresh the error detail.
            }
        }
        ctx.request_repaint();
    }

    fn poll_discovery(&mut self) {
        let mut pending = Vec::new();
        let mut disconnected = false;
        if let Some(events) = &self.discovery_events {
            loop {
                match events.try_recv() {
                    Ok(event) => pending.push(event),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }
        if disconnected {
            self.discovery_events = None;
        }
        for event in pending {
            match event {
                DiscoveryEvent::Resolved(mac) => {
                    upsert_discovered_mac(&mut self.discovered_macs, mac);
                    self.discovery_status = format!(
                        "{} Mac{} found",
                        self.discovered_macs.len(),
                        if self.discovered_macs.len() == 1 {
                            ""
                        } else {
                            "s"
                        }
                    );
                }
                DiscoveryEvent::Removed(id) => {
                    self.discovered_macs.retain(|mac| mac.id != id);
                    self.discovery_status = if self.discovered_macs.is_empty() {
                        "Searching local network...".into()
                    } else {
                        format!("{} Mac(s) found", self.discovered_macs.len())
                    };
                }
                DiscoveryEvent::Error(error) => self.discovery_status = error,
            }
        }
    }

    fn update_texture(&mut self, ctx: &egui::Context, frame: FrameUpdate) {
        let submit_started = Instant::now();
        let queue_milliseconds = frame.queued_at.elapsed().as_secs_f64() * 1000.0;
        self.render_queue_milliseconds =
            smooth_metric(self.render_queue_milliseconds, queue_milliseconds);
        let surface_size = [frame.surface_width, frame.surface_height];
        self.remote_size = surface_size;
        if let Some(texture) = &mut self.texture
            && texture.size() == surface_size
        {
            let image = egui::ColorImage::new([frame.width, frame.height], frame.pixels);
            texture.set_partial([frame.x, frame.y], image, TextureOptions::NEAREST);
        } else {
            let image = initial_surface_image(frame);
            self.texture = Some(ctx.load_texture("remote-screen", image, TextureOptions::NEAREST));
        }
        self.gpu_submit_milliseconds = smooth_metric(
            self.gpu_submit_milliseconds,
            submit_started.elapsed().as_secs_f64() * 1000.0,
        );
    }

    fn update_cursor(&mut self, ctx: &egui::Context, shape: Option<CursorShape>) {
        let Some(shape) = shape else {
            self.cursor_texture = None;
            return;
        };
        let image =
            egui::ColorImage::from_rgba_unmultiplied([shape.width, shape.height], &shape.rgba);
        self.cursor_size = [shape.width, shape.height];
        self.cursor_hotspot = [shape.hotspot_x, shape.hotspot_y];
        if let Some(texture) = &mut self.cursor_texture
            && texture.size() == self.cursor_size
        {
            texture.set(image, TextureOptions::NEAREST);
        } else {
            self.cursor_texture =
                Some(ctx.load_texture("remote-cursor", image, TextureOptions::NEAREST));
        }
    }

    /// Queues one input command. Returns whether it was handed to the session:
    /// view-only mode and a missing session never transmit anything.
    fn send(&self, command: ClientCommand) -> bool {
        !self.view_only
            && self
                .commands
                .as_ref()
                .is_some_and(|sender| sender.send(command))
    }

    fn set_view_only(&mut self, enabled: bool) {
        if enabled && !self.view_only {
            self.release_all_input();
        }
        self.view_only = enabled;
        if enabled {
            self.scroll_remainder = Vec2::ZERO;
        }
    }

    /// Releases every mouse button, key and modifier this client still holds down
    /// on the Mac and forgets them locally.
    fn release_all_input(&mut self) {
        if let Some(sender) = &self.commands {
            for command in
                release_remote_input(self.remote_modifiers, self.last_pointer, &self.held_keys)
            {
                let _ = sender.send(command);
            }
        }
        self.remote_modifiers = RemoteModifiers::default();
        self.held_keys.clear();
        if let Some((x, y, _)) = self.last_pointer {
            self.last_pointer = Some((x, y, 0));
        }
    }

    fn release_held_keys(&mut self) {
        if self.held_keys.is_empty() {
            return;
        }
        let held = std::mem::take(&mut self.held_keys);
        if let Some(sender) = &self.commands {
            for command in release_remote_input(RemoteModifiers::default(), None, &held) {
                let _ = sender.send(command);
            }
        }
    }

    /// Sends a key transition and remembers only what was really transmitted: a
    /// release is sent only for a key this client actually pressed on the Mac.
    fn send_key(&mut self, keysym: u32, down: bool) {
        if down {
            if self.send(ClientCommand::Key { keysym, down }) {
                track_held_key(&mut self.held_keys, keysym, true);
            }
        } else if self.held_keys.contains(&keysym) {
            track_held_key(&mut self.held_keys, keysym, false);
            self.send(ClientCommand::Key { keysym, down });
        }
    }

    /// Mirrors the wanted modifier state to the Mac; the remembered state only
    /// changes for transitions that were actually sent (never in view-only mode).
    fn sync_remote_modifiers(&mut self, desired: RemoteModifiers) {
        let transitions = [
            (self.remote_modifiers.shift, desired.shift, 0xffe1),
            (self.remote_modifiers.control, desired.control, 0xffe3),
            (self.remote_modifiers.option, desired.option, 0xffe9),
            (self.remote_modifiers.command, desired.command, 0xffeb),
        ];
        for (current, next, keysym) in transitions {
            if current != next && self.send(ClientCommand::Key { keysym, down: next }) {
                self.remote_modifiers.set(keysym, next);
            }
        }
    }

    /// Sends the pointer state; the remembered pointer (used for dedup and for
    /// releasing a held button) is only updated when the Mac was really sent it.
    fn forward_pointer(&mut self, x: u16, y: u16, buttons: u8) {
        self.cursor_position = [x as f32, y as f32];
        if self.last_pointer != Some((x, y, buttons))
            && self.send(ClientCommand::Pointer { x, y, buttons })
        {
            self.last_pointer = Some((x, y, buttons));
        }
    }

    /// Applies one UI frame of mouse input to the Mac.
    fn apply_pointer_frame(&mut self, frame: PointerFrame) {
        // An unfocused window releases a held button once and then reports no
        // pressed buttons, whatever egui still says; pointer motion and scrolling
        // keep working so hovering an unfocused window behaves as before.
        let buttons = if frame.window_focused {
            frame.buttons
        } else {
            self.release_pointer_buttons();
            0
        };
        if let Some((x, y)) = frame.hover {
            self.forward_pointer(x, y, buttons);
            if self.view_only {
                // Nothing is sent in view-only mode, so no scroll is collected either.
                self.scroll_remainder = Vec2::ZERO;
            } else {
                let (horizontal, vertical) = self.consume_scroll(frame.scroll);
                if horizontal != 0 || vertical != 0 {
                    self.send(ClientCommand::Scroll {
                        x,
                        y,
                        horizontal,
                        vertical,
                        buttons: self.last_pointer.map_or(0, |(_, _, buttons)| buttons),
                    });
                }
            }
        }
        if let Some((x, y)) = pointer_release_outside(self.last_pointer, frame.hovered, buttons)
            && self.send(ClientCommand::Pointer { x, y, buttons: 0 })
        {
            self.last_pointer = Some((x, y, 0));
        }
    }

    /// Releases the mouse buttons this client holds down on the Mac (if any) at
    /// their last known position, and remembers that they are up.
    fn release_pointer_buttons(&mut self) {
        if let Some((x, y, buttons)) = self.last_pointer
            && buttons != 0
            && let Some(sender) = &self.commands
            && sender.send(ClientCommand::Pointer { x, y, buttons: 0 })
        {
            self.last_pointer = Some((x, y, 0));
        }
    }

    /// Applies one UI frame of keyboard input to the Mac.
    fn apply_input_frame(&mut self, frame: InputFrame) {
        let focus_lost_in_frame = frame
            .events
            .iter()
            .any(|event| matches!(event, egui::Event::WindowFocused(false)));
        let mut window_active = true;
        if frame.focused && !focus_lost_in_frame {
            self.sync_remote_modifiers(RemoteModifiers::from_egui(
                frame.modifiers,
                self.map_ctrl_to_command,
            ));
        }
        for event in frame.events {
            let accepting = frame.focused && window_active;
            match event {
                // egui sends no key-up when the window loses focus: release
                // everything now and ignore the rest of the blurred frame.
                egui::Event::WindowFocused(false) => {
                    self.release_all_input();
                    window_active = false;
                }
                egui::Event::WindowFocused(true) => window_active = true,
                _ if !accepting => (),
                egui::Event::Key {
                    key,
                    pressed,
                    repeat,
                    modifiers,
                    ..
                } if !repeat => {
                    self.sync_remote_modifiers(RemoteModifiers::from_egui(
                        modifiers,
                        self.map_ctrl_to_command,
                    ));
                    let keysym = if pressed {
                        keysym(key).or_else(|| {
                            (modifiers.ctrl || modifiers.command || modifiers.alt)
                                .then(|| shortcut_keysym(key))
                                .flatten()
                        })
                    } else {
                        // A shortcut letter is released even if its modifier went up first.
                        keysym(key).or_else(|| {
                            shortcut_keysym(key).filter(|held| self.held_keys.contains(held))
                        })
                    };
                    if let Some(keysym) = keysym {
                        self.send_key(keysym, pressed);
                    }
                }
                egui::Event::Text(text) => {
                    for scalar in text.chars() {
                        let value = scalar as u32;
                        let keysym = if value <= 0xff {
                            value
                        } else {
                            0x0100_0000 | value
                        };
                        self.send(ClientCommand::Key { keysym, down: true });
                        self.send(ClientCommand::Key {
                            keysym,
                            down: false,
                        });
                    }
                }
                egui::Event::Paste(text) => {
                    if self.clipboard_sync {
                        self.send(ClientCommand::Clipboard(text));
                    }
                    self.send_shortcut_key(b'v' as u32);
                }
                egui::Event::Copy => self.send_shortcut_key(b'c' as u32),
                egui::Event::Cut => self.send_shortcut_key(b'x' as u32),
                _ => (),
            }
        }
        let active = frame.focused && window_active;
        if !active {
            self.release_held_keys();
        }
        let desired_modifiers = if active {
            RemoteModifiers::from_egui(frame.modifiers, self.map_ctrl_to_command)
        } else {
            RemoteModifiers::default()
        };
        self.sync_remote_modifiers(desired_modifiers);
    }

    fn send_shortcut_key(&self, keysym: u32) {
        self.send(ClientCommand::Key { keysym, down: true });
        self.send(ClientCommand::Key {
            keysym,
            down: false,
        });
    }

    fn send_remote_chord(&mut self, modifiers: &[u32], key: u32) {
        self.sync_remote_modifiers(RemoteModifiers::default());
        for (keysym, down) in remote_chord_events(modifiers, key) {
            self.send(ClientCommand::Key { keysym, down });
        }
    }

    fn consume_scroll(&mut self, delta: Vec2) -> (i8, i8) {
        consume_scroll_delta(&mut self.scroll_remainder, delta)
    }

    fn connection_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let accent = Color32::from_rgb(10, 132, 255);
        let card = Color32::from_rgb(24, 32, 48);
        let muted = Color32::from_rgb(145, 157, 178);
        let mut submit_credentials = false;

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            egui::Frame::new()
                .fill(accent)
                .corner_radius(10)
                .inner_margin(egui::Margin::symmetric(9, 5))
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new("iVNC")
                            .strong()
                            .size(20.0)
                            .color(Color32::WHITE),
                    );
                });
            ui.vertical(|ui| {
                ui.label(
                    egui::RichText::new("Apple Remote Desktop")
                        .strong()
                        .size(15.0),
                );
                ui.label(
                    egui::RichText::new("Fast, native VNC control")
                        .size(11.0)
                        .color(muted),
                );
            });
        });
        ui.add_space(14.0);

        egui::Frame::new()
            .fill(card)
            .corner_radius(12)
            .inner_margin(14)
            .show(ui, |ui| {
                ui.label(
                    egui::RichText::new("CONNECTION")
                        .size(11.0)
                        .strong()
                        .color(muted),
                );
                ui.add_space(8.0);
                ui.label("Discovered Macs");
                let selected_text = self
                    .discovered_macs
                    .iter()
                    .find(|mac| mac.host == self.host && mac.port == self.port)
                    .map_or("Select a Mac...", |mac| mac.name.as_str());
                let mut selected = None;
                egui::ComboBox::from_id_salt("discovered-macs")
                    .selected_text(selected_text)
                    .width(ui.available_width())
                    .show_ui(ui, |ui| {
                        if self.discovered_macs.is_empty() {
                            ui.label(
                                egui::RichText::new(&self.discovery_status)
                                    .size(11.0)
                                    .color(muted),
                            );
                        }
                        for mac in &self.discovered_macs {
                            if ui
                                .selectable_label(
                                    mac.host == self.host && mac.port == self.port,
                                    format!("{}  -  {}:{}", mac.name, mac.host, mac.port),
                                )
                                .clicked()
                            {
                                selected = Some((mac.host.clone(), mac.port));
                            }
                        }
                    });
                if let Some((host, port)) = selected {
                    self.host = host;
                    self.port = port;
                }
                ui.label(
                    egui::RichText::new(&self.discovery_status)
                        .size(10.0)
                        .color(muted),
                );
                ui.add_space(7.0);
                ui.label("Mac address");
                ui.add_sized(
                    [ui.available_width(), 34.0],
                    egui::TextEdit::singleline(&mut self.host)
                        .hint_text("mac-mini.local or 192.168.1.20"),
                );
                ui.add_space(7.0);
                ui.horizontal(|ui| {
                    ui.label("Port");
                    ui.add(
                        egui::DragValue::new(&mut self.port)
                            .range(1..=65535)
                            .speed(1),
                    );
                });
                ui.add_space(7.0);
                ui.label("Authentication");
                egui::ComboBox::from_id_salt("authentication-mode")
                    .selected_text(self.authentication.label())
                    .width(ui.available_width())
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.authentication,
                            AuthenticationMode::VncPassword,
                            AuthenticationMode::VncPassword.label(),
                        );
                        ui.selectable_value(
                            &mut self.authentication,
                            AuthenticationMode::MacAccount,
                            AuthenticationMode::MacAccount.label(),
                        );
                    });
                ui.add_space(7.0);
                if self.authentication == AuthenticationMode::MacAccount {
                    ui.label("Mac username");
                    ui.add_sized(
                        [ui.available_width(), 34.0],
                        egui::TextEdit::singleline(&mut self.username).hint_text("short username"),
                    );
                    ui.add_space(7.0);
                    ui.label("Mac login password");
                } else {
                    ui.label("VNC password");
                    ui.label(
                        egui::RichText::new("Separate from your Mac login password")
                            .size(10.0)
                            .color(muted),
                    );
                }
                ui.horizontal(|ui| {
                    let field_width = (ui.available_width() - 54.0).max(80.0);
                    let response = ui.add_sized(
                        [field_width, 34.0],
                        egui::TextEdit::singleline(&mut self.password)
                            .password(!self.show_password)
                            .hint_text("Password"),
                    );
                    if ui
                        .small_button(if self.show_password { "Hide" } else { "Show" })
                        .clicked()
                    {
                        self.show_password = !self.show_password;
                        response.request_focus();
                    }
                    submit_credentials =
                        response.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
                });
                ui.label(
                    egui::RichText::new("Password stays in memory and is never saved")
                        .size(10.0)
                        .color(muted),
                );
                if self.authentication == AuthenticationMode::MacAccount
                    && let Some(error) =
                        ard_credential_error(self.username.trim(), &self.password)
                {
                    ui.colored_label(Color32::from_rgb(255, 99, 99), error);
                }
                if self.authentication == AuthenticationMode::VncPassword
                    && exceeds_vnc_password_limit(&self.password)
                {
                    ui.colored_label(
                        Color32::from_rgb(255, 184, 77),
                        "Classic VNC uses only the first 8 password bytes",
                    );
                }
                ui.add_space(7.0);
                egui::Frame::new()
                    .fill(Color32::from_rgb(55, 43, 24))
                    .corner_radius(8)
                    .inner_margin(8)
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new(
                                "Network safety: screen and input traffic is not end-to-end encrypted. Use a trusted LAN or VPN; never expose port 5900 directly to the internet.",
                            )
                            .size(10.0)
                            .color(Color32::from_rgb(255, 207, 120)),
                        );
                    });
            });

        ui.add_space(10.0);
        egui::Frame::new()
            .fill(card)
            .corner_radius(12)
            .inner_margin(14)
            .show(ui, |ui| {
                ui.label(
                    egui::RichText::new("IMAGE QUALITY")
                        .size(11.0)
                        .strong()
                        .color(muted),
                );
                ui.add_space(7.0);
                ui.add_enabled_ui(self.commands.is_none(), |ui| {
                    ui.selectable_value(
                        &mut self.color_mode,
                        ColorMode::FullColor,
                        "Full color  -  best quality",
                    );
                    ui.selectable_value(
                        &mut self.color_mode,
                        ColorMode::FastRgb565,
                        "Fast RGB565  -  lower bandwidth",
                    );
                    ui.add_space(8.0);
                    ui.label("Performance strategy");
                    egui::ComboBox::from_id_salt("performance-mode")
                        .selected_text(match self.performance_mode {
                            PerformanceMode::Auto => "Auto - adaptive",
                            PerformanceMode::BestCompression => "Best compression",
                            PerformanceMode::LowestLatency => "Lowest latency",
                        })
                        .width(ui.available_width())
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut self.performance_mode,
                                PerformanceMode::Auto,
                                "Auto - adaptive (recommended)",
                            );
                            ui.selectable_value(
                                &mut self.performance_mode,
                                PerformanceMode::BestCompression,
                                "Best compression - slower links",
                            );
                            ui.selectable_value(
                                &mut self.performance_mode,
                                PerformanceMode::LowestLatency,
                                "Lowest latency - fast LAN",
                            );
                        });
                });
                if self.commands.is_some() {
                    ui.label(
                        egui::RichText::new("Disconnect to change image quality")
                            .size(10.0)
                            .color(muted),
                    );
                }
                ui.add_space(5.0);
                ui.collapsing("Input & sharing", |ui| {
                    let mut view_only = self.view_only;
                    if ui.checkbox(&mut view_only, "View only").changed() {
                        self.set_view_only(view_only);
                    }
                    ui.checkbox(&mut self.map_ctrl_to_command, "Map Ctrl to Mac Command");
                    ui.checkbox(&mut self.clipboard_sync, "Synchronize clipboard");
                    let mut auto_reconnect = self.auto_reconnect;
                    if ui
                        .checkbox(&mut auto_reconnect, "Reconnect automatically")
                        .changed()
                    {
                        self.set_auto_reconnect(auto_reconnect);
                    }
                });
            });

        ui.add_space(12.0);
        if self.commands.is_some() {
            if ui
                .add_sized(
                    [ui.available_width(), 40.0],
                    egui::Button::new(egui::RichText::new("Disconnect").strong())
                        .fill(Color32::from_rgb(70, 34, 43)),
                )
                .clicked()
            {
                self.disconnect();
            }
        } else {
            let ready = !self.host.trim().is_empty()
                && (self.authentication != AuthenticationMode::MacAccount
                    || (!self.username.trim().is_empty()
                        && ard_credential_error(self.username.trim(), &self.password).is_none()));
            let button_label = if self.reconnect_at.is_some() {
                "Reconnect now"
            } else if self.has_connected_once {
                "Reconnect to Mac"
            } else {
                "Connect to Mac"
            };
            let connect_clicked = ui
                .add_enabled(
                    ready,
                    egui::Button::new(
                        egui::RichText::new(button_label)
                            .strong()
                            .color(Color32::WHITE),
                    )
                    .fill(accent)
                    .min_size(egui::vec2(ui.available_width(), 40.0)),
                )
                .clicked();
            if ready && (connect_clicked || submit_credentials) {
                self.connect(ctx);
            }
            if self.reconnect_at.is_some()
                && ui
                    .add_sized(
                        [ui.available_width(), 28.0],
                        egui::Button::new("Cancel automatic retry"),
                    )
                    .clicked()
            {
                self.cancel_retry();
            }
        }

        ui.add_space(10.0);
        let status_color = self.status.color(muted);
        let status_text = self.status.text(self.reconnect_at);
        let shown_error = self
            .status
            .shows_last_error()
            .then_some(self.last_error.as_deref())
            .flatten();
        if matches!(&self.status, ConnectionStatus::Retrying) {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
        egui::Frame::new()
            .fill(card)
            .corner_radius(12)
            .inner_margin(12)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(status_color, "●");
                    ui.label(egui::RichText::new(status_text).strong());
                });
                if let Some(error) = shown_error {
                    ui.add_space(5.0);
                    ui.label(
                        egui::RichText::new(format!("Last error: {error}"))
                            .size(10.0)
                            .color(Color32::from_rgb(255, 125, 125)),
                    );
                }
                if let Some(guidance) = connection_error_guidance(shown_error, self.authentication)
                {
                    ui.add_space(7.0);
                    ui.label(
                        egui::RichText::new(guidance)
                            .size(10.0)
                            .color(Color32::from_rgb(255, 207, 120)),
                    );
                }
                if self.commands.is_some() {
                    ui.add_space(8.0);
                    egui::Grid::new("performance-grid")
                        .num_columns(2)
                        .spacing([16.0, 5.0])
                        .show(ui, |ui| {
                            metric(
                                ui,
                                "FPS",
                                format!("{:.1}", self.performance.frames_per_second),
                                muted,
                            );
                            metric(
                                ui,
                                "Network",
                                format!("{:.2} Mbit/s", self.performance.megabits_per_second),
                                muted,
                            );
                            metric(
                                ui,
                                "Changed",
                                format!("{:.1} MP/s", self.performance.megapixels_per_second),
                                muted,
                            );
                            metric(
                                ui,
                                "Decode",
                                format!("{:.2} ms", self.performance.average_frame_milliseconds),
                                muted,
                            );
                            metric(
                                ui,
                                "Decode p95",
                                format!("{:.2} ms", self.performance.p95_frame_milliseconds),
                                muted,
                            );
                            metric(
                                ui,
                                "Network wait",
                                format!("{:.2} ms", self.performance.average_network_milliseconds),
                                muted,
                            );
                            metric(
                                ui,
                                "Network p95",
                                format!("{:.2} ms", self.performance.p95_network_milliseconds),
                                muted,
                            );
                            metric(
                                ui,
                                "Render queue",
                                format!("{:.2} ms", self.render_queue_milliseconds),
                                muted,
                            );
                            metric(
                                ui,
                                "GPU submit",
                                format!("{:.2} ms", self.gpu_submit_milliseconds),
                                muted,
                            );
                            metric(
                                ui,
                                "Received",
                                format!(
                                    "{:.1} MB",
                                    self.performance.total_bytes_received as f64 / 1_000_000.0
                                ),
                                muted,
                            );
                            metric(
                                ui,
                                "Encoding",
                                if self.performance.latency_encoding {
                                    "Latency".to_owned()
                                } else {
                                    "Compression".to_owned()
                                },
                                muted,
                            );
                        });
                    if self.performance.dropped_frame_updates > 0 {
                        ui.add_space(6.0);
                        ui.colored_label(
                            Color32::from_rgb(255, 184, 77),
                            format!(
                                "{} updates coalesced to keep latency low",
                                self.performance.dropped_frame_updates
                            ),
                        );
                    }
                    ui.add_space(8.0);
                    let copied = self
                        .diagnostics_copied_at
                        .is_some_and(|started| started.elapsed() < Duration::from_secs(2));
                    let label = if copied {
                        "Diagnostics copied"
                    } else {
                        "Copy diagnostics"
                    };
                    if ui
                        .add_sized([ui.available_width(), 30.0], egui::Button::new(label))
                        .clicked()
                    {
                        let active_options = diagnostics_options(
                            self.active_session_options,
                            self.color_mode,
                            self.performance_mode,
                        );
                        ctx.copy_text(diagnostics_report(Diagnostics {
                            connected: self.commands.is_some()
                                && matches!(self.status, ConnectionStatus::Connected(_)),
                            remote_size: self.remote_size,
                            color_mode: active_options.color_mode,
                            performance_mode: active_options.performance_mode,
                            performance: self.performance,
                            render_queue_milliseconds: self.render_queue_milliseconds,
                            gpu_submit_milliseconds: self.gpu_submit_milliseconds,
                        }));
                        self.diagnostics_copied_at = Some(Instant::now());
                        ctx.request_repaint_after(Duration::from_secs(2));
                    }
                    ui.label(
                        egui::RichText::new("No host, username or password is included")
                            .size(9.0)
                            .color(muted),
                    );
                }
            });

        ui.add_space(12.0);
        ui.label(
            egui::RichText::new("Free for personal/noncommercial use")
                .size(10.0)
                .color(muted),
        );
        ui.label(
            egui::RichText::new("Companies require a paid license")
                .size(10.0)
                .color(muted),
        );
        if ui
            .small_button(format!(
                "License details  -  iVNC v{}",
                env!("CARGO_PKG_VERSION")
            ))
            .clicked()
        {
            self.show_license = true;
        }
        ui.add_space(6.0);
        let setup = match self.authentication {
            AuthenticationMode::VncPassword => {
                "Mac: Settings > General > Sharing > Screen Sharing > Computer Settings > enable VNC viewers with password."
            }
            AuthenticationMode::MacAccount => {
                "Mac: Settings > General > Sharing > Screen Sharing > allow the selected Mac user."
            }
        };
        ui.label(egui::RichText::new(setup).size(10.0).color(muted));
    }
}

fn metric(ui: &mut egui::Ui, label: &str, value: String, muted: Color32) {
    ui.label(egui::RichText::new(label).size(10.0).color(muted));
    ui.label(egui::RichText::new(value).monospace().strong());
    ui.end_row();
}

fn connection_error_guidance(
    error: Option<&str>,
    authentication: AuthenticationMode,
) -> Option<&'static str> {
    let error = error?.to_ascii_lowercase();
    // Most specific causes first: a generic word such as "authentication" also
    // appears inside the more specific messages.
    if error.contains("settings changed") {
        return Some(
            "Automatic reconnect only resumes the original, unchanged connection. Check the new settings and press Connect.",
        );
    }
    if error.contains("login method changed") {
        return Some(
            "The Mac now asks for a different login method than the confirmed session used. Check the Screen Sharing settings, then press Connect to sign in again.",
        );
    }
    if error.contains("no supported vnc security")
        || error.contains("authentication is not enabled")
        || error.contains("not enabled")
    {
        return Some(
            "The selected login method is not offered by the Mac. Enable the matching Screen Sharing access option or switch authentication mode.",
        );
    }
    if error.contains("unsupported rfb") || error.contains("does not speak rfb") {
        return Some(
            "The server does not speak a supported VNC protocol. Check the port and that Apple Screen Sharing (not another service) answers there.",
        );
    }
    if error.contains("server rejected connection") {
        return Some(
            "The Mac refused the connection (the reason is shown above). Check that Screen Sharing is enabled for this user, wait a moment after repeated failed logins, and make sure no other controller is blocking access.",
        );
    }
    if error.contains("authentication")
        || error.contains("wrong password")
        || error.contains("account access denied")
        || error.contains("username is required")
    {
        return Some(match authentication {
            AuthenticationMode::MacAccount => {
                "Check the Mac's short account name and login password, then allow that user under System Settings > General > Sharing > Screen Sharing."
            }
            AuthenticationMode::VncPassword => {
                "Open Screen Sharing > Computer Settings on the Mac, enable VNC viewers and enter that separate VNC password here (only its first 8 bytes are used)."
            }
        });
    }
    if error.contains("cannot resolve") || error.contains("mac address is required") {
        return Some(
            "The Mac name could not be resolved. Select the discovered Mac or enter its current IPv4/IPv6 address.",
        );
    }
    if error.contains("timed out") || error.contains("within 8 seconds") {
        return Some(
            "The Mac did not answer in time. Verify Screen Sharing is enabled and that LAN, VPN and firewall allow TCP port 5900.",
        );
    }
    if error.contains("connection refused") {
        return Some(
            "The Mac rejected the connection. Enable Screen Sharing, verify port 5900 and make sure Remote Management is not configured to block this user.",
        );
    }
    if error.contains("cannot connect") {
        return Some(
            "The Mac could not be reached. Check that it is awake and reachable from this network or VPN, and that the address and port are correct.",
        );
    }
    if error.contains("closed the connection") {
        return Some(
            "The Mac ended the session. It may have gone to sleep, Screen Sharing may have been switched off, or the network dropped. iVNC reconnects automatically while that option is enabled.",
        );
    }
    Some(
        "Verify Screen Sharing and the selected user on the Mac, then reconnect. Copy diagnostics after a successful connection for performance tuning.",
    )
}

fn initial_surface_image(frame: FrameUpdate) -> egui::ColorImage {
    let surface_size = [frame.surface_width, frame.surface_height];
    if frame.x == 0
        && frame.y == 0
        && frame.width == frame.surface_width
        && frame.height == frame.surface_height
    {
        return egui::ColorImage::new(surface_size, frame.pixels);
    }

    debug_assert!(frame.x + frame.width <= frame.surface_width);
    debug_assert!(frame.y + frame.height <= frame.surface_height);
    let mut pixels = vec![Color32::BLACK; frame.surface_width * frame.surface_height];
    for row in 0..frame.height {
        let source_start = row * frame.width;
        let target_start = (frame.y + row) * frame.surface_width + frame.x;
        pixels[target_start..target_start + frame.width]
            .copy_from_slice(&frame.pixels[source_start..source_start + frame.width]);
    }
    egui::ColorImage::new(surface_size, pixels)
}

/// Target, credentials and quality options of one session. Held in memory only and
/// deliberately without `Debug`, so the password cannot reach logs or diagnostics.
#[derive(Clone)]
struct ConnectParams {
    host: String,
    port: u16,
    authentication: AuthenticationMode,
    username: String,
    password: String,
    color_mode: ColorMode,
    performance_mode: PerformanceMode,
    /// Login method the Mac confirmed for this session (set once connected). An
    /// automatic reconnect aborts if the Mac now asks for a different one.
    expected_authentication: Option<AuthenticationMethod>,
}

impl ConnectParams {
    fn same_endpoint(&self, other: &Self) -> bool {
        self.host == other.host
            && self.port == other.port
            && self.authentication == other.authentication
            && self.username == other.username
            && self.password == other.password
    }
}

/// One UI frame of mouse state, already mapped into remote coordinates.
struct PointerFrame {
    /// Remote position under the cursor when it hovers the display.
    hover: Option<(u16, u16)>,
    hovered: bool,
    /// False once the window lost focus (also earlier in this same frame).
    window_focused: bool,
    buttons: u8,
    scroll: Vec2,
}

struct InputFrame {
    focused: bool,
    modifiers: egui::Modifiers,
    events: Vec<egui::Event>,
}

#[derive(Clone, Copy)]
struct ActiveSessionOptions {
    color_mode: ColorMode,
    performance_mode: PerformanceMode,
}

fn diagnostics_options(
    active: Option<ActiveSessionOptions>,
    selected_color: ColorMode,
    selected_performance: PerformanceMode,
) -> ActiveSessionOptions {
    active.unwrap_or(ActiveSessionOptions {
        color_mode: selected_color,
        performance_mode: selected_performance,
    })
}

#[derive(Clone, Copy)]
struct Diagnostics {
    connected: bool,
    remote_size: [usize; 2],
    color_mode: ColorMode,
    performance_mode: PerformanceMode,
    performance: PerformanceStats,
    render_queue_milliseconds: f64,
    gpu_submit_milliseconds: f64,
}

fn diagnostics_report(diagnostics: Diagnostics) -> String {
    let color = match diagnostics.color_mode {
        ColorMode::FullColor => "Full color",
        ColorMode::FastRgb565 => "RGB565",
    };
    let mode = match diagnostics.performance_mode {
        PerformanceMode::Auto => "Auto",
        PerformanceMode::BestCompression => "Best compression",
        PerformanceMode::LowestLatency => "Lowest latency",
    };
    let active_encoding = if diagnostics.performance.latency_encoding {
        "Latency"
    } else {
        "Compression"
    };
    format!(
        "iVNC diagnostics\n\
         Version: {}\n\
         Platform: {} / {}\n\
         Connected: {}\n\
         Remote resolution: {}x{}\n\
         Color: {color}\n\
         Performance mode: {mode}\n\
         Active encoding policy: {active_encoding}\n\
         FPS: {:.1}\n\
         Network: {:.2} Mbit/s\n\
         Changed pixels: {:.1} MP/s\n\
         CPU decode avg/p95: {:.2} / {:.2} ms\n\
         Network wait avg/p95: {:.2} / {:.2} ms\n\
         Render queue: {:.2} ms\n\
         GPU submit: {:.2} ms\n\
         Received: {:.1} MB\n\
         Coalesced updates: {}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        if diagnostics.connected { "yes" } else { "no" },
        diagnostics.remote_size[0],
        diagnostics.remote_size[1],
        diagnostics.performance.frames_per_second,
        diagnostics.performance.megabits_per_second,
        diagnostics.performance.megapixels_per_second,
        diagnostics.performance.average_frame_milliseconds,
        diagnostics.performance.p95_frame_milliseconds,
        diagnostics.performance.average_network_milliseconds,
        diagnostics.performance.p95_network_milliseconds,
        diagnostics.render_queue_milliseconds,
        diagnostics.gpu_submit_milliseconds,
        diagnostics.performance.total_bytes_received as f64 / 1_000_000.0,
        diagnostics.performance.dropped_frame_updates,
    )
}

fn pointer_buttons(ctx: &egui::Context) -> u8 {
    ctx.input(|input| {
        (input.pointer.button_down(PointerButton::Primary) as u8)
            | ((input.pointer.button_down(PointerButton::Middle) as u8) << 1)
            | ((input.pointer.button_down(PointerButton::Secondary) as u8) << 2)
    })
}

fn consume_scroll_delta(remainder: &mut Vec2, delta: Vec2) -> (i8, i8) {
    const PIXELS_PER_STEP: f32 = 12.0;
    *remainder += delta;
    let horizontal = (remainder.x / PIXELS_PER_STEP).trunc().clamp(-12.0, 12.0) as i8;
    let vertical = (remainder.y / PIXELS_PER_STEP).trunc().clamp(-12.0, 12.0) as i8;
    remainder.x -= horizontal as f32 * PIXELS_PER_STEP;
    remainder.y -= vertical as f32 * PIXELS_PER_STEP;
    (horizontal, vertical)
}

fn pointer_release_outside(
    last_pointer: Option<(u16, u16, u8)>,
    hovered: bool,
    current_buttons: u8,
) -> Option<(u16, u16)> {
    match last_pointer {
        Some((x, y, previous_buttons))
            if !hovered && current_buttons == 0 && previous_buttons != 0 =>
        {
            Some((x, y))
        }
        _ => None,
    }
}

fn configure_style(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    let mut style = (*ctx.style_of(egui::Theme::Dark)).clone();
    style.spacing.item_spacing = egui::vec2(8.0, 7.0);
    style.spacing.button_padding = egui::vec2(12.0, 7.0);
    style.visuals = egui::Visuals::dark();
    style.visuals.panel_fill = Color32::from_rgb(13, 18, 29);
    style.visuals.window_fill = Color32::from_rgb(18, 25, 39);
    style.visuals.extreme_bg_color = Color32::from_rgb(10, 15, 25);
    style.visuals.faint_bg_color = Color32::from_rgb(28, 37, 54);
    style.visuals.widgets.inactive.bg_fill = Color32::from_rgb(34, 44, 62);
    style.visuals.widgets.hovered.bg_fill = Color32::from_rgb(45, 58, 80);
    style.visuals.widgets.active.bg_fill = Color32::from_rgb(10, 132, 255);
    style.visuals.selection.bg_fill = Color32::from_rgb(10, 132, 255);
    style.visuals.hyperlink_color = Color32::from_rgb(80, 170, 255);
    ctx.set_style_of(egui::Theme::Dark, style);
}

impl eframe::App for IVncApp {
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, SETTINGS_KEY, &SavedSettings::from(&*self));
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_network(&ctx);
        egui::Panel::left("connection")
            .default_size(330.0)
            .min_size(300.0)
            .max_size(390.0)
            .resizable(true)
            .frame(
                egui::Frame::new()
                    .fill(Color32::from_rgb(13, 18, 29))
                    .inner_margin(egui::Margin::symmetric(14, 8)),
            )
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| self.connection_panel(ui, &ctx));
            });

        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(Color32::from_rgb(7, 10, 17))
                    .inner_margin(egui::Margin::same(12)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let connected = self.texture.is_some();
                    let display_state =
                        display_state(self.texture.is_some(), self.commands.is_some());
                    ui.colored_label(display_state.color(), "●");
                    ui.label(
                        egui::RichText::new(display_state.label())
                            .strong()
                            .size(11.0),
                    );
                    if connected && ui.available_width() > 520.0 {
                        ui.separator();
                        ui.label(
                            egui::RichText::new(format!(
                                "{} x {}",
                                self.remote_size[0], self.remote_size[1]
                            ))
                            .monospace()
                            .color(Color32::from_rgb(145, 157, 178)),
                        );
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let fullscreen = ctx
                            .input(|input| input.viewport().fullscreen)
                            .unwrap_or(false);
                        if ui
                            .small_button(if fullscreen {
                                "Exit fullscreen"
                            } else {
                                "Fullscreen"
                            })
                            .clicked()
                        {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fullscreen));
                        }
                        ui.separator();
                        ui.add_enabled_ui(self.commands.is_some() && !self.view_only, |ui| {
                            ui.menu_button("Send keys", |ui| {
                                if ui.button("Lock Mac  (Control-Command-Q)").clicked() {
                                    self.send_remote_chord(&[0xffe3, 0xffeb], b'q' as u32);
                                    ui.close();
                                }
                                if ui.button("Spotlight  (Command-Space)").clicked() {
                                    self.send_remote_chord(&[0xffeb], b' ' as u32);
                                    ui.close();
                                }
                                if ui.button("Switch app  (Command-Tab)").clicked() {
                                    self.send_remote_chord(&[0xffeb], 0xff09);
                                    ui.close();
                                }
                                if ui.button("Force Quit  (Command-Option-Escape)").clicked() {
                                    self.send_remote_chord(&[0xffeb, 0xffe9], 0xff1b);
                                    ui.close();
                                }
                            });
                        });
                        ui.separator();
                        if connected {
                            if ui.small_button("+").clicked() {
                                self.custom_zoom = (self.custom_zoom + 0.1).min(2.0);
                                self.display_scale_mode = DisplayScaleMode::Custom;
                            }
                            ui.label(
                                egui::RichText::new(match self.display_scale_mode {
                                    DisplayScaleMode::Fit => "Fit".to_owned(),
                                    DisplayScaleMode::Actual => "100%".to_owned(),
                                    DisplayScaleMode::Custom => {
                                        format!("{:.0}%", self.custom_zoom * 100.0)
                                    }
                                })
                                .monospace()
                                .size(10.0),
                            );
                            if ui.small_button("-").clicked() {
                                self.custom_zoom = (self.custom_zoom - 0.1).max(0.25);
                                self.display_scale_mode = DisplayScaleMode::Custom;
                            }
                            if ui.small_button("100%").clicked() {
                                self.display_scale_mode = DisplayScaleMode::Actual;
                            }
                            if ui.small_button("Fit").clicked() {
                                self.display_scale_mode = DisplayScaleMode::Fit;
                            }
                            ui.separator();
                        }
                        if !connected {
                            ui.label(
                                egui::RichText::new("Click display to capture keyboard")
                                    .size(10.0)
                                    .color(Color32::from_rgb(105, 116, 136)),
                            );
                        }
                    });
                });
                ui.separator();
                let Some(texture) = &self.texture else {
                    ui.centered_and_justified(|ui| {
                        egui::Frame::new()
                            .fill(Color32::from_rgb(17, 23, 36))
                            .stroke(egui::Stroke::new(1.0, Color32::from_rgb(42, 54, 74)))
                            .corner_radius(16)
                            .inner_margin(28)
                            .show(ui, |ui| {
                                ui.vertical_centered(|ui| {
                                    ui.label(
                                        egui::RichText::new(if self.commands.is_some() {
                                            "CONNECTING - WAITING FOR THE FIRST PICTURE"
                                        } else {
                                            "READY TO CONNECT"
                                        })
                                        .strong()
                                        .size(18.0)
                                        .color(Color32::from_rgb(215, 225, 240)),
                                    );
                                    ui.add_space(7.0);
                                    ui.label(
                                        egui::RichText::new(
                                            "Enter your Mac address and credentials in the sidebar",
                                        )
                                        .color(Color32::from_rgb(145, 157, 178)),
                                    );
                                    ui.add_space(4.0);
                                    ui.label(
                                        egui::RichText::new(
                                            "Optimized for Apple Screen Sharing on port 5900",
                                        )
                                        .size(11.0)
                                        .color(Color32::from_rgb(105, 116, 136)),
                                    );
                                });
                            });
                    });
                    return;
                };
                let available = ui.available_size();
                let remote = Vec2::new(self.remote_size[0] as f32, self.remote_size[1] as f32);
                let scale =
                    display_scale(self.display_scale_mode, self.custom_zoom, available, remote);
                let size = remote * scale;
                let canvas_size = egui::vec2(size.x.max(available.x), size.y.max(available.y));
                let response = egui::ScrollArea::both()
                    .auto_shrink([false, false])
                    .scroll_source(egui::containers::scroll_area::ScrollSource {
                        scroll_bar: true,
                        drag: egui::containers::scroll_area::DragScroll::OnTouch,
                        mouse_wheel: false,
                    })
                    .show(ui, |ui| {
                        let (canvas, _) = ui.allocate_exact_size(canvas_size, Sense::hover());
                        let image_rect = egui::Rect::from_center_size(canvas.center(), size);
                        ui.put(
                            image_rect,
                            egui::Image::new(texture)
                                .fit_to_exact_size(size)
                                .sense(Sense::click_and_drag()),
                        )
                    })
                    .inner;
                if response.clicked() {
                    response.request_focus();
                }

                let hover = if response.hovered()
                    && let Some(position) = ctx.input(|input| input.pointer.hover_pos())
                {
                    map_pointer(response.rect, position, self.remote_size)
                } else {
                    None
                };
                let events_now = ctx.input(|input| input.events.clone());
                self.apply_pointer_frame(PointerFrame {
                    hover,
                    hovered: response.hovered(),
                    window_focused: ctx.input(|input| input.focused)
                        && !events_now
                            .iter()
                            .any(|event| matches!(event, egui::Event::WindowFocused(false))),
                    buttons: pointer_buttons(&ctx),
                    scroll: ctx.input(|input| input.smooth_scroll_delta),
                });

                if let Some(cursor) = &self.cursor_texture {
                    let cursor_min = response.rect.min
                        + egui::vec2(
                            (self.cursor_position[0] - self.cursor_hotspot[0] as f32) * scale,
                            (self.cursor_position[1] - self.cursor_hotspot[1] as f32) * scale,
                        );
                    let cursor_size = egui::vec2(
                        self.cursor_size[0] as f32 * scale,
                        self.cursor_size[1] as f32 * scale,
                    );
                    ui.painter().image(
                        cursor.id(),
                        egui::Rect::from_min_size(cursor_min, cursor_size),
                        egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                        Color32::WHITE,
                    );
                    if response.hovered() {
                        ctx.set_cursor_icon(egui::CursorIcon::None);
                    }
                }

                let focused = response.has_focus();
                self.apply_input_frame(InputFrame {
                    focused,
                    modifiers: ctx.input(|input| input.modifiers),
                    events: events_now,
                });
            });

        if self.show_license {
            egui::Window::new("iVNC license")
                .collapsible(false)
                .resizable(false)
                .default_width(440.0)
                .open(&mut self.show_license)
                .show(&ctx, |ui| {
                    ui.heading(format!("iVNC {}", env!("CARGO_PKG_VERSION")));
                    ui.add_space(6.0);
                    ui.label("Free for personal and other noncommercial use.");
                    ui.label(
                        "Business, professional, revenue-related, client and internal company use requires a separate paid commercial license.",
                    );
                    ui.add_space(8.0);
                    ui.hyperlink_to(
                        "PolyForm Noncommercial License 1.0.0",
                        "https://polyformproject.org/licenses/noncommercial/1.0.0",
                    );
                    ui.add_space(6.0);
                    ui.label(
                        egui::RichText::new(
                            "The complete iVNC dual-license notice is included as LICENSE.md in every package.",
                        )
                        .size(11.0)
                        .color(Color32::from_rgb(145, 157, 178)),
                    );
                });
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum ConnectionStatus {
    NotConnected,
    Connecting,
    Connected(String),
    Disconnected,
    Retrying,
    Error,
}

impl ConnectionStatus {
    fn text(&self, reconnect_at: Option<Instant>) -> String {
        match self {
            Self::NotConnected => "Not connected".into(),
            Self::Connecting => "Connecting…".into(),
            Self::Connected(label) => label.clone(),
            Self::Disconnected => "Disconnected".into(),
            Self::Retrying => format!(
                "Connection lost - retrying in {} s",
                reconnect_at.map_or(0, |deadline| {
                    retry_seconds_remaining(deadline, Instant::now())
                })
            ),
            Self::Error => "Connection failed".into(),
        }
    }

    fn color(&self, muted: Color32) -> Color32 {
        match self {
            Self::Error => Color32::from_rgb(255, 99, 99),
            Self::Connected(_) => Color32::from_rgb(50, 215, 126),
            Self::Connecting | Self::Retrying => Color32::from_rgb(255, 184, 77),
            Self::NotConnected | Self::Disconnected => muted,
        }
    }

    fn shows_last_error(&self) -> bool {
        matches!(self, Self::Error | Self::Retrying)
    }
}

fn retry_seconds_remaining(deadline: Instant, now: Instant) -> u64 {
    deadline.saturating_duration_since(now).as_secs_f64().ceil() as u64
}

fn cancel_pending_reconnect(
    status: &mut ConnectionStatus,
    reconnect_at: &mut Option<Instant>,
    reconnect_attempt: &mut u8,
) -> bool {
    if reconnect_at.take().is_none() {
        return false;
    }
    *reconnect_attempt = 0;
    if matches!(&*status, ConnectionStatus::Retrying) {
        *status = ConnectionStatus::Disconnected;
    }
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AuthenticationMode {
    VncPassword,
    MacAccount,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum DisplayScaleMode {
    #[default]
    Fit,
    Actual,
    Custom,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
enum SavedDisplayScaleMode {
    #[default]
    Fit,
    Actual,
    Custom,
}

impl From<SavedDisplayScaleMode> for DisplayScaleMode {
    fn from(value: SavedDisplayScaleMode) -> Self {
        match value {
            SavedDisplayScaleMode::Fit => Self::Fit,
            SavedDisplayScaleMode::Actual => Self::Actual,
            SavedDisplayScaleMode::Custom => Self::Custom,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
enum SavedAuthenticationMode {
    #[default]
    VncPassword,
    MacAccount,
}

impl From<SavedAuthenticationMode> for AuthenticationMode {
    fn from(value: SavedAuthenticationMode) -> Self {
        match value {
            SavedAuthenticationMode::VncPassword => Self::VncPassword,
            SavedAuthenticationMode::MacAccount => Self::MacAccount,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
enum SavedColorMode {
    #[default]
    FullColor,
    FastRgb565,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
enum SavedPerformanceMode {
    #[default]
    Auto,
    BestCompression,
    LowestLatency,
}

impl From<SavedPerformanceMode> for PerformanceMode {
    fn from(value: SavedPerformanceMode) -> Self {
        match value {
            SavedPerformanceMode::Auto => Self::Auto,
            SavedPerformanceMode::BestCompression => Self::BestCompression,
            SavedPerformanceMode::LowestLatency => Self::LowestLatency,
        }
    }
}

impl From<SavedColorMode> for ColorMode {
    fn from(value: SavedColorMode) -> Self {
        match value {
            SavedColorMode::FullColor => Self::FullColor,
            SavedColorMode::FastRgb565 => Self::FastRgb565,
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(default)]
struct SavedSettings {
    host: String,
    port: u16,
    username: String,
    authentication: SavedAuthenticationMode,
    color_mode: SavedColorMode,
    performance_mode: SavedPerformanceMode,
    view_only: bool,
    map_ctrl_to_command: bool,
    clipboard_sync: bool,
    auto_reconnect: bool,
    display_scale_mode: SavedDisplayScaleMode,
    custom_zoom: f32,
}

impl Default for SavedSettings {
    fn default() -> Self {
        Self {
            host: String::new(),
            port: 5900,
            username: String::new(),
            authentication: SavedAuthenticationMode::VncPassword,
            color_mode: SavedColorMode::FullColor,
            performance_mode: SavedPerformanceMode::Auto,
            view_only: false,
            map_ctrl_to_command: !cfg!(target_os = "macos"),
            clipboard_sync: true,
            auto_reconnect: true,
            display_scale_mode: SavedDisplayScaleMode::Fit,
            custom_zoom: 1.0,
        }
    }
}

impl From<&IVncApp> for SavedSettings {
    fn from(app: &IVncApp) -> Self {
        Self {
            host: app.host.clone(),
            port: app.port,
            username: app.username.clone(),
            authentication: match app.authentication {
                AuthenticationMode::VncPassword => SavedAuthenticationMode::VncPassword,
                AuthenticationMode::MacAccount => SavedAuthenticationMode::MacAccount,
            },
            color_mode: match app.color_mode {
                ColorMode::FullColor => SavedColorMode::FullColor,
                ColorMode::FastRgb565 => SavedColorMode::FastRgb565,
            },
            performance_mode: match app.performance_mode {
                PerformanceMode::Auto => SavedPerformanceMode::Auto,
                PerformanceMode::BestCompression => SavedPerformanceMode::BestCompression,
                PerformanceMode::LowestLatency => SavedPerformanceMode::LowestLatency,
            },
            view_only: app.view_only,
            map_ctrl_to_command: app.map_ctrl_to_command,
            clipboard_sync: app.clipboard_sync,
            auto_reconnect: app.auto_reconnect,
            display_scale_mode: match app.display_scale_mode {
                DisplayScaleMode::Fit => SavedDisplayScaleMode::Fit,
                DisplayScaleMode::Actual => SavedDisplayScaleMode::Actual,
                DisplayScaleMode::Custom => SavedDisplayScaleMode::Custom,
            },
            custom_zoom: app.custom_zoom,
        }
    }
}

fn reconnect_delay(attempt: u8) -> Duration {
    Duration::from_secs((2_u64.saturating_pow((attempt.min(4) + 1) as u32)).min(30))
}

fn smooth_metric(previous: f64, sample: f64) -> f64 {
    if previous == 0.0 {
        sample
    } else {
        previous * 0.8 + sample * 0.2
    }
}

fn exceeds_vnc_password_limit(password: &str) -> bool {
    password.len() > 8
}

fn ard_credential_error(username: &str, password: &str) -> Option<String> {
    const MAXIMUM_BYTES: usize = 63;
    if username.len() > MAXIMUM_BYTES {
        Some(format!(
            "Mac username is {} UTF-8 bytes; Apple ARD allows at most {MAXIMUM_BYTES}",
            username.len()
        ))
    } else if password.len() > MAXIMUM_BYTES {
        Some(format!(
            "Mac login password is {} UTF-8 bytes; Apple ARD allows at most {MAXIMUM_BYTES}",
            password.len()
        ))
    } else {
        None
    }
}

fn display_scale(mode: DisplayScaleMode, custom: f32, available: Vec2, remote: Vec2) -> f32 {
    match mode {
        DisplayScaleMode::Fit => (available.x / remote.x)
            .min(available.y / remote.y)
            .max(f32::EPSILON),
        DisplayScaleMode::Actual => 1.0,
        DisplayScaleMode::Custom => custom.clamp(0.25, 2.0),
    }
}

/// What the central area shows. A picture without a live session is the frozen last
/// frame of an ended session and must not look like a connected display.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DisplayState {
    NoSession,
    /// A session exists but has not delivered a picture yet.
    Starting,
    Live,
    Frozen,
}

fn display_state(has_picture: bool, session_active: bool) -> DisplayState {
    match (has_picture, session_active) {
        (true, true) => DisplayState::Live,
        (true, false) => DisplayState::Frozen,
        (false, true) => DisplayState::Starting,
        (false, false) => DisplayState::NoSession,
    }
}

impl DisplayState {
    fn label(self) -> &'static str {
        match self {
            Self::NoSession => "NO ACTIVE SESSION",
            Self::Starting => "SESSION STARTING - NO PICTURE YET",
            Self::Live => "REMOTE DISPLAY",
            Self::Frozen => "SESSION ENDED - LAST FRAME, NOT LIVE",
        }
    }

    fn color(self) -> Color32 {
        match self {
            Self::NoSession => Color32::from_rgb(105, 116, 136),
            Self::Starting => Color32::from_rgb(10, 132, 255),
            Self::Live => Color32::from_rgb(50, 215, 126),
            Self::Frozen => Color32::from_rgb(255, 184, 77),
        }
    }
}

fn map_pointer(
    rect: egui::Rect,
    position: egui::Pos2,
    remote_size: [usize; 2],
) -> Option<(u16, u16)> {
    if rect.width() <= 0.0 || rect.height() <= 0.0 || remote_size.contains(&0) {
        return None;
    }
    let x = ((position.x - rect.left()) / rect.width() * remote_size[0] as f32)
        .clamp(0.0, remote_size[0] as f32 - 1.0) as u16;
    let y = ((position.y - rect.top()) / rect.height() * remote_size[1] as f32)
        .clamp(0.0, remote_size[1] as f32 - 1.0) as u16;
    Some((x, y))
}

fn remote_chord_events(modifiers: &[u32], key: u32) -> Vec<(u32, bool)> {
    let mut events = Vec::with_capacity(modifiers.len() * 2 + 2);
    events.extend(modifiers.iter().copied().map(|keysym| (keysym, true)));
    events.push((key, true));
    events.push((key, false));
    events.extend(
        modifiers
            .iter()
            .rev()
            .copied()
            .map(|keysym| (keysym, false)),
    );
    events
}

fn release_remote_input(
    modifiers: RemoteModifiers,
    last_pointer: Option<(u16, u16, u8)>,
    held_keys: &[u32],
) -> Vec<ClientCommand> {
    let mut commands = Vec::with_capacity(5 + held_keys.len());
    if let Some((x, y, buttons)) = last_pointer
        && buttons != 0
    {
        commands.push(ClientCommand::Pointer { x, y, buttons: 0 });
    }
    // Plain keys first, then modifiers, so a held chord unwinds in a sane order.
    for &keysym in held_keys.iter().rev() {
        commands.push(ClientCommand::Key {
            keysym,
            down: false,
        });
    }
    for (pressed, keysym) in [
        (modifiers.command, 0xffeb),
        (modifiers.option, 0xffe9),
        (modifiers.control, 0xffe3),
        (modifiers.shift, 0xffe1),
    ] {
        if pressed {
            commands.push(ClientCommand::Key {
                keysym,
                down: false,
            });
        }
    }
    commands
}

/// Records which non-modifier keys are currently down on the Mac. egui drops all
/// key state without emitting key-up events when the window loses focus, so the
/// matching releases would otherwise never reach the Mac (and macOS would keep
/// auto-repeating the key).
fn track_held_key(held_keys: &mut Vec<u32>, keysym: u32, pressed: bool) {
    if pressed {
        if !held_keys.contains(&keysym) {
            held_keys.push(keysym);
        }
    } else {
        held_keys.retain(|held| *held != keysym);
    }
}

/// Credential, server-policy and protocol failures repeat identically on every
/// attempt (and could lock the Mac account); only transport failures - a lost or
/// refused connection, a timeout, a name that does not resolve yet - are retried.
fn is_retryable_session_error(error: &str) -> bool {
    let error = error.to_ascii_lowercase();
    ![
        // Login and server policy
        "authentication failed",
        "authentication is not enabled",
        "no supported vnc security",
        "server rejected connection",
        "too long for apple ard",
        "requires a mac account username",
        "login method changed",
        // Protocol mismatch or violation by the server
        "unsupported",
        "does not speak rfb",
        "unrequested encoding",
        "unknown server message",
        "unsafe",
        "invalid",
        "too large",
        "outside",
        "trailing data",
        "zrle",
        "hextile",
        "ard prime",
    ]
    .iter()
    .any(|permanent| error.contains(permanent))
}

fn upsert_discovered_mac(macs: &mut Vec<DiscoveredMac>, discovered: DiscoveredMac) {
    if let Some(existing) = macs.iter_mut().find(|mac| mac.id == discovered.id) {
        *existing = discovered;
    } else {
        macs.push(discovered);
    }
    macs.sort_by_key(|mac| mac.name.to_ascii_lowercase());
}

impl AuthenticationMode {
    fn label(self) -> &'static str {
        match self {
            Self::VncPassword => "VNC compatibility password",
            Self::MacAccount => "Mac username + login password",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct RemoteModifiers {
    shift: bool,
    control: bool,
    option: bool,
    command: bool,
}

impl RemoteModifiers {
    fn set(&mut self, keysym: u32, down: bool) {
        match keysym {
            0xffe1 => self.shift = down,
            0xffe3 => self.control = down,
            0xffe9 => self.option = down,
            0xffeb => self.command = down,
            _ => (),
        }
    }

    fn from_egui(modifiers: egui::Modifiers, map_ctrl_to_command: bool) -> Self {
        Self {
            shift: modifiers.shift,
            control: modifiers.ctrl && !map_ctrl_to_command,
            option: modifiers.alt,
            command: modifiers.mac_cmd || (map_ctrl_to_command && modifiers.ctrl),
        }
    }
}

fn keysym(key: Key) -> Option<u32> {
    Some(match key {
        Key::Backspace => 0xff08,
        Key::Tab => 0xff09,
        Key::Enter => 0xff0d,
        Key::Escape => 0xff1b,
        Key::Insert => 0xff63,
        Key::Home => 0xff50,
        Key::ArrowLeft => 0xff51,
        Key::ArrowUp => 0xff52,
        Key::ArrowRight => 0xff53,
        Key::ArrowDown => 0xff54,
        Key::PageUp => 0xff55,
        Key::PageDown => 0xff56,
        Key::End => 0xff57,
        Key::Delete => 0xffff,
        Key::F1 => 0xffbe,
        Key::F2 => 0xffbf,
        Key::F3 => 0xffc0,
        Key::F4 => 0xffc1,
        Key::F5 => 0xffc2,
        Key::F6 => 0xffc3,
        Key::F7 => 0xffc4,
        Key::F8 => 0xffc5,
        Key::F9 => 0xffc6,
        Key::F10 => 0xffc7,
        Key::F11 => 0xffc8,
        Key::F12 => 0xffc9,
        _ => return None,
    })
}

fn shortcut_keysym(key: Key) -> Option<u32> {
    Some(match key {
        Key::A => b'a' as u32,
        Key::B => b'b' as u32,
        Key::C => b'c' as u32,
        Key::D => b'd' as u32,
        Key::E => b'e' as u32,
        Key::F => b'f' as u32,
        Key::G => b'g' as u32,
        Key::H => b'h' as u32,
        Key::I => b'i' as u32,
        Key::J => b'j' as u32,
        Key::K => b'k' as u32,
        Key::L => b'l' as u32,
        Key::M => b'm' as u32,
        Key::N => b'n' as u32,
        Key::O => b'o' as u32,
        Key::P => b'p' as u32,
        Key::Q => b'q' as u32,
        Key::R => b'r' as u32,
        Key::S => b's' as u32,
        Key::T => b't' as u32,
        Key::U => b'u' as u32,
        Key::V => b'v' as u32,
        Key::W => b'w' as u32,
        Key::X => b'x' as u32,
        Key::Y => b'y' as u32,
        Key::Z => b'z' as u32,
        Key::Num0 => b'0' as u32,
        Key::Num1 => b'1' as u32,
        Key::Num2 => b'2' as u32,
        Key::Num3 => b'3' as u32,
        Key::Num4 => b'4' as u32,
        Key::Num5 => b'5' as u32,
        Key::Num6 => b'6' as u32,
        Key::Num7 => b'7' as u32,
        Key::Num8 => b'8' as u32,
        Key::Num9 => b'9' as u32,
        Key::Space => b' ' as u32,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct MemoryStorage(std::collections::HashMap<String, String>);

    impl eframe::Storage for MemoryStorage {
        fn get_string(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }

        fn set_string(&mut self, key: &str, value: String) {
            self.0.insert(key.to_owned(), value);
        }

        fn remove_string(&mut self, key: &str) {
            self.0.remove(key);
        }

        fn flush(&mut self) {}
    }

    #[test]
    fn persisted_settings_cannot_contain_a_password() {
        let settings = SavedSettings {
            host: "mac-mini.local".into(),
            username: "alex".into(),
            authentication: SavedAuthenticationMode::MacAccount,
            ..Default::default()
        };
        let mut storage = MemoryStorage::default();
        eframe::set_value(&mut storage, SETTINGS_KEY, &settings);
        let serialized = storage.0.get(SETTINGS_KEY).unwrap();

        assert!(serialized.contains("mac-mini.local"));
        assert!(serialized.contains("alex"));
        assert!(!serialized.to_ascii_lowercase().contains("password"));
        assert!(!serialized.contains("super-secret"));
    }

    #[test]
    fn copied_diagnostics_are_useful_and_cannot_include_credentials() {
        let report = diagnostics_report(Diagnostics {
            connected: true,
            remote_size: [3840, 2160],
            color_mode: ColorMode::FullColor,
            performance_mode: PerformanceMode::Auto,
            performance: PerformanceStats {
                frames_per_second: 59.9,
                megabits_per_second: 42.5,
                megapixels_per_second: 8.3,
                average_frame_milliseconds: 2.1,
                average_network_milliseconds: 3.2,
                p95_frame_milliseconds: 4.6,
                p95_network_milliseconds: 7.8,
                total_bytes_received: 12_500_000,
                dropped_frame_updates: 4,
                latency_encoding: true,
            },
            render_queue_milliseconds: 0.7,
            gpu_submit_milliseconds: 0.4,
        });

        assert!(report.contains("iVNC diagnostics"));
        assert!(report.contains("Remote resolution: 3840x2160"));
        assert!(report.contains("FPS: 59.9"));
        assert!(report.contains("CPU decode avg/p95: 2.10 / 4.60 ms"));
        assert!(report.contains("Network wait avg/p95: 3.20 / 7.80 ms"));
        assert!(report.contains("Active encoding policy: Latency"));
        assert!(report.contains("Coalesced updates: 4"));
        assert!(!report.to_ascii_lowercase().contains("password"));
        assert!(!report.to_ascii_lowercase().contains("username"));
        assert!(!report.contains("mac-mini.local"));
        assert!(!report.contains("super-secret"));
    }

    #[test]
    fn diagnostics_keep_the_modes_that_started_the_active_session() {
        let active = ActiveSessionOptions {
            color_mode: ColorMode::FullColor,
            performance_mode: PerformanceMode::LowestLatency,
        };
        let reported = diagnostics_options(
            Some(active),
            ColorMode::FastRgb565,
            PerformanceMode::BestCompression,
        );

        assert_eq!(reported.color_mode, ColorMode::FullColor);
        assert_eq!(reported.performance_mode, PerformanceMode::LowestLatency);
    }

    #[test]
    fn first_partial_update_creates_a_full_sized_surface_texture() {
        let red = Color32::from_rgb(255, 0, 0);
        let green = Color32::from_rgb(0, 255, 0);
        let image = initial_surface_image(FrameUpdate {
            surface_width: 4,
            surface_height: 3,
            x: 1,
            y: 1,
            width: 2,
            height: 1,
            pixels: vec![red, green],
            queued_at: Instant::now(),
        });

        assert_eq!(image.size, [4, 3]);
        assert_eq!(image.pixels.len(), 12);
        assert_eq!(image.pixels[5], red);
        assert_eq!(image.pixels[6], green);
        assert_eq!(image.pixels[0], Color32::BLACK);
        assert_eq!(image.pixels[11], Color32::BLACK);
    }

    #[test]
    fn first_full_update_preserves_every_source_pixel() {
        let source = vec![Color32::RED, Color32::GREEN, Color32::BLUE, Color32::WHITE];
        let image = initial_surface_image(FrameUpdate {
            surface_width: 2,
            surface_height: 2,
            x: 0,
            y: 0,
            width: 2,
            height: 2,
            pixels: source.clone(),
            queued_at: Instant::now(),
        });

        assert_eq!(image.size, [2, 2]);
        assert_eq!(image.pixels, source);
    }

    #[test]
    fn reconnect_backoff_is_bounded() {
        assert_eq!(reconnect_delay(0), Duration::from_secs(2));
        assert_eq!(reconnect_delay(1), Duration::from_secs(4));
        assert_eq!(reconnect_delay(2), Duration::from_secs(8));
        assert_eq!(reconnect_delay(3), Duration::from_secs(16));
        assert_eq!(reconnect_delay(4), Duration::from_secs(30));
        assert_eq!(reconnect_delay(u8::MAX), Duration::from_secs(30));
    }

    #[test]
    fn reconnect_countdown_rounds_up_and_reaches_zero() {
        let now = Instant::now();
        assert_eq!(
            retry_seconds_remaining(now + Duration::from_millis(2_001), now),
            3
        );
        assert_eq!(retry_seconds_remaining(now, now), 0);
        assert_eq!(
            retry_seconds_remaining(now, now + Duration::from_secs(1)),
            0
        );
    }

    #[test]
    fn retrying_status_keeps_error_details_visible() {
        assert!(ConnectionStatus::Retrying.shows_last_error());
        assert!(ConnectionStatus::Error.shows_last_error());
        assert!(!ConnectionStatus::Connecting.shows_last_error());
        assert!(
            ConnectionStatus::Retrying
                .text(Some(Instant::now() + Duration::from_secs(5)))
                .starts_with("Connection lost - retrying in ")
        );
    }

    #[test]
    fn disabling_auto_reconnect_cancels_the_pending_attempt() {
        let mut status = ConnectionStatus::Retrying;
        let mut deadline = Some(Instant::now() + Duration::from_secs(30));
        let mut attempt = 4;

        assert!(cancel_pending_reconnect(
            &mut status,
            &mut deadline,
            &mut attempt
        ));
        assert_eq!(status, ConnectionStatus::Disconnected);
        assert!(deadline.is_none());
        assert_eq!(attempt, 0);
        assert!(!cancel_pending_reconnect(
            &mut status,
            &mut deadline,
            &mut attempt
        ));
    }

    #[test]
    fn discovered_macs_are_sorted_and_updated_without_duplicates() {
        let mut macs = Vec::new();
        upsert_discovered_mac(
            &mut macs,
            DiscoveredMac {
                id: "z".into(),
                name: "Studio Mac".into(),
                host: "192.168.1.3".into(),
                port: 5900,
            },
        );
        upsert_discovered_mac(
            &mut macs,
            DiscoveredMac {
                id: "a".into(),
                name: "Mac mini".into(),
                host: "192.168.1.2".into(),
                port: 5900,
            },
        );
        upsert_discovered_mac(
            &mut macs,
            DiscoveredMac {
                id: "a".into(),
                name: "Mac mini".into(),
                host: "192.168.1.8".into(),
                port: 5901,
            },
        );
        assert_eq!(macs.len(), 2);
        assert_eq!(macs[0].name, "Mac mini");
        assert_eq!(macs[0].host, "192.168.1.8");
        assert_eq!(macs[0].port, 5901);
    }

    #[test]
    fn display_scaling_supports_fit_actual_and_bounded_custom_zoom() {
        let available = egui::vec2(1280.0, 720.0);
        let remote = egui::vec2(2560.0, 1440.0);
        assert_eq!(
            display_scale(DisplayScaleMode::Fit, 1.0, available, remote),
            0.5
        );
        assert_eq!(
            display_scale(DisplayScaleMode::Actual, 0.5, available, remote),
            1.0
        );
        assert_eq!(
            display_scale(DisplayScaleMode::Custom, 4.0, available, remote),
            2.0
        );
    }

    #[test]
    fn pointer_mapping_stays_exact_when_zoomed_and_scrolled() {
        let rect =
            egui::Rect::from_min_size(egui::pos2(-900.0, -400.0), egui::vec2(3840.0, 2160.0));
        assert_eq!(
            map_pointer(rect, rect.center(), [1920, 1080]),
            Some((960, 540))
        );
        assert_eq!(
            map_pointer(rect, rect.right_bottom(), [1920, 1080]),
            Some((1919, 1079))
        );
    }

    #[test]
    fn remote_chord_releases_key_and_modifiers_in_reverse_order() {
        assert_eq!(
            remote_chord_events(&[0xffeb, 0xffe9], 0xff1b),
            vec![
                (0xffeb, true),
                (0xffe9, true),
                (0xff1b, true),
                (0xff1b, false),
                (0xffe9, false),
                (0xffeb, false),
            ]
        );
    }

    #[test]
    fn entering_view_only_releases_drag_and_every_pressed_modifier() {
        let commands = release_remote_input(
            RemoteModifiers {
                shift: true,
                control: true,
                option: true,
                command: true,
            },
            Some((120, 80, 1)),
            &[],
        );

        assert_eq!(
            commands,
            vec![
                ClientCommand::Pointer {
                    x: 120,
                    y: 80,
                    buttons: 0,
                },
                ClientCommand::Key {
                    keysym: 0xffeb,
                    down: false,
                },
                ClientCommand::Key {
                    keysym: 0xffe9,
                    down: false,
                },
                ClientCommand::Key {
                    keysym: 0xffe3,
                    down: false,
                },
                ClientCommand::Key {
                    keysym: 0xffe1,
                    down: false,
                },
            ]
        );
    }

    #[test]
    fn entering_view_only_sends_nothing_when_input_is_already_released() {
        assert!(
            release_remote_input(RemoteModifiers::default(), Some((10, 20, 0)), &[]).is_empty()
        );
    }

    #[test]
    fn performance_metric_starts_immediately_then_uses_ewma() {
        assert_eq!(smooth_metric(0.0, 5.0), 5.0);
        assert!((smooth_metric(5.0, 10.0) - 6.0).abs() < f64::EPSILON);
    }

    #[test]
    fn classic_vnc_password_warning_counts_protocol_bytes() {
        assert!(!exceeds_vnc_password_limit("12345678"));
        assert!(exceeds_vnc_password_limit("123456789"));
        assert!(exceeds_vnc_password_limit("äöüßx"));
    }

    #[test]
    fn ard_credential_validation_counts_utf8_bytes_without_truncating() {
        assert!(ard_credential_error(&"x".repeat(63), &"y".repeat(63)).is_none());
        assert!(
            ard_credential_error(&"x".repeat(64), "secret")
                .unwrap()
                .contains("username is 64 UTF-8 bytes")
        );
        assert!(
            ard_credential_error("user", &"ä".repeat(32))
                .unwrap()
                .contains("password is 64 UTF-8 bytes")
        );
    }

    #[test]
    fn connection_errors_show_authentication_specific_mac_help() {
        let account = connection_error_guidance(
            Some("VNC authentication failed: access denied"),
            AuthenticationMode::MacAccount,
        )
        .unwrap();
        let vnc = connection_error_guidance(
            Some("VNC authentication failed: wrong password"),
            AuthenticationMode::VncPassword,
        )
        .unwrap();

        assert!(account.contains("short account name"));
        assert!(account.contains("Screen Sharing"));
        assert!(vnc.contains("separate VNC password"));
        assert!(vnc.contains("first 8 bytes"));
        assert!(connection_error_guidance(None, AuthenticationMode::MacAccount).is_none());
    }

    #[test]
    fn network_errors_show_actionable_resolution_and_timeout_help() {
        let dns = connection_error_guidance(
            Some("cannot resolve Mac address studio.local"),
            AuthenticationMode::MacAccount,
        )
        .unwrap();
        let timeout = connection_error_guidance(
            Some("cannot connect within 8 seconds"),
            AuthenticationMode::MacAccount,
        )
        .unwrap();

        assert!(dns.contains("IPv4/IPv6"));
        assert!(timeout.contains("TCP port 5900"));
    }

    #[test]
    fn windows_linux_ctrl_maps_to_mac_command_by_default() {
        let modifiers = egui::Modifiers {
            ctrl: true,
            command: true,
            ..Default::default()
        };
        let remote = RemoteModifiers::from_egui(modifiers, true);
        assert!(remote.command);
        assert!(!remote.control);
    }

    #[test]
    fn ctrl_can_be_sent_as_real_mac_control() {
        let modifiers = egui::Modifiers {
            ctrl: true,
            command: true,
            ..Default::default()
        };
        let remote = RemoteModifiers::from_egui(modifiers, false);
        assert!(!remote.command);
        assert!(remote.control);
    }

    #[test]
    fn shortcut_letters_use_x11_keysyms_expected_by_vnc() {
        assert_eq!(shortcut_keysym(Key::C), Some(0x63));
        assert_eq!(shortcut_keysym(Key::V), Some(0x76));
        assert_eq!(keysym(Key::F12), Some(0xffc9));
    }

    #[test]
    fn small_trackpad_deltas_accumulate_into_scroll_steps() {
        let mut remainder = Vec2::ZERO;
        assert_eq!(
            consume_scroll_delta(&mut remainder, egui::vec2(0.0, 5.0)),
            (0, 0)
        );
        assert_eq!(
            consume_scroll_delta(&mut remainder, egui::vec2(0.0, 7.0)),
            (0, 1)
        );
        assert_eq!(remainder, Vec2::ZERO);
    }

    #[test]
    fn large_scroll_bursts_are_bounded_and_preserve_remainder() {
        let mut remainder = Vec2::ZERO;
        assert_eq!(
            consume_scroll_delta(&mut remainder, egui::vec2(240.0, -180.0)),
            (12, -12)
        );
        assert_eq!(remainder, egui::vec2(96.0, -36.0));
        assert_eq!(consume_scroll_delta(&mut remainder, Vec2::ZERO), (8, -3));
        assert_eq!(remainder, Vec2::ZERO);
    }

    #[test]
    fn mouse_release_outside_remote_image_prevents_stuck_drag() {
        assert_eq!(
            pointer_release_outside(Some((40, 50, 1)), false, 0),
            Some((40, 50))
        );
        assert_eq!(pointer_release_outside(Some((40, 50, 1)), true, 0), None);
        assert_eq!(pointer_release_outside(Some((40, 50, 0)), false, 0), None);
        assert_eq!(pointer_release_outside(Some((40, 50, 1)), false, 1), None);
    }

    fn test_app() -> IVncApp {
        IVncApp::from_parts(SavedSettings::default(), None)
    }

    /// A session the Mac confirmed: the attempt's parameters become the confirmed ones.
    fn establish(app: &mut IVncApp, ctx: &egui::Context) {
        app.host = "mac.local".into();
        app.pending_session = Some(app.form_params());
        app.handle_server_event(ctx, connected_event());
    }

    fn connected_event() -> ServerEvent {
        ServerEvent::Connected {
            name: "Synthetic Mac".into(),
            width: 8,
            height: 6,
            authentication: AuthenticationMethod::VncPassword,
        }
    }

    // The reader thread ends an established session with exactly this sequence:
    // Disconnected (from `run`), Error (the read failure) and, once the channel
    // is closed, a final Disconnected.
    fn lose_established_session(app: &mut IVncApp, ctx: &egui::Context, error: &str) {
        app.handle_server_event(ctx, ServerEvent::Disconnected);
        app.handle_server_event(ctx, ServerEvent::Error(error.into()));
        app.handle_server_event(ctx, ServerEvent::Disconnected);
    }

    #[test]
    fn connection_loss_keeps_the_retry_countdown_and_error_visible() {
        let ctx = egui::Context::default();
        let mut app = test_app();
        establish(&mut app, &ctx);
        lose_established_session(&mut app, &ctx, "the Mac closed the connection");

        assert_eq!(app.status, ConnectionStatus::Retrying);
        assert!(app.reconnect_at.is_some());
        assert_eq!(
            app.last_error.as_deref(),
            Some("the Mac closed the connection")
        );
        assert!(
            app.status
                .text(app.reconnect_at)
                .starts_with("Connection lost - retrying in")
        );
    }

    #[test]
    fn credential_failures_are_never_retried_automatically() {
        let ctx = egui::Context::default();
        let mut app = test_app();
        establish(&mut app, &ctx);
        lose_established_session(&mut app, &ctx, "VNC authentication failed: wrong password");

        assert_eq!(app.status, ConnectionStatus::Error);
        assert!(app.reconnect_at.is_none());
    }

    #[test]
    fn credential_failure_during_a_retry_stops_the_retry_loop() {
        let ctx = egui::Context::default();
        let mut app = test_app();
        establish(&mut app, &ctx);
        lose_established_session(&mut app, &ctx, "the Mac closed the connection");
        assert!(app.reconnect_at.is_some());

        // The scheduled attempt starts, then the Mac rejects the changed password.
        app.reconnect_at = None;
        app.handle_server_event(
            &ctx,
            ServerEvent::Error("VNC authentication failed: wrong password".into()),
        );
        app.handle_server_event(&ctx, ServerEvent::Disconnected);

        assert_eq!(app.status, ConnectionStatus::Error);
        assert!(app.reconnect_at.is_none());
    }

    #[test]
    fn network_failures_during_a_retry_keep_retrying() {
        let ctx = egui::Context::default();
        let mut app = test_app();
        establish(&mut app, &ctx);
        lose_established_session(&mut app, &ctx, "the Mac closed the connection");
        app.reconnect_at = None;
        app.handle_server_event(
            &ctx,
            ServerEvent::Error("cannot connect to mac.local:5900 within 8 seconds".into()),
        );
        app.handle_server_event(&ctx, ServerEvent::Disconnected);

        assert_eq!(app.status, ConnectionStatus::Retrying);
        assert!(app.reconnect_at.is_some());
        assert_eq!(app.reconnect_attempt, 2);
    }

    #[test]
    fn a_failed_attempt_after_manual_disconnect_does_not_auto_retry() {
        let ctx = egui::Context::default();
        let mut app = test_app();
        establish(&mut app, &ctx);
        app.disconnect();
        app.handle_server_event(
            &ctx,
            ServerEvent::Error("cannot connect to other.local:5900 within 8 seconds".into()),
        );
        app.handle_server_event(&ctx, ServerEvent::Disconnected);

        assert_eq!(app.status, ConnectionStatus::Error);
        assert!(app.reconnect_at.is_none());
    }

    #[test]
    fn held_keys_are_tracked_and_released_with_the_modifiers() {
        let mut held = Vec::new();
        track_held_key(&mut held, 0xff51, true);
        track_held_key(&mut held, 0xff0d, true);
        track_held_key(&mut held, 0xff51, true);
        assert_eq!(held, [0xff51, 0xff0d]);
        track_held_key(&mut held, 0xff0d, false);
        assert_eq!(held, [0xff51]);

        let commands = release_remote_input(
            RemoteModifiers {
                command: true,
                ..RemoteModifiers::default()
            },
            None,
            &held,
        );
        assert_eq!(
            commands,
            vec![
                ClientCommand::Key {
                    keysym: 0xff51,
                    down: false,
                },
                ClientCommand::Key {
                    keysym: 0xffeb,
                    down: false,
                },
            ]
        );
    }

    #[test]
    fn dropped_sessions_report_a_clear_cause_and_guidance() {
        let guidance = connection_error_guidance(
            Some("Connection to the Mac was lost (the Mac closed the connection)"),
            AuthenticationMode::VncPassword,
        )
        .unwrap();
        assert!(guidance.contains("sleep") && guidance.contains("network"));
    }

    // ---- Correction round 1: tests that drive the real event and transmission path ----
    // They use only in-process state and a scripted loopback server (127.0.0.1) with
    // synthetic data; nothing connects to a real Mac or uses real credentials.

    use crate::rfb::testkit::{ClientMessage, MockServer, Script};

    fn key_event(key: Key, pressed: bool, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        }
    }

    fn input_frame(
        focused: bool,
        modifiers: egui::Modifiers,
        events: Vec<egui::Event>,
    ) -> InputFrame {
        InputFrame {
            focused,
            modifiers,
            events,
        }
    }

    fn shift() -> egui::Modifiers {
        egui::Modifiers {
            shift: true,
            ..Default::default()
        }
    }

    fn start_session(app: &mut IVncApp, ctx: &egui::Context, port: u16, password: &str) {
        app.host = "127.0.0.1".into();
        app.port = port;
        app.password = password.into();
        app.authentication = AuthenticationMode::VncPassword;
        app.connect(ctx);
    }

    fn pump(app: &mut IVncApp, ctx: &egui::Context, done: impl Fn(&IVncApp) -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            app.poll_network(ctx);
            if done(app) {
                return true;
            }
            if Instant::now() > deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn is_connected(app: &IVncApp) -> bool {
        matches!(app.status, ConnectionStatus::Connected(_))
    }

    fn connected_app(ctx: &egui::Context, port: u16) -> IVncApp {
        let mut app = test_app();
        start_session(&mut app, ctx, port, "");
        assert!(pump(&mut app, ctx, is_connected), "session never connected");
        app
    }

    /// Synchronization markers use keysyms in this range; every call of
    /// `settled_input` sends a new one so a later call never mistakes an earlier
    /// marker for its own.
    const MARKER_KEYSYMS: std::ops::Range<u32> = 0x00ff_fe00..0x00ff_ff00;

    fn is_marker(message: &ClientMessage) -> bool {
        matches!(message, ClientMessage::Key { keysym, .. } if MARKER_KEYSYMS.contains(keysym))
    }

    /// Drops the synchronization markers of `settled_input` from a final outcome.
    fn without_marker(input: Vec<ClientMessage>) -> Vec<ClientMessage> {
        input
            .into_iter()
            .filter(|message| !is_marker(message))
            .collect()
    }

    /// Everything the client has transmitted so far. A marker key sent straight
    /// through the session's queue (below the view-only guard, test only) is
    /// delivered after all earlier commands, so once the server sees it nothing
    /// earlier can still be in flight; no sleep, no timing assumption.
    fn settled_input(app: &IVncApp, server: &MockServer) -> Vec<ClientMessage> {
        let sender = app.commands.as_ref().expect("a live session");
        let used = server
            .input_so_far()
            .iter()
            .filter(|m| is_marker(m))
            .count() as u32;
        let keysym = MARKER_KEYSYMS.start + used;
        assert!(sender.send(ClientCommand::Key { keysym, down: true }));
        let marker = key_message(keysym, true);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !server.input_so_far().contains(&marker) {
            assert!(Instant::now() < deadline, "the marker never arrived");
            std::thread::sleep(Duration::from_millis(2));
        }
        without_marker(server.input_so_far())
    }

    fn key_message(keysym: u32, down: bool) -> ClientMessage {
        ClientMessage::Key { keysym, down }
    }

    #[test]
    fn disconnect_releases_held_input_behind_a_writer_backlog_before_the_socket_ends() {
        let ctx = egui::Context::default();
        let server = MockServer::start(vec![Script::Complete]);
        let mut app = connected_app(&ctx, server.port);
        app.apply_input_frame(input_frame(
            true,
            shift(),
            vec![key_event(Key::ArrowLeft, true, shift())],
        ));
        // A burst of queued input between the held keys and the disconnect.
        for index in 0..3000_u32 {
            app.send(ClientCommand::Key {
                keysym: 0x41 + index % 20,
                down: index % 2 == 0,
            });
        }
        app.disconnect();

        let outcome = server.finish().remove(0);
        let input = outcome.input();
        assert_eq!(input.len(), 2 + 3000 + 2, "queued input was lost");
        assert_eq!(
            &input[input.len() - 2..],
            [key_message(0xff51, false), key_message(0xffe1, false)]
        );
        assert!(outcome.peer_closed);
    }

    #[test]
    fn view_only_session_never_sends_input_even_for_releases() {
        let ctx = egui::Context::default();
        let server = MockServer::start(vec![Script::Complete]);
        let mut app = test_app();
        app.view_only = true;
        start_session(&mut app, &ctx, server.port, "");
        assert!(pump(&mut app, &ctx, is_connected));

        app.apply_input_frame(input_frame(
            true,
            shift(),
            vec![key_event(Key::ArrowLeft, true, shift())],
        ));
        app.forward_pointer(3, 3, 1);
        app.apply_input_frame(input_frame(
            true,
            shift(),
            vec![egui::Event::WindowFocused(false)],
        ));
        app.apply_input_frame(input_frame(false, Default::default(), vec![]));
        assert_eq!(
            settled_input(&app, &server),
            [],
            "view-only must send no input at all"
        );
        app.disconnect();

        let outcome = server.finish().remove(0);
        assert_eq!(
            without_marker(outcome.input()),
            [],
            "view-only must send no input at disconnect"
        );
    }

    #[test]
    fn switching_to_view_only_releases_exactly_the_transmitted_input_once() {
        let ctx = egui::Context::default();
        let server = MockServer::start(vec![Script::Complete]);
        let mut app = connected_app(&ctx, server.port);
        app.apply_input_frame(input_frame(
            true,
            shift(),
            vec![key_event(Key::ArrowLeft, true, shift())],
        ));
        app.forward_pointer(10, 10, 1);
        app.set_view_only(true);
        // Everything after the switch must stay silent.
        app.apply_input_frame(input_frame(
            true,
            shift(),
            vec![key_event(Key::ArrowLeft, false, shift())],
        ));
        app.forward_pointer(11, 11, 0);
        app.apply_input_frame(input_frame(
            true,
            shift(),
            vec![egui::Event::WindowFocused(false)],
        ));
        let expected = [
            key_message(0xffe1, true),
            key_message(0xff51, true),
            ClientMessage::Pointer {
                x: 10,
                y: 10,
                buttons: 1,
            },
            ClientMessage::Pointer {
                x: 10,
                y: 10,
                buttons: 0,
            },
            key_message(0xff51, false),
            key_message(0xffe1, false),
        ];
        assert_eq!(settled_input(&app, &server), expected);
        app.disconnect();
        assert_eq!(without_marker(server.finish().remove(0).input()), expected);
    }

    #[test]
    fn error_detail_survives_separate_poll_cycles() {
        let ctx = egui::Context::default();
        let mut app = test_app();
        let (events_tx, events_rx) = std::sync::mpsc::sync_channel(4);
        let (sender, _queue) = crate::rfb::detached_sender();
        app.events = Some(events_rx);
        app.commands = Some(sender);

        app.host = "mac.local".into();
        app.pending_session = Some(app.form_params());
        let _ = events_tx.send(connected_event());
        app.poll_network(&ctx);
        let _ = events_tx.send(ServerEvent::Disconnected);
        app.poll_network(&ctx);
        // However long this test is delayed, the timer must not fire: a started
        // session would resolve a real name (spawn_session also refuses that).
        app.reconnect_at = Some(Instant::now() + Duration::from_secs(3600));
        // The reader publishes the terminal error only after the UI polled once more.
        let _ = events_tx.send(ServerEvent::Error(
            "Connection to the Mac was lost (the Mac closed the connection)".into(),
        ));
        drop(events_tx);
        app.poll_network(&ctx);

        assert_eq!(app.status, ConnectionStatus::Retrying);
        assert!(app.reconnect_at.is_some());
        assert_eq!(
            app.last_error.as_deref(),
            Some("Connection to the Mac was lost (the Mac closed the connection)")
        );
        assert!(app.events.is_none(), "closed channel must be dropped");
    }

    #[test]
    fn immediate_reconnect_after_manual_disconnect_is_independent_of_the_old_session() {
        let ctx = egui::Context::default();
        let first = MockServer::start(vec![Script::Complete]);
        let second = MockServer::start(vec![Script::Complete]);
        let mut app = connected_app(&ctx, first.port);
        app.disconnect();
        start_session(&mut app, &ctx, second.port, "");
        assert!(pump(&mut app, &ctx, is_connected));
        for _ in 0..40 {
            app.poll_network(&ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            is_connected(&app),
            "old session events leaked: {:?}",
            app.status
        );
        assert!(app.last_error.is_none());
        assert!(app.commands.is_some());
        app.send_key(0xff51, true);
        app.disconnect();

        let second = second.finish().remove(0);
        assert_eq!(
            second.input(),
            [key_message(0xff51, true), key_message(0xff51, false)]
        );
        let first = first.finish().remove(0);
        assert!(first.peer_closed);
        assert_eq!(first.input(), []);
    }

    #[test]
    fn automatic_reconnect_never_uses_changed_target_or_credentials() {
        let ctx = egui::Context::default();
        let confirmed = MockServer::start(vec![Script::HangUpAfterInit, Script::Complete]);
        let other = MockServer::start(vec![Script::Complete]);
        let mut app = test_app();
        start_session(&mut app, &ctx, confirmed.port, "synthetic-a");
        assert!(pump(&mut app, &ctx, |app| app.status
            == ConnectionStatus::Retrying));

        // While the countdown runs, the user points the form at another Mac.
        app.port = other.port;
        app.password = "synthetic-b".into();
        app.reconnect_at = Some(Instant::now());
        for _ in 0..60 {
            app.poll_network(&ctx);
            std::thread::sleep(Duration::from_millis(5));
        }

        assert_eq!(
            other.accepted(),
            0,
            "credentials were sent to another target"
        );
        assert_eq!(confirmed.accepted(), 1);
        assert!(app.commands.is_none());
        assert!(app.reconnect_at.is_none());
        assert!(
            app.last_error
                .as_deref()
                .is_some_and(|error| error.contains("settings changed")),
            "{:?}",
            app.last_error
        );
    }

    #[test]
    fn unchanged_target_still_reconnects_automatically() {
        let ctx = egui::Context::default();
        let server = MockServer::start(vec![Script::HangUpAfterInit, Script::Complete]);
        let mut app = test_app();
        start_session(&mut app, &ctx, server.port, "synthetic");
        assert!(pump(&mut app, &ctx, |app| app.status
            == ConnectionStatus::Retrying));
        app.reconnect_at = Some(Instant::now());
        assert!(pump(&mut app, &ctx, is_connected));
        assert_eq!(server.accepted(), 2);
    }

    #[test]
    fn shortcut_letter_release_is_sent_even_after_its_modifier_was_released() {
        let ctx = egui::Context::default();
        let server = MockServer::start(vec![Script::Complete]);
        let mut app = connected_app(&ctx, server.port);
        app.map_ctrl_to_command = false;
        let ctrl = egui::Modifiers {
            ctrl: true,
            ..Default::default()
        };
        app.apply_input_frame(input_frame(true, ctrl, vec![key_event(Key::A, true, ctrl)]));
        // The modifier goes up first, then the letter.
        app.apply_input_frame(input_frame(
            true,
            Default::default(),
            vec![key_event(Key::A, false, Default::default())],
        ));

        assert!(server.wait_for_input(4));
        assert!(
            server
                .input_so_far()
                .contains(&key_message(b'a' as u32, false)),
            "letter stayed down on the Mac: {:?}",
            server.input_so_far()
        );
    }

    #[test]
    fn events_after_focus_loss_in_the_same_frame_are_ignored() {
        let ctx = egui::Context::default();
        let server = MockServer::start(vec![Script::Complete]);
        let mut app = connected_app(&ctx, server.port);
        app.apply_input_frame(input_frame(
            true,
            Default::default(),
            vec![
                key_event(Key::ArrowLeft, true, Default::default()),
                egui::Event::WindowFocused(false),
                key_event(Key::ArrowRight, true, Default::default()),
            ],
        ));
        // Pressed before the blur, released by it, and nothing after it.
        assert_eq!(
            settled_input(&app, &server),
            [key_message(0xff51, true), key_message(0xff51, false)]
        );
        app.disconnect();
    }

    fn first_session_error(port: u16, username: Option<&str>) -> String {
        let session = spawn_session(
            ConnectionOptions {
                host: "127.0.0.1".into(),
                port,
                password: "synthetic".into(),
                username: username.map(str::to_owned),
                color_mode: ColorMode::FullColor,
                performance_mode: PerformanceMode::Auto,
                view_only: false,
                expected_authentication: None,
            },
            || {},
        );
        loop {
            match session.events.recv_timeout(Duration::from_secs(10)) {
                Ok(ServerEvent::Error(text)) => return text,
                Ok(_) => (),
                Err(error) => panic!("no session error: {error:?}"),
            }
        }
    }

    #[test]
    fn explicit_rejections_and_protocol_mismatches_are_not_retried_automatically() {
        for (script, expected) in [
            (Script::RejectWithoutReason, "rejected"),
            (Script::Rfb33UnsupportedType, "unsupported"),
        ] {
            let server = MockServer::start(vec![script]);
            let text = first_session_error(server.port, None);
            assert!(
                text.to_ascii_lowercase().contains(expected),
                "{script:?} produced {text:?}"
            );
            assert!(
                !is_retryable_session_error(&text),
                "{script:?} would be retried: {text:?}"
            );
        }
    }

    #[test]
    fn real_error_texts_get_the_specific_guidance() {
        let server = MockServer::start(vec![Script::Complete]);
        let not_offered = first_session_error(server.port, Some("synthetic-user"));
        let guidance =
            connection_error_guidance(Some(&not_offered), AuthenticationMode::MacAccount).unwrap();
        assert!(
            guidance.contains("not offered"),
            "{not_offered:?} -> {guidance}"
        );

        // A refused port is not a timeout (synthetic text, no real port involved).
        let refused = "cannot connect to mac.example:5900: connection refused (os error 61)";
        let guidance =
            connection_error_guidance(Some(refused), AuthenticationMode::VncPassword).unwrap();
        assert!(
            guidance.contains("rejected the connection"),
            "{refused:?} -> {guidance}"
        );
    }

    #[test]
    fn a_picture_without_a_live_session_is_shown_as_frozen() {
        assert_eq!(display_state(true, true), DisplayState::Live);
        assert_eq!(display_state(true, false), DisplayState::Frozen);
        assert_eq!(display_state(false, false), DisplayState::NoSession);
        assert!(DisplayState::Frozen.label().contains("NOT LIVE"));
    }

    #[test]
    fn a_lost_session_forgets_the_input_it_can_no_longer_release() {
        let ctx = egui::Context::default();
        let mut app = test_app();
        establish(&mut app, &ctx);
        app.remote_modifiers.shift = true;
        app.held_keys.push(0xff51);
        app.last_pointer = Some((4, 4, 1));
        app.handle_server_event(&ctx, ServerEvent::Disconnected);
        assert_eq!(app.remote_modifiers, RemoteModifiers::default());
        assert!(app.held_keys.is_empty());
        assert_eq!(app.last_pointer, None);
    }

    #[test]
    fn cancelling_the_countdown_keeps_the_saved_preference_but_ends_the_retry_chain() {
        let ctx = egui::Context::default();
        let mut app = test_app();
        establish(&mut app, &ctx);
        lose_established_session(&mut app, &ctx, "the Mac closed the connection");
        assert!(app.reconnect_at.is_some());

        app.cancel_retry();

        assert!(app.auto_reconnect, "the saved preference must stay on");
        assert!(app.reconnect_at.is_none());
        assert_eq!(app.status, ConnectionStatus::Disconnected);
        // A later failed attempt must not restart automatic retries.
        app.handle_server_event(
            &ctx,
            ServerEvent::Error("cannot connect to mac.local:5900 within 8 seconds".into()),
        );
        assert_eq!(app.status, ConnectionStatus::Error);
        assert!(app.reconnect_at.is_none());
    }

    #[test]
    fn unticking_automatic_reconnect_still_cancels_the_countdown() {
        let ctx = egui::Context::default();
        let mut app = test_app();
        establish(&mut app, &ctx);
        lose_established_session(&mut app, &ctx, "the Mac closed the connection");
        app.set_auto_reconnect(false);
        assert!(!app.auto_reconnect);
        assert!(app.reconnect_at.is_none());
    }

    #[test]
    fn changed_settings_get_a_specific_hint() {
        let guidance = connection_error_guidance(
            Some("Connection settings changed - press Connect to use the new settings"),
            AuthenticationMode::VncPassword,
        )
        .unwrap();
        assert!(guidance.contains("unchanged connection"));
    }

    // ---- Correction round 2: buttons, scroll, focus, retry guard, login binding ----

    fn pointer_frame(hover: Option<(u16, u16)>, buttons: u8, scroll: Vec2) -> PointerFrame {
        PointerFrame {
            hover,
            hovered: hover.is_some(),
            window_focused: true,
            buttons,
            scroll,
        }
    }

    fn pointer_message(x: u16, y: u16, buttons: u8) -> ClientMessage {
        ClientMessage::Pointer { x, y, buttons }
    }

    #[test]
    fn a_held_button_is_released_after_a_desktop_resize_by_every_ending() {
        for ending in ["view-only", "focus loss", "disconnect"] {
            let ctx = egui::Context::default();
            let server = MockServer::start(vec![Script::Complete]);
            let mut app = connected_app(&ctx, server.port);
            app.apply_pointer_frame(pointer_frame(Some((10, 10)), 1, Vec2::ZERO));
            // The Mac shrinks its desktop below the pointer while the button is held.
            app.handle_server_event(
                &ctx,
                ServerEvent::DesktopSize {
                    width: 6,
                    height: 6,
                },
            );
            match ending {
                "view-only" => app.set_view_only(true),
                "focus loss" => app.apply_input_frame(input_frame(
                    true,
                    Default::default(),
                    vec![egui::Event::WindowFocused(false)],
                )),
                _ => app.disconnect(),
            }
            let input = if ending == "disconnect" {
                server.finish().remove(0).input()
            } else {
                let input = settled_input(&app, &server);
                app.disconnect();
                input
            };
            assert_eq!(
                input,
                [pointer_message(10, 10, 1), pointer_message(5, 5, 0)],
                "the button stayed down on the Mac ({ending})"
            );
        }
    }

    #[test]
    fn scrolling_while_a_button_is_held_does_not_release_it() {
        let ctx = egui::Context::default();
        let server = MockServer::start(vec![Script::Complete]);
        let mut app = connected_app(&ctx, server.port);
        app.apply_pointer_frame(pointer_frame(Some((10, 10)), 1, Vec2::ZERO));
        // 24 px of scrolling are two wheel steps.
        app.apply_pointer_frame(pointer_frame(Some((10, 10)), 1, egui::vec2(0.0, 24.0)));
        app.disconnect();
        assert_eq!(
            server.finish().remove(0).input(),
            [
                pointer_message(10, 10, 1),
                pointer_message(10, 10, 1 | 8),
                pointer_message(10, 10, 1),
                pointer_message(10, 10, 1 | 8),
                pointer_message(10, 10, 1),
                pointer_message(10, 10, 0),
            ]
        );
    }

    #[test]
    fn a_held_button_is_released_once_the_window_lost_focus_and_not_pressed_again() {
        let ctx = egui::Context::default();
        let server = MockServer::start(vec![Script::Complete]);
        let mut app = connected_app(&ctx, server.port);
        app.apply_pointer_frame(pointer_frame(Some((10, 10)), 1, Vec2::ZERO));
        // egui still reports the button as down while the window is unfocused.
        let unfocused = |hover, buttons, scroll| PointerFrame {
            window_focused: false,
            ..pointer_frame(hover, buttons, scroll)
        };
        app.apply_pointer_frame(unfocused(Some((10, 10)), 1, Vec2::ZERO));
        app.apply_pointer_frame(unfocused(Some((10, 10)), 1, Vec2::ZERO));
        app.apply_pointer_frame(unfocused(None, 1, Vec2::ZERO));
        assert_eq!(
            settled_input(&app, &server),
            [pointer_message(10, 10, 1), pointer_message(10, 10, 0)],
            "an unfocused window must release the button once and press nothing again"
        );
        // Hovering and scrolling an unfocused window keep working, without buttons.
        app.apply_pointer_frame(unfocused(Some((11, 11)), 1, egui::vec2(0.0, 12.0)));
        assert_eq!(
            settled_input(&app, &server)[2..],
            [
                pointer_message(11, 11, 0),
                pointer_message(11, 11, 8),
                pointer_message(11, 11, 0)
            ]
        );
        app.disconnect();
    }

    #[test]
    fn releasing_outside_the_display_releases_the_button_once() {
        let ctx = egui::Context::default();
        let server = MockServer::start(vec![Script::Complete]);
        let mut app = connected_app(&ctx, server.port);
        app.apply_pointer_frame(pointer_frame(Some((10, 10)), 1, Vec2::ZERO));
        let outside = PointerFrame {
            hover: None,
            hovered: false,
            window_focused: true,
            buttons: 0,
            scroll: Vec2::ZERO,
        };
        app.apply_pointer_frame(outside);
        assert_eq!(app.last_pointer, Some((10, 10, 0)));
        app.disconnect();
        assert_eq!(
            server.finish().remove(0).input(),
            [pointer_message(10, 10, 1), pointer_message(10, 10, 0)]
        );
    }

    #[test]
    fn view_only_sends_no_pointer_or_scroll_and_never_collects_scroll() {
        let ctx = egui::Context::default();
        let server = MockServer::start(vec![Script::Complete]);
        let mut app = test_app();
        app.view_only = true;
        start_session(&mut app, &ctx, server.port, "");
        assert!(pump(&mut app, &ctx, is_connected));
        for _ in 0..4 {
            app.apply_pointer_frame(pointer_frame(Some((3, 3)), 1, egui::vec2(0.0, 30.0)));
        }
        assert_eq!(settled_input(&app, &server), []);
        assert_eq!(app.scroll_remainder, Vec2::ZERO);

        // Scroll left over from before the switch must not leak into later input.
        app.set_view_only(false);
        app.apply_pointer_frame(pointer_frame(Some((3, 3)), 0, egui::vec2(0.0, 5.0)));
        app.set_view_only(true);
        assert_eq!(app.scroll_remainder, Vec2::ZERO);
        app.set_view_only(false);
        app.apply_pointer_frame(pointer_frame(Some((3, 3)), 0, egui::vec2(0.0, 8.0)));
        assert_eq!(
            settled_input(&app, &server),
            [pointer_message(3, 3, 0)],
            "5 px collected before view-only plus 8 px must not make a wheel step"
        );
        app.disconnect();
    }

    #[test]
    fn an_automatic_attempt_is_cancelled_when_the_form_changes_in_the_same_frame() {
        let ctx = egui::Context::default();
        let server = MockServer::start(vec![Script::HangUpAfterInit, Script::Complete]);
        let other = MockServer::start(vec![Script::Complete]);
        let mut app = test_app();
        start_session(&mut app, &ctx, server.port, "synthetic");
        assert!(pump(&mut app, &ctx, |app| app.status
            == ConnectionStatus::Retrying));

        // The countdown ends and, in the same UI frame, the user edits the form.
        app.reconnect_at = Some(Instant::now());
        app.poll_network(&ctx);
        assert!(
            app.commands.is_some(),
            "the automatic attempt did not start"
        );
        app.port = other.port;
        app.poll_network(&ctx);

        assert!(app.commands.is_none(), "the attempt kept running");
        assert_eq!(app.status, ConnectionStatus::Error);
        assert!(
            app.last_error
                .as_deref()
                .is_some_and(|error| error.contains("settings changed")),
            "{:?}",
            app.last_error
        );
        assert!(!app.auto_retry_armed && app.reconnect_at.is_none());
        assert_eq!(other.accepted(), 0);
    }

    #[test]
    fn a_confirmed_session_ends_quietly_when_the_mac_now_asks_for_another_login_method() {
        let ctx = egui::Context::default();
        // The first connection needs no login; the Mac later demands a password.
        let server = MockServer::start(vec![Script::HangUpAfterInit, Script::Rfb38Offers(&[2])]);
        let mut app = test_app();
        start_session(&mut app, &ctx, server.port, "synthetic");
        assert!(pump(&mut app, &ctx, |app| app.status
            == ConnectionStatus::Retrying));
        app.reconnect_at = Some(Instant::now());
        assert!(pump(&mut app, &ctx, |app| app.status == ConnectionStatus::Error));

        assert!(
            app.last_error
                .as_deref()
                .is_some_and(|error| error.contains("login method changed")),
            "{:?}",
            app.last_error
        );
        // No endless retry: nothing is scheduled and no third connection is made.
        for _ in 0..40 {
            app.poll_network(&ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(app.reconnect_at.is_none() && !app.auto_retry_armed);
        assert_eq!(server.accepted(), 2);
        let outcomes = server.finish();
        assert_eq!(
            outcomes[1].bytes_after_version, 0,
            "a credential-derived answer was sent"
        );
    }

    #[test]
    fn permanent_protocol_errors_are_not_retried_but_transport_errors_are() {
        for permanent in [
            "server sent unrequested encoding 7",
            "unknown server message 9",
            "unsupported ZRLE tile mode 3",
            "ZRLE rectangle contains trailing data",
            "rectangle outside framebuffer",
            "unsafe rectangle count",
            "invalid DesktopSize",
            "login method changed (the Mac now uses VNC password) - press Connect",
        ] {
            assert!(!is_retryable_session_error(permanent), "{permanent}");
        }
        for transient in [
            "Connection to the Mac was lost (the Mac closed the connection)",
            "Connection timed out while waiting for the Mac to answer",
            "cannot connect to mac.example:5900 within 8 seconds: timed out",
            "cannot connect to mac.example:5900: connection refused (os error 61)",
        ] {
            assert!(is_retryable_session_error(transient), "{transient}");
        }
    }

    #[test]
    fn a_session_without_a_picture_yet_is_not_shown_as_idle() {
        assert_eq!(display_state(false, true), DisplayState::Starting);
        assert!(DisplayState::Starting.label().contains("NO PICTURE YET"));
        assert_ne!(
            DisplayState::Starting.label(),
            DisplayState::NoSession.label()
        );
    }

    // ---- Final round: re-enabling automatic reconnect inside the same session ----

    #[test]
    fn re_enabling_automatic_reconnect_in_the_same_session_works_as_shown() {
        let ctx = egui::Context::default();
        let mut app = test_app();
        establish(&mut app, &ctx);
        // No countdown is pending: only the preference is toggled, twice.
        app.set_auto_reconnect(false);
        app.set_auto_reconnect(true);
        assert!(app.auto_reconnect);
        lose_established_session(&mut app, &ctx, "the Mac closed the connection");
        assert_eq!(app.status, ConnectionStatus::Retrying);
        assert!(app.reconnect_at.is_some(), "the shown option had no effect");
    }

    #[test]
    fn a_loss_while_the_option_is_off_ends_the_chain_and_re_enabling_does_not_revive_it() {
        let ctx = egui::Context::default();
        let mut app = test_app();
        establish(&mut app, &ctx);
        app.set_auto_reconnect(false);
        lose_established_session(&mut app, &ctx, "the Mac closed the connection");
        assert!(app.reconnect_at.is_none());

        app.set_auto_reconnect(true);
        // A later failure of something else must not start a retry for that old session.
        app.handle_server_event(
            &ctx,
            ServerEvent::Error("cannot connect to mac.local:5900 within 8 seconds".into()),
        );
        assert!(app.reconnect_at.is_none(), "a stale chain was revived");
        assert!(!app.auto_retry_armed && app.confirmed_session.is_none());
    }

    #[test]
    fn a_cancelled_countdown_is_not_revived_by_re_enabling_the_option() {
        let ctx = egui::Context::default();
        let mut app = test_app();
        establish(&mut app, &ctx);
        lose_established_session(&mut app, &ctx, "the Mac closed the connection");
        assert!(app.reconnect_at.is_some());
        app.set_auto_reconnect(false);
        assert!(app.reconnect_at.is_none());

        app.set_auto_reconnect(true);
        app.handle_server_event(
            &ctx,
            ServerEvent::Error("cannot connect to mac.local:5900 within 8 seconds".into()),
        );
        assert!(app.reconnect_at.is_none(), "a cancelled chain was revived");
        assert!(!app.auto_retry_armed && app.confirmed_session.is_none());
    }

    #[test]
    fn a_rejected_chain_is_not_revived_by_toggling_the_option() {
        let ctx = egui::Context::default();
        let mut app = test_app();
        establish(&mut app, &ctx);
        app.handle_server_event(&ctx, ServerEvent::Disconnected);
        app.handle_server_event(
            &ctx,
            ServerEvent::Error("login method changed (confirmed: A, now offered: B)".into()),
        );
        assert!(app.reconnect_at.is_none() && !app.auto_retry_armed);
        app.set_auto_reconnect(false);
        app.set_auto_reconnect(true);
        app.handle_server_event(
            &ctx,
            ServerEvent::Error("cannot connect to mac.local:5900 within 8 seconds".into()),
        );
        assert!(app.reconnect_at.is_none());
    }

    #[test]
    fn re_enabling_still_requires_the_unchanged_confirmed_session() {
        let ctx = egui::Context::default();
        let mut app = test_app();
        establish(&mut app, &ctx);
        app.set_auto_reconnect(false);
        app.set_auto_reconnect(true);
        lose_established_session(&mut app, &ctx, "the Mac closed the connection");
        assert!(app.reconnect_at.is_some());
        // The binding to the confirmed session is unchanged by the toggle.
        app.port = app.port.wrapping_add(1);
        app.poll_network(&ctx);
        assert!(app.reconnect_at.is_none());
        assert!(
            app.last_error
                .as_deref()
                .is_some_and(|error| error.contains("settings changed"))
        );
    }
}
