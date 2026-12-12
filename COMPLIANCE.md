# iVNC compliance and product-security readiness

This document records engineering controls and release gates. It is not legal
advice or a declaration of conformity. The distributor must obtain qualified
legal review before placing a commercial release on the EU market.

## Product classification

iVNC is a desktop VNC client distributed as source code and executable software.
It connects to Apple Screen Sharing over a user-selected network endpoint and
processes remote framebuffer, cursor, clipboard and input data.

The current product contains no machine-learning model, inference engine,
automated prediction, recommendation or decision system. On that current evidence,
it is conventional deterministic software rather than an AI system. Any future AI
feature or AI-powered dependency requires a new documented AI Act scope and risk
assessment before merge or release.

## EU Cyber Resilience Act readiness

Regulation (EU) 2024/2847 is treated as a release requirement for commercial EU
distribution of this product with digital elements. This repository does not claim
that the current development build has completed conformity assessment or CE
marking.

Current engineering controls include:

- bounded parsing for framebuffer dimensions, rectangle counts, server strings,
  clipboard data, cursor data, ZRLE compressed/decompressed data and run lengths;
- explicit authentication-mode selection and encrypted Apple Remote Desktop
  credential exchange where the server offers that mechanism;
- passwords retained only in process memory and excluded from persistent settings
  and copied diagnostics;
- connection and handshake timeouts, serialized protocol writes, bounded render
  queues and controlled reconnect behavior;
- locked dependencies, warning-free Clippy, protocol tests, third-party license
  inventory, automated RustSec audits, Dependabot updates and a four-platform
  CI/release matrix;
- a clear warning that classic RFB display/input traffic is not end-to-end encrypted
  and that users must use a trusted LAN or VPN rather than exposing port 5900.

Before commercial EU release, the manufacturer must complete and retain at least:

- a documented product-specific cybersecurity risk assessment and technical file;
- the applicable CRA product classification and conformity-assessment route;
- a software bill of materials and vulnerability-monitoring process covering direct
  and transitive dependencies;
- coordinated vulnerability disclosure, security-contact and supported-version policy;
- security-update procedures and a declared support period;
- secure-by-default review, user security instructions and vulnerability remediation evidence;
- the applicable EU declaration of conformity, CE-marking and market information;
- an operational CRA Article 14 incident/vulnerability reporting process.

CRA Article 14 reporting obligations apply from 11 September 2026. The European
Commission states that actively exploited vulnerabilities and severe security
incidents require an early warning within 24 hours and a fuller notification within
72 hours through the Single Reporting Platform. The CRA's main provisions apply
from 11 December 2027. These dates and the then-current official guidance must be
rechecked for every release.

## AI-assisted development record

AI tools were used while developing this software. The known contribution, the
verification actually performed and the open items are recorded per release in
`docs/compliance/AI_CONTRIBUTION.md`. That record does not claim human review
that has not taken place.

## EU AI Act gate

Regulation (EU) 2024/1689 is tracked even though the current iVNC product does not
contain an AI system. No release may add model inference, biometric processing,
emotion recognition, AI-generated content, automated risk scoring or autonomous
decision functionality without first documenting:

- whether the feature meets the current legal definition of an AI system;
- the provider/deployer role, intended purpose and prohibited-practice review;
- risk classification, transparency and human-oversight obligations;
- data governance, logging, accuracy, robustness and cybersecurity requirements;
- required technical documentation, user information and post-market monitoring.

## Privacy and data handling

iVNC does not require an account with the iVNC project and currently includes no
analytics, advertising, telemetry upload or cloud relay. Connection settings are
stored locally; passwords are not persisted. Screen contents, keystrokes and
clipboard data flow directly between the client and the selected VNC server.

Future telemetry, crash upload, cloud discovery, relay or licensing services require
a separate data-flow inventory, lawful-basis and transparency review, retention and
deletion rules, processor/subprocessor review and appropriate user controls before
release.

## Release evidence

`RELEASE_CHECKLIST.md` is the operational acceptance record. A public tag or paid
commercial build must not be described as CRA-conformant, AI-Act-compliant or
production-certified unless the required legal and conformity evidence exists.

Official references:

- Cyber Resilience Act summary: https://digital-strategy.ec.europa.eu/en/policies/cra-summary
- CRA reporting obligations: https://digital-strategy.ec.europa.eu/en/policies/cra-reporting
- Regulation (EU) 2024/2847: https://eur-lex.europa.eu/eli/reg/2024/2847/oj
- EU AI Act overview: https://digital-strategy.ec.europa.eu/en/policies/regulatory-framework-ai
- Regulation (EU) 2024/1689: https://eur-lex.europa.eu/eli/reg/2024/1689/oj
