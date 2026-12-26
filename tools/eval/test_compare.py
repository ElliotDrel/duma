import json
import unittest
from datetime import date

from compare import compare, metrics, score
from sample import sample


class ReplayTest(unittest.TestCase):
    def setUp(self):
        self.data = json.loads(json.dumps(sample()))

    def report(self, **options):
        return compare(self.data, date(2026, 12, 25), weeks=2, **options)

    def test_empty_snapshot_is_not_a_comparison(self):
        self.data["cases"] = []
        with self.assertRaisesRegex(ValueError, "current case"):
            self.report()

    def test_blind_review_validates_both_rate_cards(self):
        self.data["rates"][1]["input_tokens"] = -1
        with self.assertRaises(ValueError):
            self.report(blind=True)
        self.data["rates"].pop()
        with self.assertRaisesRegex(ValueError, "rate card"):
            self.report(blind=True)

    def test_incomplete_pair_is_neither_a_regression_nor_a_blind_choice(self):
        self.data["saved"][1]["text"] = None
        pair = self.report()["pairs"][0]
        self.assertEqual(pair["scores"], ["pass", "missing"])
        self.assertFalse(pair["regression"])
        with self.assertRaisesRegex(ValueError, "two saved outputs"):
            self.report(blind=True)

    def test_invalid_timings_do_not_enter_the_report(self):
        for value in (-1, True, float("nan"), float("inf")):
            with self.subTest(value=value), self.assertRaisesRegex(ValueError, "invalid timing"):
                self.data["saved"][0]["ms"]["provider"] = value
                self.report()

    def test_review_changes_and_failures(self):
        report = self.report()
        pairs = {p["id"]: p for p in report["pairs"]}
        self.assertEqual(pairs["list-audio"]["scores"], ["pass", "pass"])
        self.assertEqual(pairs["list"]["scores"], ["pass", "pass"])
        self.assertEqual(pairs["list-in-chat"]["scores"], ["pass", "format"])
        self.assertTrue(pairs["list-in-chat"]["regression"])
        self.assertEqual(pairs["negation"]["scores"], ["pass", "meaning"])
        self.assertEqual(score(self.data["cases"][3], "Don't ship."), "pass")
        self.assertEqual(pairs["ambiguous"]["scores"], ["uncertain"] * 2)
        self.assertEqual(pairs["rare-name"]["previous_scores"], ["fail", "pass"])
        self.assertEqual(pairs["rare-name"]["scores"], ["pass", "fail"])
        self.assertEqual(report["cohort"]["added"], [{"pass": 1}] * 2)
        self.assertEqual(report["cohort"]["unchanged"][1]["pass"], 7)
        del self.data["cases"][-2]["reason"]
        with self.assertRaises(ValueError):
            self.report()

    def test_reuse_and_invalidation(self):
        first = self.report()
        self.assertEqual(first, self.report())
        self.assertEqual(first["estimated_refresh_usd"], 0)
        self.data["cases"][0]["request"]["context"] = "notes"
        report = self.report()
        self.assertEqual([p["id"] for p in report["plan"] if p["action"] != "reuse"],
                         ["list-audio"] * 2)
        self.assertEqual(report["pairs"][0]["scores"], ["missing"] * 2)
        self.assertGreater(report["estimated_refresh_usd"], 0)
        self.assertEqual(report["spent_usd"], 0)

    def test_refresh_and_repeats(self):
        forced = self.report(force=True)
        self.assertGreater(forced["estimated_refresh_usd"], 0)
        self.assertEqual(forced["estimated_refresh_usd"],
                         self.report(repeats=2)["estimated_refresh_usd"])
        self.data["saved"][0]["date"] = "2026-12-11"
        self.assertEqual(self.report()["plan"][0]["action"], "expired")
        self.data["saved"].append(dict(self.data["saved"][0], date="2026-12-25"))
        latest = self.report()["plan"][0]
        self.assertEqual(latest["ages_days"], [0, 14])
        self.assertEqual(latest["action"], "reuse")

    def test_reprice_and_missing_timings(self):
        stages = self.report()["metrics"]
        self.assertEqual({s: rows[0]["samples"] for s, rows in stages.items()},
                         {"transcription": 1, "polish": 4, "spell": 3, "delivered": 4})
        result = stages["transcription"][0]
        self.assertEqual(result["ms"]["provider"]["p95"], 80)
        self.assertEqual(result["ms"]["paste"]["missing"], 1)
        self.assertEqual(stages["delivered"][0]["fallback"]["rate"], 1 / 4)
        self.assertEqual(result["usage"]["audio_seconds"], 4)
        self.data["rates"][0]["audio_seconds"] *= 2
        new = self.report()
        self.assertGreater(new["metrics"]["transcription"][0]["usd_per_success"],
                           result["usd_per_success"])
        self.assertEqual(new["estimated_refresh_usd"], 0)

    def test_retry_bills_both_attempts(self):
        for row in self.report()["metrics"]["polish"]:
            self.assertEqual(row["retry"]["rate"], .25)
            self.assertEqual(row["usage"], dict(input_tokens=150, output_tokens=75, audio_seconds=0))
            self.assertAlmostEqual(row["usd"], .0003)

    def test_invalid_observation_cannot_cancel_positive_usage(self):
        for value in (-1, float("inf"), float("nan"), True):
            self.data["saved"][2]["usage"]["input_tokens"] = value
            with self.assertRaises(ValueError):
                self.report()

    def test_listed_reversal_fails_even_when_the_preferred_wording_is_uncertain(self):
        case = dict(uncertain=True, reversals=["Approve."])
        self.assertEqual(score(case, "Approve."), "meaning")
        self.assertEqual(score(case, "Review."), "uncertain")
        self.assertEqual(score(case, None), "missing")

    def test_no_stage_unit_cost_with_partial_usage_coverage(self):
        observed = self.data["saved"][0]
        rows = [(observed, "pass"), (None, "missing")]
        stage = metrics(rows, self.data["rates"][0])
        self.assertEqual(stage["observed"], 1)
        self.assertIsNone(stage["usd_per_success"])

    def test_missing_precedes_uncertain(self):
        self.data["saved"][18]["text"] = None
        self.data["saved"].pop(19)
        self.assertEqual(self.report()["pairs"][9]["scores"], ["missing", "missing"])

    def test_metadata_does_not_change_cohort(self):
        self.data["cases"][0]["reason"] = "Proofread"
        self.data["cases"][1]["estimate"]["input_tokens"] += 1
        self.assertEqual([p["cohort"] for p in self.report()["pairs"][:2]], ["unchanged"] * 2)

    def test_reveal_after_blind_review(self):
        blind = self.report(blind=True)
        report = self.report(reveal=True)
        for sheet, pair in zip(blind, report["pairs"], strict=True):
            self.assertEqual(set(sheet), {"id", "stage", "request", "repeat", "choices"})
            self.assertEqual((sheet["id"], sheet["repeat"]), (pair["id"], pair["repeat"]))
            self.assertCountEqual(sheet["choices"], pair["outputs"])
        self.assertEqual(report["pairs"][3]["outputs"], ["Do not ship.", "Ship."])
        self.assertNotIn("outputs", self.report()["pairs"][3])

    def test_blind_and_tuned(self):
        blind = self.report(blind=True)
        self.assertNotIn("mock-", json.dumps(blind))
        self.assertCountEqual(blind[3]["choices"], ["Ship.", "Do not ship."])
        self.data["models"][1]["prompt"] = "New prompt"
        with self.assertRaises(ValueError):
            self.report()
        self.data["pass"] = "tuned"
        self.assertEqual(self.report()["stage"]["spell"][1], {"missing": 3})

    def test_reject_ambiguous_answer_keys(self):
        case = self.data["cases"][3]
        for invalid in ("Do not ship.", ["Ship."]):
            case["accepted"] = invalid
            with self.assertRaises(ValueError):
                self.report()
