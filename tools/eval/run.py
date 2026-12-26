"""Execute an offline comparison using an explicitly supplied adapter and WAV bytes."""

import hashlib
import io
import wave
from copy import deepcopy

from compare import compare


def execute(bundle, today, weeks, adapter, *, audio=None, repeats=1, force=False):
    """Return a new bundle. Do not load executable code or file paths from a case."""
    data = deepcopy(bundle)
    report = compare(data, today, weeks, repeats, force)
    cases = {c["id"]: c for c in data["cases"]}
    work = [job for job in report["plan"] if job["action"] != "reuse"]
    clips = {}
    for job in work:
        case = cases[job["id"]]
        if case["stage"] != "transcription" or case["id"] in clips:
            continue
        clip = (audio or {}).get(case["id"])
        if not clip or hashlib.sha256(clip).hexdigest() != case["request"].get("audio_sha256"):
            raise ValueError("missing or changed WAV")
        with wave.open(io.BytesIO(clip)) as source:
            if not source.getnframes():
                raise ValueError("empty WAV")
        clips[case["id"]] = clip
    for job in work:
        case = cases[job["id"]]
        model = data["models"][job["model"]]
        row = adapter(deepcopy(model), case["stage"], deepcopy(case["request"]),
                      clips.get(case["id"]), job["repeat"])
        data["saved"].append(dict(row, key=job["key"], date=today.isoformat()))
    compare(data, today, weeks, repeats)  # Validate observations before returning the bundle.
    return data
