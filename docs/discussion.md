# Product discussions

D1 through D3 were decided on December 23, 2026. Elliot confirmed the direction for D4 through D24 on December 25, 2026. D25 through D34 remain open. D6 and D8 still have boundaries to settle before rollout. Elliot agreed the gaps deserve action. Recommendations, including proposed deferrals and protections, remain open unless recorded in [the vision](vision.md). The implementation work lives in the linked issues. [Audit evidence](audit-2026-12-21.md) is a dated baseline.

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

## Proposed deferrals

**D25 · Broad keyboard monitoring**

Prefer reviewed corrections and narrow span observations over broad keyboard monitoring? No collection change approved. [#8](https://github.com/ElliotDrel/duma/issues/8) [#36](https://github.com/ElliotDrel/duma/issues/36)

**D26 · Billing scope**

Defer billing infrastructure while deciding access, spend protection and usage visibility before expansion? [#18](https://github.com/ElliotDrel/duma/issues/18) [#13](https://github.com/ElliotDrel/duma/issues/13)

## Behaviors to protect and workflow

**D27 · Hands-free and device switching**

Preserve hands-free shortcuts, audio routing and mute restoration. Verify Globe crash recovery, headset changes and conflicts. [#14](https://github.com/ElliotDrel/duma/issues/14) [#41](https://github.com/ElliotDrel/duma/issues/41) [#48](https://github.com/ElliotDrel/duma/issues/48) [#12](https://github.com/ElliotDrel/duma/issues/12)

**D28 · Parallel dictation and spell check**

Preserve parallel dictation and spell check. Verify both completion orders, cancellation and rating targets. [#54](https://github.com/ElliotDrel/duma/issues/54) [#50](https://github.com/ElliotDrel/duma/issues/50)

**D29 · Original recordings and recovery**

How should recovery work if the original device is unavailable or runs out of space? Preserve D19 local retention. [#49](https://github.com/ElliotDrel/duma/issues/49) [#51](https://github.com/ElliotDrel/duma/issues/51)

**D30 · Raw and polished versions**

Preserve raw and polished choices through copy, replay and restart. [#63](https://github.com/ElliotDrel/duma/issues/63) [#47](https://github.com/ElliotDrel/duma/issues/47)

**D31 · Feedback and readable diffs**

Preserve readable diffs and feedback, including unsaved notes and overlapping results. [#35](https://github.com/ElliotDrel/duma/issues/35) [#50](https://github.com/ElliotDrel/duma/issues/50)

**D32 · Deterministic Math Mode**

Preserve deterministic math last, independent switches and standalone spelling neutrality. Verify reversal restores the original equation under D11. [#63](https://github.com/ElliotDrel/duma/issues/63)

**D33 · Cross-platform architecture**

Which native checks should be required before a cross-platform release under D24? [#52](https://github.com/ElliotDrel/duma/issues/52) [#53](https://github.com/ElliotDrel/duma/issues/53)

**D34 · Agent workflow, release process and PR follow-up**

How should independent work, visually distinct dev builds, shared checks and releases coexist? Prefer mechanical checks over repeated instructions. [#52](https://github.com/ElliotDrel/duma/issues/52) [#53](https://github.com/ElliotDrel/duma/issues/53) [PR #56](https://github.com/ElliotDrel/duma/pull/56) [PR #57](https://github.com/ElliotDrel/duma/pull/57)

## Execution order proposed for discussion

1. Protect meaning and fix short-input fallback. Establish reproducible failure cases before changing behavior.
2. Prove delivery and measure every wait. Benchmark the entire user action after each change.
3. Settle account ownership, recovery and persistence before expanding synchronization.
4. Use reviewed corrections to evaluate vocabulary and model changes.
5. Prove installation, upgrades and agent workflows without disrupting daily use.

The README split and retirement of the December 10 review were approved. Agent instruction changes still require a separate diff. The discussion list records questions, not authorization for releases, monitoring, data deletion or model training.
