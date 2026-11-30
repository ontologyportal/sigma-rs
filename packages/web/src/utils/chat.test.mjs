import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";
import ts from "typescript";

const load = (file, require = () => ({})) => {
  const exports = {};
  vm.runInNewContext(
    ts.transpileModule(readFileSync(new URL(file, import.meta.url), "utf8"), {
      compilerOptions: {
        module: ts.ModuleKind.CommonJS,
        target: ts.ScriptTarget.ES2022,
      },
    }).outputText,
    { exports, require },
  );
  return exports;
};
const kifInput = load("./kifInput.ts");
const chat = load("./chat.ts", (name) =>
  name === "./kifInput" ? kifInput : {},
);
const { insertLine, removeLine } = chat;
// Results built in the module's own realm, as plain values to compare.
const plain =
  (f) =>
  (...args) =>
    JSON.parse(JSON.stringify(f(...args)));
const parseChatInput = plain(chat.parseChatInput);
const symbolsOf = plain(chat.symbolsOf);
const definitionSite = plain(chat.definitionSite);

test("slash commands take their argument, or none", () => {
  assert.deepEqual(parseChatInput("/ask (instance Rex Animal)"), {
    cmd: "ask",
    arg: "(instance Rex Animal)",
  });
  assert.deepEqual(parseChatInput("  /WordNet toy dog "), {
    cmd: "wordnet",
    arg: "toy dog",
  });
  assert.deepEqual(parseChatInput("/edit"), { cmd: "edit", arg: "" });
  assert.deepEqual(parseChatInput("/propose"), { cmd: "propose" });
  assert.deepEqual(parseChatInput("/nope x"), { cmd: "unknown", arg: "nope" });
});

test("a formula is told, a word looked up, anything else read as English", () => {
  assert.deepEqual(parseChatInput("(subclass ToyDog DomesticDog)"), {
    cmd: "tell",
    arg: "(subclass ToyDog DomesticDog)",
  });
  assert.deepEqual(parseChatInput("DomesticDog"), {
    cmd: "term",
    arg: "DomesticDog",
  });
  assert.deepEqual(parseChatInput("Rex is a dog."), {
    cmd: "english",
    arg: "Rex is a dog.",
  });
});

test("symbolsOf skips the relation, variables, strings and numbers", () => {
  assert.deepEqual(symbolsOf("(subclass ToyDog DomesticDog)"), [
    "ToyDog",
    "DomesticDog",
  ]);
  assert.deepEqual(
    symbolsOf(
      '(documentation ToyDog EnglishLanguage "A small &%DomesticDog (toy).")',
    ),
    ["ToyDog", "EnglishLanguage"],
  );
  assert.deepEqual(
    symbolsOf("(=> (instance ?X ToyDog) (lessThan (WeightFn ?X) 10))"),
    ["ToyDog", "WeightFn", "instance", "lessThan"],
  );
  assert.deepEqual(symbolsOf("(equal (PopulationFn Monterey) 30000)", true), [
    "PopulationFn",
    "Monterey",
  ]);
});

test("definitionSite finds where a term is placed in the taxonomy", () => {
  const ref = (kif, file, line, arg_pos = 1) => ({ kif, file, line, arg_pos });
  assert.deepEqual(
    definitionSite([
      ref('(externalImage DomesticDog "a.jpg")', "pictures.kif", 5),
      ref('(externalImage DomesticDog "b.jpg")', "pictures.kif", 6),
      ref("(subclass Puppy DomesticDog)", "Mid.kif", 30000, 2),
      ref("(subclass DomesticDog DomesticAnimal)", "Mid.kif", 28662),
      ref("(subclass DomesticDog Canine)", "Mid.kif", 28663),
      ref("(instance DomesticDog Thing)", "Other.kif", 9),
    ]),
    { file: "Mid.kif", line: 28663 },
  );
  assert.equal(
    definitionSite([ref("(subclass Rex Dog)", "__inline(1)__", null)]),
    null,
  );
  assert.equal(definitionSite([]), null);
});

test("a formula followed by a question mark is asked", () => {
  assert.deepEqual(parseChatInput("(instance Rex Animal)?"), {
    cmd: "ask",
    arg: "(instance Rex Animal)",
  });
  assert.deepEqual(parseChatInput(" (instance Rex Animal) ? "), {
    cmd: "ask",
    arg: "(instance Rex Animal)",
  });
});

test("formulaSpan finds a formula's extent past strings and comments", () => {
  const text = [
    "; header (not a formula",
    "(subclass A B)",
    "(documentation A EnglishLanguage",
    '  "Has ) and ( and \\" inside.") ; trailing (',
    "  (=> ; comment with )",
    "    (instance ?X A) (instance ?X B))",
  ].join("\n");
  const at = (line) => {
    const s = chat.formulaSpan(text, line);
    return s && text.slice(s.start, s.end);
  };
  assert.equal(at(2), "(subclass A B)");
  assert.equal(
    at(3),
    '(documentation A EnglishLanguage\n  "Has ) and ( and \\" inside.")',
  );
  assert.equal(
    at(5),
    "(=> ; comment with )\n    (instance ?X A) (instance ?X B))",
  );
  assert.equal(at(1), null);
  assert.equal(at(99), null);
  assert.equal(chat.formulaSpan("(open (never closed)", 1), null);
});

test("replaceSpan edits a formula, or deletes it with its emptied line", () => {
  const text = "(a)\n  (b x)\n(c) (d)";
  const b = chat.formulaSpan(text, 2);
  assert.equal(chat.replaceSpan(text, b, "(b y)"), "(a)\n  (b y)\n(c) (d)");
  assert.equal(chat.replaceSpan(text, b, ""), "(a)\n(c) (d)");
  const c = chat.formulaSpan(text, 3);
  assert.equal(chat.replaceSpan(text, c, ""), "(a)\n  (b x)\n (d)");
  const last = "(a)\n(z)";
  assert.equal(chat.replaceSpan(last, chat.formulaSpan(last, 2), ""), "(a)\n");
});

test("insertLine and removeLine round-trip, even after the file moves", () => {
  const text = "(a)\n(b)\n(c)";
  const added = insertLine(text, 2, "(new)");
  assert.equal(added, "(a)\n(b)\n(new)\n(c)");
  assert.equal(removeLine(added, 3, "(new)"), text);
  assert.equal(removeLine("(z)\n" + added, 3, "(new)"), "(z)\n" + text);
  assert.equal(removeLine(text, 3, "(new)"), null);
  assert.equal(insertLine("(a)", 99, "(new)"), "(a)\n(new)");
});

test("symbolsOf can keep the relation", () => {
  assert.deepEqual(symbolsOf("(capitalCity Annapolis Maryland)", true), [
    "Annapolis",
    "Maryland",
    "capitalCity",
  ]);
});

test("/define takes the words to name the term by", () => {
  assert.deepEqual(parseChatInput("/define toy dog"), {
    cmd: "define",
    arg: "toy dog",
  });
  assert.deepEqual(parseChatInput("/define"), { cmd: "define", arg: "" });
});
