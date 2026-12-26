# From thought to finished text

Duma helps people write at the speed they think, from the first idea to the words they choose to send. Start with speech, typing, pasted text or a draft already open in another app. Voice is the primary way to direct edits, whatever the source. The experience should be simple enough for anyone to install and use.

A model can rewrite a paragraph. Duma earns its place by knowing which paragraph to change, applying the writer's preferences without repeated prompting and returning the right words fast enough to keep the thought going. Learning from how people revise their work should make the next edit better.

## Confirmed direction

- **Speed and performance first.** Optimize the whole interaction, including how soon the user can start the next thought. Protect meaning throughout. A fast edit that reverses an instruction fails.
- **Keep the app lightweight.** Run each step where it gives the best end-to-end result. Local work is welcome when it saves time. Measure latency, memory, storage and reliability before adding another service or implementation.
- **Sync across devices.** Keep as much permitted writing data as possible in the cloud. Original dictation recordings stay on the device that captured them. Make results, preferences and corrections available across devices without making insertion wait for sync. A calculation can run locally and still have a cloud record.
- **Learn how each person writes.** Elliot wants detailed evidence of how he speaks, develops a thought and edits it into finished writing. Compare speech with transcription, raw text with polish, and selections with spelling corrections. Evaluate candidate improvements against reviewed examples. New collection and model training require separate decisions. Keep the original recoverable. A paste, pause or later edit alone cannot establish intent or prove a send.
- **Keep the experience coherent.** Speaking and correcting selected text are first-class ways to write. Hands-free use, overlapping actions, recovery and Math Mode are real parts of the Mac workflow.
- **Treat implementation effort as abundant.** Replace entire systems when the result is better. Prior effort carries no weight. Compare outcomes, reliability, operating costs, migration safety and ongoing complexity. A shorter file alone proves little.

## Automatic polish

Always request polish for valid, uncancelled dictation, even a single word. Improve speed by removing waits in the polish path. Skipping polish is a future decision. An unchanged answer is fine. If polish fails, times out or changes meaning, keep a safe fallback, identify what was used and never overwrite it with a late response.

Start with natural cleanup. Remove filler and false starts, fix punctuation and honor clear self-corrections. As Duma learns the writer's preferences, adapt phrasing, rhythm and tone. **Never change the writer's intent.** What the writer means now takes precedence over their usual style.

For example, "Um, we should probably remove it" can become "We should probably remove it." Even for a direct writer, "Let's delete it" turns a suggestion into a decision. When in doubt, keep the original wording. A deliberate change of meaning comes from the writer through a correction or an explicit edit request.

## How we judge quality

Did the writer get the text they wanted, in the format they wanted, at that moment? Judge the result in the destination, including meaning, wording, tone and layout. Judge transcription separately. If the writer says "two bullets, call Sam, email Jo", a verbatim transcript can be accurate while a single paragraph still fails the task.

