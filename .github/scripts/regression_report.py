#!/usr/bin/env python3
"""Render .github/scripts/ci_regression.sh results as a static Pages site.

Reads the structured output directory ci_regression.sh produced (meta.tsv,
sumo.tsv, tptp.tsv, logs/*.log) and writes:

    <out>/index.html    the report page (self-contained, no external assets)
    <out>/results.json  this run's full parsed results (also next run's diff base)
    <out>/history.json  compact per-run summaries, newest first
    <out>/badge.json    a shields.io endpoint (https://img.shields.io/endpoint)

Nothing is graded: the page prints each test's outcome as reported by the
CLI, and — when the previous deploy's results.json / history.json are
supplied — shows what changed since the last run and a history table.  The
workflow fetches those two files from the live Pages site before building,
so history accumulates across deploys with no storage beyond the site
itself.

Usage: regression_report.py --results regression-out --out site
           [--run-url URL] [--prev results.json] [--history history.json]
"""

import argparse
import html
import json
import re
import sys
from pathlib import Path
from urllib.parse import unquote, urlsplit

BACKENDS = {
    "native": "SUPr",
    "subprocess": "Vampire",
    "embedded": "Vampire WASM",
    "eprover": "EProver",
}


def case_path(case):
    """Ignore the pinned revision but retain subdirectories across runs."""
    path = unquote(urlsplit(case.get("label", "")).path)
    if "/tests/" in path:
        path = path.split("/tests/", 1)[1]
    elif path.startswith("tests/"):
        path = path[6:]
    else:
        return case["name"]
    return path.removesuffix(".kif.tq")



HISTORY_LIMIT = 300  # runs kept in history.json

VERDICT_RE = re.compile(
    r"^  (PASSED|FAILED|FALSE VERDICT|INFO|ERROR)\s*(?:\(total (\d+\.\d+)s\))?")
SZS_RE = re.compile(r"^  % SZS status (\S+) for (\S+)")
# The KIF proof pretty-printer colors its output even under `--ugly`.
ANSI_RE = re.compile(r"\x1b\[[0-9;]*m")


def read_tsv(path: Path):
    if not path.exists():
        return []
    rows = []
    for line in path.read_text().splitlines():
        if line.strip():
            rows.append(line.split("\t"))
    return rows


def parse_suite_log(path: Path):
    """Per-test cases from one `sumo test --ugly` transcript.

    A `--proof kif` run appends a flush-left `Proof (SUO-KIF):` block after a
    solved case's SZS line; it is captured verbatim into the case's "proof"
    until the next case (or the trailing summary) starts.
    """
    cases, case, in_proof = [], None, False
    for raw in path.read_text(errors="replace").splitlines():
        line = ANSI_RE.sub("", raw)
        if line.startswith("Running test: ") or line.startswith("Test Summary:"):
            in_proof = False
            if not line.startswith("Running test: "):
                case = None
                continue
            case = {"label": line[len("Running test: "):].strip(),
                    "verdict": "ERROR", "secs": None, "szs": None,
                    "detail": [], "proof": None}
            name = case["label"].rsplit("/", 1)[-1]
            case["name"] = re.sub(r"\.(kif\.tq|p|tptp)$", "", name)
            cases.append(case)
            continue
        if case is None:
            continue
        if in_proof:
            case["proof"].append(line)
            continue
        if line == "Proof (SUO-KIF):":
            case["proof"] = []
            in_proof = True
            continue
        m = VERDICT_RE.match(line)
        if m:
            case["verdict"] = m.group(1)
            case["secs"] = float(m.group(2)) if m.group(2) else None
            continue
        m = SZS_RE.match(line)
        if m:
            case["szs"] = m.group(1)
            continue
        if line.startswith("    ") and line.strip() and line.strip() != "Proof:":
            case["detail"].append(line.strip())
    for c in cases:
        if c["proof"] is not None:
            c["proof"] = "\n".join(c["proof"]).strip("\n") or None
    return cases


