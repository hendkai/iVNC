# Security Policy

## Supported Versions

Only the newest published iVNC release receives security updates.

## Reporting a Vulnerability

Report vulnerabilities privately through GitHub Security Advisories:
https://github.com/hendkai/iVNC/security/advisories/new

Do not disclose a vulnerability publicly before a fix is available. Include affected
versions, realistic impact and reproduction information without passwords, screen
contents, clipboard data or other personal information.

## System and Scope

iVNC is a desktop RFB/VNC client for Apple Screen Sharing. The Rust application,
RFB protocol implementation, discovery, authentication, rendering, input,
clipboard, persistence, packaging and update dependencies are security-relevant.

## Threat Model and Trust Boundaries

The VNC server, network, Bonjour records, framebuffer data, cursor data, clipboard
messages, authentication responses and all protocol lengths are untrusted.
Connection profiles are local user input. Mac credentials are highly sensitive.
The project infrastructure, dependency graph and release artifacts are supply-chain
boundaries.

## Security Invariants

- Passwords must never be persisted, logged, copied into diagnostics or uploaded.
- Network-controlled dimensions, lengths, counts and decompression output must be bounded.
- Malformed input must fail closed without panic, memory exhaustion or out-of-bounds access.
- Protocol messages from concurrent input sources must remain serialized.
- View-only mode must send no input and must release active buttons and modifiers when enabled.
- Release builds must use the locked dependency graph and include third-party notices.
- Classic RFB must never be represented as end-to-end encrypted; users must be directed to a trusted LAN or VPN.
- No analytics, telemetry, cloud relay or AI processing may be added without documented privacy, security and regulatory review.

## Reportable Findings and Severity Context

Credential disclosure, memory-safety defects, parser or decompression denial of
service, authentication bypass, unintended remote input, clipboard disclosure,
supply-chain compromise and misleading transport-security behavior are reportable.
Severity depends on realistic reachability from a malicious server or network and
the confidentiality, integrity or availability impact.

## Known Limitations and Compensating Controls

Classic VNC display and input traffic is not end-to-end encrypted. This is a known
protocol limitation, not an accepted exemption from reporting. The UI requires a
trusted LAN or VPN and warns against exposing port 5900 directly to the internet.

The legacy Swift sources are retained for reference and are not part of the current
cross-platform release binary, but security findings in them remain welcome.

## Compliance Context

COMPLIANCE.md records CRA, AI Act and privacy readiness gates. It is not legal
advice or a declaration of conformity.
