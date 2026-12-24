# Product discussions

D1 through D3 were decided on December 23, 2026. D4 through D34 remain open. Elliot agreed the gaps deserve action. Recommendations, including proposed deferrals and protections, remain open unless recorded in [the vision](vision.md). The implementation work lives in the linked issues. [Audit evidence](audit-2026-12-21.md) is a dated baseline.

The December 21 audit introduced new gap IDs G1–G21. The December 10 audit used the same numbers for different findings. Include the audit date when citing a gap. D1–D34 identify discussions. For existing behaviors the question is what must survive a change.

## Direction and gaps

**D1 · Cloud versus device responsibilities, including Math Mode**

**Decided.** Speed first, lightweight client, cloud storage and cross-device sync. Choose execution location by measured performance. Math can run locally and sync its result. Audio policy and sync mechanics remain open. [#38](https://github.com/ElliotDrel/duma/issues/38) [#63](https://github.com/ElliotDrel/duma/issues/63)

**D2 · Product boundary, audience and differentiation**

**Decided.** Duma supports the whole writing process as a [product goal](vision.md). Any draft can be the starting point. Voice is the primary way to direct edits. Speed, applying personal preferences and learning from revisions distinguish Duma. Presets and per-app tone remain possible implementations. [#4](https://github.com/ElliotDrel/duma/issues/4) [#5](https://github.com/ElliotDrel/duma/issues/5) [#6](https://github.com/ElliotDrel/duma/issues/6)

**D3 · G1 meaning and quality threshold**

**Decided.** [Natural polish](vision.md#automatic-polish) by default, personalized phrasing as Duma learns. Preserve intent at every stage, including uncertainty and commitments. [#60](https://github.com/ElliotDrel/duma/issues/60)

**D4 · G2 reviewed evaluation set**

Which reviewed examples and blind comparisons establish improvement? Keep private holdouts. [#11](https://github.com/ElliotDrel/duma/issues/11) [PR #44](https://github.com/ElliotDrel/duma/pull/44)

**D5 · G3 shared vocabulary and replacements**

One vocabulary for speech, polish and checks with model hints and deterministic aliases? Include hundreds of terms. [#3](https://github.com/ElliotDrel/duma/issues/3) [#33](https://github.com/ElliotDrel/duma/issues/33) [#34](https://github.com/ElliotDrel/duma/issues/34)

**D6 · G4 preferred wording, G19 consent and edit signals**

How can users indicate preferred wording? Distinguish drafts, edits and confirmed sends. Define consent, retention and exclusions first. [#8](https://github.com/ElliotDrel/duma/issues/8) [#36](https://github.com/ElliotDrel/duma/issues/36)

**D7 · G5 background persistence and blocking telemetry**

Which writes can leave the response path? Test crash recovery and replay without repeated AI calls. Eventual backup versus live push. [#38](https://github.com/ElliotDrel/duma/issues/38) [#2](https://github.com/ElliotDrel/duma/issues/2)

**D8 · G6 public installation, G15 updates**

Who can install from a public site, and when? How do we prevent a single user exhausting shared AI capacity? See [#18](https://github.com/ElliotDrel/duma/issues/18). Verify updater behavior, support, changelog and rollback. [#53](https://github.com/ElliotDrel/duma/issues/53) [PR #57](https://github.com/ElliotDrel/duma/pull/57)

**D9 · G7 delivery proof and G13 actual T3 verification**

Which evidence proves insertion? Test real T3, native editors and rich text, including focus moves, clipboard restoration and duplicate prevention. [#54](https://github.com/ElliotDrel/duma/issues/54) [#45](https://github.com/ElliotDrel/duma/issues/45) [#15](https://github.com/ElliotDrel/duma/issues/15) [PR #42](https://github.com/ElliotDrel/duma/pull/42)

**D10 · G8 fallback and short dictations**

How should short input avoid wasted waiting? Compare bypass, faster cleanup and fallback quality. [#61](https://github.com/ElliotDrel/duma/issues/61)

**D11 · G9 recovery, G21 shared transformation model**

How should prepared, delivered and preferred text relate across transforms, cancellation, retry and devices? Consider one recovery rule and reversible math. [#63](https://github.com/ElliotDrel/duma/issues/63) [#7](https://github.com/ElliotDrel/duma/issues/7)

**D12 · G10 behavioral replay and CI**

Which disposable end-to-end checks must pass before merge? Include a deliberate bad insertion. [#65](https://github.com/ElliotDrel/duma/issues/65) [PR #56](https://github.com/ElliotDrel/duma/pull/56)

**D13 · G11 clean install and signing**

What proves a clean first install and quiet upgrade? Verify microphone, Accessibility, Keychain and signing continuity. [#40](https://github.com/ElliotDrel/duma/issues/40)

**D14 · G12 feedback to evaluation**

Which feedback creates a regression case? Consider hover, overlapping results, diff access and version labels. [#11](https://github.com/ElliotDrel/duma/issues/11) [#35](https://github.com/ElliotDrel/duma/issues/35) [#46](https://github.com/ElliotDrel/duma/issues/46) [#47](https://github.com/ElliotDrel/duma/issues/47) [#50](https://github.com/ElliotDrel/duma/issues/50)

**D15 · G14 failed dictation and retry**

When should retry reuse audio versus text? Preserve failures and avoid pasting retries into unrelated fields. [#49](https://github.com/ElliotDrel/duma/issues/49)

**D16 · G16 selection capture**

How do we tell empty selection from failed capture and diagnose a recent miss by time? [#37](https://github.com/ElliotDrel/duma/issues/37)

**D17 · G17 progressive setup and History controls**

Show one setup step and prioritize one History action? Keep failed-result recovery obvious. [#64](https://github.com/ElliotDrel/duma/issues/64)

**D18 · G18 account ownership**

Who owns local data at sign-out, including standalone math and legacy records? [#62](https://github.com/ElliotDrel/duma/issues/62)

**D19 · G20 retention and audio recovery**

How long should audio remain available? Preview storage and loss of playback or retry before choosing a policy. [#51](https://github.com/ElliotDrel/duma/issues/51)

**D20 · End-to-end speed priorities**

Measure hotkey to insertion, startup, release, queue, provider, storage and tail latency. Test deletion before priority pricing or speculative polish. [#39](https://github.com/ElliotDrel/duma/issues/39) [#55](https://github.com/ElliotDrel/duma/issues/55) [#17](https://github.com/ElliotDrel/duma/issues/17) [#1](https://github.com/ElliotDrel/duma/issues/1)

## Proposed deferrals

**D21 · Local models and automatic tuning**

What evidence would justify reopening local models (closed at audit time) or starting automatic fine-tuning? [#9](https://github.com/ElliotDrel/duma/issues/9) [#10](https://github.com/ElliotDrel/duma/issues/10)

**D22 · Plugin marketplace**

Defer a plugin system or prompt marketplace? Compare with simple presets. [#6](https://github.com/ElliotDrel/duma/issues/6)

**D23 · Multiple AI providers**

Defer configurable providers while evaluating alternatives behind the same interface? [#11](https://github.com/ElliotDrel/duma/issues/11)

**D24 · Windows optimization scope**

Defer speculative Windows optimization while preserving compatibility? [#54](https://github.com/ElliotDrel/duma/issues/54)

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

Preserve original recordings and recovery while discussing retention. [#49](https://github.com/ElliotDrel/duma/issues/49) [#51](https://github.com/ElliotDrel/duma/issues/51)

**D30 · Raw and polished versions**

Preserve raw and polished choices through copy, replay and restart. [#63](https://github.com/ElliotDrel/duma/issues/63) [#47](https://github.com/ElliotDrel/duma/issues/47)

**D31 · Feedback and readable diffs**

Preserve readable diffs and feedback, including unsaved notes and overlapping results. [#35](https://github.com/ElliotDrel/duma/issues/35) [#50](https://github.com/ElliotDrel/duma/issues/50)

**D32 · Deterministic Math Mode**

Preserve deterministic math last, independent switches and standalone spelling neutrality. Discuss reversible answers. [#63](https://github.com/ElliotDrel/duma/issues/63)

**D33 · Cross-platform architecture**

Preserve cross-platform architecture with Mac as the daily proving ground. [#52](https://github.com/ElliotDrel/duma/issues/52) [#53](https://github.com/ElliotDrel/duma/issues/53)

**D34 · Agent workflow, release process and PR follow-up**

How should independent work, visually distinct dev builds, shared checks and releases coexist? Prefer mechanical checks over repeated instructions. [#52](https://github.com/ElliotDrel/duma/issues/52) [#53](https://github.com/ElliotDrel/duma/issues/53) [PR #56](https://github.com/ElliotDrel/duma/pull/56) [PR #57](https://github.com/ElliotDrel/duma/pull/57)

## Execution order proposed for discussion

1. Protect meaning and fix short-input fallback. Establish reproducible failure cases before changing behavior.
2. Prove delivery and measure every wait. Benchmark the entire user action after each change.
3. Settle account ownership, recovery and persistence before expanding synchronization.
4. Use reviewed corrections to evaluate vocabulary and model changes.
5. Prove installation, upgrades and agent workflows without disrupting daily use.

The README split and retirement of the December 10 review were approved. Agent instruction changes still require a separate diff. The discussion list records questions, not authorization for releases, monitoring, data deletion or model training.