def collect(results: Path):
    meta = {k: v for k, v in read_tsv(results / "meta.tsv")}
    status = (results / "status").read_text().strip() \
        if (results / "status").exists() else "FAIL"

    outcomes = dict(read_tsv(results / "outcomes.tsv"))
    backends = []
    for backend, passed, graded, fv in read_tsv(results / "sumo.tsv"):
        log = results / "logs" / f"{backend}.log"
        backends.append({
            "backend": backend,
            "passed": int(passed) if passed else None,
            "graded": int(graded) if graded else None,
            "false_verdicts": int(fv) if fv else 0,
            "cases": parse_suite_log(log) if log.exists() else [],
        })

    # vampire_szs is "" when vampire wasn't on PATH for this run (or, for an
    # older results.json fed in as --prev, when the column didn't exist yet).
    tptp = [{"name": r[0], "szs": r[1], "vampire_szs": r[2] if len(r) > 2 else ""}
            for r in read_tsv(results / "tptp.tsv")]
    return {"meta": meta, "status": status, "outcomes": outcomes, "backends": backends, "tptp": tptp}


# ------------------------------------------------------------------ diffs

def diff_runs(cur: dict, prev: dict | None):
    """Per-test changes between this run and the previous one.

    Returns {"backends": {name: {"flips": [(test, old, new)], "added": [...],
    "removed": [...]}}, "tptp": {"sigma": [(name, old, new)],
    "vampire": [(name, old, new)]}} — or None when there is no comparable
    previous data. A TPTP flip only counts when both runs have a
    (non-empty) status for that prover — a run where vampire wasn't
    installed doesn't register as every problem "changing".
    """
    if not prev or "backends" not in prev:
        return None
    prev_backends = {b["backend"]: {case_path(c): c["verdict"] for c in b.get("cases", [])}
                     for b in prev["backends"] if b.get("passed") is not None}
    out = {"backends": {}, "tptp": {}}
    for b in cur["backends"]:
        old = prev_backends.get(b["backend"])
        if old is None or not old or b["passed"] is None or not b["cases"]:
            continue
        new = {case_path(c): c["verdict"] for c in b["cases"]}
        out["backends"][b["backend"]] = {
            "flips":   [(n, old[n], v) for n, v in sorted(new.items())
                        if n in old and old[n] != v],
            "added":   sorted(set(new) - set(old)),
            "removed": sorted(set(old) - set(new)),
        }
    for prover, key in (("sigma", "szs"), ("vampire", "vampire_szs")):
        old_tptp = {t["name"]: t[key] for t in prev.get("tptp", []) if t.get(key)}
        out["tptp"][prover] = [(t["name"], old_tptp[t["name"]], t[key]) for t in cur["tptp"]
                               if t.get(key) and t["name"] in old_tptp
                               and old_tptp[t["name"]] != t[key]]
    return out


SOLVED = ("Theorem", "Unsatisfiable")


def summarize(data: dict) -> dict:
    """The compact per-run record appended to history.json."""
    solved = sum(t["szs"] in SOLVED for t in data["tptp"])
    vampire_rows = [t for t in data["tptp"] if t.get("vampire_szs")]
    return {
        "date": data["meta"].get("date_utc", ""),
        "sigma_commit": data["meta"].get("sigma_commit", "")[:12],
        "sumo_commit": data["meta"].get("sumo_commit", "")[:12],
        "backends": {b["backend"]: {"passed": b["passed"], "graded": b["graded"],
                                    "false_verdicts": b["false_verdicts"]}
                     for b in data["backends"]},
        "tptp": {"solved": solved, "total": len(data["tptp"])},
        "vampire_tptp": {"solved": sum(t["vampire_szs"] in SOLVED for t in vampire_rows),
                         "total": len(vampire_rows)} if vampire_rows else None,
    }


# ---------------------------------------------------------------- HTML

