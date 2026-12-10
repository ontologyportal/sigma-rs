import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import { test } from "node:test";

// `sdk.mjs` imports the wasm-bindgen glue, which only exists in `dist/` after a
// build; `formatKif` is pure JS, so stub the glue out and test the source.
const WASM_STUB =
  "data:text/javascript," +
  encodeURIComponent(
    "export default async () => {}; export class Config {}" +
      " export class Session { constructor() { this.calls = []; }" +
      " ingest(text, tag) { this.calls.push(['ingest', tag]);" +
      " return text.includes('(bad') ? ['parse error'] : []; }" +
      " promoteAll(tags) { this.calls.push(['promoteAll', tags]); return []; } }" +
      " export const parseTest = () => {}, parseTptpTest = () => {}, sumoSymbols = () => ({});",
  );
registerHooks({
  resolve(specifier, context, next) {
    if (specifier === "./engine.js")
      return { url: WASM_STUB, shortCircuit: true };
    return next(specifier, context);
  },
});
const { formatKif, formatTest, Session, Source } = await import("./sdk.mjs");

const EXPECTED = [
  "(=>",
  "  (instance ?M Meteoroid)",
  "  (exists (?L)",
  "    (and",
  "      (instance ?L LengthMeasure)",
  "      (equal ?L",
  "        (MeasureFn ?L Meter))",
  "      (length ?M ?L)",
  "      (lessThanOrEqualTo ?L 1.0))))",
].join("\n");

test("formatKif re-indents tab indentation", () => {
  const src = [
    "(=>",
    "\t(instance ?M Meteoroid)",
    "\t(exists (?L)",
    "\t\t(and",
    "      (instance ?L LengthMeasure)",
    "      (equal ?L",
    "        (MeasureFn ?L Meter))",
    "\t\t\t(length ?M ?L)",
    "\t\t\t(lessThanOrEqualTo ?L 1.0))))",
  ].join("\n");
  const out = formatKif(src);
  assert.equal(out, EXPECTED);
  assert.ok(!out.includes("\t"));
});

test("formatKif re-indents ragged space indentation", () => {
  const src = [
    "(=>",
    "        (instance ?M Meteoroid)",
    "        (exists (?L)",
    "                (and",
    "      (instance ?L LengthMeasure)",
    "      (equal ?L",
    "        (MeasureFn ?L Meter))",
    "                        (length ?M ?L)",
    "                        (lessThanOrEqualTo ?L 1.0))))",
  ].join("\n");
  assert.equal(formatKif(src), EXPECTED);
});

test("formatKif is idempotent", () => {
  assert.equal(formatKif(EXPECTED), EXPECTED);
});

test("formatKif breaks before every open paren but a variable list", () => {
  const src =
    "(forall (?T ?Y) (=> (and (instance ?T USThanksgivingDay) (during ?T ?Y)" +
    " (instance ?Y (YearFn 2034))) (instance ?T (DayFn 22 (MonthFn November" +
    " (YearFn 2034))))))";
  assert.equal(
    formatKif(src),
    [
      "(forall (?T ?Y)",
      "  (=>",
      "    (and",
      "      (instance ?T USThanksgivingDay)",
      "      (during ?T ?Y)",
      "      (instance ?Y",
      "        (YearFn 2034)))",
      "    (instance ?T",
      "      (DayFn 22",
      "        (MonthFn November",
      "          (YearFn 2034))))))",
    ].join("\n"),
  );
});

test("formatKif joins atoms and closing parens onto the current line", () => {
  const src = [
    "(=>",
    "  (equal",
    "    (RemainderFn ?N1 ?N2)",
    "    ?N",
    "  )",
    "  (not",
    "    (equal",
    "      ?N2",
    "      0)",
    "  )",
    ")",
  ].join("\n");
  assert.equal(
    formatKif(src),
    "(=>\n  (equal\n    (RemainderFn ?N1 ?N2) ?N)\n  (not\n    (equal ?N2 0)))",
  );
});

test("formatKif keeps comments and top-level blank lines", () => {
  const src = [
    "; header",
    "(subclass Dog Mammal) ; dogs",
    "",
    "",
    "(=> (instance ?X Dog) ; premise",
    "  (instance ?X Mammal) ; why",
    ")",
  ].join("\n");
  const out = formatKif(src);
  assert.equal(
    out,
    [
      "; header",
      "(subclass Dog Mammal) ; dogs",
      "",
      "(=>",
      "  (instance ?X Dog) ; premise",
      "  (instance ?X Mammal)) ; why",
    ].join("\n"),
  );
  assert.equal(formatKif(out), out);
});

