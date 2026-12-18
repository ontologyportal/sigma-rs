#!/bin/bash
# .github/scripts/ci_regression.sh — the regression battery with every input
# remote.
#
# The CI twin of scripts/regression.sh (the gitignored local dev script),
# with nothing assumed on disk —
#
#   * the SUMO knowledge bases are loaded with the CLI
#     from a shallow clone pinned before the test list is generated,
#   * each test case is fetched through the CLI's http feature
#     (`sumo test https://raw.githubusercontent.com/.../TQG1.kif.tq ...`),
#   * the TPTP smoke slice runs from a tree materialized by
#     .github/scripts/fetch_tptp.py (tptp.org has no raw endpoint; run
#     that first).
#
# Unlike regression.sh, nothing here is graded against expectations: every
# tests/**/*.kif.tq at the branch head runs once per backend with its suite KB.
# The TPTP slice records each problem's SZS status. Both land on the report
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
#   REGRESSION_PART  all (default), prepare, native, subprocess, embedded, or tptp
#   OUT          results directory      (default ./regression-out)
#   SKIP_BUILD   nonempty = use existing target/release/sumo
#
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
  all|prepare|native|subprocess|embedded|tptp) ;;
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
CFG="$WORK/suites/default/config.xml"

if [ "$PART" = all ] || [ "$PART" = prepare ]; then
# ------------------------------------------------ scratch config + load
# A self-contained SigmaKEE home: config.xml declares the canonical SUMO
# constituent set, then `sumo -c load` reads the files from the pinned checkout and compiles
# the LMDB store next to the config (editDir).
rm -rf "$WORK" && mkdir -p "$WORK"
CONSTITUENTS=(Merge.kif Mid-level-ontology.kif english_format.kif domainEnglishFormat.kif
ArabicCulture.kif Anatomy.kif arteries.kif Astronomy.kif Biography.kif Cars.kif Catalog.kif
"Cellular&TelephoneArchitecture.kif" Communications.kif ComputerInput.kif ComputingBrands.kif CountriesAndRegions.kif
Dining.kif Economy.kif emotion.kif engineering.kif Facebook.kif FinancialOntology.kif
Food.kif Geography.kif Government.kif GymEquipment.kif Hotel.kif Justice.kif Languages.kif Law.kif
Media.kif Medicine.kif MilitaryDevices.kif Military.kif MilitaryPersons.kif
MilitaryProcesses.kif Music.kif naics.kif People.kif
Animals.kif Trees.kif GeochronologicTimes.kif Objects.kif HouseholdAppliances.kif
pictureList.kif pictureList-ImageNet.kif QoSontology.kif Sports.kif
TransnationalIssues.kif Transportation.kif TransportDetail.kif UXExperimentalTerms.kif
VirusProteinAndCellPart.kif Weather.kif WMD.kif capabilities.kif
development/COLREG.kif development/modals.kif
development/PatchInstallationPrerequisite.kif
development/NetworkRelations.kif development/NetworkZones.kif development/RepairInZone.kif development/ZoneRepairPolicy.kif
development/ROE_Master.kif development/ROE_Supplementary.kif development/ROE_Series.kif)

# Fetch the branch once. Load its pinned files through the CLI and enumerate
# tests at the exact commit held by that ref.
note "== fetch ontology ($SUMO_GIT @ $SUMO_BRANCH) =="
snapshot=$(mktemp -d) || exit 1
trap 'rm -rf "$snapshot"' EXIT
git clone --quiet --depth 1 --single-branch --branch "$SUMO_BRANCH" --no-checkout "$SUMO_GIT" "$snapshot" \
  || { bad "ontology fetch"; exit 1; }
sumo_commit=$(git -C "$snapshot" rev-parse HEAD) || exit 1

note "== enumerate tests ($SUMO_BRANCH) =="
git -C "$snapshot" ls-tree -r --name-only "$sumo_commit" > "$WORK/tree.txt" \
  || { bad "test tree listing"; exit 1; }
paths=(':(glob)tests/**/*.kif.tq')
if grep -Fxq tests/axiom-sets/full.sources "$WORK/tree.txt"; then
  paths+=(tests/axiom-sets/full.sources)
fi
git -C "$snapshot" checkout --quiet "$sumo_commit" -- "${paths[@]}" \
  || { bad "test metadata checkout"; exit 1; }
python3 .github/scripts/regression_inputs.py "$WORK" "$snapshot" "$SUMO_GIT" "$sumo_commit" "${CONSTITUENTS[@]}" \
  || { bad "test suite preparation"; exit 1; }
