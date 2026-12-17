"""Exercise the Pages pipeline using the same artifact layout as Actions."""

import unittest
from pathlib import Path
from tempfile import TemporaryDirectory

from merge_regression_results import merge
from regression_report import BACKENDS, collect, diff_runs, render, summarize


class RegressionReportTest(unittest.TestCase):
    def setUp(self):
        root = TemporaryDirectory()
        self.addCleanup(root.cleanup)
        self.parts = Path(root.name) / "parts"
        self.output = Path(root.name) / "report"
        for key in ("prepare", *BACKENDS, "tptp"):
            part = self.parts / f"regression-results-{key}"
            (part / "logs").mkdir(parents=True)
            (part / "status").write_text("GREEN\n")
            if key == "tptp":
                (part / "tptp.tsv").write_text("ABC001\tTheorem\tTheorem\n")
            if key not in BACKENDS:
                continue
            (part / "sumo.tsv").write_text(f"{key}\t1\t2\t0\n")
            cases = [
                "Running test: https://example.org/rev/tests/A/same.kif.tq\n"
                "  PASSED  (total 0.25s)\n  % SZS status Theorem for same\n"
                "Proof (SUO-KIF):\n(<proof>)\n",
                "Running test: https://example.org/rev/tests/B/same.kif.tq\n"
                "  FAILED  (total 1.50s)\n    expected: yes\n",
            ]
            if key == "eprover":
                cases.reverse()
                (part / "meta.tsv").write_text("eprover_version\tE 3\n")
            (part / "logs" / f"{key}.log").write_text("".join(cases))

    def test_four_provers_with_reordered_cases_and_legacy_history(self):
        merge(self.parts, self.output)
        data = collect(self.output)
        self.assertEqual(data["status"], "GREEN")
        self.assertEqual(data["meta"]["eprover_version"], "E 3")
        previous = collect(self.output)
        previous["backends"].pop()
        case = previous["backends"][0]["cases"][0]
        case["label"] = case["label"].replace("/rev/", "/old/")
        case["verdict"] = "FAILED"
        delta = diff_runs(data, previous)
        self.assertEqual(delta["backends"]["native"]["flips"], [("A/same", "FAILED", "PASSED")])
        self.assertNotIn("eprover", delta["backends"])
        page = render(data, delta, [summarize(data), summarize(previous)], None)
        for label in ("SUPr", "Vampire", "Vampire WASM", "EProver"):
            self.assertIn(f'<th scope="col">{label}', page)
        self.assertEqual(page.count('<tr data-path='), 2)
        first = page.split('data-path="A/same"')[1].split("</tr>")[0]
        self.assertEqual(first.count("0.25s"), 4)
        self.assertEqual(first.count("&lt;proof&gt;"), 4)

    def test_missing_suite_keeps_other_results(self):
        (self.parts / "regression-results-eprover").rename(self.parts / "unavailable")
        merge(self.parts, self.output)
        data = collect(self.output)
        page = render(data, None, [summarize(data)], None)
        self.assertIn("RUN INCOMPLETE", page)
        self.assertEqual(page.count("No result recorded"), 2)
        self.assertEqual(page.count("0.25s"), 3)
