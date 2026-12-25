# From thought to finished text

Duma helps people write at the speed they think, from the first idea to the words they choose to send. Start with speech, typing, pasted text or a draft already open in another app. Voice is the primary way to direct edits, whatever the source. The experience should be simple enough for anyone to install and use.

A model can rewrite a paragraph. Duma earns its place by knowing which paragraph to change, applying the writer's preferences without repeated prompting and returning the right words fast enough to keep the thought going. Learning from how people revise their work should make the next edit better.

## Confirmed direction (December 23, 2026)

- **Speed and performance first.** Optimize the whole interaction, including how soon the user can start the next thought. Protect meaning throughout. A fast edit that reverses an instruction fails.
- **Keep the app lightweight.** Run each step where it gives the best end-to-end result. Local work is welcome when it saves time. Measure latency, memory, storage and reliability before adding another service or implementation.
- **Sync across devices.** Keep as much permitted writing data as possible in the cloud. Make results, preferences and corrections available across devices without making insertion wait for sync. A calculation can run locally and still have a cloud record.
- **Learn how each person writes.** Elliot wants detailed evidence of how he speaks, develops a thought and edits it into finished writing. Compare speech with transcription, raw text with polish, and selections with spelling corrections. Evaluate candidate improvements against reviewed examples. New collection and model training require separate decisions. Keep the original recoverable. A paste, pause or later edit alone cannot establish intent or prove a send.
- **Keep the experience coherent.** Speaking and correcting selected text are first-class ways to write. Hands-free use, overlapping actions, recovery and Math Mode are real parts of the Mac workflow.
- **Treat implementation effort as abundant.** Replace entire systems when the result is better. Prior effort carries no weight. Compare outcomes, reliability, operating costs, migration safety and ongoing complexity. A shorter file alone proves little.

## Automatic polish

Start with natural cleanup. Remove filler and false starts, fix punctuation and honor clear self-corrections. As Duma learns the writer's preferences, adapt phrasing, rhythm and tone. **Never change the writer's intent.** What the writer means now takes precedence over their usual style.

For example, "Um, we should probably remove it" can become "We should probably remove it." Even for a direct writer, "Let's delete it" turns a suggestion into a decision. When in doubt, keep the original wording. A deliberate change of meaning comes from the writer through a correction or an explicit edit request.

## How we judge quality

Did the writer get the text they wanted, in the format they wanted, at that moment? Judge the result in the destination, including meaning, wording, tone and layout. Judge transcription separately. If the writer says "two bullets, call Sam, email Jo", a verbatim transcript can be accurate while a single paragraph still fails the task.

Keep the [evaluation set](https://github.com/ElliotDrel/duma/issues/11) current with real use. Add ordinary examples as vocabulary and workflows change, turn new failures into tests and correct old expectations when evidence warrants it. Record why an expectation changed. Compare competing versions on the same snapshot. Treat the final sent text as evidence of intent and flag uncertain cases for review. A writer can change their mind after a good edit.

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

Each piece of writing raises six questions. What was supplied? What changed and why? What text was prepared? What actually reached the destination? Which version did the user prefer? What failed? Unknown answers stay unknown. A shared record is one proposal for answering these questions. The schema and placement of individual steps remain open.

## What is still open

The end-to-end writing experience is the goal. How should Duma distinguish corrections from changes of mind? Consent, exclusions, recording retention, audio sync and evidence of a final send remain open. This direction does not authorize new monitoring, uploads, training or sending messages.

Today Duma uses hosted AI and local arithmetic. Full cross-device sync remains a goal. Elliot confirmed daily Mac use in the [reliability handoff](https://github.com/ElliotDrel/duma/issues/54). Public release is a separate decision.

[Current implementation](architecture.md) · [Decisions to discuss](discussion.md) · [Evidence](audit-2026-12-21.md)
