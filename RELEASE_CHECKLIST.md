# iVNC release qualification

Complete this checklist for every public release. Automated protocol tests are
necessary but do not replace interoperability checks with Apple's current Screen
Sharing server.

## Release identity and legal

- [x] Identify Hendrik (`@hendkai`) as licensor in `LICENSE.md` and the macOS
  `Info.plist`.
- [ ] Confirm the release version in `Cargo.toml` and use the matching `vX.Y.Z` tag.
- [ ] Regenerate `THIRD_PARTY_NOTICES.md`; CI must report no diff.
- [ ] Confirm noncommercial use is free and commercial use requires a separate
  written paid license in both `README.md` and `LICENSE.md`.

## Automated platform matrix

- [ ] Windows x64: format, tests, Clippy, release build, 4K benchmark and package.
- [ ] Linux x64: format, tests, Clippy, release build, 4K benchmark and package.
- [ ] macOS Apple Silicon: format, tests, Clippy, release build, benchmark and app bundle.
- [ ] macOS Intel: format, tests, Clippy, release build, benchmark and app bundle.
- [ ] Download every CI artifact and verify it contains the executable, README,
  dual license and third-party notices.

## Real-Mac interoperability

Record Mac model, macOS version, client OS, network type and results in the release
notes. Exercise at least one Apple Silicon Mac and, when supported, one Intel Mac.

- [ ] Discover the Mac through Bonjour and connect by `.local`, IPv4 and IPv6 where available.
- [ ] Authenticate with a Mac account (Apple Remote Desktop security type 30).
- [ ] Authenticate with the separate classic VNC compatibility password.
- [ ] Verify full-color and RGB565 sessions with Raw, Hextile and ZRLE updates.
- [ ] Verify dynamic resolution changes, full-screen, Fit, 100% and custom zoom.
- [ ] Verify cursor shape/position, left/middle/right click, drag and both scroll axes.
- [ ] Verify Command, Option, Control, Shift, function/navigation keys, Unicode text
  and every item in the Send Keys menu.
- [ ] Verify clipboard synchronization in both directions and view-only input release.
- [ ] Interrupt Wi-Fi, restore it and verify reconnect, countdown and cancellation.
- [ ] Confirm authentication failures and network failures show actionable guidance.

## Performance and endurance

- [ ] Capture the 4K Raw benchmark for every build architecture.
- [ ] On a wired LAN, record displayed FPS, bandwidth, CPU decode average/P95,
  network average/P95, render queue, GPU submit time and dropped updates.
- [ ] Repeat on Wi-Fi and through the supported VPN/WAN path; verify Auto changes
  encoding strategy under load without disconnecting.
- [ ] Run a continuous two-hour interactive session and verify bounded memory,
  responsive input, clipboard stability and no stuck keys/buttons.
- [ ] Confirm port 5900 is not exposed directly to the internet; use a trusted LAN
  or VPN because classic RFB display/input traffic is not end-to-end encrypted.

## Publication

- [ ] Create and push the repository only after all required checks above pass.
- [ ] Before tagging: the four-target CI matrix and the separate `security` workflow
  (`cargo audit --deny warnings`) are both green for the exact commit to be tagged;
  the release job itself does not wait for the security workflow.
- [ ] An independent review of that exact commit is complete and its findings are resolved.
- [ ] Push the signed-off version tag and let CI create all four artifacts and SHA-256 sums.
- [ ] Verify the GitHub Release downloads, checksums and generated notes before announcing it.
- [ ] For a production macOS release, sign with Developer ID and notarize; ad-hoc
  signing in CI is intended only for test artifacts.