CSS = """
:root {
  --bg: #f6f7f9; --card: #ffffff; --ink: #1a2027; --muted: #67707c;
  --line: #e3e6ea; --green: #1a7f37; --green-bg: #e6f4ea; --red: #c62828;
  --red-bg: #fdecea; --amber: #9a6700; --amber-bg: #fff3d6; --gray: #57606a;
  --gray-bg: #eef1f4; --link: #0b62c4; --mono: ui-monospace, SFMono-Regular,
  Menlo, Consolas, monospace;
}
@media (prefers-color-scheme: dark) { :root {
  --bg: #14181d; --card: #1c2229; --ink: #e8ecf1; --muted: #98a2ad;
  --line: #2c343d; --green: #4ecb71; --green-bg: #16301f; --red: #ff7369;
  --red-bg: #3a1f1d; --amber: #e3b341; --amber-bg: #35301a; --gray: #9aa4af;
  --gray-bg: #262d35; --link: #58a6ff;
}}
* { box-sizing: border-box; }
body { margin: 0; background: var(--bg); color: var(--ink);
  font: 15px/1.5 system-ui, -apple-system, "Segoe UI", sans-serif; }
a { color: var(--link); text-decoration: none; }
a:hover { text-decoration: underline; }
main { max-width: 1320px; margin: 0 auto; padding: 2rem 1.25rem 4rem; }
nav { margin-bottom: 1rem; }
nav button, nav a { display: inline-block; padding: .45rem .85rem; font: inherit;
  color: var(--link); background: var(--card); border: 1px solid var(--line);
  border-radius: 8px; cursor: pointer; }
nav button:hover { text-decoration: underline; }
nav [hidden] { display: none; }
h1 { font-size: 1.5rem; margin: 0; }
h2 { font-size: 1.1rem; margin: 2.2rem 0 .8rem; }
.banner { display: flex; flex-wrap: wrap; align-items: center; gap: .8rem;
  margin: 1.2rem 0 .4rem; }
.state { font-weight: 700; padding: .35rem .9rem; border-radius: 999px; }
.state.fail { color: var(--red); background: var(--red-bg); }
.meta { color: var(--muted); font-size: .86rem; }
.meta code, td code, .mono { font-family: var(--mono); font-size: .86em; }
.card { background: var(--card); border: 1px solid var(--line);
  border-radius: 10px; padding: .4rem 1rem; overflow-x: auto; }
table { border-collapse: collapse; width: 100%; }
th, td { text-align: left; padding: .45rem .7rem; white-space: nowrap; }
th { color: var(--muted); font-size: .78rem;
  letter-spacing: .04em; border-bottom: 1px solid var(--line); }
tr + tr td { border-top: 1px solid var(--line); }
.pill { display: inline-block; padding: .1rem .55rem; border-radius: 999px;
  font-size: .8rem; font-weight: 600; }
.pill.ok    { color: var(--green); background: var(--green-bg); }
.pill.fail  { color: var(--red);   background: var(--red-bg); }
.pill.warn  { color: var(--amber); background: var(--amber-bg); }
.pill.info  { color: var(--gray);  background: var(--gray-bg); }
.delta-up   { color: var(--green); }
.delta-down { color: var(--red); }
pre.kif { margin: .3rem 0 .4rem; padding: .6rem .8rem; background: var(--gray-bg);
  border-radius: 8px; overflow: auto; max-height: 24rem; max-width: 72ch;
  font: .78rem/1.45 var(--mono); }
code.szs-solved { color: var(--green); font-weight: 700; }
.matrix { max-height: 70vh; padding: 0; }
.matrix table { table-layout: fixed; min-width: 1090px; border-collapse: separate; border-spacing: 0; }
.matrix th { position: sticky; top: 0; background: var(--card); z-index: 2;
  color: var(--ink); font-size: .94rem; letter-spacing: normal; padding-block: .8rem; }
.matrix :is(th, td):first-child { position: sticky; left: 0; background: var(--card);
  border-right: 1px solid var(--line); width: 28%; z-index: 1; }
.matrix th:first-child { z-index: 3; }
.matrix td, .matrix th { white-space: normal; overflow-wrap: anywhere; }
.matrix tbody tr:hover td { background: var(--gray-bg); }
.matrix small { display: block; font-weight: normal; color: var(--muted); }
.result, .filters { display: flex; align-items: center; gap: .5rem; flex-wrap: wrap; }
.result { font-variant-numeric: tabular-nums; font-size: .84rem; }
.filters { gap: 1rem; margin-bottom: .8rem; font-size: .9rem; }
.filters input[type=search], dialog { background: var(--card); color: var(--ink);
  border: 1px solid var(--line); border-radius: 8px; padding: .6rem .8rem; }
.filters input[type=search] { width: min(100%, 22rem); font: inherit; }
.matrix button { border: none; background: transparent; color: var(--link); cursor: pointer; }
.matrix button:hover { text-decoration: underline; }
dialog { width: min(90vw, 64rem); overflow-wrap: anywhere; }
dialog::backdrop { background: #0008; }
dialog button { float: right; cursor: pointer; }
dialog pre.kif { max-width: none; max-height: 70vh; }
footer { margin-top: 3rem; color: var(--muted); font-size: .82rem; }
"""

