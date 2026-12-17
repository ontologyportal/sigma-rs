#!/bin/bash
# .github/scripts/ci_regression.sh — the regression battery with every input
# remote.
#
# The CI twin of scripts/regression.sh (the gitignored local dev script),
# with nothing assumed on disk —
#
#   * the SUMO ontology is loaded through the CLI's own git feature
#     from a shallow clone pinned before the test list is generated,
#   * each test case is fetched through the CLI's http feature
#     (`sumo test https://raw.githubusercontent.com/.../TQG1.kif.tq ...`),
#   * the TPTP smoke slice runs from a tree materialized by
#     .github/scripts/fetch_tptp.py (tptp.org has no raw endpoint; run
#     that first).
#
# Unlike regression.sh, nothing here is graded against expectations: every
# tests/**/*.kif.tq at the branch head runs as one pool per backend, the TPTP
# slice records each problem's SZS status, and all of it lands on the report
# page as plain results (the page diffs them against the previous published
# run).  The exit code only reflects infrastructure health — build, ontology
# load, test enumeration, missing TPTP files.
#
# Environment (all optional):
#   SUMO_GIT     ontology repo          (default https://github.com/ontologyportal/sumo)
#   SUMO_BRANCH  branch to fetch/test   (default master)
#   TPTP         TPTP root from fetch_tptp.py (default ~/TPTP)
#   TPTP_BUDGET  per-problem seconds    (default 10)
#   EXT_BUDGET   external-backend cap   (default 60; native keeps each
#                test's own `(time N)` directive)
#   REGRESSION_PART  all (default), prepare, native, subprocess, embedded, eprover, or tptp
#   OUT          results directory      (default ./regression-out)
#   SKIP_BUILD   nonempty = use existing target/release/sumo
#
# In all mode, standalone EProver runs when eprover is on PATH.
# A `vampire` binary on PATH is optional but changes two things: the SUMO
# pool's `subprocess` backend runs (skipped otherwise), and the TPTP smoke
# slice gets a second column — raw `vampire --include $TPTP -t N <file>`
# run directly, no sigma-rs in the loop — alongside the native prover's own
# result, so the two are directly comparable on the same problems/budget.
#
# Outputs under $OUT:
#   sumo.tsv             backend<TAB>passed<TAB>graded<TAB>false_verdicts
#   logs/<backend>.log   full per-test CLI output (--ugly)
#   tptp.tsv             name<TAB>sigma_szs<TAB>vampire_szs (vampire_szs blank if not on PATH)
#   meta.tsv             key<TAB>value run metadata
#   status               GREEN or FAIL (infrastructure only)
#
# Exit code: 0 iff the run itself was healthy (results are never graded).

set -u
cd "$(dirname "$0")/../.."
REPO="$PWD"
SUMO_GIT="${SUMO_GIT:-https://github.com/ontologyportal/sumo}"
SUMO_BRANCH="${SUMO_BRANCH:-master}"
export TPTP="${TPTP:-$HOME/TPTP}"
TPTP_BUDGET="${TPTP_BUDGET:-10}"
EXT_BUDGET="${EXT_BUDGET:-60}"
OUT="${OUT:-$REPO/regression-out}"
BIN="$REPO/target/release/sumo"
FAIL=0
PART="${REGRESSION_PART:-all}"
case "$PART" in
  all|prepare|native|subprocess|embedded|eprover|tptp) ;;
  *) printf 'Unknown regression part: %s\n' "$PART" >&2; exit 2 ;;
esac

mkdir -p "$OUT/logs"
: > "$OUT/sumo.tsv"
: > "$OUT/tptp.tsv"
: > "$OUT/meta.tsv"
: > "$OUT/failures"
rm -f "$OUT/status"

note() { printf '%s\n' "$*"; }
bad()  { printf 'FAIL  %s\n' "$*"; printf '%s\n' "$*" >> "$OUT/failures"; FAIL=1; }
meta() { printf '%s\t%s\n' "$1" "$2" >> "$OUT/meta.tsv"; }

# ---------------------------------------------------------------- build
if [ -z "${SKIP_BUILD:-}" ]; then
  note "== build =="
  cargo build --release --bin sumo || { bad "build"; exit 1; }
