# iVNC

iVNC is a native, GPU-accelerated VNC viewer for controlling a Mac through the
VNC compatibility mode built into Apple Screen Sharing. The primary desktop app
is written in Rust and targets **Windows, Linux and macOS** from one codebase.

## License

iVNC is free for personal and other noncommercial use under the
[PolyForm Noncommercial License 1.0.0](https://polyformproject.org/licenses/noncommercial/1.0.0).
Business, professional, revenue-related, client, and internal company use requires
a separate paid commercial license. See [`LICENSE.md`](LICENSE.md). This is a
source-available dual-license model, not an OSI open-source license.

Engineering and release gates for the EU Cyber Resilience Act, AI Act and privacy
are documented in [`COMPLIANCE.md`](COMPLIANCE.md); the record of AI-assisted
development is in [`docs/compliance/AI_CONTRIBUTION.md`](https://github.com/hendkai/iVNC/blob/main/docs/compliance/AI_CONTRIBUTION.md); release
changes are listed in [`CHANGELOG.md`](https://github.com/hendkai/iVNC/blob/main/CHANGELOG.md). This is readiness documentation,
not legal advice or a declaration of conformity.

## Configure the Mac to control

On the target Mac open:

1. **System Settings > General > Sharing > Screen Sharing**.
2. Open **Computer Settings** (or the information button).
3. Enable **VNC viewers may control screen with password** and choose a password.
4. Connect to the Mac's hostname or IP on port `5900`.

iVNC supports both Apple's ARD account authentication (RFB security type 30)
with a Mac username/login password and the classic VNC compatibility password.
Choose the matching mode in the connection panel. Classic VNC authentication
has no username field and uses only the separately configured VNC password.
That legacy method uses at most the first eight password bytes; the UI warns when
the entered value exceeds the protocol limit. Passwords can be revealed temporarily
for verification, and Enter submits the completed connection form.
The selected mode decides what iVNC answers: in Mac-account mode only account
authentication is accepted (a server that asks for anything else is refused before
any answer is sent); in VNC-password mode a server that offers no authentication at
all is still accepted, as in v0.1.0, so this mode does not guarantee that a password
was checked (the connected status names the method that was actually used).
Apple ARD account fields are limited to 63 UTF-8 bytes each. iVNC validates this
before connecting and rejects an overlong username or password instead of silently
truncating credentials and causing a misleading authentication failure.
After connection, the status line shows the authentication method actually
negotiated with the Mac. Authentication, DNS, timeout and refused-connection
errors show mode-specific setup guidance directly in the connection card.
IPv4 and IPv6 endpoints share a bounded eight-second
connection window so unreachable hosts do not leave the UI hanging indefinitely
(name resolution happens before that window and cannot be interrupted).
Macs advertising Apple Screen Sharing are discovered in the background through
Bonjour/DNS-SD (`_rfb._tcp`) and can be selected directly from the connection card;
manual host/IP entry remains available for routed networks and VPNs.
For multi-homed Macs the selection is deterministic and prefers usable private
IPv4, then routable IPv4/IPv6 and the Bonjour hostname before scoped link-local
fallbacks; loopback, unspecified, multicast and documentation addresses are ignored.
The Mac address, port, username and display/input preferences are remembered
between launches. Passwords stay in memory only and are never saved to disk.
After a previously successful session, optional automatic reconnect uses bounded
exponential backoff while retaining the password only for the current process.
Its live countdown cannot be overwritten by the following disconnect event and
keeps the last concrete error plus the matching troubleshooting hint visible, even
when the terminal error is delivered in a later UI update.
Automatic reconnect resumes only the session the Mac confirmed, with exactly its
host, port, login mode, user name and password; if any of these is edited while
the countdown runs, the retry is cancelled and a new explicit Connect is required,
so credentials are never sent to a different target. When the countdown ends in the
same UI frame in which the form is edited or the retry is cancelled, the countdown is
processed first: the attempt starts against the previously confirmed Mac and is
cancelled at the next UI update. It never targets the newly entered settings, but
the Mac may already have received that one login attempt. The login method the Mac confirmed is part
of that session: if the Mac now offers a different one, the attempt ends before
any credential-derived answer is sent. Rejected logins, refusals by the Mac,
protocol mismatches and protocol violations are not retried automatically; only
transport failures (lost or refused connection, timeout, name not resolving yet) are.
The user can reconnect immediately or cancel the pending attempt ("Cancel
automatic retry" ends only the current retry chain and keeps the saved setting);
unticking automatic reconnect also cancels an already scheduled countdown. Without a
pending countdown, unticking and ticking the option again in the same connected
session simply switches it back on; a retry chain that was cancelled, rejected or
ended while the option was off is not revived by ticking the option again.
TCP keepalive detects silently broken Wi-Fi/VPN paths so they can enter the same
reconnect flow instead of remaining indefinitely half-open.
Use either mode only on a trusted LAN or through a VPN/SSH tunnel because the
classic RFB framebuffer session is not end-to-end encrypted.

## Run the cross-platform viewer

Install a current stable Rust toolchain, then run:

```text
cargo run --release
```

Windows uses Direct3D 12/Vulkan through WGPU. Linux uses Vulkan with Wayland or
X11. macOS uses Metal. The same binary source supports all three systems.

### Packaged releases

The cross-platform CI produces runnable artifacts for every supported host and
both current Mac architectures:

- Windows: unzip `ivnc-*-windows-*.zip` and start `ivnc.exe`.
- Linux: extract `ivnc-*-linux-*.tar.gz`, then run `./ivnc`, or run `./install.sh`
  to add iVNC to the current user's application menu. `./uninstall.sh` removes it.
- macOS: unzip `ivnc-*-macos-*.zip` and open `iVNC.app`. CI builds are ad-hoc
  signed for Apple Silicon and Intel separately; public distribution still
  requires an Apple Developer ID and notarization.

To create a package locally after installing Rust:

```text
# Windows PowerShell
./scripts/package-windows.ps1

# Linux or macOS
bash scripts/package-unix.sh
```

Packages include the executable, README, security/compliance guidance, release
checklist, dual-license notice and generated notices for all locked third-party
dependencies. Generated files are written below `dist/`.
Regenerate `THIRD_PARTY_NOTICES.md` after dependency changes with
`./scripts/generate-third-party-notices.ps1`; CI rejects a stale notice file.

CI runs formatting, tests and warning-free Clippy on Windows, Linux, Apple
Silicon macOS and Intel macOS. Version `v0.1.1` is a Windows x64 release. Its executable, ZIP and SHA-256
checksums come from the verified Windows build on `main`. The release tag
is excluded from automatic multi-platform publishing. Other version tags
still use the four-package workflow with version and checksum checks.

Useful verification commands:

```text
cargo fmt --all -- --check
cargo check
cargo test
cargo clippy --all-targets -- -D warnings
```

Linux build hosts may need the standard Wayland/X11 development packages (for
example `libwayland-dev`, `libxkbcommon-dev`, `libx11-dev` and Vulkan loader
packages, with names varying by distribution).

## Implemented desktop path

- Correct RFB 3.3, 3.7 and 3.8 negotiation, including version-specific failure reasons.
- No-auth and classic VNC DES challenge/response used by Apple compatibility mode.
- Apple Remote Desktop account authentication (security type 30) with
  Diffie-Hellman key exchange and encrypted username/password credentials.
- Shared sessions, 32-bit true-color pixel format and TCP `NODELAY`.
- Selectable full-color or bandwidth-saving 16-bit RGB565 wire format; both
  render through the same full RGBA GPU texture path.
- ZRLE, Hextile, Raw, CopyRect and DesktopSize framebuffer encodings.
- Persistent ZRLE zlib stream across rectangles with strict expansion limits.
- ZRLE raw, solid, packed-palette, plain-RLE and palette-RLE tiles.
- Bounds-checked Hextile solid, foreground and individually colored subrect tiles.
- RichCursor and PointerPos pseudo-encodings with a separate GPU cursor texture.
- Cursor motion never invalidates or uploads the desktop framebuffer.
- Up to 64 overlap-aware dirty regions per update instead of one large bounding upload.
- Live FPS, receive bandwidth, changed-pixel throughput, average and P95 CPU
  decode/network-wait time, render-queue and texture/GPU-submission telemetry
  with socket time excluded from adaptive CPU decisions.
- One-click privacy-safe diagnostics export for real-Mac tuning; it includes the
  active performance measurements but never the host, Mac username or password.
- Session-critical color and encoding controls are locked while connected, so
  the UI and copied diagnostics always describe the modes actually in use.
- Adaptive encoding priority switches between ZRLE compression and Hextile latency
  using decode cost and render-queue pressure with anti-flapping hysteresis; manual
  compression and lowest-latency modes are also available.
- Apple-inspired dark interface with connection, image-quality and live
  performance cards plus a centered remote-display workspace.
- Branded native window/taskbar icon, macOS `.icns` bundle resources and a Linux
  desktop launcher in packaged builds. The Windows executable contains a dedicated
  nine-size icon resource (16 through 256 pixels) plus Explorer product metadata;
  CI extracts and verifies these resources from the built `.exe`.
- Persistent non-secret connection preferences and one-click reconnect; passwords
  are explicitly excluded from serialized settings.
- Bounded render queue: stale updates are coalesced into a fresh full-frame snapshot
  instead of growing memory or latency without limit.
- All dirty regions from one server framebuffer update share one render-queue slot,
  preventing multi-rectangle updates from creating artificial queue pressure.
- A first or resized framebuffer update may contain any partial rectangle: the
  backing GPU texture is still created at the complete remote desktop size.
- DesktopSize changes are delivered separately and trigger a fresh full request,
  avoiding an unnecessary black full-frame snapshot and upload during a resize.
- Frame snapshots carry upload-ready color pixels, avoiding a second full-region
  allocation and RGBA conversion pass on the UI thread before every GPU upload.
- Event-driven UI wakeups deliver network frames immediately without busy polling.
- Overlap-safe CopyRect without cloning the framebuffer.
- Bulk Raw, RGB565, ZRLE raw-tile and cursor pixel conversion; full-color Raw
  frames are read directly into the framebuffer without an intermediate row copy.
- Fit-to-window, pixel-accurate 100%, and adjustable 25-200% zoom with a
  scrollable oversized-desktop viewport and exact pointer/cursor mapping.
- Pointer hover, left/middle/right buttons, wheel and horizontal scrolling.
- Enabling view-only mode first releases every active mouse button and macOS
  modifier in order, preventing a drag, Command, Option, Control or Shift key
  from remaining stuck on the remote Mac.
- Pure pointer motion is coalesced to the newest position before socket writes,
  while click transitions and all keyboard/scroll/clipboard commands remain ordered.
- Every outbound RFB message shares one message-level socket lock, preventing
  framebuffer requests and concurrent input/clipboard writes from interleaving bytes.
- High-resolution wheel/trackpad deltas accumulate without being lost (not while
  View only is on); releasing a drag outside the remote image sends a mouse-up event.
  Scrolling during a drag keeps the held buttons pressed, and a desktop resize
  keeps their state, so the release still reaches the Mac.
- Fullscreen control is available directly in the remote-display toolbar.
- Keys, buttons and modifiers this client holds down on the Mac are released when the
  window or display loses focus, when View only is enabled and on Disconnect. Only
  input that was really transmitted is released; in View only mode nothing is sent
  at all. Focus policy: keyboard input is sent only while the display has keyboard
  focus and the window is active. An unfocused window sends no mouse button
  presses (a held button is released once); pointer movement and scrolling over the
  display are still forwarded, as before. A shortcut letter is released even if its
  modifier was let go first.
- Disconnect on an established session is queued behind pending input. The session
  does not close the socket on its own while that disconnect is draining, even if
  the Mac keeps sending pictures; after its read loop has ended it waits up to
  10 seconds for the writer, and every single write has a 10 second timeout. This is
  not an overall time limit: with a slowly draining backlog the teardown can take
  longer, and on a stalled or already broken connection releases that could not be
  written are lost (the Mac then ends them when it notices the dead connection).
- Disconnect during "Connecting" cancels the attempt and closes its connection
  instead of continuing the login (a running name lookup or a single TCP connect
  attempt finishes in the background, but nothing is sent afterwards). A picture
  without a live session is labelled as the last frame of an ended session.
- Navigation/function keys and Unicode text input.
- A dedicated Send Keys menu transmits locally intercepted macOS chords for Lock,
  Spotlight, app switching and Force Quit with ordered modifier release.
- Correct macOS Command, Control, Option and Shift handling; Windows/Linux Ctrl
  maps to Mac Command by default and can be switched to real Control.
- Bidirectional clipboard synchronization using RFB ClientCutText/ServerCutText,
  with ordered Mac paste shortcuts, a 16 MiB safety limit and UTF-8/Latin-1 compatibility.
- Bounds and allocation limits for untrusted server dimensions and messages.

The Windows build, WGPU startup smoke test and Rust unit tests are executable in
this repository. Network interoperability still needs a reachable Mac with VNC
compatibility mode enabled.

## Repository layout

- `src/`: primary Windows/Linux/macOS Rust application.
- `src/rfb/`: portable RFB transport, authentication and framebuffer logic.
- `Sources/`: native Swift/SwiftUI Apple frontend developed before the target was
  expanded; it includes Metal, ZRLE, Hextile, Bonjour and Keychain work.
- `Tests/`: Xcode tests for the Apple frontend.

## Performance roadmap

For a repeatable local 4K measurement of the Full-Color Raw decode-to-upload
pipeline, use:

```shell
cargo test --release benchmark_4k_raw_pipeline -- --ignored --nocapture
```

It reports Raw decode, framebuffer snapshot and combined throughput separately.
The release CI runs the same measurement on Windows, Linux, Intel macOS and Apple
Silicon macOS so platform-specific regressions remain visible in build logs. Timing
is deliberately not a pass/fail gate because hosted-runner performance varies;
allocation bounds, dirty-region behavior and queue backpressure are deterministic
unit-test gates instead.

The final release qualification matrix is documented in
[`RELEASE_CHECKLIST.md`](RELEASE_CHECKLIST.md).

1. Run repeatable latency and throughput measurements against real Macs on LAN and WAN.
2. Add GPU completion timing and percentile telemetry where the active WGPU backend supports it.
3. Produce Developer-ID-notarized macOS and native Linux/Windows installer releases.
