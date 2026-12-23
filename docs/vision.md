# From thought to finished text

Duma should let people write at the speed they think, from the first spoken thought through editing to the words they choose to send. It should feel like one continuous experience inside the apps they already use. Someone without technical knowledge should be able to install it and start writing.

## Confirmed direction (December 23, 2026)

- **Speed and performance first.** Optimize the whole interaction, including how soon the user can start the next thought. Protect meaning throughout. A fast edit that reverses an instruction fails.
- **Keep the app lightweight.** Run each step where it gives the best end-to-end result. Local work is welcome when it saves time. Measure latency, memory, storage and reliability before adding another service or implementation.
- **Sync across devices.** Keep as much permitted writing data as possible in the cloud. Make results, preferences and corrections available across devices without making insertion wait for sync. A calculation can run locally and still have a cloud record.
- **Learn how each person writes.** Elliot wants detailed evidence of how he speaks, develops a thought and edits it into finished writing. Compare speech with transcription, raw text with polish, and selections with spelling corrections. Use reviewed examples to tune each model to real usage. Keep the original recoverable. A paste, pause or later edit alone cannot establish intent or prove a send.
- **Keep the experience coherent.** Speaking and correcting selected text are first-class ways to write. Hands-free use, overlapping actions, recovery and Math Mode are real parts of the Mac workflow.
- **Treat implementation effort as abundant.** Replace entire systems when the result is better. Prior effort carries no weight. Compare outcomes, reliability, operating costs, migration safety and ongoing complexity. A shorter file alone proves little.

## The writing flow Elliot approved

```text
        Speech               Selected text
           │                       │
     Transcription                 │
           │                       │
           └──────────┬────────────┘
                      │
                Original text
                      │
             Requested changes
          Polish · Spell check · Math
                      │
                 Final text
                      │
             Insert and verify
                      │
          Recover · Review · Improve
```

This describes the user’s experience. A selection can go straight to math. A spell check can leave correct text untouched. An explicit retry can stop at History. The user can start speaking again while an earlier result finishes.

Each piece of writing raises six questions. What was supplied? What changed and why? What text was prepared? What actually reached the destination? Which version did the user prefer? What failed? Unknown answers stay unknown. A shared record is one proposal for answering these questions. The schema and placement of individual steps remain open.

## What is still open

The end-to-end writing experience is the goal. Which edits should Duma make automatically, and which require a request? How should Duma distinguish corrections from changes of mind? Consent, exclusions, recording retention, audio sync and evidence of a final send remain open. This direction does not authorize new monitoring, uploads, training or sending messages.

Today Duma uses hosted AI and local arithmetic. Full cross-device sync remains a goal. Elliot confirmed daily Mac use in the [reliability handoff](https://github.com/ElliotDrel/duma/issues/54). Public release is a separate decision.

[Current implementation](architecture.md) · [Decisions to discuss](discussion.md) · [Evidence](audit-2026-12-21.md)
