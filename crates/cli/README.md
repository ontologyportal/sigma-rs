# SigmaKEE CLI

The SigmaKEE CLI provides the full SigmaKEE experience as a performant, command-line interface! The 
following document is a full end user's guide for using the CLI.

## Table of Contents

- [Quick Start](#quick-start)
- [CLI Reference](#cli-reference)
    * [LMDB Caching](#to-cache-or-not-to-cache-that-is-the-question)
    * [Global Flags](#global-flags)
    * [Shared KB Arguments](#shared-kb-arguments--f--d---db---no-db---git)
    * [`validate`](#sumo-validate)
    * [`ask`](#sumo-ask)
    * [`translate`](#sumo-translate)
    * [`test`](#sumo-test)
    * [`load`](#sumo-load)
    * [`man`](#sumo-man)
    * [`celt`](#sumo-celt)
    * [`audit`](#sumo-audit)
    * [`update`](#sumo-update)
    * [`config`](#sumo-config)
- [Prover Knobs](#prover-knobs)
    * [Strategy](#strategy-fields-env-var-ab-overrides-only--no-cli-flag-no-configxml-key)
    * [NativeOpts](#nativeopts-fields-exposed-through-kbmanager--configxml--cli)
    * [Other options](#other-diagnostic--tracing-env-vars)
- [Environment Variables](#environment-variables)

## Quick start

```bash
# 1. Initialize a config.xml file with default options
sumo config --declare --kb SUMO -f Merge.kif -f Mid-level-ontology.kif

# 2. Fetch the ontology from the SUMO GitHub 
sumo -c --git https://github.com/ontologyportal/sumo load

# 3. Ask a conjecture
sumo ask "(instance Socrates Human)"

# 4. Assert facts then ask
sumo ask --tell "(instance Socrates Philosopher)" \
  "(instance Socrates Human)"

# 5. Dump the KB as TFF TPTP
sumo translate --lang tff > sumo.p

# 6. Look up information about a symbol
sumo man Socrates

# 7. Search for a term in the ontology
sumo search Philosopher

# 8. Check if any of the KB constituents have changed since
# the last time you loaded them into your KB
sumo check
```

---

## CLI reference

### To cache or not to cache, that is the question

The `sigmakee` CLI is highly optimized to amortize runtime efficiency over multiple
KB accesses. To get the FULL effect of these optimizations, you should cache your KB
to an LMDB database file prior to running any of the CLI's commands.

Running the `load` subcommand, you can pass any number of constituent files manually using
the `-f` flag, whole directories of `.kif` files using the `-d` or use the files listed
in your `config.xml` using the `-c` flag. By default, `load` will write the compiled
cache to `<editDir>/<kb>.lmdb` (the `editDir` and knowledge base from your `config.xml`,
e.g. `SUMO.lmdb`). An explicit `--db DIR` overrides that location.

All other commands open the same database: the one named by `--db`, else
`<editDir>/<kb>.lmdb`. If that database does not exist, or if you use the
`--no-db` flag, it will perform all operations in memory and will parse any files you
manually pass to the command at runtime without writing it to disk. ONLY `load` write to disk.

So, the following command will translate a single file to TPTP and nothing else:

```bash
sumo --no-db -f Merge.kif translate
```

Whereas this command will first cache the file to disk then use 
that cache to generate the TPTP translation:

```bash
sumo -f Merge.kif load
sumo translate
```

`load` defaults to **per-file reconcile** semantics: each `-f`/`-d` file is diffed
against its prior contents in the DB and only the delta is committed. Files unrelated
to the supplied set stay untouched. This makes repeat loads idempotent and cheap:

```bash
sumo -f /path/to/modified/file.kif --db sumo.lmdb load
```

updates only that one file in the cache. Pass `--flush` to drop the entire DB and
rewrite it from just the supplied files (the pre-reconcile "full rewrite" behaviour):

```bash
sumo -f Merge.kif --db sumo.lmdb load --flush
```

This will use all the constituent files in the KB SUMO in your 
config.xml to overwrite the corresponding files already persisted in your LMDB stored KB ONLY for the single CLI invocation.

```bash
sumo -c ask "(instance Socrates Human)"
```

### Global flags

| Flag | Default | Description |
|---|---|---|
| `-v` / `--verbose` | — | Logging verbosity: `-v` = info, `-vv` = debug, `-vvv` = trace |
| `-q` / `--quiet` | — | Suppress all warnings |
| `-c` | — | Use the `config.xml` for options and KB constituents |
| `--config PATH` | — | Path to a SigmaKEE `config.xml` or the directory containing it |
| `--kb NAME` | — | Knowledge-base name from `config.xml` to load (requires `-c`); with `sumo config`, the KB to edit (see below) |
| `-W CODE\|all` / `--warning CODE\|all` | — | Promote semantic warning `CODE` (e.g. `E005`, `arity-mismatch`) or `all` to a hard error (repeatable) |
| `--exclude PATH` | — | With `sumo config --kb NAME`: remove a constituent from that KB (repeatable). No effect elsewhere |
| `--declare` | — | With `sumo config --kb NAME -f/-d ...`: skip the existence check when adding constituents. No effect elsewhere |

### Shared KB arguments (`-f`, `-d`, `--db`, `--no-db`, `--git`)

These flags are available on every subcommand:

| Flag | Default | Description |
|---|---|---|
| `-f` / `--file FILE` | — | KIF file to load (repeatable) |
| `-d` / `--dir DIR` | — | Directory of `*.kif` files to load (repeatable) |
| `--db DIR` | `<editDir>/<kb>.lmdb` | Path to the LMDB database directory; overrides the configured location |
| `--no-db` | — | Skip the LMDB database entirely — do not open or warn about it. Useful when running without a pre-built database |
| `--git URL` | — | Git repository URL to load the ontology from. With `load`: clones and commits to the LMDB database (cached). With other commands: clones on the fly into a temporary directory. `-f` / `-d` / `-c` paths are resolved relative to the repository root |

`--vampire PATH` is exposed only on the prover-driven subcommands —
`ask`, `test`, `audit`, and `serve`. Defaults to the `vampire` binary
on `PATH`; if `--config` is active and the config specifies a vampire
path, that takes precedence over the `PATH` lookup.

`--branch NAME` selects the branch for `--git URL` (or a Git test-source
argument). Without it, sigma-rs resolves the remote's default branch.

### Working on a SUMO branch

Use the existing `--git URL --branch NAME` flags to select a published SUMO
branch. The URL may point to your fork. Branch names containing slashes are
accepted. Omitting `--branch` uses the remote repository's default branch.

```bash
# Load the configured constituents from a branch into a separate database.
sumo -c --git https://github.com/YOUR-USER/sumo --branch work/ontology --db work.lmdb load
sumo --db work.lmdb man Human
```

Use a separate `--db` for each branch to keep cached knowledge bases apart.
To replace an existing database entirely, add `load --flush`; this deletes
that database before fetching, so use a new database when you need to keep
the old one if loading fails. Ordinary `load` only reconciles supplied files
and retains other files already in the database. The branch flag selects
remote input; it does not switch a local Git checkout or upload edits.

To create work on one computer and load it on another, create and push a
branch in a SUMO checkout (a fork if you cannot push to the upstream repo):

```bash
git switch -c work/ontology
# Edit your KIF files, then commit them.
git add Merge.kif
git commit -m "fix: update ontology"
git push -u origin work/ontology
```

Run the same `sumo ... --git ... --branch ... load` command on the other
computer, supplying its constituent configuration or explicit `-f` paths.
Public repositories can be read without GitHub login. Pushing requires
GitHub authentication and write access (for example, Git credential manager
or SSH). sigma-rs does not provide a separate GitHub login command. For a
private repository, authenticate with Git, clone it locally, check out the
branch, and load its files with `-f` or `-d`.

### `sumo validate`

Parse KIF files and semantically validate every formula.

```
sumo validate [FORMULA] [--parse] [--no-kb-check] [-f FILE]... [-d DIR]... [--db DIR]
```

- **With `-f`/`-d` files** — parse → validate.
- **With `FORMULA` only** — validate the formula against the loaded KB
  (`-` reads the formula from stdin).
- **No files, no formula** — re-validate every formula already in the database.

| Flag | Default | Description |
|---|---|---|
| `FORMULA` | — | Inline KIF formula to validate against the KB |
| `--parse` | — | Parse-only validation; skip semantic checks entirely |
| `--no-kb-check` | — | Do not semantically validate loaded KB files; only check the inline `FORMULA` (parse errors in KB files are still reported) |

### `sumo ask`

Prove a KIF conjecture using Vampire.

```
sumo ask [FORMULA] [-t KIF]... [--timeout SECS] [--session KEY] [--backend NAME]
         [--lang fof|tff|thf] [--modal] [--thf-arith BOOL] [-k FILE] [--proof FORMAT] [--profile]
```

| Flag | Default | Description |
|---|---|---|
| `FORMULA` | - | KIF conjecture to prove; `-` reads it from stdin |
| `-t` / `--tell KIF` | — | Assert a KIF formula into the KB before asking (repeatable). Committed under `--session` |
| `--timeout SECS` | `30` | Vampire proof-search timeout |
| `--session KEY` | `default` | Session key for `--tell` assertions and TPTP hypothesis filtering |
| `--backend NAME` | `subprocess` | Prover backend: `subprocess` (external `vampire` binary), `embedded` (in-process, requires the `integrated-prover` build feature) or `tha` (THA-Vampire, see [THF arithmetic](#thf-arithmetic)) |
| `--lang fof\|tff\|thf` | `fof` | TPTP language variant |
| `--modal` | off | Possible-worlds (Kripke) THF for modal operators; implies `--lang thf`. See [Modal translation](#modal-possible-worlds-translation) |
| `--thf-arith BOOL` | `false` | THF arithmetic: numbers and numeric positions typed `$int`/`$rat`/`$real` in THF and modal problems. Needs a prover with THF arithmetic. See [THF arithmetic](#thf-arithmetic) |
| `-k` / `--keep FILE` | — | Write the generated TPTP to `FILE` instead of piping it directly to Vampire (for debugging) |
| `--proof FORMAT` | — | Print proof steps when Vampire finds one. `FORMAT` is `tptp`, `kif`, or a SUMO language tag (e.g. `EnglishLanguage`) — see below |
| `--profile` | — | Print a timing breakdown of the major pipeline phases |

Exits `0` if the theorem is proved, `1` otherwise.

**`--proof FORMAT` values:**

- `tptp` — raw TSTP proof section as emitted by Vampire (no translation).
- `kif` — SUO-KIF pretty-print of each step's formula.
- Any SUMO language identifier (`EnglishLanguage`, `ChineseLanguage`, …) — natural-language rendering via the KB's `format` / `termFormat` relations. Steps whose formulas reference a symbol that lacks a language spec fall back to KIF for that step only, with a warning listing the missing specifiers.

### `sumo translate`

Emit TPTP from the KB.

```
sumo translate [FORMULA] [--lang fof|tff] [--show-numbers] [--show-kif]
               [--session KEY] [-f FILE]... [-d DIR]... [--db DIR]
```

Without `--db` (or with `--db` pointing to a non-existent path) and with
`-f` / `-d` files supplied, parses in-memory and emits TPTP FOF. With an
existing `--db`, reads CNF from the database and emits TPTP CNF;
any `-f` / `-d` / inline `FORMULA` is treated as a session assertion.

| Flag | Default | Description |
|---|---|---|
| `FORMULA` | - | Inline KIF formula to translate; `-` reads it from stdin |
| `--lang fof\|tff` | `fof` | TPTP language variant (legacy in-memory mode only) |
| `--show-numbers` | — | Emit numeric literals as-is instead of `n__N` tokens |
| `--show-kif` | — | Emit a `% <original KIF>` comment before each TPTP formula |
| `--session KEY` | — | Session key controlling which assertions appear as TPTP hypotheses |

### `sumo test`

Run KIF test files (`*.kif.tq` format).

```
sumo test PATH... [-k FILE] [--backend NAME] [--vampire-portfolio] [--lang fof|tff|thf] [--modal] [--thf-arith BOOL]
          [--timeout SECS] [--profile] [-f FILE]... [-d DIR]... [--db DIR]
```

Test files are KIF-like but may contain special directives: `(note "…")`, `(time N)`, `(answer yes|no)`, `(query FORMULA)`. `(include PATH)` declarations are preserved as metadata and ignored by proving and translation; they do not load files yet. Everything else is treated as an axiom.

| Flag | Default | Description |
|---|---|---|
| `PATH` | — | Path to a `.kif.tq` file or a directory containing them. Multiple paths accepted; shell globs are expanded |
| `-k` / `--keep FILE` | — | Write generated TPTP to `FILE` (for debugging) |
| `--backend NAME` | `subprocess` | Prover backend: `subprocess`, `embedded` or `tha` |
| `--lang fof\|tff\|thf` | `fof` | TPTP language variant; a test's `(minLang thf)` raises it |
| `--modal` | off | Possible-worlds (Kripke) THF for modal operators; implies `--lang thf`. A test's `(holUseModals true)` turns it on for that test |
| `--thf-arith BOOL` | `false` | THF arithmetic for every THF and modal problem of the run (see [THF arithmetic](#thf-arithmetic)) |
| `--timeout SECS` | — | Override the per-test timeout, superseding any `(time N)` directive inside the test file |
| `--vampire-portfolio` | off | Use Vampire's CASC portfolio with the `subprocess` backend (`--mode portfolio --schedule casc`). Portfolio strategies may reapply SInE selection. |
| `--profile` | — | Print a timing breakdown of the major pipeline phases |

### THF arithmetic

Plain THF hides numbers as opaque `$i` constants (`n__2025`), as FOF does,
because most higher-order provers have no THF arithmetic.  `--thf-arith true`
(config.xml `thfArith`) types THF and modal problems the way TFF types
first-order ones, using the same sort inference:

- numbers are `$int` / `$rat` / `$real` numerals, and a variable gets the
  numeric sort its formula classifies it at (instance guards, domain
  positions, defining equalities);
- a relation or function used with numeric arguments is a sort-suffixed
  variant, as in TFF: `(YearFn 2025)` is `(s__YearFn__1InFn @ 2025)` with
  `s__YearFn__1InFn : $int > $i`, so time points stay `$i` and `holdsDuring`
  is unchanged;
- `AdditionFn`, `lessThan` and the other SUMO arithmetic symbols with
  all-numeric arguments are the interpreted THF symbols (`$sum`, `$less`,
  ...), and a narrower argument is widened with `$to_real` / `$to_rat`;
- an equality between a numeric and a non-numeric term cannot be typed, and
  its sentence is left out (logged at debug level).

In the modal translation the interpreted symbols are rigid, like the
calendar functions: `(knows A (lessThan 3 4))` holds without any premise
about A.  The setting applies to the whole run; it needs a prover with THF
arithmetic (the `embedded` backend reports the problem as unsupported).

Predicate and function variables are THF variables of arrow sort: in
`(?P ?N)` the variable `?P` is a predicate over the sorts of its arguments
(`$int > $o` when `?N` is an integer), and in `(AssignmentFn ?F ?X)` the
variable `?F` is a function whose result takes the sort of what the
application is equated or compared with.  `(equal ?P lessThan)` names a
relation as a value (`$less` for an all-numeric comparison).  In the modal
translation a predicate variable takes a world, like any non-rigid relation,
and a function variable is rigid.  A variable used both as an individual and
applied, as in `(capability ?C ?ROLE ?D)` with `(?ROLE ?X ?D)`, still drops
its sentence.  A test whose conjecture cannot be translated reports an input
error instead of running without one.

`--backend tha` runs THA-Vampire, a Vampire build with THF arithmetic.  It
defaults to `--lang thf --thf-arith true` (either can still be given
explicitly) and always uses Vampire's portfolio, which holds its THF
arithmetic schedule.  The binary is `--tha-vampire PATH` (env
`SIGMA_THA_VAMPIRE`, config.xml `thaVampireExec`), else `vampire-tha`
looked up like `vampire`.

### Modal (possible-worlds) translation

The first-order translations (FOF, TFF) drop every axiom in which a formula
is an argument, and plain THF (`--lang thf`) keeps those axioms but treats
`knows`, `believes`, `holdsDuring`, `modalAttribute` and the rest as opaque
operators, so nothing follows from them.  `--modal` (or `(holUseModals true)`
in a test) instead gives them a possible-worlds semantics, porting SigmaKEE's
`Modals.java`.  It is the `modal` cargo feature (on by default in the CLI);
a build without it has no `--modal` flag and translates a test that asks for
modals as plain THF, with a warning:

- each modal occurrence at world `W` becomes an accessibility step to a
  fresh world: `(knows A F)` reads "the guard `(s__modalHolds2 @ s__knows__m
  @ A @ W)` holds, and F holds in every world `V` with
  `(s__accreln2 @ s__knows__m @ A @ W @ V)`"; `(modalAttribute F M)` uses
  `s__accreln1 @ M`, and `(confersNorm A N F)` uses `s__accreln3`;
- every other relation and function gets the world as a last argument,
  except rigid ones (taxonomy, arithmetic, calendar functions, and with
  `--thf-arith` the interpreted TPTP symbols such as `$sum` and `$less`);
- KB axioms and a test's rules (sentences with free variables) hold in
  every world; a test's facts (ground or existential sentences) hold at the
  actual world `s__CW`, where the conjecture is evaluated;
- each operator or modality gets the frame axioms of its modal system.

Which relations are operators, their systems, and the rigid relations come
from `.cargo/config.toml` (`HIGHER_*`, `MODAL_SYSTEM_*`, `MODAL_DERIVED`,
`MODAL_RIGID_RELATIONS`).  By default: `knows`, `sees` and `Necessity` are T
(reflexive); `believes`, `confersNorm` and `deprivesNorm` are D (serial);
`Obligation`, `confersObligation`, `holdsObligation` and `prohibits` are D4
(serial, transitive); everything else, including `holdsDuring` and
`desires`, is K (no frame axioms).  `Possibility` is the diamond of
`Necessity`; `Permission` is the diamond of `Obligation` and `Prohibition`
the box of the negation over `Obligation`'s relation (standard deontic
logic).

`Likely` and `doubts` are not boxes (`MODAL_NEIGHBORHOOD`): each is a
predicate on propositions (neighborhood semantics), with only the axioms
configured for it.  A box would aggregate (`Likely` F and `Likely` G would
imply `Likely` (F and G)), but two events each over 50% can be under 50%
together.  `Likely` has two axioms: consistency (a `Likely` formula's
negation is not `Likely`) and monotonicity (whatever a `Likely` formula
entails is `Likely`).  `Unlikely` F is `Likely` (not F) (SUMO: more likely
false than true), so a `Likely` formula is not `Unlikely`.  `doubts` has
none (one can doubt a formula and its negation, or doubt F without
doubting what F entails).

Only Vampire (`embedded` or `subprocess`) reads THF.  Sentences the
translation cannot world-index (`KappaFn` lambdas, predicate variables) are
left out of the problem and logged at debug level.

Differences from `Modals.java`, all deliberate:

1. Every modal occurrence gets a fresh world.  Java numbered worlds by
   nesting depth, so two sibling modals shared one, which is unsound under
   negation (e.g. the Obligation/Permission duality axiom).
2. The conjecture and a test's facts are evaluated at the actual world
   `s__CW`.  Java declared it but never used it, and made every assertion
   true in every world, so a contingent fact ("Smith entered Area 51",
   SUMO's tests/TQM10) contradicted any obligation not to: the serial
   obligation relation reaches a world where the obligation is met.
3. Modal systems are configurable and corrected: Java gave belief, desire,
   `says` and `holdsDuring` system T, which makes them factive (believing F,
   or F holding in 1990, implied F now).  Java also gave `Possibility`,
   `Permission` and `Prohibition` each an unrelated box relation; with that,
   SUMO's own axiom "a prohibited formula is not permitted" (Merge.kif) is
   inconsistent, since both boxes hold of a tautology.  They are now defined
   over `Necessity`'s and `Obligation`'s relations.  Java made `Likely` and
   `Unlikely` two unrelated reflexive boxes, so a likely formula was true
   and likely formulas were likely together; they now have neighborhood
   semantics, as above.
4. Propositional constants (a formula named by a constant) are declared.
5. Which argument is the formula comes from SUMO's `domain` declarations;
   Java assumed the last one, which reverses `describes`.
6. Formula predicates outside the modal lists (`entails`,
   `causesProposition`, `ProbabilityFn`) stay ordinary relations; Java gave
   them a world but no accessibility relation.  Attitudes that are not
   closed under logical consequence (by default `doubts`) are neighborhood
   operators, like `Likely` but with no axioms: `(doubts A F)` relates A to
   the proposition F.  As a box, `doubts` would hold of every tautology,
   which makes SUMO's "one does not believe what one doubts" inconsistent;
   as a relation on F's truth value, doubting one false formula would mean
   doubting every false formula.
7. Modalities are individuals (`$i`), not a separate sort `m`, so axioms
   that quantify over the modality (`(modalAttribute ?F ?M)`) still type.
8. `cooccur` is spelled correctly in the rigid-relation list.
9. Each modal occurrence also asserts a guard atom
   (`(s__modalHolds2 @ s__knows__m @ A @ W)`) besides its box.  A pure box
   holds of every tautology for every argument, so any SUMO axiom with a
   modal antecedent applied to everything: the typing axiom
   `(=> (confersNorm ?E ?NORM ?F) (instance ?NORM ObjectiveNorm))` made every
   individual an `ObjectiveNorm`, contradicting SUMO's disjointness axioms.
   A positive occurrence in the conjecture has no guard: the query asks
   whether the box holds, so a necessity that follows from the semantics
   (the necessity of a rigid identity) is provable.

### `sumo load`

Parse KIF files and commit them to the LMDB database. **The only command that writes to the database besides `sumo serve`.**

```
sumo load [--flush] [--batch N] [-f FILE]... [-d DIR]... [--db DIR]
```

Validates all loaded formulas before committing — parse errors or promoted warnings (`-W`) abort the commit and leave the database unchanged. If no files are given, the database is created / opened but left empty.

**Default (reconcile mode)** — per-file diff + incremental commit. Each `-f`/`-d` file is diffed against its prior contents in the DB under the same file tag, and only the delta (added + removed sentences) is committed. Files unrelated to the supplied set stay untouched. Idempotent — safe to run repeatedly. Cheap when nothing has changed.

**`--flush`** — drop the entire DB and rewrite it from just the supplied `-f`/`-d` files. With no files, the result is an empty initialised database. Use when the DB has accumulated stale axioms from earlier loads and you want to start clean.

| Flag | Default | Description |
|---|---|---|
| `--flush` | — | Drop the whole DB and rebuild from just the supplied files |
| `--batch N` | off | Load KIF files N top-level formulas at a time (experimental) |

**`--batch N`** (experimental) -- read each KIF file N top-level formulas at a time and save every batch to the database before reading the next, instead of parsing and holding the whole file first. The loaded result is the same as an ordinary load. Unlike an ordinary load, batches reach the database before validation finishes; a batched load that fails or is interrupted is undone the next time the database is opened, restoring each file's previously loaded contents. It uses less memory than an ordinary load, but takes longer and writes a larger database.

### `sumo man`

Show documentation, signature, and taxonomy for a symbol — the KIF-native equivalent of `man(1)`. Everything surfaced is extracted from the ontology-level relations `documentation`, `termFormat`, `format`, plus `subclass` / `instance` / `domain` / `range` declarations.

```
sumo man SYMBOL [--lang LANG] [-P] [-f FILE]... [-d DIR]... [--db DIR]
```

| Flag | Default | Description |
|---|---|---|
| `SYMBOL` | — | Symbol to describe (e.g. `Human`, `subclass`, `instance`) |
| `--lang LANG` | — | Filter documentation / term-format entries by language tag (e.g. `EnglishLanguage`). When omitted, entries in all languages are shown |
| `-P` / `--no-pager` | — | Disable the interactive pager; print directly to stdout. Pager is also disabled automatically when stdout is not a TTY or when `NO_PAGER` is set |

### `sumo celt`

Translate controlled English into SUO-KIF grounded in the loaded KB. The input is a deliberately tiny fragment of English that is really a formal language: every accepted sentence has exactly one reading, and the translator never guesses -- a sentence it cannot read is refused with the word or construct at fault, a caret under it, and a hint for rewriting it. Vocabulary comes from the KB's `termFormat` labels first and the WordNet mappings second (labels outrank senses, so a wrong most-frequent sense is fixed by adding a `termFormat`), and only terms the KB actually defines are used; proper names are KB instances, or unknown capitalized words with `--assume-names`. Assertions bind indefinites to Skolem constants (`Book-1`) so each formula is independently tellable and a later "the book" refers back; questions become conjectures. Requires the WordNet lexicon (`<lexicon>` in config.xml or `<kbDir>/WordNetMappings`).

```
sumo celt [TEXT]... [--input FILE] [--names FILE] [--assume-names] [--generic] [--speaker TERM] [--addressee TERM] [--you CLASS] [--now TERM] [--kif-only] [--lines] [--parrot] [--explain] [-f FILE]... [-d DIR]... [--db DIR]
```

| Flag | Default | Description |
|---|---|---|
| `TEXT` | stdin | The English text, joined with spaces. When omitted (and no `--input`), read from stdin |
| `--input FILE` | -- | Read the text from a file instead (`-f` is the KB constituent flag) |
| `--names FILE` | `<lexicon dir>/FirstNames.csv` when present | A `FirstNames.csv` (`"name","gender"` rows) of words that always read as proper names of Humans, even where WordNet has a common-noun sense ("Mike") |
| `--assume-names` | off | Accept an unknown capitalized word as the name of a `Human` instead of refusing the sentence (emits `(instance Mike Human)` and `(names "Mike" Mike)`) |
| `--generic` | off | Read a bare-plural or indefinite subject of an action verb as a universal ("Dogs chase cats" -> every dog chases some cat) instead of refusing it as ambiguous between a habit and a law |
| `--speaker TERM` | -- | The KB instance "I"/"me"/"my" refers to; without it first person is refused |
| `--addressee TERM` | -- | The KB instance "you"/"your" refers to, for text that addresses someone in particular |
| `--you CLASS` | -- | With no addressee, read "you" as an arbitrary instance of CLASS: "A flashlight helps you" becomes a universal over every instance, with every "you"/"your" in the sentence bound to the same variable. The verb's own role domains still apply, so a class the KB cannot use in that role is refused |
| `--now TERM` | KB's `Now` if defined | The time point the text is spoken at. The past tense anchors each event before it: "Mike read a book" adds `(before (EndFn (WhenFn Reading-1)) TERM)`; a TERM the KB does not define is declared `(instance TERM TimePoint)` beside the sentence. Without a speech time the past tense is refused |
| `--kif-only` | off | Print only the KIF formulas, one per line; refused sentences become `;;` comment lines |
| `--lines` | off | Treat each input line as its own document: no referent, pronoun binding or Skolem numbering carries between lines. Use it for corpora of unrelated statements; without it the whole input is one discourse, as for prose |
| `--parrot` | off | Parrot each accepted sentence back: render its formulas as English through the KB's `format`/`termFormat` templates (`~ ...` lines), so the translation can be read against the original |
| `--explain` | off | Also print each accepted sentence's lexical choices (`word -> Term (sense) [alternatives]`) and the matching rule |

Exit status is success only when every sentence translated. The run ends with `N/M sentences translated` and, for any refusals, a histogram of refusal codes -- on a corpus, that histogram is the list of constructs worth supporting next.

```
Rex is a dog.          (instance Rex Dog)
A dog is an animal.    (subclass Dog Animal)
A hut is a small, simple shelter.
                       (subclass Hut Shelter) + one rule per adjective
Mike reads a book.     (instance Reading-1 Reading) (agent Reading-1 Mike)
                       (instance Book-1 Book) (patient Reading-1 Book-1)
Birds have feathers.   (forall (?X1) (=> (instance ?X1 Bird)
                         (exists (?X2) (and (instance ?X2 Feather) (part ?X2 ?X1)))))
Dogs and cats are animals.
                       (subclass Dog Animal) (subclass Cat Animal)
A bird is an animal that flies.
                       (subclass Bird Animal) + a rule that every bird flies
Is Rex a dog?          ?- (instance Rex Dog)
```

Modals scope over their clause, and are written the way SUMO writes modality: `(modalAttribute FORMULA Possibility)`. The clause after the modal is parsed by the ordinary rules (a copula with "be", "have", an event with its object and prepositional phrases) and bound with variables rather than Skolem constants, since nothing inside a possibility exists; a generic subject keeps its universal outside. "Dogs can chase cats" is `(forall (?X) (=> (instance ?X Dog) (modalAttribute (exists (?E ?Y) (and (instance ?E Pursuing) (agent ?E ?X) (instance ?Y Cat) (patient ?E ?Y))) Possibility)))`. can/could/may/might give `Possibility`, must `Necessity`, should/ought `Obligation`; "cannot" denies the possibility, "must not" and "should not" modalize the negated clause. "would" is refused as `modal-counterfactual`, will/shall as `unsupported/modal` (the future). The first-order prover pipeline does not reason inside `modalAttribute`; `--modal` translates it for Vampire (see [Modal translation](#modal-possible-worlds-translation)).

Verbs that take a clause ("wants to read", "believes that Rex is a dog") are read from the KB's own signatures: a verb is an attitude verb when one of its terms is a binary relation whose second argument is a `Formula` (`believes`, `desires`, `knows`, `hopes`, `fears`, `expects`, `doubts`, `considers`, `prefers`, `says`), and the sentence becomes that relation applied to the subject and the complement's formula: `(desires Mike (exists (?E ?X) (and (instance ?E Reading) (agent ?E Mike) (instance ?X Book) (patient ?E ?X))))`, `(believes Mike (instance Rex Dog))`. An infinitive complement shares the subject and is parsed like a modal's clause; a "that" complement is a sentence of its own; both are bound rather than asserted. The verb reaches the relation through a `termFormat` label on any of its forms ("desires"), or through a label on a synonym in its most frequent WordNet synset ("want" and "desire" share one), so `desires` needs no English of its own. The same verb with a noun-phrase object ("wants an apple") stays a stative or an event. "Wanted to" is refused as past tense.

Nouns that name an Attribute instance rather than a class ("teacher" -> `Teacher`, an `OccupationalRole`) describe whatever bears the attribute: "A teacher is a man" is `(forall (?X) (=> (attribute ?X Teacher) (instance ?X Human)))`, "Teachers read books" quantifies over bearers of `Teacher`, and "the teacher" introduces `(attribute Teacher-1 Teacher)`. No bearer class is guessed; the KB's own axioms about the role say what kind of thing holds it. A common noun whose term is a KB instance ("the earth" -> `PlanetEarth`, "the sun" -> `Sol`) denotes that instance.

Prepositions map to relations through a table in the grammar (the CELT paper's Table 1, keyed by preposition and complement type; an event head takes `eventLocated`, an object `located`). WordNet has no prepositions, so the table is the one piece of English kept in code; the planned successor is a KB relation (`prepositionRole LANGUAGE "on" eventLocated Process Object`) in a constituent file, so prepositions extend the way `termFormat` labels do.

A relative clause is a restriction on the noun phrase it follows, wherever that phrase is: a subject ("Animals that fly are birds" puts the clause in the antecedent of the universal), an object or a prepositional complement (the clause joins the existential), or a predicate nominal ("A bird is an animal that flies": a second fact about the subject). The clause is parsed by the ordinary rules with the head standing in for its missing argument, which is the subject unless a noun phrase follows the marker ("food that people eat"), so verbs, roles and vocabulary inside the clause are checked as in any sentence; the clause's extent is found by parsing, longest first. A definite with a restriction ("the dog that barks") and a non-restrictive clause are refused as `unsupported/relative-clause`.

Conditionals ("If A, B", "If A then B", "B if A", and the same with "when") are implications: the antecedent is parsed with its indefinites as bound variables, which become the variables of a universal and stay visible to the consequent, so "If a dog barks, it is loud" is `(forall (?X ?E) (=> (and (instance ?X Dog) (instance ?E Barking) (agent ?E ?X)) (attribute ?X Loud)))`; a consequent indefinite is existential, and "every" keeps its own force. Without a comma or "then", the split is found by parsing. "Because", "so", "while", "although" and "unless" stay refused as `unsupported/subordination`.

Pronouns are bound, never guessed. First and second person are deictic and come only from `--speaker`, `--addressee` or `--you`. Third person is anaphoric: "he", "she", "it" and "they" bind to the most recent compatible referent of an earlier sentence or an earlier clause (never a co-argument of their own clause; a reflexive binds only there), where compatibility is read from the KB (`Man`/`Woman`/`Human`/`Collection` by default, overridable in `Opts::pronoun_classes`) and from the gender column of `FirstNames.csv`. Two candidates is `ambiguous-reference`; none is a refusal, or `expletive-it` for "It is cold". Possessives ("your tail", "Bob's car", "the dog's bed") use the same typing as "have".

Words are classified in position, with three part-of-speech checks that keep a wrong reading from sliding through: the subject must agree with its verb or copula in number ("The dog bark" matches no rule), a lowercase or sentence-initial word never takes a sense WordNet lists only capitalized ("jays" is the bird, not the statesman), and a part of speech the sense-tagged corpus almost never uses for a word is not tried ("make" is a verb, not a brand; "part" is a noun). Compound sentences are decomposed before parsing: "and"/"but" between clauses or between like items ("feathers and wings", "red, young, and loud") becomes one sentence per conjunct, and a relative clause on the predicate nominal becomes a second sentence about the subject; the whole is accepted only when every part is. "Have" is read by its object: body parts and artifact parts are `part`, attribute nouns `attribute`, other objects of an agent `possesses`.

Refused constructs (each names its code, e.g. `unsupported/pronoun`): unbound pronouns, "or", subordinate clauses other than if/when, relative clauses on a definite, will/shall/would, passives, numbers, progressive and perfect aspect, adverbs, bare-plural action generics ("Dogs chase cats", unless `--generic`), and any word the lexicon or KB has no term for.

### `sumo audit`

Look for contradictions in the knowledge base by sampling a random axiom and saturating its SInE neighborhood (e.g. E prover's EAX filter). The axiom is pseudorandomly selected based on the fixed `--seed`, at most `--count` axioms are tested, and `--step` skips that many axioms (the combination of `--seed`, `--count` and `--step` can allow you to run continuing contradiction scans deterministically).

```
sumo audit [FILE] [--seed S] [--step I] [--count N | --thoroughness F]
                  [--batch K] [--limit N] [--json]
                  [--scope F] [--timeout SECS] [--proof FORMAT]
                  [-f FILE]... [-d DIR]... [--db DIR]
```

Any contradiction found in a neighbourhood is a contradiction of the
whole KB, and is reported with every implicated axiom cited back to its
`file:line`. Finding none does **not** certify the KB consistent: the
result is either "Inconsistent" or "no contradiction found in the N
neighbourhoods checked", never "Consistent".

The run prints one progress line per subproblem and ends with the
position to resume from:

```
Audit: the entire KB -- checking 3 of 35724 sentence(s) from step 0 (seed 5, 1 per subproblem)
  [1/3] Timeout in 10711 ms -- capabilities.kif:298
  [2/3] Consistent in 412 ms -- Government.kif:2518
  [3/3] Inconsistent in 51 ms -- Merge.kif:4
Checked steps 0..3 of 35724. Resume with: --seed 5 --step 3
```

The same `--seed` always produces the same order, so a `(--seed,
--step)` pair names the same position again as long as the loaded KB
is unchanged.

| Flag | Default | Description |
|---|---|---|
| `FILE` | -- | Optional. A `.kif` file already loaded into the KB (tag matched case-sensitively against the loaded tags) restricts the sweep to its sentences; their neighbourhoods still reach every file. A `.kif.tq` test file instead has its assertions injected into a temporary session and checked as one neighbourhood ("which axioms made this test fail?"). Omit to sweep the whole KB |
| `--seed S` | `0` | Seed of the pseudorandom sweep order |
| `--step I` | `0` | Sweep position to start from; the end-of-run summary prints the position to resume from |
| `--count N` | -- | How many sentences to check. Overrides `--thoroughness` |
| `--thoroughness F` | `1.0` | Fraction of the remaining sweep (from `--step`) to check when `--count` is not given, in `(0.0, 1.0]` |
| `--batch K` | `1` | Sentences per subproblem: their neighbourhoods are checked together. Larger batches mean fewer, bigger subproblems |
| `--limit N` | `64` | Stop after this many distinct contradictions (duplicates, i.e. the same set of implicated axioms reached from different subproblems, are reported once) |
| `--scope F` | crate default | SInE tolerance for each neighbourhood (a fixed tolerance instead of the automatic budget). Lower = smaller, faster subproblems |
| `--timeout SECS` | `10` | Time limit **per subproblem** |
| `--proof FORMAT` | -- | Also print each contradiction's full derivation (same `FORMAT` values as `ask`) |
| `--json` | off | Print one JSON summary on stdout (see below); progress lines go to stderr |
| `-k` / `--keep FILE` | -- | Accepted for compatibility; not used by `audit` |

With `--json`, stdout carries a single object suitable for scripts and
CI:

```json
{
  "scope": "audit.kif",
  "seed": 5,
  "step": 5,
  "next_step": 7,
  "total": 7,
  "subproblems": { "total": 2, "clean": 0, "contradictory": 1, "hit_limit": 1 },
  "inconsistent": true,
  "contradictions": [
    {
      "axioms": [
        { "file": "audit.kif", "line": 6, "kif": "(=> (p ?X) (q ?X))" },
        { "file": "audit.kif", "line": 4, "kif": "(p a)" },
        { "file": "audit.kif", "line": 5, "kif": "(not (q a))" }
      ],
      "steps": 4
    }
  ]
}
```

`subproblems.clean` counts neighbourhoods that saturated with no
contradiction (which says nothing about the rest of the KB);
`hit_limit` counts those stopped by the time limit or step cap. For a
`.kif.tq` test file the summary carries `test_bundle` and `sentences`
instead of the sweep fields. The exit status is `0` when no
contradiction was found, and `1` when one was (or on an error, such as
a `FILE` that is not loaded).

The prover is whichever backend the session is configured with; the
native prover checks each neighbourhood for up to `--limit`
contradictions, Vampire reports at most one per subproblem.

### `sumo update`

Update the `sumo` binary to the latest official release, OR (for
source builds) report the latest available version and recommend the
right rebuild incantation. Release CI sets `SUMO_BUILD_KIND=release`
at build time; everything else defaults to `source`, and source builds
intentionally never overwrite themselves (replacing a developer's
local build with an upstream binary would be surprising).

```
sumo update [--check]
```

| Flag | Default | Description |
|---|---|---|
| `--check` | — | Don't apply the update — just check upstream and report |

### `sumo serve`

Run as a persistent kernel: reads newline-delimited JSON requests from stdin and writes responses to stdout. Owns one long-lived `KnowledgeBase` in memory so every request amortises the load cost — designed for editor integrations (see the VSCode extension under `crates/sumo-vscode/`).

```
sumo serve [-f FILE]... [-d DIR]... [--db DIR | --no-db] [--vampire PATH]
```

**Default (`--db`)** — opens the LMDB at `--db` (creating if absent) and reconciles every `-f`/`-d` file against it on boot. Subsequent kernel spawns on an unchanged KB are near-instant (no-op reconciles detect unchanged content). Running RPC methods that mutate the KB (`kb.reconcileFile`, `kb.removeFile`, `kb.flush`) update the DB transactionally.

**`--no-db`** — everything in memory; `-f`/`-d` files load as session axioms and vanish when the process exits.

The kernel's RPC surface is:

| Method | Params | Description |
|---|---|---|
| `tell` | `{ session, kif }` | Session-local assertion (ephemeral) |
| `ask` | `{ session, query, timeoutSecs }` | Run a conjecture through Vampire |
| `debug` | `{ path, thoroughness?, scope?, timeoutSecs? }` | RPC counterpart of the `debug` subcommand |
| `test` | `{ paths }` | Run `.kif.tq` test files and report pass/fail per case |
| `kb.reconcileFile` | `{ path, text? }` | Sync one file from disk (or inline text) into the DB |
| `kb.removeFile` | `{ path }` | Drop one file from the in-memory KB + DB |
| `kb.flush` | `{}` | Wipe all persisted files (in-memory + DB) |
| `kb.listFiles` | `{}` | Return loaded files + sentence counts |
| `kb.generateTptp` | `{ session?, lang?, showKif?, hideNumbers? }` | Emit TPTP for the current KB state |
| `shutdown` | `{}` | Clean exit |

Semantic warnings never populate the reconcile report's `semanticErrors` list by default — they're logged to stderr via the standard `SemanticError::handle` path. Run `sumo -W <code> serve` (or `-W all`) to promote specific warnings to hard errors that the RPC caller sees.

### `sumo config`

Inspect or edit the resolved `KBManager` configuration (config.xml).

```
sumo config
sumo config --<setting> VALUE ...
sumo config --kb NAME [-f FILE]... [-d DIR]... [--exclude PATH]... [--declare]
```

Three modes, chosen by the arguments given:

- **No flags** — print every option, its current value, which CLI flag(s) and config.xml key(s) it maps to, and the configured knowledge bases + their constituents. If run in an interactive terminal with a resolved config.xml, this instead opens a `ratatui`-based TUI for browsing and editing in place (options, and KBs/constituents — add, delete, or create a KB); press `s` to save, `q` to quit. Non-interactive invocations (e.g. piped output) always fall back to the read-only dump.
- **`--<setting> VALUE`** — patch one or more scalar options (e.g. `--timeout 60`, `--vampire /path/to/vampire`) and write the result back to config.xml. Every option `sumo config`'s read-only dump lists is settable this way; the same table shows each one's flag name.
- **`--kb NAME` with `-f`/`-d`/`--exclude`** — edit that KB's constituent list instead of a scalar option, creating the KB if it doesn't exist yet. `-f`/`-d` add constituents (existence-checked and deduplicated by resolved path unless `--declare` is passed); `--exclude PATH` removes one, matched by the exact path shown in the dump's "Knowledge bases" listing. Adds and removes may be combined in one invocation; only one KB may be edited per invocation.

```bash
# Add a constituent to (or create) the KB "SUMO"
sumo config --kb SUMO -f Merge.kif

# Declare a constituent before it's actually fetched (skips the existence check)
sumo config --declare --kb SUMO -f Mid-level-ontology.kif

# Remove a constituent
sumo config --kb SUMO --exclude Merge.kif

# Patch a scalar option
sumo config --timeout 60
```

config.xml is always rewritten in full on a write (comments/formatting/element order from a hand-edited file aren't preserved); any `<preference>` key this build doesn't recognize is round-tripped verbatim rather than dropped.

---

## Prover knobs

The native prover (`crates/core/src/prover/saturate/`) is tuned by two structs:

- **`Strategy`** — search-shaping knobs: queues, weights, caps, which inference
  mechanisms are on, precedence, portfolio-lane genome. Lives at
  `NativeOpts.strategy` / `NativeProverConfig.strategy`.
- **`NativeOpts`** — everything else: step/time budgets, SInE selection, proof
  rendering, and whole-attempt discharge subsystems (model-join, event-calculus,
  backward-chaining) that run as a prologue before the given-clause loop.

Only a subset of these are wired all the way through to `KBManager` (the
config.xml/CLI-facing struct). Where a knob has no `KBManager` field, it can
only be set via its environment variable — there is no config.xml key or CLI
flag for it.

### `Strategy` fields (env-var A/B overrides only — no CLI flag, no config.xml key)

These `Strategy::from_env()` switches are process-global kill switches used for
A/B measurement, not user-facing settings. The *whole* `Strategy` struct **is**
settable as one nested JSON object — via `--strategy` (inline JSON or a JSON
file, see below), or config.xml's `<prover type="native"><preference
name="strategy" value='{"schema":false,...}'/></prover>` (every field name
below is the literal JSON key) — or generated wholesale by
`sumo sweep --configs FILE.json` / `--random N --seed S`.

| Strategy field | Env var | Effect |
|---|---|---|
| `schema` | `SIGMA_NO_SCHEMA` | off → disables schema simplification (on by default) |
| `decode` | `SIGMA_NO_DECODE` | off → disables decode simplification (on by default) |
| `demod` | `SIGMA_DEMOD` | on → enables forward demodulation (off by default outside `tptp()`) |
| `bwd_demod` | `SIGMA_NO_BWD_DEMOD` / `SIGMA_BWD_DEMOD` | backward demodulation (on by default) |
| `subs_join` | `SIGMA_NO_SUBS_JOIN` / `SIGMA_SUBS_JOIN` | subsumption-join |
| `subterm_rows` | `SIGMA_NO_SUBTERM_ROWS` / `SIGMA_SUBTERM_ROWS` | subterm-row indexing |
| `recognize_roles` | `SIGMA_RECOGNIZE_ROLES` | on → shape-recognized taxonomy roles |
| `rule_join` | `SIGMA_NO_RULE_JOIN` | off → disables Horn rule-join discharge (on by default) |
| `goal_dist` | `SIGMA_GOALDIST` | on → goal-distance clause weighting |
| `liu_rescue` / `def_completion` | `SIGMA_NO_LIU` | off → disables both Liu rescue and definition completion |
| `head_filter` | `SIGMA_HEADFILTER` | on → head-symbol filtering |
| `bg_snapshot` | `SIGMA_NO_BG_SNAPSHOT` | off → disables background-KB snapshotting (on by default) |
| `semantic_guide` | `SIGMA_GUIDE` | on → semantic-model search guidance |
| `modal_k` | `SIGMA_NO_MODAL_K` | off → disables modal-K handling (on by default) |
| `deferred_passive` | `SIGMA_NO_DEFERRED_PASSIVE` / `SIGMA_DEFERRED_PASSIVE` | deferred-passive queue discipline; also gates whether the `tptp-deferred` portfolio lane exists |
| `split_naming` | `SIGMA_NO_SPLIT` / `SIGMA_SPLIT` | naming-split lane |
| `split_width` | `SIGMA_SPLIT_WIDTH=N` | naming-split width |
| `deferred_cap` | `SIGMA_DEFERRED_CAP=N` | deferred-passive queue cap |

All other `Strategy` fields (`tier_weight`, `pick_ratio`, `cw_*`, `lit_select`,
`max_depth`, `max_term_size`, `para_cap`, `demod_cap`, `bwd_demod_cap`,
`prec_seed`, `fc_*`, `bg_completion*`, `liu_rounds`/`liu_top_k`,
`defcomp_*`, `ordered_resolution`, `subsumption`, `superposition`,
`eq_factoring`, `full_saturation`, `strict_saturation`) have no individual env
var at all — they're only reachable via the nested `strategy` JSON object
(`--strategy` / config.xml), or drawn by `Strategy::sample(seed)` for
GA/portfolio sweep genomes.

### `NativeOpts` fields exposed through `KBManager` → config.xml → CLI

| `NativeOpts` field | `KBManager`/`NativeProverConfig` field | config.xml key (`<prover type="native">`) | CLI flag |
|---|---|---|---|
| `max_steps` | `native_prover.max_steps` | `maxSteps` | `--max-steps` |
| `max_lits` | `native_prover.max_lits` | `maxLits` | `--max-lits` |
| `time_limit_secs` | `native_prover.time_limit_secs` | `timeLimitSecs` | `--timeout` (shared with `external_prover.timeoutSecs`) |
| `forward_close` | `native_prover.forward_close` | `forwardClose` | `--forward-close` |
| `want_proof` | `native_prover.want_proof` | `wantProof` | `--want-proof` |
| `step` | `native_prover.step` | `step` | `--step` (on `ask`/`test` only) |
| `selection` (`SineParams.tolerance`) | `native_prover.selection.tolerance` | `selection` (nested) | `--scope` |
| `selection` (`SineParams.autoscale`) | `native_prover.selection.autoscale` | `selection` (nested) | `--autoscale` |
| `strategy` | `native_prover.strategy` | `strategy` (nested, see above) | `--strategy <JSON\|FILE>` on `ask`/`test`/`audit`/`sweep` (`native-prover` build only) |
| `profile` | `native_prover.profile` | `profile` | `--profile` — hand-declared **global** flag (`main.rs`), not projected through the `OptionMeta` table; sets `manager.native_prover.profile` directly |

`disable_selection` is a `KBManager`-only flag (`--full-kb` / config.xml
`disableSelection`). `KBManager::native_opts()` and `KBManager::external_opts()`
fold it into `selection.select_all` for native and external provers alike.

**`--strategy`** takes either inline JSON (`--strategy '{"schema":false,"para_cap":400}'`)
or a path to a `.json` file holding the same object; either way it's a
*partial* spec — any `Strategy` field it omits keeps its default (`Strategy`'s
`#[serde(default)]`). Invalid JSON, or a named file that can't be read, is a
clap argument error (reported immediately, before the KB even loads). This
also persists correctly through `sumo config --strategy ...` — see below.

### `NativeOpts` fields with **no** `KBManager`/config.xml/CLI mirror (env-only)

These whole-attempt discharge subsystems and runtime knobs can only be set via
their environment variable — there is no way to reach them from config.xml or
a CLI flag:

| `NativeOpts` field | Env var | Default | Effect |
|---|---|---|---|
| `model` | `SIGMA_MODEL` | off (set-if-present) | Enable the Datalog(¬) model-join discharge prologue |
| `model_budget` | `SIGMA_MODEL_BUDGET` | `250_000` | Per-eval tuple budget for model discharge |
| `model_ms` | `SIGMA_MODEL_MS` | `800` | Wall-clock cap (ms) for model discharge |
| `ec` | `SIGMA_EC` | off (set-if-present) | Enable the event-calculus discharge prologue |
| `backward` | `SIGMA_BACKWARD` | off (set-if-present) | Enable the backward-chaining discharge prologue |
| `backward_ms` | `SIGMA_BACKWARD_MS` | `800` | Wall-clock cap (ms) for backward chaining |
| `backward_nodes` | `SIGMA_BACKWARD_NODES` | `200_000` | Search-node cap for backward chaining |
| `cores` | `SIGMA_CORES` | `available_parallelism()` | Portfolio-lane worker-thread cap (concurrent TPTP lane racing) |
| `selection` (`SineParams.pinned_ownership`) | `SIGMA_PINNED_OWNERSHIP_DISABLE` | on | Set (to anything but an empty string, `0` or `false`) to turn off pinned-owner SInE selection. When on, taxonomy edges (`subclass`, `instance`, `subrelation`, `subAttribute`) are owned by their first argument, `domain`/`range` declarations by the relation they describe, and ground facts of any relation the KB declares transitive by their first argument; the owner selects them at any tolerance, the symbols they mention join the fan-out, and the superclass chain is followed past `depth_limit`. Higher-order axioms (a variable in head position, e.g. `(?REL @ROW)`) seed every selection, and their symbols join the fan-out. Under an auto budget, if the strictest tolerance still overruns, the chain is truncated by depth until it fits. Read by `SineParams::default()` / `SineParams::auto()`, so it applies to the native and external backends alike; fixed-tolerance (`--scope`) and `--full-kb` selection ignore it |

`max_lits` also has a `SIGMA_MAX_LITS` env override applied post-construction
in `NativeProver::new` (distinct from, and layered on top of, the CLI/config
`--max-lits` path above).

### Other diagnostic / tracing env vars

Debug and trace switches, not search-shaping tunables: `SIGMA_NO_PORTFOLIO`,
`SIGMA_STATS`, `SIGMA_SELECT_DUMP`, `SIGMA_SELECT_GREP`, `SIGMA_DISJOINT_DECOMP`,
`SIGMA_DISJOINT_ALWAYS`, `SIGMA_HINTS`, `SIGMA_HINTS_DEBUG`, `SIGMA_WIDTH_DUMP`,
`SIGMA_FLOOD_DUMP`, `SIGMA_GATE0_DUMP`, `SIGMA_LIU_TRACE`, `SIGMA_ORACLE_TRACE`,
`SIGMA_TEMPORAL`, `SIGMA_MAGIC_TRACE`, `SIGMA_MODEL_TRACE`, `SIGMA_HEADLINE_DIAG`,
`SIGMA_NO_ARENA`, `SIGMA_SCALE_TRACE`, `SIGMA_ALL_LANES`, `SIGMA_PROOF_TRACE`,
`SIGMA_RESIDUE_DECODE`, `SIGMA_REACTOR_PROFILE`, `SIGMA_STEP` (also settable
via `NativeOpts.step`/`--step`, but the env var is read independently by the
`stepdbg` module).

---

## Environment variables

| Variable | Description |
|---|---|
| `SIGMA_HOME` | Path to a SigmaKEE checkout. When `-c` is passed without `--config`, the CLI looks for `$SIGMA_HOME/KBs/config.xml` |
| `NO_PAGER` | When set (to any value), `sumo man` skips the interactive pager and prints directly to stdout |
| `SINE_TOLERANCE` | Compile-time override (read by the build script of `sigmakee-rs-core`) for the default SInE tolerance factor. Defaults to `2.0` |
| `SUMO_BUILD_KIND` | Compile-time tag (set by release CI) controlling whether `sumo update` is allowed to overwrite the binary. Defaults to `source` |
