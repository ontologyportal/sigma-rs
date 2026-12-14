"""Collect independently uploaded suites into the report's input directory."""

import json
import shutil
import sys
from pathlib import Path

from regression_report import read_tsv

BACKENDS = ("native", "subprocess", "embedded")


def read(path: Path) -> str:
    return path.read_text() if path.is_file() else ""


def merge(parts: Path, output: Path) -> None:
    logs = output / "logs"
    logs.mkdir(parents=True, exist_ok=True)
    preparation = parts / "regression-results-prepare"
    meta = dict(read_tsv(preparation / "meta.tsv"))
    jobs_path = parts / "jobs.json"
    jobs = json.loads(read(jobs_path) or "{}").get("jobs", [])
    # Called workflow jobs include their caller chain before the job name.
    conclusions = {job["name"].rsplit(" / ", 1)[-1]: job["conclusion"] for job in jobs}
    outcomes = {}
    summary = []
    for name in ("prepare", *BACKENDS, "tptp"):
        part = parts / f"regression-results-{name}"
        for log in (part / "logs").glob("*.log"):
            shutil.copyfile(log, logs / log.name)

        complete = read(part / "status").strip() == "GREEN"
        if name == "prepare":
            outcomes[name] = "Complete" if complete else "Preparation failed or results unavailable"
            continue

        if name in BACKENDS:
            rows = read_tsv(part / "sumo.tsv")
            if len(rows) == 1 and len(rows[0]) == 4 and rows[0][0] == name:
                summary.append(rows[0])
            else:
                complete = False
                summary.append([name, "", "", ""])
        else:
            tptp = read(part / "tptp.tsv")
            (output / "tptp.tsv").write_text(tptp)
            complete = complete and bool(tptp.strip())

        vampire_version = dict(read_tsv(part / "meta.tsv")).get("vampire_version")
        if vampire_version:
            meta["vampire_version"] = vampire_version
        reported = read(part / "outcome").strip()
        if complete:
            outcomes[name] = "Complete"
        elif reported and reported != "Complete":
            outcomes[name] = reported
        else:
            conclusion = conclusions.get(f"regression ({name})")
            outcomes[name] = {
                "timed_out": "Job timed out before uploading complete results",
                "cancelled": "Job canceled before uploading complete results",
                "failure": "Job failed before uploading complete results",
            }.get(conclusion, "Suite incomplete or results unavailable")

    status = "GREEN" if all(value == "Complete" for value in outcomes.values()) else "FAIL"
    meta["result"] = status
    (output / "meta.tsv").write_text("".join(f"{key}\t{value}\n" for key, value in meta.items()))
    (output / "sumo.tsv").write_text("".join("\t".join(row) + "\n" for row in summary))
    (output / "outcomes.tsv").write_text("".join(f"{key}\t{value}\n" for key, value in outcomes.items()))
    (output / "status").write_text(status + "\n")


if __name__ == "__main__":
    merge(Path(sys.argv[1]), Path(sys.argv[2]))