test("formatKif keeps a .tq query formula on the query's line", () => {
  assert.equal(
    formatKif("(query (instance ?X (YearFn 2034)))"),
    "(query (instance ?X\n  (YearFn 2034)))",
  );
});

test("formatKif wraps long strings at 80 columns from column 0", () => {
  const src =
    '(documentation instance EnglishLanguage "An object is an &%instance of a' +
    " &%SetOrClass if it is included in that &%SetOrClass.  An individual may" +
    ' be an instance of many classes, some of which may be subclasses of others.")';
  const out = formatKif(src);
  const lines = out.split("\n");
  assert.ok(lines.length > 1, out);
  for (const l of lines) assert.ok([...l].length <= 80, `over 80: ${l}`);
  assert.ok(lines.slice(1).every((l) => !l.startsWith(" ")), out);
  assert.ok(out.includes("&%SetOrClass.  An"), out);
  assert.equal(formatKif(out), out);
});

test("formatKif re-flows an edited string and keeps paragraph breaks", () => {
  assert.equal(
    formatKif('(documentation Dog EnglishLanguage "A dog\nbarks.")'),
    '(documentation Dog EnglishLanguage "A dog barks.")',
  );
  const para = '(documentation Dog EnglishLanguage "First.\n\nSecond.")';
  assert.equal(formatKif(para), para);
});

test("formatKif tolerates unbalanced and unterminated input", () => {
  assert.equal(formatKif("(instance ?X"), "(instance ?X");
  assert.equal(formatKif("(a b))) (c"), "(a b)))\n(c");
  assert.equal(formatKif('(p "open'), '(p "open');
  assert.equal(formatKif(""), "");
});

test("formatTest writes every harness directive", () => {
  assert.equal(
    formatTest({
      note: "Astronomy_4",
      categories: ["Astronomy", "Space Science"],
      timeout: 30,
      includes: ["Astronomy.kif"],
      assertions: "(instance EX1 Exoplanet)",
      query: "(instance EX1 Planet)",
      expectedProof: true,
    }),
    [
      "(note Astronomy_4)",
      "(category Astronomy)",
      '(category "Space Science")',
      "(time 30)",
      '(include "Astronomy.kif")',
      "(instance EX1 Exoplanet)",
      "(query (instance EX1 Planet))",
      "(answer yes)",
      "",
    ].join("\n"),
  );
});

test("formatTest omits absent directives and prefers bindings", () => {
  assert.equal(
    formatTest({
      note: "a note",
      query: "(p ?X)",
      expectedProof: true,
      expectedAnswer: ["Rex", " "],
    }),
    '(note "a note")\n(query (p ?X))\n(answer Rex)\n',
  );
  assert.equal(formatTest({ query: "(p a)" }), "(query (p a))\n");
  assert.equal(
    formatTest({ query: "(p a)", expectedProof: false }),
    "(query (p a))\n(answer no)\n",
  );
});

test("formatTest preserves include manifests and skips empty entries", () => {
  assert.equal(
    formatTest({
      includes: [
        "tests/CASC/axiom-sets/full.sources",
        " ",
        "a missing file.kif",
      ],
    }),
    '(include "tests/CASC/axiom-sets/full.sources")\n(include "a missing file.kif")\n',
  );
});

test("formatTest preserves minimum languages and rejects invalid values", () => {
  for (const minLang of ["fof", "tff", "thf"])
    assert.equal(
      formatTest({ minLang, query: "(p a)" }),
      `(minLang ${minLang})\n(query (p a))\n`,
    );
  assert.throws(() => formatTest({ minLang: "typo" }), /minLang/);
});

test("a GitHub ingest promotes files that loaded with diagnostics", async (t) => {
  const files = {
    "A.kif": "(subclass Dog Animal)",
    "B.kif": "(instance Rex Dog)\n(bad",
    "C.kif": null,
  };
  t.mock.method(globalThis, "fetch", async (url) => {
    if (url.includes("/git/trees/"))
      return Response.json({
        tree: Object.keys(files).map((path) => ({ type: "blob", path })),
      });
    const text = files[url.split("/").pop()];
    return text === null
      ? new Response("", { status: 404 })
      : new Response(text);
  });
  const s = new Session();
  const report = await s.ingest(Source.gitHub({ owner: "o", repo: "r" }));
  assert.deepEqual(report.files, ["A.kif", "B.kif"]);
  assert.equal(report.loaded, 1);
  assert.deepEqual(report.errors, ["B.kif: parse error", "C.kif: HTTP 404"]);
  assert.deepEqual(s.kb.calls.at(-1), ["promoteAll", ["A.kif", "B.kif"]]);
});