Keep the [evaluation set](https://github.com/ElliotDrel/duma/issues/11) current with real use. Add ordinary examples as vocabulary and workflows change, turn new failures into tests and correct old expectations when evidence warrants it. Record why an expectation changed. Compare competing versions on the same snapshot, blind where possible. Keep private examples out of Git and reserve a held-out set for evaluation only. Treat the final sent text as evidence of intent and flag uncertain cases for review. A writer can change their mind after a good edit.

## Personal dictionary

Milestone 1 includes the [personal dictionary](https://github.com/ElliotDrel/duma/issues/3). Use one dictionary for transcription, polish and spell check, including manually typed text. Rank hints by context, frequency and recency without dropping rare terms. Learn reversible preferences automatically from repeated, reliable corrections. Only the writer can make a replacement unconditional. Apply explicit aliases and expansions locally, even when polish times out.

## Following a passage

Start with permission to follow the passage Duma touched. Investigate how that passage changes in the actual text box where Duma inserted it, including edits made without another Duma action. On Elliot's installation this should happen automatically once privacy boundaries are agreed. Connect input, transformations, manual edits, later Duma actions and reliably confirmed submissions. Stop when the passage is uncertain. Exclude unrelated typing and surrounding conversations.

Discuss observation separately before implementation. Explore whole drafts later only in individually approved apps, including drafts begun without Duma. Define consent, exclusions, retention, deletion and sync boundaries first. Do not collect general keystrokes.

Adding “PM” may reveal a preference. Changing Tuesday to Wednesday may reflect a new plan. Explicit feedback outweighs either inference. Keep the last observed draft separate from a confirmed send.

## Sync priorities

Use one background sync path. Queue dictionary and preference edits immediately and the latest result immediately after insertion. Batch permitted History, diagnostics, feedback and evaluation data. In Milestone 1, sync saved ratings, notes, corrections, submitted screenshots and permitted non-audio attachments privately by account, run and version. Verify interrupted uploads and retrieval on another device. Keep abandoned drafts, unsubmitted files and additional raw field context out of sync. Exclude audio from every sync path. Fetch on demand. Preserve pending work through interruptions without repeating model calls. Add live connections only if measured delays justify them.

## Who comes first

Perfect Duma for Elliot's daily Mac use first. Make the same open-source app easy for a nontechnical person to install and use. Prioritize getting existing writing features right before adding large new ones.

## Shared AI costs

Elliot is willing to fund current users up to his existing provider limits. Defer per-user quotas, dashboards, billing infrastructure and commercialization. Remove waste when measurable savings preserve speed and quality. If capacity runs out, explain the failure and preserve any available transcript, selection or saved recording. If transcription never produced text and recording was disabled, say that recovery is unavailable.

## Insertion rules

Dictation and explicit Paste last commands use the current cursor when ready. Spell check, selection math and directed voice edits may change only the original, unchanged target. When that target is uncertain, leave it alone and offer manual recovery where permitted. Never steal focus or retry an uncertain paste automatically. A dispatched paste is distinct from verified insertion.

These are product decisions. The [current implementation](architecture.md) can still paste a correction into a different app.

Preserve the document’s formatting in Milestone 1. Follow the [Mac editor test plan](formatting-plan.md) built from Universal Spell Check’s field experience. If only formatting is at risk, offer a plain replacement or cancel. A changed or uncertain selection always prevents automatic replacement.

## Surrounding context

[Milestone 2 · #79](https://github.com/ElliotDrel/duma/issues/79) explores using the active editor or screen to improve polish while preserving intent. A deliberately submitted screenshot is feedback. Reading a screen for context requires a separate decision before capture.

## The writing flow

```text
        Speech          Typed, pasted or existing text
           │                       │
     Transcription                 │
           │                       │
           └──────────┬────────────┘
                      │
                Current draft
                      │
             Requested changes
  Polish, spell check, math or a directed edit
                      │
               Revised text
                      │
             Insert and verify
                      │
          Recover · Review · Improve
```

For example, select a typed email and say "Make this more direct." Then say "Move the second paragraph up." The revised draft becomes the starting point for the next instruction. A writer can also explain a new argument and ask Duma to rewrite the email around it. The spoken instruction guides the edit and stays out of the email.

Directed voice edits are a [product goal](https://github.com/ElliotDrel/duma/issues/5). Today, simpler paths already work. A selection can go straight to math. A spell check can leave correct text untouched. An explicit retry can stop at History. The user can start speaking again while an earlier result finishes.

## Reversible writing history

Keep one writing record from input through each transformation. Distinguish what was prepared, what reached the destination and what the writer chose. Unknown outcomes stay unknown. Make every transformation individually reversible in History, including polish, formatting, dictionary replacements and math. Preserve the original and unrelated changes. Restoring a saved version requires no model call and leaves other apps untouched.

**Paste last** uses the chosen version of the latest eligible completed result. Prioritize manual recovery immediately after a failed insertion where permitted. **Paste last raw dictation** skips later spelling checks. Cancelled runs are ineligible. Retries are linked alternatives until chosen. Preserve these rules across restarts and synced devices.

Copying a version uses it once. The planned **Use this version** action would set the preference for that result. Today the [History controls](guide.md#history-and-recovery) are **Remove AI Polish** and **Add AI Polish**. Keep both versions comparable even when raw is preferred. Browsing, playback and retries never silently change the choice.

## Writing checks

Require component tests and isolated end-to-end replay before merging changes to the writing experience. Prove replay catches a deliberately wrong insertion. Use synthetic inputs and controlled responses in CI. Verify native changes in real editors, evaluate quality changes on reviewed cases and rehearse installation and upgrade before release.

## Stable updates

On first install, guide the writer through sign-in, necessary permissions and the first writing action. Download and verify approved stable updates automatically. Install when idle, preserve permissions and work, recover safely from failures and make release notes available. Ask before new permissions, expanded collection or irreversible migrations. Keep development builds separate.

## Feedback and corrections

Save a rating immediately against the exact result and version, even when actions overlap. After a thumbs-down, offer an optional dictated correction or explanation. Start recording only on request. Keep the pill visible on hover and show the matching diff on click.

Link permitted evidence to the result. Review both successes and failures for the evaluation set. A downvote flags a case for review. A later edit alone cannot establish a mistake. Neither triggers automatic training.

Let the writer restore or correct one changed phrase in the diff by typing or dictating. Preserve other changes and any feedback draft. Link the exact occurrence, source version and preferred wording for review. Leave the external document untouched.

## Math answers

Only the local solver generates answers. Protect typed equations through spell check. AI may convert speech to notation, but reject invented answers and changes to numbers or operators. Preserve supplied answers, even `2+2=5`, and leave ambiguous math alone. Keep voice and spelling switches independent. Solve last. Only standalone selection math may infer a missing equals sign for a whole calculation. It stays local and leaves spelling alone.

## Retry and recovery

Resume at the failed step. Reuse a local recording for transcription, the original transcript for polish, a saved selection for spell check or the prepared result for manual insertion. Retry transient failures automatically only when there is no risk of duplicate actions or unintended charges. Never automatically retry an uncertain paste.

Explicit historical retries use the latest available model, dictionary and preferences. Preserve the original settings and source. Show the alternative in History without touching the current field.

## Selection and diagnostics

Read selections through native accessibility APIs first. Use a safe clipboard fallback when necessary and preserve focus and clipboard contents. Add editor-specific handling for demonstrated gaps. Distinguish an empty selection from a failed read or a changed target. A local time and run ID should be enough to trace each attempt, including partial failures, without capturing unrelated text.

## Setup and History

Show the next required setup step and skip completed ones. Prioritize the result, copy, feedback and diff on success. On failure, put recovery first. Reveal versions, retry options and technical details on demand. Keep shortcuts and future voice commands available without a second interface.

## Account ownership

The account owns the writing history, recordings, dictionary, learned preferences, feedback and evaluation examples. Sync permitted non-audio data. Keep microphone choice and OS permissions device-specific and allow device overrides for shortcuts.

Sign-out must immediately block access to that account's records and pending operations while preserving local work for its return. Never assign signed-out math or legacy records to the next person who signs in. Reassignment requires an explicit migration decision. The [current build](guide.md#history-and-recovery) separates local History by account within Duma. Files remain readable to the OS user.

## Recording retention

Keep every permitted dictation recording permanently on the device that captured it, including failed and cancelled attempts. No cloud audio backup, cross-device audio sync, automatic expiry or eviction. Preserve the original through sign-out, updates and text sync. A cancelled recording remains ineligible for automatic retry and Paste last.

Playback and full audio retry require the original device. Live transcription and explicit audio retries still send audio to the hosted transcription service for processing. Keeping a recording grants no permission to train on it.

## Speed and execution order

Aim for text to appear the moment the writer finishes. Question every step and every dependency from shortcut to verified insertion and the next action. Delete redundant work, start necessary work as soon as its inputs exist, overlap independent steps and defer anything that can safely wait. For example, microphone capture can start while a connection opens. Keep delivery ordered and preserve the clipboard. Rewrite any layer if it improves the result.

Initial median targets to dispatch Paste are under 500 ms from dictation release or spell-check press and under 100 ms for selection math or Paste last. Verify actual insertion separately. Report median, p95, confirmation coverage, failures and quality on matched workloads. Higher inference costs are acceptable for meaningful speed gains at equal or better quality. Every valid, uncancelled dictation still gets a polish request.

## Hosted personalization

Use hosted AI for now. Keep fast deterministic work such as math and explicit replacements local. Defer on-device models. Help the writer turn an incomplete thought into the words and format they intended. Never invent facts or commitments. A current instruction takes precedence over learned style.

Start with vocabulary and writing preferences. Test relevant reviewed examples and, later, personalized models against simpler alternatives on the same held-out cases. Skip approaches that do not improve the result. Training requires separate approval.

## Personal voice commands

Let the writer direct a one-off edit in ordinary language. For repeated edits, let them save a named instruction and invoke it by voice or shortcut. “Make this agent-ready” could expand into the writer's own instructions for turning a draft into a task. Suggest useful shortcuts for approval. Defer a plugin marketplace and a general workflow builder.

## Model selection

Duma should automatically select an approved hosted model by task, complexity and context. Use measured results to decide when a different model earns its place. Keep a reliable default and avoid extra requests just to choose a model. Keep provider keys on the backend. Changing who processes personal data requires disclosure and approval.

## Platforms

Make the existing Mac features work together well enough for Elliot to share Duma. Until then, keep Windows checks advisory. A Windows-only failure must not block Mac development, merging verified Mac work or private Mac test builds. Keep the writing engine shared. Share writing preferences, transformations, evaluation and recovery rules across platforms. Keep native input, permissions and insertion behavior where they belong.

After the [Mac readiness decision](discussion.md#phase-1-follow-ups), require both platforms in shared checks and verify packaged builds in real applications on each supported OS. A Windows failure then blocks Windows distribution and combined public releases. Independent Mac testing can continue.

The goal is Duma everywhere the writer writes, including on a phone. Keep the writing logic independent of desktop APIs. A mobile build comes later. Original recordings stay on the device that captured them.

## Hands-free sessions

First make existing hands-free shortcuts, microphone switching and audio restoration reliable. Persistent voice typing is a separate, later feature. An explicitly started session would let the writer alternate between dictation and spoken edits, pause and finish without repeated shortcuts. Keep microphone state visible and provide an immediate physical stop.

## Concurrent writing

Let people start the next action while earlier work finishes. Process independent actions concurrently with bounded resources. Preserve dictation order within a writing flow, recheck replacement targets and coordinate clipboard access. Keep cancellation, feedback and recovery attached to each action. Report overload before accepting work that cannot be preserved.

## Interrupted recordings

With saving enabled, preserve audio incrementally in the background. Recover partial recordings on startup. Show cancelled, interrupted and failed attempts in normal History with distinct labels, filters, playback and explicit recovery. Warn on storage failure. Keep cancelled and interrupted attempts out of automatic retries and Paste last. Preserve permanent local storage under [recording retention](#recording-retention).

## What is still open

Consent controls, exclusion rules and retention for observing edits remain open, as does reliable evidence of a final send. This direction does not authorize new monitoring, uploads, training or sending messages.

Today Duma uses hosted AI and local arithmetic. Full cross-device sync remains a goal. Elliot confirmed daily Mac use in the [reliability handoff](https://github.com/ElliotDrel/duma/issues/54). Public release is a separate decision.

[Current implementation](architecture.md) · [Decisions to discuss](discussion.md) · [Evidence](audit-2026-12-21.md)