PILL = {
    "PASSED": ("ok", "passed"), "FAILED": ("fail", "failed"),
    "FALSE VERDICT": ("fail", "FALSE VERDICT"), "INFO": ("info", "info"),
    "ERROR": ("warn", "error"),
}


def pill(key: str) -> str:
    cls, label = PILL.get(key, ("info", key))
    return f'<span class="pill {cls}">{html.escape(label)}</span>'


def esc(s) -> str:
    return html.escape(str(s))


def szs_code(szs: str) -> str:
    """An SZS status as a `<code>` cell, highlighted when it's a solved
    verdict (`Theorem` / `Unsatisfiable` — the FOF/CNF spellings of the
    same "proved" outcome) so a solved row pops out of a dense table."""
    cls = ' class="szs-solved"' if szs in SOLVED else ""
    return f'<code{cls}>{esc(szs)}</code>'


def render(data: dict, deltas: dict | None, history: list, run_url: str | None) -> str:
    meta, out = data["meta"], []
    w = out.append
    date = meta.get("date_utc", "")
    sigma = meta.get("sigma_commit", "")
    sumo_repo = meta.get("sumo_repo", "https://github.com/ontologyportal/sumo")
    sumo_commit = meta.get("sumo_commit", "")
    raw_base = sumo_repo.removesuffix(".git")

    w("<main>")
    w("""<nav aria-label="Report navigation">
    <button type="button" id="back" hidden>← Back</button>
    <a id="sigma-home" href="https://sigmakee.dev/">Open SigmaKEE</a>
    </nav>
    <script>
    if (window.history.length > 1) {
      const back = document.getElementById('back');
      back.hidden = false;
      document.getElementById('sigma-home').hidden = true;
      back.addEventListener('click', () => window.history.back());
    }
    </script>""")
    w("<h1>sigma-rs regression</h1>")
    w('<div class="banner">')
    if data["status"] != "GREEN":
        w('<span class="state fail">RUN INCOMPLETE</span>')
    w(f'<span class="meta">{esc(date)}</span>')
    w("</div>")
    w('<p class="meta">')
    w(f'{esc(meta.get("sumo_version", ""))}<br>')
    w(f'sigma-rs <a href="https://github.com/ontologyportal/sigma-rs/commit/{esc(sigma)}">'
      f'<code>{esc(sigma[:12])}</code></a> &nbsp;·&nbsp; ')
    w(f'ontology <a href="{esc(raw_base)}/commit/{esc(sumo_commit)}">'
      f'<code>{esc(sumo_commit[:12])}</code></a> '
      f'(<a href="{esc(raw_base)}">{esc(raw_base.split("github.com/")[-1])}</a> '
      f'@ {esc(meta.get("sumo_branch", ""))}, loaded from the pinned Git snapshot; '
      f'tests fetched per-case over raw HTTP)')
    if run_url:
        w(f' &nbsp;·&nbsp; <a href="{esc(run_url)}">workflow run</a>')
    w("</p>")

    for stage, outcome in data.get("outcomes", {}).items():
        if stage in ("prepare", "tptp") and outcome != "Complete":
            w(f'<p class="meta">{esc(stage)}: {esc(outcome)}</p>')

    w("<h2>SUMO inference tests</h2>")
    suites = data["backends"]
    rows = {}
    for suite in suites:
        for case in suite["cases"]:
            rows.setdefault(case_path(case), {})[suite["backend"]] = case

    w('<div class="filters"><input id="query" type="search" aria-label="Search tests" '
      'placeholder="Search by test or directory">'
      '<label><input id="failed" type="checkbox"> Failures only</label>'
      f'<output id="count">{len(rows)} tests</output></div>')
    w('<div class="card matrix"><table><thead><tr><th scope="col">Test</th>')
    for suite in suites:
        key = suite["backend"]
        w(f'<th scope="col">{esc(BACKENDS.get(key, key))}')
        if suite["passed"] is not None:
            w(f'<small>{suite["passed"]} / {suite["graded"]} passed</small>')
        if suite["false_verdicts"]:
            w(f'<small>{pill("FALSE VERDICT")} × {suite["false_verdicts"]}</small>')
        outcome = data.get("outcomes", {}).get(key)
        if outcome and outcome != "Complete":
            w(f'<small>{esc(outcome)}</small>')
        w('</th>')
    w('</tr></thead><tbody>')
    for path, cases in sorted(rows.items()):
        directory, _, name = path.rpartition("/")
        url = next(iter(cases.values()))["label"]
        failed = any(c["verdict"] in ("FAILED", "FALSE VERDICT", "ERROR") for c in cases.values())
        w(f'<tr data-path="{esc(path)}" data-failed="{int(failed)}"><td>')
        if directory:
            w(f'<small>{esc(directory)}</small>')
        w(f'<a href="{esc(url)}">{esc(name)}</a></td>')
        for suite in suites:
            case = cases.get(suite["backend"])
            if not case:
                w('<td title="No result recorded">—</td>')
                continue
            w(f'<td><div class="result">{pill(case["verdict"])}')
            if case["secs"] is not None:
                w(f'<span>{case["secs"]:.2f}s</span>')
            w('</div>')
            if case["szs"]:
                w(szs_code(case["szs"]))
            if case["proof"] or case["detail"]:
                label = "Proof" if case["proof"] else "Notes"
                content = "\n".join([*case["detail"], case["proof"] or ""]).strip()
                w(f'<button type="button">{label}</button><template>{esc(content)}</template>')
            w('</td>')
        w('</tr>')
    w('</tbody></table></div>')
    w('<p class="meta">Times show elapsed seconds per test. A dash means no result was recorded. '
      'The Vampire WASM column reports embedded Vampire, which CI runs through its native C++ API.</p>')
    if meta.get("eprover_version"):
        w(f'<p class="meta">EProver starts in FOF and respects each test’s minimum language. '
          f'<code>{esc(meta["eprover_version"])}</code></p>')
    w("""<dialog><form method="dialog"><button>Close</button></form>
    <strong></strong><pre class="kif"></pre></dialog>
    <script>
    const table = document.querySelector('.matrix table');
    const rows = Array.from(table.tBodies[0].rows);
    const query = document.querySelector('#query');
    const failed = document.querySelector('#failed');
    function filterTests() {
      const term = query.value.trim().toLowerCase();
      let visible = 0;
      for (const row of rows) {
        row.hidden = !row.dataset.path.toLowerCase().includes(term) ||
          (failed.checked && row.dataset.failed === '0');
        if (!row.hidden) visible++;
      }
      document.querySelector('#count').textContent = visible + ' of ' + rows.length + ' tests';
    }
    query.addEventListener('input', filterTests);
    failed.addEventListener('change', filterTests);
    table.addEventListener('click', event => {
      const button = event.target.closest('button');
      if (!button) return;
      const dialog = document.querySelector('dialog');
      const header = table.tHead.rows[0].cells[button.closest('td').cellIndex];
      dialog.querySelector('strong').textContent = header.firstChild.textContent + ' · ' +
        button.closest('tr').dataset.path;
      dialog.querySelector('pre').textContent = button.nextElementSibling.content.textContent;
      dialog.showModal();
    });
    </script>""")

    # -- changes since the previous run ---------------------------------
    w("<h2>Changes since previous run</h2>")
    if deltas is None:
        w('<p class="meta">No previous run data to compare against.</p>')
    else:
        prev_date = history[1]["date"] if len(history) > 1 else ""
        rows = []
        for backend, d in deltas["backends"].items():
            for name, old, new in d["flips"]:
                rows.append((BACKENDS.get(backend, backend), name, pill(old) + " → " + pill(new)))
            if d["added"]:
                rows.append((BACKENDS.get(backend, backend), f'{len(d["added"])} new test(s)',
                             esc(", ".join(d["added"][:8])
                                 + ("…" if len(d["added"]) > 8 else ""))))
            if d["removed"]:
                rows.append((BACKENDS.get(backend, backend), f'{len(d["removed"])} removed test(s)',
                             esc(", ".join(d["removed"][:8])
                                 + ("…" if len(d["removed"]) > 8 else ""))))
        for prover, flips in deltas["tptp"].items():
            for name, old, new in flips:
                rows.append(("TPTP / SUPr" if prover == "sigma" else "TPTP / Vampire", name,
                             f"<code>{esc(old)}</code> → <code>{esc(new)}</code>"))
        if not rows:
            w(f'<p class="meta">No changes since {esc(prev_date)}.</p>')
        else:
            w(f'<p class="meta">Compared against {esc(prev_date)}.</p>')
            w('<div class="card"><table>')
            w("<tr><th>where</th><th>test</th><th>change</th></tr>")
            for where, name, change in rows:
                w(f"<tr><td>{esc(where)}</td><td>{esc(name)}</td>"
                  f"<td>{change}</td></tr>")
            w("</table></div>")

    # -- TPTP smoke ----------------------------------------------------
    if data["tptp"]:
        vampire_ran = any(t.get("vampire_szs") for t in data["tptp"])
        w(f'<h2>TPTP smoke ({esc(meta.get("tptp_budget", "?"))}s each)</h2>')
        vampire_note = ((f' Run directly alongside — <code>{esc(meta.get("vampire_version", "vampire"))}'
                         '</code>, same problem file, same --include tree, same time budget, no '
                         'sigma-rs translation involved — for a same-slice reference-prover comparison.')
                        if vampire_ran else
                        ' (vampire wasn\'t on PATH for this run — no comparison column.)')
        w(f'<p class="meta">Problems from <a href="https://tptp.org">tptp.org</a> '
          f'(fetched by <code>fetch_tptp.py</code>); the <b>SUPr</b> column is sigma-rs\'s '
          f'native prover.{vampire_note}</p>')
        w('<div class="card"><table>')
        w("<tr><th>problem</th><th>SUPr</th>"
          + ("<th>Vampire</th>" if vampire_ran else "") + "</tr>")
        for t in data["tptp"]:
            m = re.match(r"[A-Z]+", t["name"])
            dom = m.group(0) if m else t["name"][:3]
            url = (f'https://tptp.org/cgi-bin/SeeTPTP?Category=Problems'
                   f'&Domain={dom}&File={t["name"]}.p')
            vcell = f'<td>{szs_code(t["vampire_szs"])}</td>' if vampire_ran else ""
            w(f'<tr><td><a href="{esc(url)}">{esc(t["name"])}</a></td>'
              f'<td>{szs_code(t["szs"])}</td>{vcell}</tr>')
        w("</table></div>")

    # -- history ---------------------------------------------------------
    if len(history) > 1:
        w("<h2>History</h2>")
        w('<div class="card"><table>')
        backends = list(dict.fromkeys(b for h in history for b in h.get("backends", {})))
        any_vampire_tptp = any(h.get("vampire_tptp") for h in history)
        w("<tr><th>date</th><th>sigma-rs</th><th>ontology</th>"
          + "".join(f"<th>{esc(BACKENDS.get(b, b))}</th>" for b in backends)
          + "<th>TPTP (SUPr)</th>"
          + ("<th>TPTP (Vampire)</th>" if any_vampire_tptp else "")
          + "</tr>")
        for i, h in enumerate(history[:60]):
            cells = []
            for b in backends:
                r = h.get("backends", {}).get(b)
                cur = f'{r["passed"]}/{r["graded"]}' if r and r["passed"] is not None else "—"
                arrow = ""
                if r and i + 1 < len(history):
                    p = history[i + 1].get("backends", {}).get(b)
                    if p and p.get("passed") is not None and r["passed"] is not None:
                        if r["passed"] > p["passed"]:
                            arrow = ' <span class="delta-up">▲</span>'
                        elif r["passed"] < p["passed"]:
                            arrow = ' <span class="delta-down">▼</span>'
                cells.append(cur + arrow)
            t = h.get("tptp", {})
            tp = f'{t.get("solved", "—")}/{t.get("total", "—")}' if t else "—"
            vt = h.get("vampire_tptp")
            vtp_text = f'{vt["solved"]}/{vt["total"]}' if vt else "—"
            vtp_cell = f'<td>{esc(vtp_text)}</td>' if any_vampire_tptp else ""
            w(f'<tr><td>{esc(h.get("date", ""))}</td>'
              f'<td><code>{esc(h.get("sigma_commit", ""))}</code></td>'
              f'<td><code>{esc(h.get("sumo_commit", ""))}</code></td>'
              + "".join(f"<td>{c}</td>" for c in cells)
              + f"<td>{esc(tp)}</td>{vtp_cell}</tr>")
        w("</table></div>")

    w('<footer>Generated by <code>regression_report.py</code> from a '
      '<code>ci_regression.sh</code> run.</footer>')
    w("</main>")

    return ("<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">"
            "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">"
            f"<title>sigma-rs regression</title><style>{CSS}</style></head><body>"
            + "\n".join(out) + "</body></html>\n")


