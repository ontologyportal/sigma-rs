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
const mappings = load("./wordnetMappings.ts");
const article = load("./termArticle.ts", (name) =>
  name === "./wordnetMappings" ? mappings : {},
);
const { termName, isSymbolName, termArticleKif } = article;
const suggestedParents = (...args) =>
  JSON.parse(JSON.stringify(article.suggestedParents(...args)));

const EMPTY = {
  name: "Annapolis",
  kind: "individual",
  parents: [],
  description: "",
  label: "",
  image: "",
};

test("searched words name a term in SUMO's spelling", () => {
  assert.equal(termName("Annapolis"), "Annapolis");
  assert.equal(termName("toy dog"), "ToyDog");
  assert.equal(termName("  New York  City "), "NewYorkCity");
  assert.equal(termName("ToyDog"), "ToyDog");
  assert.equal(termName("3d printer"), "DPrinter");
  assert.equal(termName("?!"), "");
});

test("a symbol name starts with a letter and has no spaces", () => {
  assert.ok(isSymbolName("Annapolis"));
  assert.ok(isSymbolName("Toy_Dog-2"));
  assert.ok(!isSymbolName("toy dog"));
  assert.ok(!isSymbolName("2Dog"));
  assert.ok(!isSymbolName(""));
});

test("an article's fields are its statements, empty ones left out", () => {
  assert.equal(termArticleKif(EMPTY, "EnglishLanguage"), "");
  assert.equal(
    termArticleKif(
      {
        ...EMPTY,
        parents: ["City", ""],
        description: ' The "capital" of Maryland. ',
        label: "Annapolis",
        image: "https://example.org/a.jpg",
      },
      "EnglishLanguage",
    ),
    [
      "(instance Annapolis City)",
      "(documentation Annapolis EnglishLanguage \"The 'capital' of Maryland.\")",
      '(termFormat EnglishLanguage Annapolis "Annapolis")',
      '(externalImage Annapolis "https://example.org/a.jpg")',
    ].join("\n"),
  );
  assert.equal(
    termArticleKif(
      { ...EMPTY, name: "ToyDog", kind: "class", parents: ["DomesticDog"] },
      "EnglishLanguage",
    ),
    "(subclass ToyDog DomesticDog)",
  );
});

test("WordNet suggests the terms it files the words under", () => {
  const hits = [
    {
      symbol: "City",
      wordnet: [
        {
          words: "annapolis,capital_of_Maryland",
          mapping: "instance",
          gloss: "capital of Maryland",
        },
        {
          words: "city,metropolis",
          mapping: "equivalent",
          gloss: "a large town",
        },
      ],
    },
    {
      symbol: "Dog",
      wordnet: [
        { words: "toy dog", mapping: "subsuming", gloss: "a small dog" },
      ],
    },
    {
      symbol: "City",
      wordnet: [{ words: "Annapolis", mapping: "instance", gloss: "again" }],
    },
  ];
  assert.deepEqual(suggestedParents(hits, "Annapolis"), [
    { symbol: "City", kind: "individual", gloss: "capital of Maryland" },
  ]);
  assert.deepEqual(suggestedParents(hits, "toy dog"), [
    { symbol: "Dog", kind: "class", gloss: "a small dog" },
  ]);
  assert.deepEqual(suggestedParents(hits, "city"), []);
  assert.deepEqual(suggestedParents([], "Annapolis"), []);
});

const DRAFT = {
  name: "Annapolis",
  kind: "individual",
  parent: " City ",
  description: "A state capital.",
  label: "",
  image: "",
  more: "  (located Annapolis Maryland)\n",
};

test("a draft saves its fields' statements, then the others", () => {
  assert.equal(
    article.draftKif(DRAFT, "EnglishLanguage"),
    [
      "(instance Annapolis City)",
      '(documentation Annapolis EnglishLanguage "A state capital.")',
      "(located Annapolis Maryland)",
    ].join("\n"),
  );
  assert.equal(
    article.draftKif({ ...DRAFT, parent: "", description: "", more: "" }, "E"),
    "",
  );
});