fi
[ -x "$BIN" ] || { bad "missing $BIN"; exit 1; }

have_vampire() { command -v vampire >/dev/null; }
WORK="$OUT/work"
CFG="$WORK/config.xml"

if [ "$PART" = all ] || [ "$PART" = prepare ]; then
# ------------------------------------------------ scratch config + load
# A self-contained SigmaKEE home: config.xml declares the canonical SUMO
# constituent set, then `sumo -c load` reads the files from the pinned checkout and compiles
# the LMDB store next to the config (editDir).
rm -rf "$WORK" && mkdir -p "$WORK"
CONSTITUENTS="Merge.kif Mid-level-ontology.kif english_format.kif domainEnglishFormat.kif
ArabicCulture.kif Anatomy.kif arteries.kif Astronomy.kif Biography.kif Cars.kif Catalog.kif
Cellular&TelephoneArchitecture.kif Communications.kif ComputerInput.kif ComputingBrands.kif CountriesAndRegions.kif
Dining.kif Economy.kif emotion.kif engineering.kif Facebook.kif FinancialOntology.kif
Food.kif Geography.kif Government.kif GymEquipment.kif Hotel.kif Justice.kif Languages.kif Law.kif
Media.kif Medicine.kif MilitaryDevices.kif Military.kif MilitaryPersons.kif
MilitaryProcesses.kif Music.kif development/Muscles.kif naics.kif People.kif
pictureList.kif pictureList-ImageNet.kif QoSontology.kif Sports.kif
TransnationalIssues.kif Transportation.kif TransportDetail.kif UXExperimentalTerms.kif
VirusProteinAndCellPart.kif Weather.kif WMD.kif capabilities.kif
development/COLREG.kif development/modals.kif
development/PatchInstallationPrerequisite.kif
development/NetworkRelations.kif development/NetworkZones.kif development/RepairInZone.kif development/ZoneRepairPolicy.kif
development/ROE_Master.kif development/ROE_Supplementary.kif development/ROE_Series.kif"

# Fetch the branch once. Load its pinned files through the CLI and enumerate
# tests at the exact commit held by that ref.
note "== fetch ontology ($SUMO_GIT @ $SUMO_BRANCH) =="
snapshot=$(mktemp -d) || exit 1
trap 'rm -rf "$snapshot"' EXIT
git clone --quiet --depth 1 --single-branch --branch "$SUMO_BRANCH" --no-checkout "$SUMO_GIT" "$snapshot" \
  || { bad "ontology fetch"; exit 1; }
sumo_commit=$(git -C "$snapshot" rev-parse HEAD) || exit 1

note "== load ontology ($SUMO_GIT @ $sumo_commit) =="
declare_args=()
sources=()
for f in $CONSTITUENTS; do
  if git -C "$snapshot" cat-file -e "$sumo_commit:$f" 2>/dev/null; then
    declare_args+=(-f "$f")
    sources+=("$f")
  else
    note "Constituent unavailable at this revision: $f"
  fi
done
[ "${#sources[@]}" -gt 0 ] || { bad "no ontology constituents at $sumo_commit"; exit 1; }
git -C "$snapshot" checkout --quiet "$sumo_commit" -- "${sources[@]}" \
  || { bad "ontology checkout"; exit 1; }
"$BIN" --ugly --config "$CFG" config --declare --kb SUMO "${declare_args[@]}" >/dev/null \
  || { bad "config --declare"; exit 1; }
"$BIN" --ugly --config "$CFG" config --kb-dir "$snapshot" --edit-dir "$WORK" >/dev/null \
  || { bad "config ontology paths"; exit 1; }
"$BIN" --ugly --config "$CFG" -c load > "$OUT/logs/load.log" 2>&1
load_rc=$?
tail -2 "$OUT/logs/load.log"
if [ "$load_rc" != 0 ] || ! grep -Eq 'load succeeded.*\([1-9][0-9]* tracked sources, 0 errors,' "$OUT/logs/load.log"; then
  bad "ontology load"
  exit 1
fi