def load_json(path: Path | None):
    if path and path.exists():
        try:
            return json.loads(path.read_text())
        except json.JSONDecodeError:
            return None
    return None


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--results", required=True, type=Path)
    ap.add_argument("--out", required=True, type=Path)
    ap.add_argument("--run-url", default=None)
    ap.add_argument("--prev", type=Path, default=None,
                    help="previous deploy's results.json (for the changes section)")
    ap.add_argument("--history", type=Path, default=None,
                    help="previous deploy's history.json (appended to)")
    args = ap.parse_args()

    data = collect(args.results)
    prev = load_json(args.prev)
    deltas = diff_runs(data, prev)

    prev_history = load_json(args.history) or []
    if not isinstance(prev_history, list):
        prev_history = []
    history = ([summarize(data)] + prev_history)[:HISTORY_LIMIT]

    args.out.mkdir(parents=True, exist_ok=True)
    (args.out / "index.html").write_text(render(data, deltas, history, args.run_url))
    (args.out / "results.json").write_text(json.dumps(data, indent=2) + "\n")
    (args.out / "history.json").write_text(json.dumps(history, indent=2) + "\n")

    native = next((b for b in data["backends"] if b["backend"] == "native"), None)
    msg = (f'{native["passed"]}/{native["graded"]}'
           if native and native["passed"] is not None else "no results")
    ok_run = data["status"] == "GREEN"
    (args.out / "badge.json").write_text(json.dumps({
        "schemaVersion": 1, "label": "regression",
        "message": msg if ok_run else "run incomplete",
        "color": "blue" if ok_run else "red",
    }) + "\n")
    print(f"wrote {args.out}/index.html "
          f"({len(history)} run(s) in history, deltas: {'yes' if deltas else 'none'})")
    return 0


if __name__ == "__main__":
    sys.exit(main())