test("the AI helper reads the draft and what was rejected", () => {
  assert.equal(
    article.draftSummary(DRAFT, ["(capitalCity Annapolis Maryland)"]),
    [
      "[Draft]",
      "name: Annapolis",
      "is: an instance of City",
      "description: A state capital.",
      "English name: (none)",
      "other statements: \n(located Annapolis Maryland)",
      "statements the user rejected:\n(capitalCity Annapolis Maryland)",
    ].join("\n"),
  );
  assert.match(
    article.draftSummary({ ...DRAFT, name: "", parent: "", more: "" }),
    /name: \(none\)\nis: \(not set\)[\s\S]*other statements: \(none\)$/,
  );
});

/** WordNet as it maps the Annapolis gloss's words (WordNetMappings30). */
const sense = (label, ...maps) => ({
  label,
  pos: label.split("#")[1],
  mappings: maps.map((m) => ({ term: m.slice(0, -1), suffix: m.slice(-1) })),
});
const WORDNET = {
  maryland: [sense("maryland#n#1", "Maryland=")],
  "united states": [
    sense("united_states#n#1", "UnitedStates="),
    sense("united_states#n#2", "Government@"),
  ],
  "united states naval academy": [
    sense("united_states_naval_academy#n#1", "EducationalOrganization+"),
  ],
  "state capital": [sense("state_capital#n#1", "City+")],
  state: [
    sense("state#n#1", "StateOrProvince="),
    sense("state#n#2", "Nation="),
  ],
  city: [sense("city#n#1", "City="), sense("city#n#2", "City+")],
  // Only a rare sense is an equivalent.
  site: [sense("site#n#1", "LandArea+"), sense("site#n#3", "WebSite=")],
  // A lookup with no exact sense returns longer lemmas.
  mary: [sense("maryland#n#1", "Maryland=")],
  run: [sense("run#v#1", "Running=")],
  a: [sense("a#n#1", "Ampere=")],
};
const lookup = async (phrase) => WORDNET[phrase.toLowerCase()] ?? [];
const linkTerms = async (text) =>
  JSON.parse(JSON.stringify(await article.linkTerms(text, lookup)));

test("linkTerms links equivalent nouns, longest phrase first", async () => {
  assert.deepEqual(
    await linkTerms(
      "The state capital of Maryland; site of the United States Naval Academy.",
    ),
    {
      text: "The state capital of &%Maryland; site of the United States Naval Academy.",
      ambiguous: [],
    },
  );
  assert.equal(
    (await linkTerms("A city in the United States, in Maryland.")).text,
    "A &%City in the &%UnitedStates, in &%Maryland.",
  );
});

test("linkTerms lists ambiguous words; skips rare senses, verbs, prefixes and small words", async () => {
  assert.deepEqual(
    await linkTerms("A state where people run, near Mary, on a site."),
    {
      text: "A state where people run, near Mary, on a site.",
      ambiguous: [{ phrase: "state", terms: ["StateOrProvince", "Nation"] }],
    },
  );
});

test("linkTerms leaves linked text alone and is idempotent", async () => {
  const once = (await linkTerms("In &%Maryland, a city.")).text;
  assert.equal(once, "In &%Maryland, a &%City.");
  assert.equal((await linkTerms(once)).text, once);
  // Punctuation ends a phrase.
  assert.equal((await linkTerms("United, States")).text, "United, States");
});

test("linkPhrase links the first unlinked occurrence", () => {
  assert.equal(
    article.linkPhrase(
      "The &%StateOrProvince state, a State.",
      "state",
      "Nation",
    ),
    "The &%StateOrProvince &%Nation, a State.",
  );
  assert.equal(article.linkPhrase("no match", "state", "Nation"), "no match");
});

test("the extra statements are listed formula by formula", () => {
  assert.deepEqual(
    [
      ...article.statementsOf(
        '(located Annapolis Maryland) (capitalCity Annapolis\n  Maryland)\n; a note (x)\nstray (documentation A EnglishLanguage "a (b) \\"c)")\n(unclosed',
      ),
    ],
    [
      "(located Annapolis Maryland)",
      "(capitalCity Annapolis\n  Maryland)",
      '(documentation A EnglishLanguage "a (b) \\"c)")',
    ],
  );
  assert.deepEqual([...article.statementsOf("  ")], []);
});