note "$(wc -l < "$WORK/tests.txt" | tr -d ' ') tests at $sumo_commit"

# The CLI records test file declarations as metadata. Load the appropriate
# KB explicitly and share the prepared databases across all prover jobs.
for dir in "$WORK"/suites/*; do
  suite=${dir##*/}
  note "== load $suite ontology ($sumo_commit) =="
  mapfile -t sources < "$dir/sources.txt"
  [ "${#sources[@]}" -gt 0 ] || { bad "no constituents for $suite"; exit 1; }
  git -C "$snapshot" checkout --quiet "$sumo_commit" -- "${sources[@]}" \
    || { bad "$suite ontology checkout"; exit 1; }
  declare_args=()
  for f in "${sources[@]}"; do declare_args+=(-f "$f"); done
  cfg="$dir/config.xml"
  "$BIN" --ugly --config "$cfg" config --declare --kb SUMO "${declare_args[@]}" >/dev/null \
    || { bad "$suite config --declare"; exit 1; }
  "$BIN" --ugly --config "$cfg" config --kb-dir "$snapshot" --edit-dir "$dir" >/dev/null \
    || { bad "$suite config ontology paths"; exit 1; }
  log="$OUT/logs/load-$suite.log"
  "$BIN" --ugly --config "$cfg" -c load > "$log" 2>&1
  load_rc=$?
  tail -2 "$log"
  if [ "$load_rc" != 0 ] || ! grep -Fq "(${#sources[@]} tracked sources, 0 errors," "$log"; then
    bad "$suite ontology load"
    exit 1
  fi
done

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

if [[ "$PART" =~ ^(all|native|subprocess|embedded)$ ]]; then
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
    *)          true ;;
  esac
}

note ""
note "== SUMO tests =="
printf '%-11s %s\n' backend result
# Reject incomplete artifacts before recording any backend totals.
if ! diff -q <(sort "$WORK/tests.txt") <(cat "$WORK"/suites/*/tests.txt | sort) >/dev/null; then
  bad "prepared suites do not match the pinned test list"
  exit 1
fi
backends=("$PART")
if [ "$PART" = all ]; then backends=(native subprocess embedded); fi
for backend in "${backends[@]}"; do
  if ! have_backend "$backend"; then
    note "$backend: prover binary not on PATH — skipped"
    continue
  fi
  cap=()
  [ "$backend" != native ] && cap=(--timeout "$EXT_BUDGET")
  log="$OUT/logs/$backend.log"
  : > "$log"
  passed=0 graded=0 fv=0 complete=1
  for dir in "$WORK"/suites/*; do
    if [ ! -s "$dir/config.xml" ] || [ ! -s "$dir/SUMO.lmdb/data.mdb" ]; then
      bad "missing prepared KB for ${dir##*/}"
      complete=0
      continue
    fi
    mapfile -t urls < "$dir/tests.txt"
    [ "${#urls[@]}" -gt 0 ] || continue
    suite=${dir##*/}
    note "$backend / $suite: ${#urls[@]} tests"
    # Keep one continuous transcript for the report, including partial runs.
    start=$(wc -c < "$log")
    "$BIN" --ugly --config "$dir/config.xml" test --backend "$backend" "${cap[@]}" \
      --proof kif --want-proof true "${urls[@]}" >> "$log" 2>&1
    rc=$?
    if ! read -r started wins total false_count < <(
      tail -c "+$((start + 1))" "$log" | awk '
        /^Running test: / { started++ }
        /^Test Summary: [0-9]+ \/ [0-9]+ passed/ {
          wins=$3; total=$5
          for (i=7; i<=NF; i++) if ($i=="FALSE") fv=$(i-1)
        }
        END { if (wins!="") print started+0, wins, total, fv+0 }'
    ) || [ "$rc" -gt 1 ] || [ "$started" != "${#urls[@]}" ]; then
      bad "$backend / $suite: incomplete test run (CLI exit $rc, see logs/$backend.log)"
      complete=0
      continue
    fi
    passed=$((passed + wins))
    graded=$((graded + total))
    fv=$((fv + false_count))
  done
  [ "$complete" = 1 ] || continue
  printf '%-11s %s / %s passed (%s false verdicts)\n' "$backend" "$passed" "$graded" "$fv"
  printf '%s\t%s\t%s\t%s\n' "$backend" "$passed" "$graded" "$fv" >> "$OUT/sumo.tsv"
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
