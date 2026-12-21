# From thought to finished text

Elliot’s goal is to write at the speed he thinks, anywhere on his computer. Duma should preserve what he means, sound like him and improve through evidence from real use. Someone without technical knowledge should be able to install it and start writing.

## Confirmed direction · 2026-12-21

- **Meaning comes first.** A fluent sentence with a reversed instruction is a serious failure. Keep the original recoverable. Measure transcription, cleanup and spell check separately so the right stage gets fixed.
- **Optimize the whole interaction.** Question every step from shortcut press to actual insertion. Delete unnecessary work before simplifying, accelerating or automating it. Include recording startup, time after release, recovery and interference with the next action.
- **Collect evidence for a purpose.** Connect real failures to reviewed examples, compare alternatives and check whether changes improve writing. A paste, silence or a later edit alone cannot prove approval. What to observe and retain is still open.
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

Each piece of writing raises six questions. What was supplied? What changed and why? What text was prepared? What actually reached the destination? Which version did the user prefer? What failed? Unknown answers stay unknown. A shared record is one proposal for answering these questions. The schema and where each step runs remain open.

## What is still open

The working hypothesis is a personal writing utility across applications. A narrowly focused dictation tool, a Wispr Flow alternative, a unified writing experience, a personalized system and broader computer control have different boundaries. Elliot has confirmed the flow and goals, with the final boundary still under discussion.

Today Duma uses hosted AI and local arithmetic. Cloud-first has been the chosen direction. It leaves room to discuss where deterministic work, immediate recovery and eventual backup belong. Elliot confirmed daily Mac use in the [reliability handoff](https://github.com/ElliotDrel/duma/issues/54). Public release is a separate decision.

[Current implementation](architecture.md) · [Decisions to discuss](discussion.md) · [Evidence](audit-2026-12-21.md)