const SENSES = [
  {
    label: "monterey#n#1",
    pos: "n",
    words: ["Monterey"],
    gloss: "a city in western California",
    mappings: [{ term: "City", suffix: "@" }],
  },
  {
    label: "monterey#n#1",
    pos: "n",
    gloss: "a city in western California",
    mappings: [{ term: "City", suffix: "@" }],
  },
  {
    label: "monetary#a#1",
    pos: "a",
    gloss: "relating to money",
    mappings: [{ term: "Currency", suffix: "+" }],
  },
  {
    label: "monster#n#1",
    pos: "n",
    gloss: "an imaginary creature",
    mappings: [{ term: "Monster", suffix: "=" }],
  },
];

test("a misspelled name is offered WordNet's nouns spelled like it", () => {
  assert.deepEqual(
    JSON.parse(JSON.stringify(article.respellings(SENSES, "Montery"))),
    [
      {
        words: "Monterey",
        gloss: "a city in western California",
        parent: {
          symbol: "City",
          kind: "individual",
          gloss: "a city in western California",
        },
        same: null,
      },
      {
        words: "monster",
        gloss: "an imaginary creature",
        parent: null,
        same: "Monster",
      },
    ],
  );
  assert.deepEqual(
    [...article.respellings(SENSES, "Monterey")].map((r) => r.words),
    ["monster"],
  );
  assert.equal(article.respellings(SENSES, "Montery", 1).length, 1);
});

test("the AI helper reads each sense with what it maps to", () => {
  assert.equal(
    article.senseLine(SENSES[0]),
    "monterey (noun): a city in western California -> an instance of City",
  );
  assert.equal(
    article.senseLine(SENSES[2]),
    "monetary (adjective): relating to money -> a kind of Currency",
  );
  assert.equal(
    article.senseLine(SENSES[3]),
    "monster (noun): an imaginary creature -> the existing term Monster",
  );
  assert.equal(article.lemmaOf("united_states#n#1"), "united states");
});

test("the senses of the words typed leave other spellings out", () => {
  const exact = article.sensesOf(SENSES, "Monterey");
  assert.deepEqual(
    [...exact].map((s) => s.label),
    ["monterey#n#1", "monterey#n#1"],
  );
  assert.equal(article.sensesOf(SENSES, "Montery").length, 0);
  assert.equal(article.senseTerm(SENSES[3]), "Monster");
  assert.equal(article.senseTerm(SENSES[0]), null);
});

test("a term's words give its name back", () => {
  for (const [symbol, words] of [
    ["Aquarium", "aquarium"],
    ["PublicAquarium", "public aquarium"],
    ["USCity", "us city"],
    ["Monterey_Bay", "monterey bay"],
  ]) {
    assert.equal(article.wordsOf(symbol), words);
    if (!symbol.includes("_") && symbol !== "USCity")
      assert.equal(termName(words), symbol);
  }
});

test("renaming a term leaves strings and longer names alone", () => {
  assert.equal(
    article.renameSymbol(
      '(and (has Monterey Aquarium) (names "Aquarium" AquariumFish))',
      "Aquarium",
      "PublicAquarium",
    ),
    '(and (has Monterey PublicAquarium) (names "Aquarium" AquariumFish))',
  );
});

test("statements set aside group under the terms they wait for", () => {
  const plain = (v) => JSON.parse(JSON.stringify(v));
  let list = article.setAside([], {
    kif: "(has Monterey Aquarium)",
    missing: ["Aquarium"],
    for: "Monterey",
  });
  list = article.setAside(list, {
    kif: "(near Aquarium Kelp)",
    missing: ["Aquarium", "Kelp"],
    for: "Monterey",
  });
  // Set aside again: it takes the new missing terms, once.
  list = article.setAside(list, {
    kif: "(has Monterey Aquarium)",
    missing: ["Aquarium", "Otter"],
    for: "Monterey",
  });
  assert.equal(list.length, 2);
  assert.deepEqual(
    plain(article.wantedTerms(list)).map((t) => [
      t.name,
      t.statements.map((s) => s.kif),
    ]),
    [
      ["Aquarium", ["(near Aquarium Kelp)", "(has Monterey Aquarium)"]],
      ["Kelp", ["(near Aquarium Kelp)"]],
      ["Otter", ["(has Monterey Aquarium)"]],
    ],
  );
  // Nothing missing: nothing to wait for.
  assert.equal(
    article.setAside(list, {
      kif: "(near Aquarium Kelp)",
      missing: [],
      for: "Monterey",
    }).length,
    1,
  );
});
