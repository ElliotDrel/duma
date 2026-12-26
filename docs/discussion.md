# Product discussions

D1 through D3 were decided on December 23, 2026. Elliot confirmed the direction for D4 through D34 on December 25, 2026. The original 34 topics and five [Phase 1 follow-ups](#phase-1-follow-ups) have direction. See [Milestone 1](#milestone-1) and [Milestone 2](#milestone-2). D6 and D25 need a separate privacy discussion. Public release timing under D8 is still open. Elliot agreed the gaps deserve action. Use [the vision](vision.md) and the decisions below for current scope. The implementation work lives in the linked issues. [Audit evidence](audit-2026-12-21.md) is a dated baseline.

The December 21 audit introduced new gap IDs G1–G21. The December 10 audit used the same numbers for different findings. Include the audit date when citing a gap. D1–D34 identify discussions. For existing behaviors the question is what must survive a change.

## Direction and gaps

**D1 · Cloud versus device responsibilities, including Math Mode**

**Decided.** See [confirmed direction](vision.md#confirmed-direction). See D7 for sync priorities and D19 for audio policy. [#38](https://github.com/ElliotDrel/duma/issues/38) [#63](https://github.com/ElliotDrel/duma/issues/63)

**D2 · Product boundary, audience and differentiation**

**Decided.** See the [product vision](vision.md). See D22 for personal commands. Per-app tone remains open. [#4](https://github.com/ElliotDrel/duma/issues/4) [#5](https://github.com/ElliotDrel/duma/issues/5) [#6](https://github.com/ElliotDrel/duma/issues/6)

**D3 · G1 meaning and quality threshold**

**Decided.** See [automatic polish](vision.md#automatic-polish). [#60](https://github.com/ElliotDrel/duma/issues/60)

**D4 · G2 reviewed evaluation set**

**Decided.** See [how we judge quality](vision.md#how-we-judge-quality). [#11](https://github.com/ElliotDrel/duma/issues/11) [PR #44](https://github.com/ElliotDrel/duma/pull/44)

**D5 · G3 shared vocabulary and replacements**

**Decided.** See [personal dictionary](vision.md#personal-dictionary). [Build #3](https://github.com/ElliotDrel/duma/issues/3)

**D6 · G4 preferred wording, G19 consent and edit signals**

**Passage scope decided.** Consent controls, exclusions, retention and deletion for observed edits remain open. See [following a passage](vision.md#following-a-passage). [Build #36](https://github.com/ElliotDrel/duma/issues/36)

**D7 · G5 background persistence and blocking telemetry**

**Decided.** See [sync priorities](vision.md#sync-priorities). [Build #38](https://github.com/ElliotDrel/duma/issues/38)

**D8 · G6 public installation, G15 updates**

**Audience decided.** Public availability and launch timing require a separate decision. See D13 for updates and [who comes first](vision.md#who-comes-first). [Build #70](https://github.com/ElliotDrel/duma/issues/70)

**D9 · G7 delivery proof and G13 actual T3 verification**

**Decided.** See [insertion rules](vision.md#insertion-rules). [Build #71](https://github.com/ElliotDrel/duma/issues/71)

**D10 · G8 fallback and short dictations**

**Decided.** See [automatic polish](vision.md#automatic-polish). [Build #61](https://github.com/ElliotDrel/duma/issues/61)

**D11 · G9 recovery, G21 shared transformation model**

**Decided.** See [reversible writing history](vision.md#reversible-writing-history). [Build #63](https://github.com/ElliotDrel/duma/issues/63)

**D12 · G10 behavioral replay and CI**

**Decided.** See [writing checks](vision.md#writing-checks). [Build #65](https://github.com/ElliotDrel/duma/issues/65)

**D13 · G11 clean install and signing**

**Decided.** See [stable updates](vision.md#stable-updates). [Build #40](https://github.com/ElliotDrel/duma/issues/40)

**D14 · G12 feedback to evaluation**

**Decided.** See [feedback and corrections](vision.md#feedback-and-corrections). [Build #50](https://github.com/ElliotDrel/duma/issues/50)

**D15 · G14 failed dictation and retry**

**Decided.** See [retry and recovery](vision.md#retry-and-recovery). [Build #49](https://github.com/ElliotDrel/duma/issues/49)

**D16 · G16 selection capture**

**Decided.** See [selection and diagnostics](vision.md#selection-and-diagnostics). [Build #37](https://github.com/ElliotDrel/duma/issues/37)

**D17 · G17 progressive setup and History controls**

**Decided.** See [setup and History](vision.md#setup-and-history). [Build #64](https://github.com/ElliotDrel/duma/issues/64)

**D18 · G18 account ownership**

**Decided.** See [account ownership](vision.md#account-ownership). [Build #62](https://github.com/ElliotDrel/duma/issues/62)

**D19 · G20 retention and audio recovery**

**Decided.** See [recording retention](vision.md#recording-retention). [Build #51](https://github.com/ElliotDrel/duma/issues/51)

**D20 · End-to-end speed and execution order**

**Decided.** See [speed and execution order](vision.md#speed-and-execution-order). [Build #55](https://github.com/ElliotDrel/duma/issues/55)

**D21 · Hosted personalization and deferred local models**

**Decided.** See [hosted personalization](vision.md#hosted-personalization). [Build #10](https://github.com/ElliotDrel/duma/issues/10)

**D22 · Voice commands and reusable instructions**

**Decided.** See [personal voice commands](vision.md#personal-voice-commands). [Build #6](https://github.com/ElliotDrel/duma/issues/6)

**D23 · Automatic model selection**

**Decided.** See [model selection](vision.md#model-selection). [Build #72](https://github.com/ElliotDrel/duma/issues/72)

**D24 · Mac first, Windows maintained and phones later**

**Decided.** See [platforms](vision.md#platforms). [Build #73](https://github.com/ElliotDrel/duma/issues/73)

## Scope and reliability

**D25 · Edits in the destination text box**

**Direction approved for separate discussion.** Investigate the actual field and later opt-in draft observation. No live collection approved. See [following a passage](vision.md#following-a-passage). [Discussion #8](https://github.com/ElliotDrel/duma/issues/8)

**D26 · Shared spending and cost optimization**

**Decided.** See [shared AI costs](vision.md#shared-ai-costs). [Build #13](https://github.com/ElliotDrel/duma/issues/13)

**D27 · Persistent voice typing**

**Later backlog.** First verify Globe restoration after crashes ([#14](https://github.com/ElliotDrel/duma/issues/14)), headset changes and mute restoration ([#41](https://github.com/ElliotDrel/duma/issues/41)), shortcut conflicts ([#48](https://github.com/ElliotDrel/duma/issues/48)) and optional cue behavior ([#12](https://github.com/ElliotDrel/duma/issues/12)). See [hands-free sessions](vision.md#hands-free-sessions). [Backlog #74](https://github.com/ElliotDrel/duma/issues/74)

**D28 · Independent concurrent actions**

**Decided.** See [concurrent writing](vision.md#concurrent-writing). [Build #76](https://github.com/ElliotDrel/duma/issues/76)

**D29 · Cancelled and interrupted recording recovery**

**Decided.** See [interrupted recordings](vision.md#interrupted-recordings). [Build #75](https://github.com/ElliotDrel/duma/issues/75)

## Behaviors to protect and workflow

**D30 · Raw and polished versions**

**Decided.** See [reversible writing history](vision.md#reversible-writing-history). [Build #7](https://github.com/ElliotDrel/duma/issues/7)

**D31 · Feedback and readable diffs**

**Decided.** See [feedback and corrections](vision.md#feedback-and-corrections). [Build #35](https://github.com/ElliotDrel/duma/issues/35)

**D32 · Deterministic Math Mode**

**Decided.** See [math answers](vision.md#math-answers). [Build #77](https://github.com/ElliotDrel/duma/issues/77)

**D33 · Windows verification**

**Deferred requirement.** Keep Mac independent until the daily experience is ready to share. See [platforms](vision.md#platforms) and F1. [Build #78](https://github.com/ElliotDrel/duma/issues/78)

**D34 · Agent workflow and releases**

**Decided.** Use isolated worktrees, one focused PR per build, independent review and automated checks. Address review findings and verify the final change before autonomously merging approved ordinary work. Require one explicit Elliot approval tied to the exact release commit for tagging, production deployment and publication. A version bump alone is insufficient. [Build #52](https://github.com/ElliotDrel/duma/issues/52) · [Release safeguards #53](https://github.com/ElliotDrel/duma/issues/53)

## Phase 1 follow-ups

Elliot approved all five decisions with the amendments below. No further product decision blocks the core Mac batch.

- **F1 · Mac readiness.** Demonstrate one packaged build from fresh setup and upgrade through dictation, hands-free, spell check, math, feedback and recovery in T3, TextEdit and a browser. Include 20 overlapping actions. Require zero crashes, dropped actions, duplicate or wrong-target insertions and no lost settings or recordings. Report median and p95 time to observed insertion, confirmation coverage and separate dispatch latency. Make Windows mandatory only when Elliot sees the evidence and says he would share the Mac build. [#78](https://github.com/ElliotDrel/duma/issues/78)
- **F2 · First batch.** Make the existing Mac flow work end to end, including the [personal dictionary](https://github.com/ElliotDrel/duma/issues/3), formatting and feedback sync. Include these in the F1 walkthrough. Do not require a new model or a Windows tester to prove the Mac experience.
- **F3 · Formatting.** Preserve rich formatting in spell check and selection math. If only styling is at risk, offer plain replacement or cancel. Recheck the original unchanged selection before replacing. Dictation and Paste last still use the current cursor. Verify the [Universal Spell Check regression cases](formatting-plan.md) in real Mac editors. [#45](https://github.com/ElliotDrel/duma/issues/45)
- **F4 · Sync boundary.** Sync saved feedback, submitted screenshots and permitted non-audio files privately alongside text and preferences. Test offline retry and account isolation with synthetic data. Saved recordings stay on their original device permanently and never sync. Live transcription and explicit audio retries send audio for processing. Exclude additional raw field and screen context. Preserve unassigned records separately until an ownership preview and explicit approval. [#38](https://github.com/ElliotDrel/duma/issues/38) [#62](https://github.com/ElliotDrel/duma/issues/62)
- **F5 · Release documentation.** The release reference in [PR #57](https://github.com/ElliotDrel/duma/pull/57) is approved alongside the vision and guide references in [PR #56](https://github.com/ElliotDrel/duma/pull/56). Opening or merging a PR cannot substitute for Elliot’s explicit approval of the exact release commit. Verify enforcement before rollout. [#53](https://github.com/ElliotDrel/duma/issues/53)

## Milestone 1

[Mac execution batch](https://github.com/ElliotDrel/duma/milestone/1) · Coordinate one batch with a focused PR and independent review per build.

1. Integrate these docs before #56 relies on them. Separate Windows results from required Mac checks and test packaging. Establish disposable replay, end-to-end timing and reviewed quality baselines. Prove bad insertion fails replay and a Windows-only failure does not block a private Mac build. [#52](https://github.com/ElliotDrel/duma/issues/52) [#65](https://github.com/ElliotDrel/duma/issues/65) [#39](https://github.com/ElliotDrel/duma/issues/39) [#11](https://github.com/ElliotDrel/duma/issues/11)
2. Run independent teams for meaning and speed, selection and delivery, and account isolation and crash recovery. Include existing hands-free behavior. Measure matched cases and preserve mandatory polish. Build the [dictionary](https://github.com/ElliotDrel/duma/issues/3) across speech, polish and typed selections. Use the final text after dictionary and math for [formatting](formatting-plan.md). [#60](https://github.com/ElliotDrel/duma/issues/60) [#61](https://github.com/ElliotDrel/duma/issues/61) [#55](https://github.com/ElliotDrel/duma/issues/55) [#37](https://github.com/ElliotDrel/duma/issues/37) [#71](https://github.com/ElliotDrel/duma/issues/71) [#62](https://github.com/ElliotDrel/duma/issues/62) [#75](https://github.com/ElliotDrel/duma/issues/75)
3. Establish version identity before retry and feedback. Require target safety before concurrent replacements and ownership checks before [non-audio sync](https://github.com/ElliotDrel/duma/issues/38). Verify saved feedback and screenshot retrieval on a second device. Verify setup, shortcut recovery, math and History together. [#63](https://github.com/ElliotDrel/duma/issues/63) [#49](https://github.com/ElliotDrel/duma/issues/49) [#50](https://github.com/ElliotDrel/duma/issues/50) [#76](https://github.com/ElliotDrel/duma/issues/76) [#64](https://github.com/ElliotDrel/duma/issues/64) [#67](https://github.com/ElliotDrel/duma/issues/67)
4. Independently review each change and the integrated Mac build. Serialize approved native tests against disposable data. Rehearse updates and failure recovery without touching production. Report the F1 evidence. [#40](https://github.com/ElliotDrel/duma/issues/40) [#70](https://github.com/ElliotDrel/duma/issues/70)
5. Save nonblocking discoveries for the next discussion. Repeat discussion, execution and independent verification until resolved. Keep D25 observation separate. Defer broader personalization, directed editing, model routing, persistent voice sessions and mobile until after the core batch.

## Milestone 2

[Surrounding context for polish · #79](https://github.com/ElliotDrel/duma/issues/79) is a feature request. Compare current polish against nearby text, the focused field via Accessibility, visible DOM or HTML, and a cropped or wider screenshot. Measure intended wording, formatting, meaning errors, unintended disclosure, latency and cost on synthetic drafts. Use the smallest input that improves results.

Discuss consent, exclusions, processing, transfer, retention, sync and deletion before any new live capture. This is separate from formatting a selection, submitted feedback and observing later edits (D6 and D25).

The README split and retirement of the December 10 review were approved. Agent instruction changes still require a separate diff. The discussion list records questions, not authorization for releases, monitoring, data deletion or model training.
