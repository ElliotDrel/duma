import hashlib
import io
import unittest
import wave
from datetime import date

from compare import compare
from run import execute
from sample import sample


class ExecutionTest(unittest.TestCase):
    def test_fixed_and_tuned_with_a_disposable_wav(self):
        day = date(2026, 12, 25)
        data = sample()
        data["saved"] = []
        data["cases"] = data["cases"][:3]
        data["previous"] = []
        with io.BytesIO() as stream:
            with wave.open(stream, "wb") as output:
                output.setparams((1, 2, 8000, 0, "NONE", ""))
                output.writeframes(bytes(16000))
            clip = stream.getvalue()
        data["cases"][0]["request"] = {"audio_sha256": hashlib.sha256(clip).hexdigest()}
        calls = []

        def model(config, stage, request, wav, repeat):
            self.assertNotIn("accepted", request)
            self.assertEqual(wav, clip if stage == "transcription" else None)
            calls.append((config["revision"], config["prompt"], stage, repeat))
            text = "two bullets call Sam email Jo" if wav else "- Call Sam\n- Email Jo"
            return dict(text=text, ms={"provider": 5}, retry=False, fallback=False,
                        usage=dict(input_tokens=0, output_tokens=0, audio_seconds=int(wav is not None)))

        for audio in ({}, {"list-audio": b"wrong"}):
            with self.assertRaisesRegex(ValueError, "WAV"):
                execute(data, day, 2, model, audio=audio)
        request = data["cases"][0]["request"]
        request["audio_sha256"] = hashlib.sha256(clip[:-2]).hexdigest()
        with self.assertRaisesRegex(ValueError, "truncated WAV"):
            execute(data, day, 2, model, audio={"list-audio": clip[:-2]})
        request["audio_sha256"] = hashlib.sha256(clip).hexdigest()
        self.assertEqual(calls, [])
        fixed = execute(data, day, 2, model, audio={"list-audio": clip})
        self.assertEqual(len(calls), 6)
        self.assertEqual(execute(fixed, day, 2, model), fixed)
        self.assertEqual(len(calls), 6)
        fixed["pass"] = "tuned"
        fixed["models"][1]["prompt"] = "Keep the list structure."
        tuned = execute(fixed, day, 2, model, audio={"list-audio": clip})
        self.assertEqual(len(calls), 9)
        self.assertEqual(calls[-1][1], "Keep the list structure.")
        self.assertEqual(compare(tuned, day, 2)["tasks"][1]["usd_per_success"], .0001)
        self.assertEqual(data["saved"], [])

    def test_blind_review_requires_one_delivery_per_linked_task(self):
        for index in (2, 8):
            with self.subTest(index=index), self.assertRaisesRegex(ValueError, "one delivered"):
                data = sample()
                data["cases"][index]["task"] = "other" if index == 2 else "chat-list"
                compare(data, date(2026, 12, 25), 2, blind=True)

    def test_task_cost_includes_failed_attempts_and_requires_complete_observations(self):
        day = date(2026, 12, 25)
        data = sample()
        tasks = compare(data, day, 2)["tasks"]
        self.assertEqual(tasks[0]["successes"], 1)
        self.assertEqual(tasks[1]["successes"], 0)
        self.assertIsNone(tasks[1]["usd_per_success"])
        self.assertAlmostEqual(tasks[1]["usd"], .00058)
        self.assertAlmostEqual(tasks[0]["usd_per_success"], .00058)
        data["saved"][0]["text"] = None
        missing = compare(data, day, 2)["tasks"][0]
        self.assertEqual(missing["missing"], 1)
        self.assertIsNone(missing["usd_per_success"])
        data["saved"].pop(0)
        self.assertIsNone(compare(data, day, 2)["tasks"][0]["usd_per_success"])