# ------------------------------------------------ enumerate remote tests
# Read the test tree from the same commit as the ontology.
note ""
note "== enumerate tests ($SUMO_BRANCH) =="
git -C "$snapshot" ls-tree -r --name-only "$sumo_commit" > "$WORK/tree.txt" \
  || { bad "test tree listing"; exit 1; }
python3 - "$WORK/tree.txt" "$SUMO_GIT" "$sumo_commit" > "$WORK/tests.txt" <<'PYTHON'
from pathlib import Path
import sys
from urllib.parse import quote

tree, repo, commit = sys.argv[1:]
base = repo.removesuffix(".git").replace("https://github.com/", "https://raw.githubusercontent.com/")
for path in Path(tree).read_text().splitlines():
    if path.startswith("tests/") and path.endswith(".kif.tq"):
        print(f"{base}/{commit}/{quote(path)}")
PYTHON
[ -s "$WORK/tests.txt" ] || { bad "no tests found at $sumo_commit"; exit 1; }
note "$(wc -l < "$WORK/tests.txt" | tr -d ' ') tests at $sumo_commit"

meta sigma_commit     "$(git -C "$REPO" rev-parse HEAD 2>/dev/null || echo unknown)"
meta sumo_version     "$("$BIN" --version)"
meta sumo_repo        "$SUMO_GIT"
meta sumo_branch      "$SUMO_BRANCH"
meta sumo_commit      "$sumo_commit"
meta date_utc         "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
meta tptp_budget      "$TPTP_BUDGET"
meta ext_budget       "$EXT_BUDGET"
meta vampire_version  "$(have_vampire && vampire --version 2>&1 | head -1 || echo '')"

fi

if [ "$PART" = subprocess ] || [ "$PART" = tptp ]; then
  have_vampire || { bad "vampire binary missing from PATH"; exit 1; }
  meta vampire_version "$(vampire --version 2>&1 | head -1)"
fi

if [ "$PART" = eprover ] || [ "$PART" = all ]; then
  if command -v eprover >/dev/null; then
    meta eprover_version "$(eprover --version 2>&1 | head -1)"
  elif [ "$PART" = eprover ]; then
    bad "eprover binary missing from PATH"
    exit 1
  fi
fi

if [[ "$PART" =~ ^(all|native|subprocess|embedded|eprover)$ ]]; then
[ -s "$WORK/tests.txt" ] || { bad "missing prepared test list"; exit 1; }
if [ "$PART" = embedded ]; then
  smoke="$REPO/.github/scripts/embedded-smoke"
  timeout --kill-after=5s 60s "$BIN" --ugly --config "$CFG" test --backend embedded --timeout 5 \
    "$smoke/"*.kif.tq > "$OUT/logs/embedded-smoke.log" 2>&1 \
    && grep -q 'Test Summary: 3 / 3 passed' "$OUT/logs/embedded-smoke.log" \
    || { bad "embedded mixed-order smoke test — see logs/embedded-smoke.log"; exit 1; }
fi

# ------------------------------------------- SUMO tests x backends
# The whole pool runs on every available backend, report-only.  External
# backends default to 300s/attempt — cap them so one unprovable test can't
# burn minutes; native keeps each test's own `(time N)` directive.
have_backend() {
  case "$1" in
    subprocess) have_vampire ;;
    eprover) command -v eprover >/dev/null ;;
    *)          true ;;
  esac
}

