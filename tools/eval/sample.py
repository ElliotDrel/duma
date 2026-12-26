"""Emit a synthetic comparison bundle to stdout."""

import json
from copy import deepcopy

from compare import key


def example(name, stage, source, meaning, exact, *accepted, **review):
    return dict(id=name, scenario=name, stage=stage,
                request=dict(input=source, context="team chat", settings={"locale": "en-US"}),
                meaning=meaning, exact=exact, accepted=list(accepted),
                estimate=dict(input_tokens=30, output_tokens=15,
                              audio_seconds=4 if stage == "transcription" else 0), **review)


def sample():
    spoken = "two bullets call Sam email Jo"
    bullets = "- Call Sam\n- Email Jo"
    long = ("Um, tell the team we should probably remove the old banner after the review "
            "but keep the link and the blue button until we have heard back from design "
            "and everyone has had a chance to check the new layout on a phone.")
    cases = [
        example("list-audio", "transcription", {"synthetic_audio_id": "clip-1", "script": spoken},
                "Verbatim instruction", "all words", spoken),
        example("list", "polish", spoken, "Two tasks", "Markdown bullets and newline", bullets),
        example("list-in-chat", "delivered", spoken, "Two tasks", "Markdown bullets and newline", bullets),
        example("negation", "polish", "do not ship", "Block release", "not",
                "Do not ship.", "Don't ship.", reversals=["Ship."]),
        example("pause", "polish", ["meet Tuesday", "sorry Wednesday"],
                "Self-correction", "Wednesday", "Meet Wednesday."),
        example("long", "polish", long, "Tentative suggestion, retain both controls",
                "all conditions", "T" + long[5:]),
        example("math", "spell", "2+2=5", "Preserve supplied answer", "entire equation", "2+2=5"),
        example("correct", "spell", "Thanks!", "Keep tone", "punctuation", "Thanks!"),
        example("timeout", "delivered", "yes", "Raw fallback", "raw", "yes"),
        example("ambiguous", "delivered", "send it", "Unclear referent", "pending",
                "Send it.", uncertain=True),
        example("rare-name", "spell", "ask Xio", "Address Xio", "Xio", "Ask Xio.",
                reason="Reviewer confirmed Xio, not Xiao, for this team."),
        example("heading", "delivered", "heading launch", "New Markdown workflow",
                "level two heading", "## Launch"),
    ]
    for case in cases[:3]:
        case["task"] = "chat-list"
    previous = deepcopy(cases[:-1])
    previous[-1].update(accepted=["Ask Xiao."], reason="Initial spelling guess")
    models = [dict(revision=rev, prompt="Respect the task and preserve intent.",
                   params={"temperature": 0}) for rev in ("mock-a-1", "mock-b-1")]
    rates = [dict(date="2026-12-01", input_tokens=.000001, output_tokens=.000002,
                  audio_seconds=.0001) for _ in models]
    saved = []
    for case in cases:
        for i, model in enumerate(models):
            text = case["accepted"][0]
            if i:
                text = {"list-in-chat": "- Call Sam - Email Jo", "negation": "Ship.",
                        "rare-name": "Ask Xiao."}.get(case["id"], text)
            attempts = 2 if case["id"] == "pause" else 1
            saved.append(dict(key=key(case, model, 0), date="2026-12-24", text=text,
                              ms={"provider": (80 - 20 * i) * attempts, "queue": 2},
                              retry=attempts > 1, fallback=case["id"] == "timeout",
                              usage={u: n * attempts for u, n in case["estimate"].items()}))
    return {"pass": "fixed", "models": models, "rates": rates, "cases": cases,
            "previous": previous, "saved": saved}


if __name__ == "__main__":
    print(json.dumps(sample(), indent=2))
