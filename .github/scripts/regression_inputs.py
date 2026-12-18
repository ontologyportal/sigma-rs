"""Group pinned SUMO tests by the knowledge base needed by the CLI."""

from pathlib import Path
import re
import sys
from urllib.parse import quote

BASE = ("Merge.kif", "Mid-level-ontology.kif")
CALENDAR = (*BASE, "DateTime.kif", "development/DateTimeReasoning.kif")
SOURCES = {
    "calendar": CALENDAR,
    "scenarios": (*CALENDAR, "Media.kif", "FinancialOntology.kif", "TransportDetail.kif",
                  "development/DateTimeWordProblems.kif"),
    "flight": (*BASE, "Transportation.kif", "NavalModeling.kif",
               "VehicleTransportation.kif", "WorldAirports.kif"),
    "tiny": ("tinySUMO.kif", "tinyHOL.kif"),
}

# SUMO uses one plain (file ...) or (include ...) declaration per line.
DECLARATION = re.compile(r'^\s*\((?:file|include)\s+"?([^"()\s]+)"?\s*\)', re.MULTILINE)
FULL = "tests/axiom-sets/full.sources"


def suite(path, required):
    if "DateTimeWordProblems.kif" in required or path.startswith((
        "tests/DateTime/WordProblems/Assisted/", "tests/DateTime/WordProblems/Full/"
    )):
        return "scenarios"
    # The original datetime_N tests have no file declarations.
    if path.startswith("tests/DateTime/") or "DateTimeReasoning.kif" in required:
        return "calendar"
    # CSR029 through CSR040 predate explicit include declarations.
    if "VehicleTransportation.kif" in required or re.search(r"/CSR(029|03[0-9]|040)_1\.kif\.tq$", path):
        return "flight"
    if "tinySUMO.kif" in required or "tinyHOL.kif" in required:
        return "tiny"
    return "default"


def prepare(work, snapshot, repo, commit, defaults):
    paths = (work / "tree.txt").read_text().splitlines()
    available = set(paths)
    base = repo.removesuffix(".git").replace("https://github.com/", "https://raw.githubusercontent.com/")
    # Muscles moved to the root in newer SUMO snapshots.
    muscles = "Muscles.kif" if "Muscles.kif" in available else "development/Muscles.kif"
    defaults = [*defaults, muscles]
    for source in defaults:
        if source not in available:
            print(f"Constituent unavailable at this revision: {source}")
    sources = dict(SOURCES, default=[f for f in defaults if f in available])
    groups = {"default": []}
    urls = []
    for path in paths:
        if not path.startswith("tests/") or not path.endswith(".kif.tq"):
            continue
        required = set(DECLARATION.findall((snapshot / path).read_text()))
        if FULL in required:
            required.remove(FULL)
            required.update(line.strip() for line in (snapshot / FULL).read_text().splitlines()
                            if line.strip() and not line.startswith("#"))
        name = suite(path, {Path(f).name for f in required})
        # Check the curated lists instead of silently admitting scenario
        # assumptions into a shared KB when a test adds a new dependency.
        missing = {
            f for f in required
            if f not in sources[name] and f"development/{f}" not in sources[name]
        }
        if missing:
            raise ValueError(f"{path}: {name} KB does not load {sorted(missing)}")
        url = f"{base}/{commit}/{quote(path)}"
        groups.setdefault(name, []).append(url)
        urls.append(url)
    if not urls:
        raise ValueError(f"No inference tests at {commit}")
    (work / "tests.txt").write_text("".join(url + "\n" for url in urls))
    for name, tests in groups.items():
        folder = work / "suites" / name
        folder.mkdir(parents=True, exist_ok=True)
        missing = set(sources[name]) - available
        if missing:
            raise ValueError(f"{name} tests require missing files at {commit}: {sorted(missing)}")
        (folder / "sources.txt").write_text("".join(f + "\n" for f in sources[name]))
        (folder / "tests.txt").write_text("".join(url + "\n" for url in tests))
        print(f"{name}: {len(tests)} tests")


if __name__ == "__main__":
    prepare(Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[3], sys.argv[4], sys.argv[5:])
