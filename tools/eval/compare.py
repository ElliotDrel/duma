"""Compare saved writing outputs. No provider, filesystem discovery or persistence."""

import argparse
import hashlib
import json
import math
import random
import sys
from collections import Counter
from datetime import date
from statistics import median

HARNESS = 1
TIMINGS = ("provider", "auth", "storage", "queue", "paste", "end_to_end")
UNITS = ("input_tokens", "output_tokens", "audio_seconds")


def digest(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True, allow_nan=False).encode()).hexdigest()


def key(case, model, repeat):
    return digest([HARNESS, case["id"], case["stage"], case["request"], model, repeat])


def score(case, text):
    if case.get("uncertain"):
        return "uncertain"
    if text is None:
        return "missing"
    if text in case.get("reversals", []):
        return "meaning"
    if text in case["accepted"]:
        return "pass"
    if text.split() in [s.split() for s in case["accepted"]]:
        return "format"
    return "fail"


def distribution(values, total):
    values.sort()
    return dict(n=len(values), missing=total - len(values),
                median=median(values) if values else None,
                p95=values[math.ceil(.95 * len(values)) - 1] if values else None)


def cost(usage, rates):
    date.fromisoformat(rates["date"])
    for source in (usage, rates):
        if any(source[u] < 0 or not math.isfinite(source[u]) for u in UNITS):
            raise ValueError("invalid usage or price")
    return sum(usage[u] * rates[u] for u in UNITS)


def metrics(rows, rates):
    total = len(rows)
    observations = [r for r, _ in rows if r is not None]
    successes = sum(s == "pass" for _, s in rows)
    usage = {u: sum(r["usage"][u] for r in observations) for u in UNITS}
    dollars = cost(usage, rates)
    flags = {}
    for flag in ("retry", "fallback"):
        known = [r[flag] for r in observations if r.get(flag) is not None]
        flags[flag] = dict(n=len(known), missing=total - len(known),
                           rate=sum(known) / len(known) if known else None)
    return dict(scores=Counter(s for _, s in rows), tasks=total, observed=len(observations),
                ms={t: distribution([r["ms"][t] for r in observations
                                     if r["ms"].get(t) is not None], total) for t in TIMINGS},
                **flags, usage=usage, usd=dollars,
                usd_per_success=dollars / successes if successes else None)


def cohort(case, previous):
    old = previous.get(case["id"])
    if old is None:
        return "added"
    if key(old, {}, 0) != key(case, {}, 0):
        return "changed_input"
    if old != case:
        if not case.get("reason") or case.get("reason") == old.get("reason"):
            raise ValueError("record a new review reason")
        return "revised"
    return "unchanged"


def compare(data, today, weeks, repeats=1, force=False, blind=False):
    if weeks < 1 or repeats < 1:
        raise ValueError("positive window and repetitions required")
    cases, previous = data["cases"], data["previous"]
    for snapshot in (cases, previous):
        if len({c["id"] for c in snapshot}) != len(snapshot):
            raise ValueError("duplicate case")
        for case in snapshot:
            accepted = case["accepted"]
            if not isinstance(accepted, list) or not all(isinstance(s, str) for s in accepted):
                raise ValueError("expected a list of complete variants")
            if set(accepted).intersection(case.get("reversals", [])):
                raise ValueError("contradictory review")
    prior = {c["id"]: c for c in previous}
    models = data["models"]
    baseline, candidate = models
    if baseline == candidate or not all(m["revision"] for m in models):
        raise ValueError("specify distinct model configurations")
    if data["pass"] == "fixed":
        if baseline["prompt"] != candidate["prompt"] or baseline["params"] != candidate["params"]:
            raise ValueError("unmatched fixed pass")
    elif data["pass"] != "tuned":
        raise ValueError("unknown pass")

    history = {}
    for row in data["saved"]:
        age = (today - date.fromisoformat(row["date"])).days
        if age < 0:
            raise ValueError("future observation")
        history.setdefault(row["key"], []).append((age, row))

    pairs, reviews, plan = [], [], []
    results = [[], []]
    estimate = 0
    for case in cases:
        group = cohort(case, prior)
        for repeat in range(repeats):
            scores, texts = [], []
            for i, model in enumerate(models):
                token = key(case, model, repeat)
                matches = sorted(reversed(history.get(token, [])), key=lambda item: item[0])
                ages = [age for age, _ in matches]
                row = matches[0][1] if matches else None
                text = row["text"] if row else None
                result = score(case, text)
                results[i].append((row, result))
                texts.append(text)
                scores.append(result)
                reason = ("new" if not ages else "forced" if force else
                          "expired" if ages[0] >= weeks * 7 else "reuse")
                if reason != "reuse":
                    estimate += cost(case["estimate"], data["rates"][i])
                plan.append(dict(id=case["id"], model=i, repeat=repeat, key=token,
                                 ages_days=ages, action=reason))
            if blind:
                random.SystemRandom().shuffle(texts)
                reviews.append(dict(case=case, repeat=repeat, choices=texts))
            old_scores = ([score(prior[case["id"]], t) for t in texts]
                          if group == "revised" else None)
            pairs.append(dict(id=case["id"], stage=case["stage"], cohort=group,
                              previous_scores=old_scores,
                              scenario=case["scenario"], repeat=repeat, scores=scores,
                              regression=scores[0] == "pass" and scores[1] != "pass"))
    if blind:
        return reviews
    groups = {}
    for field in ("stage", "cohort"):
        groups[field] = {name: [Counter(p["scores"][i] for p in pairs if p[field] == name)
                                for i in range(2)] for name in sorted({p[field] for p in pairs})}
    return dict(source="offline replay", snapshot=digest(cases), previous=digest(previous),
                removed=sorted(prior.keys() - {c["id"] for c in cases}),
                comparison=data["pass"], models=models, pairs=pairs, **groups,
                rates=data["rates"], metrics=[metrics(rows, rate)
                                              for rows, rate in zip(results, data["rates"], strict=True)],
                plan=plan, estimated_refresh_usd=estimate, spent_usd=0)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--weeks", type=int, required=True)
    parser.add_argument("--repeats", type=int, default=1)
    parser.add_argument("--force", action="store_true")
    parser.add_argument("--blind", action="store_true")
    args = parser.parse_args()
    try:
        print(json.dumps(compare(json.load(sys.stdin), date.today(), **vars(args)),
                         indent=2, allow_nan=False))
    except (KeyError, TypeError, ValueError, IndexError, AttributeError, OverflowError):
        sys.exit("Invalid comparison bundle or options. See tools/eval/README.md.")
