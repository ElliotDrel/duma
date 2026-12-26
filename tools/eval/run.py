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
        try:
            with wave.open(io.BytesIO(clip)) as source:
                frames = source.getnframes()
                if not frames:
                    raise ValueError("empty WAV")
                # The clip is seekable PCM. Reading the last frame checks its full extent.
                source.setpos(frames - 1)
                if len(source.readframes(1)) != source.getnchannels() * source.getsampwidth():
                    raise ValueError("truncated WAV")
        except (wave.Error, EOFError) as exc:
            raise ValueError("invalid WAV") from exc
        clips[case["id"]] = clip
    for job in work:
        case = cases[job["id"]]
        model = data["models"][job["model"]]
        row = adapter(deepcopy(model), case["stage"], deepcopy(case["request"]),
                      clips.get(case["id"]), job["repeat"])
        data["saved"].append(dict(row, key=job["key"], date=today.isoformat()))
    compare(data, today, weeks, repeats)  # Validate observations before returning the bundle.
    return data
