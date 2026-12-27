# Changelog

## 0.1.1 (Windows x64, 2026-12-27)

Reliability and security-maintenance release. No change to the license, name,
logo, supported platforms or the remote-access permissions iVNC requests.

### Fixed

- **Disconnect keeps its releases:** Disconnect on an established session is now
  queued behind all pending input, so keys and mouse buttons this client holds down
  on the Mac are released before the connection closes. The session's reader no
  longer closes the socket on its own while a requested disconnect is draining: a
  picture update arriving after the UI dropped its event receiver used to make it
  do exactly that. After its read loop has ended the reader waits up to 10 s for the
  writer, and each write has a 10 s socket timeout; this is no overall time limit, and
  releases that cannot be written, e.g. on a stalled or broken connection, are lost.
  Earlier 0.1.1 candidates could drop the releases under a backlog.
- **Cancel while connecting:** Disconnect during "Connecting" aborts the attempt and
  closes its connection; nothing more is sent afterwards. Previously the attempt
  kept running (up to 20 s per handshake step) and could continue the login. A name
  lookup or a single TCP connect attempt already in progress still finishes in the
  background (nothing is sent afterwards, and no further endpoint is tried).
- **Mouse buttons stay consistent:** a desktop resize no longer forgets a held button
  (it is released later at the clamped position), scrolling during a drag keeps the
  held buttons pressed instead of releasing them, an unfocused window sends no
  button presses and releases a held button once (pointer movement and scrolling
  over the display are still forwarded, as before), and in View only mode no scroll
  is collected or carried over.
- **View only sends nothing:** the client now remembers only input it really sent.
  In View only mode no key, button, scroll or clipboard message and no release is
  sent; switching to View only releases exactly what was transmitted, once.
- **Stuck keys:** held keys are released when the window or the display loses focus
  (egui sends no key-up then), also for shortcut letters whose modifier was let go
  first; events that arrive after a focus loss in the same frame are ignored, and
  a key-up is only sent for a key that was actually pressed.
- **Connection-loss status:** the retry countdown and the concrete error stay
  visible, including when the reader's terminal error reaches the UI in a later
  update than the disconnect event (previously the error could be lost).
- **Safe automatic reconnect:** it resumes only the confirmed session and only
  while host, port, login mode, user name and password in the form are unchanged;
  otherwise it stops with "Connection settings changed" and asks for a new,
  explicit Connect (also when the edit happens in the same UI frame in which the
  attempt started: it is cancelled at the next update). Credentials are never used
  for a different target. It also remembers the login method the Mac confirmed and
  aborts before any credential-derived answer if the Mac offers another one, with
  "login method changed" and no retry. It no
  longer repeats rejected logins, refusals by the Mac, protocol mismatches or
  an explicit refusal whose reason text was unreadable, and it does not start
  after a manual Disconnect. "Cancel automatic retry" ends the current retry chain
  without changing the saved preference. Unticking the option while no countdown is
  pending, and ticking it again in the same session, switches it back on (it used to
  lose the confirmed session); cancelled, rejected or option-off chains are not
  revived by ticking the option again.
- **Clear state and errors:** a lost session forgets input it can no longer release;
  the last picture of an ended session is labelled "NOT LIVE" and a session that has
  not delivered a picture yet "NO PICTURE YET"; a closed
  connection, a stalled login, a refused port and an unavailable login method
  show their own message and hint instead of "unexpected end of file", a
  timeout hint or generic password help.
- **Robustness:** an empty Raw rectangle no longer panics (existing since 0.1.0).
- **RFB 3.3 login rules:** the old-protocol branch now applies the same login-mode
  rules as RFB 3.7+: in Mac-account mode a server that dictates VNC password or no
  security is refused before any answer, and a VNC password login without a
  password is not answered (existing since 0.1.0; the answer was a DES response to
  the server's challenge, not the plain password).
- **Retry classification:** decoder and protocol violations (unrequested encoding,
  unknown message, ZRLE/Hextile errors, out-of-bounds rectangles) are no longer
  retried automatically.
- **Test isolation:** unit tests start sessions only against a loopback IP literal on
  a port number registered by their own scripted test server; a name, a LAN address
  or an unregistered port aborts the test before a socket is opened. The registry
  holds port numbers per test thread and is not released when a server ends. Absence
  checks use an ordered marker instead of sleeping.

### Security and dependencies

- `url` 2.5.8 to 2.5.9 (RUSTSEC-2026-0592), `rustix` 1.1.4 to 1.1.6
  (RUSTSEC-2026-0486).
- Yanked releases replaced: `clipboard-win` 5.4.1 to 5.5.0, `pin-project-lite`
  0.2.17 to 0.2.19, `serde`/`serde_core`/`serde_derive` 1.0.229 to 1.0.230
  (plus `form_urlencoded` 1.2.2 to 1.2.3 as `url` requires). Patch/minor updates
  only; the audit remains `cargo audit --deny warnings`. Re-resolving also moved
  four existing dependency edges (`errno`, `rustix`, `winapi-util` to
  `windows-sys` 0.52.0 and `socket2` to `windows-sys` 0.60.2); both versions were
  already in the lock file, no package was added or removed.
- Code updated for the `clippy::chunks_exact_to_as_chunks` lint of current stable
  Clippy so `cargo clippy -- -D warnings` passes. `rust-version = "1.92"` is the
  highest minimum declared by the locked dependencies (`eframe`/`egui` 0.35); it was
  taken from their metadata, the build itself was verified with the current stable
  toolchain only.
- `THIRD_PARTY_NOTICES.md` regenerated.
- CI now checks each Unix package script with its own interpreter (`bash -n` for
  the packager, `sh -n` for the Linux scripts); before, only the first file was
  checked.

### Known limits

- Not yet exercised against a real Mac; the interoperability items in
  `RELEASE_CHECKLIST.md` remain open.
- macOS packages from CI are ad-hoc signed, not notarized.
- Classic RFB traffic is not end-to-end encrypted; use a trusted LAN or VPN.
- An RFB 3.7 server that offers "None" security may not send a security result;
  iVNC always waits for one (existing behavior, untested against such servers).
- The Linux launcher written by `install.sh` does not quote its `Exec` path, so a
  home directory containing spaces is not supported.
- After the connection is established, silence from a reachable but unresponsive
  server is not detected beyond TCP keepalive.
- Cancelling a connection attempt cannot interrupt a running name lookup or a TCP
  connect that is already in progress; the attempt ends quietly afterwards.
- The "login method changed" check compares the method class (none, VNC password,
  Mac account); it does not prove the identity of the server.
- In VNC-password mode a server that offers no authentication is still accepted
  (as in v0.1.0); the connected status shows the method actually used.
- When the retry countdown ends in the same UI frame in which the form is edited or
  the retry is cancelled, the countdown wins: the attempt starts against the
  previously confirmed Mac (one login attempt may reach it) and is cancelled at the
  next UI update.
- Retry classification is based on error texts and is best effort.
- Disconnect has no overall time limit (see above).
- Egui glue (hover, focus, widgets) is covered by synthetic input-frame tests, not
  by a running window.
- The GitHub release job does not wait for the separate security workflow; the
  release checklist requires a green audit and a green four-target matrix on the
  exact tagged commit before tagging.
