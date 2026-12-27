# AI contribution record

| Field | Value |
|---|---|
| Product / repository | iVNC, https://github.com/hendkai/iVNC |
| Version covered | 0.1.1 for Windows x64 |
| Record date | 2026-12-27 |
| Responsible role | Maintainer / licensor (Hendrik, `@hendkai`) |
| Status | The maintainer approved the Windows x64 release. Independent human code review and live Mac interoperability testing remain unverified. |
| Next reassessment | 2027-06-12, or earlier on any trigger listed below |

AI-assisted tools were used during development of this software. This record
states what is known; it is not legal advice or a declaration of conformity.

## Release preparation on 2026-12-27

OpenAI Codex compared the local development tree with the public branch,
reviewed test results and prepared the Windows-only release workflow and
documentation. Application code and dependency versions are unchanged
from `45c281f`. The review notes below refer to the development candidates.

## AI contribution to development

| Service / model | Purpose | Area | Contribution type | Evidence |
|---|---|---|---|---|
| Claude Sonnet 5.5 (`claude-sonnet-5-5`, Anthropic) in a coding-agent session | Release preparation for 0.1.1 | `src/app.rs`, `src/rfb/session.rs`, `Cargo.toml`/`Cargo.lock`, `THIRD_PARTY_NOTICES.md`, documentation | Analysis, implementation and test drafts | The 0.1.1 release-candidate commits and their regression tests |
| Claude Sonnet 5.5 (same model, correction round 1) | Fixing the four blocking findings of the independent review of the first candidate, plus related findings | `src/app.rs`, `src/rfb/session.rs`, test server `src/rfb/testkit.rs`, `CHANGELOG.md`, documentation, one CI step | Implementation and test drafts | The follow-up commit on the same branch |
| Claude Sonnet 5.5 (same model, correction round 2) | Fixing the blocking findings of the second independent review: disconnect ordering, mouse-button state, login-method binding, test isolation | `src/app.rs`, `src/rfb/session.rs`, test server `src/rfb/testkit.rs`, `CHANGELOG.md`, documentation | Implementation and test drafts | A second follow-up commit on the same branch |
| Claude Sonnet 5.5 (same model, final round) | Documentation limited to the tested guarantees and a fix for re-enabling automatic reconnect inside one session | `src/app.rs` (small), `README.md`, `CHANGELOG.md`, this record | Implementation, test and text drafts | The release commit of this repository |
| GPT-6.3 Astra (OpenAI route `openai-codex`) | Independent static reviews (read-only, no code executed): the first candidate, the first correction and the second correction | Whole 0.1.1 diff | Review | Review reports kept outside this repository; the first two ended in NO-GO, the third in a conditional GO for the code (subject to CI and audit); the final documentation and fix round is reviewed separately |
| Earlier iVNC code (0.1.0) | Not recorded in this repository | Whole code base | Unknown | None; the 0.1.0 provenance is an open item |

No exact AI/human authorship share is claimed. Prompts and session logs are not
part of this repository.

## Verification actually performed for 0.1.1

- Automated local checks: `cargo fmt --check`, Clippy with `-D warnings`,
  locked tests, RustSec audit with `--deny warnings`, locked release build and
  package-content checks.
- Each client fix has a regression test that failed before and passes after the fix;
  the new tests use only in-process state and a scripted loopback server with
  synthetic data (no real Mac, credentials or screen content).
- Not yet done: independent review of the corrected candidate, human code review
  of the diff, and testing against a real Mac (see `RELEASE_CHECKLIST.md`, still open).
- Earlier candidates were found not releasable by the independent review (blocking
  findings, addressed in correction rounds 1 and 2). A later static review
  recommended GO for the code under reservation of the four-target CI and the strict
  audit. That is an automated review, not a human code review; this record claims
  neither human approval nor real-Mac interoperability.

## AI in the shipped product

- Does an AI system or AI function remain in the product at run time? **No.** The
  dependency graph (`Cargo.lock`) contains no inference or model runtime and the
  application sends no data to any AI service. This is separate from the
  AI-assisted writing of the source code, which is recorded above.
- Role: development-tool user only; iVNC is deterministic desktop software.

## EU AI Act check (Regulation (EU) 2024/1689)

| Question | Result | Basis |
|---|---|---|
| Product or its use in AI Act scope? | No (not an AI system on current evidence) | No model, inference or learned behavior in the product |
| Direct AI interaction with people? | No | Same |
| Synthetic content / deepfakes? | No | Remote framebuffer pixels are decoded, converted and scaled for display; nothing is generated or inferred |
| Emotion recognition / biometric categorisation? | No | Not implemented |
| High-risk or prohibited use? | No | Not implemented |
| Visible or machine-readable AI marking needed? | Not applicable | No AI output is produced |

Using a coding assistant to write source code does not by itself create an
Article 50 labelling duty; this record is the voluntary development provenance note.

## Official sources checked

| Source | Status | Retrieved |
|---|---|---|
| https://digital-strategy.ec.europa.eu/en/policies/regulatory-framework-ai | Commission overview page | 2026-12-12 |
| https://digital-strategy.ec.europa.eu/en/policies/cra-reporting | Commission page, last updated 2026-11-23: CRA Article 14 reporting applies from 2026-09-11 | 2026-12-12 |
| https://eur-lex.europa.eu/eli/reg/2024/1689/oj and https://eur-lex.europa.eu/eli/reg/2024/2847/oj | Primary law, not re-read in full for this record | not re-read |

## Open items

- 0.1.0 AI provenance is unrecorded.
- Real-Mac interoperability, Developer-ID signing/notarization and CRA technical
  documentation remain open (`RELEASE_CHECKLIST.md`, `COMPLIANCE.md`).

## Reassessment triggers

Any new release or major feature, a new model/provider/data flow, any AI
function added to the product, a change of target market or role, a security,
privacy or transparency incident, or new EU law, guidance or standards.
