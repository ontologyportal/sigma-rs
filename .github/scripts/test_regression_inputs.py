"""Exercise the nightly KB plan and report totals without a network or prover."""

import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

from regression_inputs import FULL, SOURCES, prepare
from regression_report import collect


class RegressionInputsTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.out = self.root / "regression-out"
        self.work = self.out / "work"
        self.work.mkdir(parents=True)

    def plan(self, tests, sources=()):
        for path, text in tests.items():
            target = self.root / path
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(text)
        (self.work / "tree.txt").write_text("\n".join(["Merge.kif", *sources, *tests]))
        prepare(self.work, self.root, "https://github.com/ontologyportal/sumo.git",
                "abc", ["Merge.kif"])

    def test_groups_are_disjoint_and_scenario_assumptions_stay_local(self):
        self.plan({
            "tests/DateTime/Ground/datetime_1.kif.tq": "",
            "tests/DateTime/WordProblems/Core/WP001.kif.tq": "(file DateTimeReasoning.kif)",
            "tests/DateTime/WordProblems/Full/WP001.kif.tq": "(file DateTimeWordProblems.kif)",
            "tests/DateTime/WordProblems/Assisted/WP001.kif.tq": "",
            "tests/Constraints/CSR029_1.kif.tq": "",
            "tests/Constraints/CSR059+1.kif.tq": "(include VehicleTransportation.kif)",
            "tests/Modals/KRS027^1.kif.tq": "(file tinyHOL.kif)",
            "tests/Spatial/GEG001+1.kif.tq": f"(include {FULL})",
            FULL: "# constituents\nMerge.kif\n",
        }, {f for files in SOURCES.values() for f in files})
        combined = []
        for name, count in dict(calendar=2, scenarios=2, default=1, tiny=1, flight=2).items():
            group = self.work / "suites" / name
            urls = (group / "tests.txt").read_text().splitlines()
            self.assertEqual(len(urls), count)
            combined.extend(urls)
            sources = (group / "sources.txt").read_text().splitlines()
            self.assertEqual("development/DateTimeWordProblems.kif" in sources, name == "scenarios")
            self.assertEqual("VehicleTransportation.kif" in sources, name == "flight")
        self.assertCountEqual(combined, (self.work / "tests.txt").read_text().splitlines())
        self.assertIn("https://raw.githubusercontent.com/ontologyportal/sumo/abc/tests/Spatial/GEG001%2B1.kif.tq", combined)

    def test_missing_dependency_is_reported(self):
        with self.assertRaisesRegex(ValueError, "DateTimeReasoning.kif"):
            self.plan({"tests/DateTime/Ground/example.kif.tq": ""})
        with self.assertRaisesRegex(ValueError, "Missing.kif"):
            self.plan({"tests/new.kif.tq": "(include Missing.kif)"})

    def test_old_snapshot_needs_no_calendar_or_flight_files(self):
        self.plan({"tests/original.kif.tq": "(file Merge.kif)"})
        self.assertEqual([p.name for p in (self.work / "suites").iterdir()], ["default"])

    def test_report_combines_groups_and_rejects_truncated_runs(self):
        self.plan({"tests/base.kif.tq": "", "tests/modal.kif.tq": "(file tinySUMO.kif)"},
                  SOURCES["tiny"])
        for group in (self.work / "suites").iterdir():
            (group / "config.xml").write_text("config")
            (group / "SUMO.lmdb").mkdir()
            (group / "SUMO.lmdb/data.mdb").write_text("data")
        runner = self.root / ".github/scripts/ci_regression.sh"
        runner.parent.mkdir(parents=True)
        shutil.copyfile(Path(__file__).with_name(runner.name), runner)
        binary = self.root / "target/release/sumo"
        binary.parent.mkdir(parents=True)
        binary.write_text("""#!/bin/bash
echo "Running test: ${!#}"
case "$3" in
  */default/config.xml)
    echo "  PASSED  (total 0.10s)"
    echo "Test Summary: 1 / 1 passed" ;;
  */tiny/config.xml)
    echo "  FALSE VERDICT  (total 0.20s)"
    if [[ -z "$TRUNCATE" ]]; then echo "Test Summary: 0 / 1 passed  1 FALSE VERDICT"; fi
    exit 1 ;;
  *) exit 2 ;;
esac
""")
        binary.chmod(0o755)
        env = dict(os.environ, OUT=str(self.out), REGRESSION_PART="native", SKIP_BUILD="1")
        subprocess.run(["bash", runner], env=env, capture_output=True, check=True)
        result = collect(self.out)["backends"][0]
        self.assertEqual((result["passed"], result["graded"], result["false_verdicts"]), (1, 2, 1))
        self.assertEqual(len(result["cases"]), 2)
        result = subprocess.run(["bash", runner], env=dict(env, TRUNCATE="1"), capture_output=True)
        self.assertEqual(result.returncode, 1)
        self.assertEqual((self.out / "sumo.tsv").read_text(), "")