note ""
note "== SUMO tests =="
printf '%-11s %s\n' backend result
mapfile -t urls < "$WORK/tests.txt"
backends=("$PART")
if [ "$PART" = all ]; then backends=(native subprocess embedded eprover); fi
for backend in "${backends[@]}"; do
  if ! have_backend "$backend"; then
    note "$backend: prover binary not on PATH — skipped"
    continue
  fi
  cap=()
  [ "$backend" != native ] && cap=(--timeout "$EXT_BUDGET")
  # E rejects overloaded arithmetic in auto-selected TFF. Start at FOF
  # and let tests with a higher minLang request a richer language.
  [ "$backend" = eprover ] && cap+=(--lang fof)
  log="$OUT/logs/$backend.log"
  # `--proof kif --want-proof true`: print each solved test's SUO-KIF proof
  # into the log (the native prover only records one when asked); the report
  # page shows them behind a per-test expander.
  "$BIN" --ugly --config "$CFG" test --backend "$backend" "${cap[@]}" \
    --proof kif --want-proof true "${urls[@]}" \
    > "$log" 2>&1
  rc=$?
  got=$(grep -oE '^Test Summary: [0-9]+ / [0-9]+ passed' "$log" | head -1)
  got=${got#Test Summary: }
  passed=${got%% *}
  graded=$(printf '%s' "$got" | awk '{print $3}')
  fv=$(grep -oE '[0-9]+ FALSE VERDICT' "$log" | head -1 | awk '{print $1}')
  started=$(grep -c '^Running test: ' "$log")
  if [ "$rc" -gt 1 ] || [ -z "$got" ] || [ "$started" != "${#urls[@]}" ]; then
    printf '%-11s %s\n' "$backend" "none"
    bad "$backend: incomplete test run (see CLI exit $rc — see logs/$backend.log)"
    continue
  fi
  printf '%-11s %s%s\n' "$backend" "$got" "${fv:+  ($fv false verdicts)}"
  printf '%s\t%s\t%s\t%s\n' "$backend" "$passed" "$graded" "${fv:-0}" >> "$OUT/sumo.tsv"
done
fi

if [ "$PART" = all ] || [ "$PART" = tptp ]; then
# ------------------------------------------- TPTP smoke (native CLI + vampire)
# Each listed problem's SZS status is recorded as-is — no grading; the
# report page shows the statuses and their drift from the previous run.
# The tree under $TPTP comes from .github/scripts/fetch_tptp.py.
#
# When vampire is on PATH, it also runs directly against the identical
# problem file (`--include $TPTP` resolves the same `include('Axioms/…')`
# directives sigma-rs's own include-splicing does) at the same per-problem
# budget — a same-slice, same-budget comparison against the reference
# prover, no sigma-rs translation layer in the loop.
LIST="$REPO/.github/scripts/tptp_regression.list"
note ""
if [ ! -d "$TPTP/Problems" ]; then
  note "== TPTP smoke skipped ($TPTP has no Problems/ — run .github/scripts/fetch_tptp.py) =="
  bad "TPTP tree missing at $TPTP"
else
  if have_vampire; then
    note "== TPTP smoke (native + vampire, ${TPTP_BUDGET}s each) =="
  else
    note "== TPTP smoke (native, ${TPTP_BUDGET}s each; vampire not on PATH — comparison column skipped) =="
  fi
  [ -f "$LIST" ] || { bad "missing $LIST"; exit $((FAIL)); }
  while read -r entry; do
    [ -z "$entry" ] && continue; case "$entry" in \#*) continue ;; esac
    f="$TPTP/Problems/$entry.p"
    name="${entry##*/}"
    if [ ! -f "$f" ]; then bad "missing problem file $f"; continue; fi
    szs=$(timeout $((TPTP_BUDGET + 15)) "$BIN" --no-db test "$f" --timeout "$TPTP_BUDGET" 2>/dev/null \
          | grep -m1 -oE 'SZS status [A-Za-z]+' | awk '{print $3}')
    vszs=""
    if have_vampire; then
      vszs=$(timeout $((TPTP_BUDGET + 15)) vampire --include "$TPTP" -t "$TPTP_BUDGET" "$f" 2>/dev/null \
             | grep -m1 -oE 'SZS status [A-Za-z]+' | awk '{print $3}')
    fi
    printf '  %-16s sigma=%-20s vampire=%s\n' "$name" "${szs:-none}" "${vszs:-—}"
    printf '%s\t%s\t%s\n' "$name" "${szs:-none}" "${vszs:-}" >> "$OUT/tptp.tsv"
  done < "$LIST"
fi
fi

note ""
if [ "$FAIL" = 0 ]; then
  note "== RUN OK =="; echo GREEN > "$OUT/status"
else
  note "== RUN FAILURES (infrastructure — see FAIL lines) =="; echo FAIL > "$OUT/status"
fi
meta result "$(cat "$OUT/status")"
exit "$FAIL"
