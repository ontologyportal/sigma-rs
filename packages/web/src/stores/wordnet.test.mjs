import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";
import ts from "typescript";
import { createPinia, setActivePinia, defineStore } from "pinia";
import { toRaw } from "vue";

const source = ts.transpileModule(
  readFileSync(new URL("./wordnet.ts", import.meta.url), "utf8"),
  {
    compilerOptions: {
      module: ts.ModuleKind.CommonJS,
      target: ts.ScriptTarget.ES2022,
    },
  },
).outputText;

const helpers = {};
vm.runInNewContext(
  ts.transpileModule(
    readFileSync(
      new URL("../utils/wordnetMappings.ts", import.meta.url),
      "utf8",
    ),
    {
      compilerOptions: {
        module: ts.ModuleKind.CommonJS,
        target: ts.ScriptTarget.ES2022,
      },
    },
  ).outputText,
  { exports: helpers },
);

const NOUN = [
  ";; header",
  "02084071 05 n 01 dog 0 000 | a domesticated canine &%Canine+",
  "03100490 06 n 01 car 0 000 | a motor vehicle &%Automobile=",
].join("\n");

function fixture({
  enabled = true,
  fetchHook,
  edits = {},
  missing = [],
  cache = {},
  pinned,
  native = false,
} = {}) {
  setActivePinia(createPinia());
  const downloads = [];
  const commands = [];
  const sent = [];
  const written = [];
  const forgotten = [];
  const reads = [];
  const recorded = [];
  const timers = [];
  const exports = {};
  const imports = {
    "../models/Origin": {
      GitOrigin: {
        default: () => ({
          kind: "sumo",
          rawUrl: (path, ref) => (ref ? `${ref}:${path}` : path),
        }),
      },
    },
    "./kb": { useKBStore: () => ({ pinnedRef: () => pinned }) },
    "../services/kb-cache": {
      readCachedText: async (name) => {
        reads.push(name);
        return cache[name] ?? null;
      },
      hasCachedText: async (name) => name in cache,
      writeCachedText: async (name, text) => {
        written.push(name);
        cache[name] = text;
      },
      cachedFilePath: (name) => `sumo-cache/${name}`,
    },
    "./changes": {
      useChangesStore: () => ({
        readEdit: async (name) => edits[name] ?? null,
        record: (name) => (name in edits ? { name } : null),
        recordSave: async (name, origin, text, pristine) => {
          recorded.push({ name, origin, text, pristine });
        },
        fetchUpstreamText: async (path) => `upstream ${path}`,
        forget: async (name) => {
          forgotten.push(name);
        },
      }),
    },
    "../utils/wordnetMappings": helpers,
    pinia: { defineStore },
    vue: { toRaw },
    "../services/sigma": {
      call: async (cmd, args) => {
        commands.push(cmd);
        sent.push(args);
        return {};
      },
    },
    "../services/sources": {
      fetchText: async (url) => {
        downloads.push(url);
        await fetchHook?.(url);
        if (missing.some((name) => url.endsWith(name)))
          throw new Error(`404 ${url}`);
        if (url.endsWith("FirstNames.csv")) return FIRST_NAMES;
        return url.endsWith("-noun.txt") ? NOUN : "mapping text";
      },
    },
    "../constants": {
      NATIVE_ENGINE: native,
      WORDNET_DIR: "WordNetMappings",
      WORDNET_ENABLED_KEY: "wordnet",
    },
  };
  vm.runInNewContext(source, {
    exports,
    require: (name) => imports[name],
    TextEncoder,
    localStorage: { getItem: () => String(enabled), setItem() {} },
    console: { warn() {} },
    setTimeout: (fn) => timers.push(fn),
    clearTimeout: () => {},
  });
  const flushTimers = () => timers.splice(0).forEach((fn) => fn());
  return {
    store: exports.useWordNetStore(),
    downloads,
    commands,
    sent,
    written,
    forgotten,
    reads,
    recorded,
    flushTimers,
  };
}

const NOUN_PATH = "WordNetMappings/WordNetMappings30-noun.txt";
const FIRST_NAMES = '"name","gender"\n"Mike","M"';

test("FirstNames.csv is fetched and installed with the mapping files", async () => {
  const { store, downloads } = fixture();
  const payload = await store.fetchPayload();
  assert.ok(downloads.includes("WordNetMappings/FirstNames.csv"));
  assert.equal(payload.firstNames, FIRST_NAMES);
  const file = store.files.find((f) => f.name === "FirstNames.csv");
  assert.equal(file?.size, FIRST_NAMES.length);
  assert.equal(store.trackedFiles.length, 4);
});

test("a missing FirstNames.csv is optional", async () => {
  const { store } = fixture({ missing: ["FirstNames.csv"] });
  const payload = await store.fetchPayload();
  assert.equal(payload.firstNames, undefined);
  assert.ok(!store.files.some((f) => f.name === "FirstNames.csv"));
  assert.equal(payload.noun, NOUN);
});

test("a saved mapping edit outranks the upstream download", async () => {
  const { store, downloads } = fixture({ edits: { [NOUN_PATH]: "edited" } });
  await store.fetchPayload();
  assert.equal(store.fileText(NOUN_PATH), "edited");
  assert.ok(!downloads.includes(NOUN_PATH));
  assert.equal(store.pristine["WordNetMappings30-noun.txt"], undefined);
  assert.equal(await store.baseText(NOUN_PATH), `upstream ${NOUN_PATH}`);
  assert.equal(store.trackedFiles.length, 4);
  assert.equal(store.trackedFiles[0].name, NOUN_PATH);
});

test("setMappings rewrites one record, records the save, and reloads the lexicon", async () => {
  const { store, commands, recorded, flushTimers } = fixture();
  await store.install();
  await store.setMappings("WordNetMappings30-noun.txt", 2, "02084071-n", [
    { term: "DomesticDog", suffix: "=" },
    { term: "Pet", suffix: "+" },
  ]);
  const text = store.fileText(NOUN_PATH);
  assert.equal(
    text.split("\n")[1],
    "02084071 05 n 01 dog 0 000 | a domesticated canine &%DomesticDog= &%Pet+",
  );
  assert.equal(text.split("\n")[2], NOUN.split("\n")[2]);
  assert.equal(
    store.lineAt("WordNetMappings30-noun.txt", 2),
    text.split("\n")[1],
  );
  assert.equal(recorded.length, 1);
  assert.equal(recorded[0].name, NOUN_PATH);
  assert.equal(recorded[0].text, text);
  assert.equal(recorded[0].pristine, NOUN);
  assert.equal(store.revision, 1);

  assert.deepEqual(commands, ["loadWordNet"]);
  flushTimers();
  assert.deepEqual(commands, ["loadWordNet", "loadWordNet"]);
});

test("setMappings refuses a line that no longer holds the synset", async () => {
  const { store, recorded } = fixture();
  await store.install();
  await assert.rejects(
    store.setMappings("WordNetMappings30-noun.txt", 3, "02084071-n", []),
    /changed since 02084071-n/,
  );
  await assert.rejects(
    store.setMappings("WordNetMappings30-noun.txt", 2, "02084071-n", [
      { term: "Not a term", suffix: "=" },
    ]),
    /Invalid SUMO term/,
  );
  assert.equal(recorded.length, 0);
  assert.equal(store.fileText(NOUN_PATH), NOUN);
});

test("startup and unused session replacement never download WordNet", async () => {
  const { store, downloads, commands } = fixture();
  assert.equal(store.installed, false);
  await store.reinstall();
  assert.deepEqual(downloads, []);
  assert.deepEqual(commands, []);
});

test("first use shares one download and install; later use and recovery reuse the payload", async () => {
  const { store, downloads, commands } = fixture();
  await Promise.all([store.install(), store.install()]);
  assert.equal(downloads.length, 8);
  assert.deepEqual(commands, ["loadWordNet"]);
  assert.equal(store.installed, true);
  assert.equal(store.loading, false);
  await store.install();
  assert.equal(commands.length, 1);
  await store.reinstall();
  assert.equal(downloads.length, 8);
  assert.deepEqual(commands, ["loadWordNet", "loadWordNet"]);
});

test("disabled WordNet stays unloaded until explicitly enabled", async () => {
  const { store, downloads, commands } = fixture({ enabled: false });
  await store.install();
  assert.deepEqual(downloads, []);
  store.setEnabled(true);
  await store.install();
  store.setEnabled(false);
  await store.clear();
  assert.equal(store.installed, false);
  await store.reinstall();
  assert.deepEqual(commands, ["loadWordNet", "clearWordNet"]);
  assert.equal(downloads.length, 8);
});

test("failed first use can be retried without leaving loading stuck", async () => {
  let fail = true;
  const { store, commands } = fixture({
    fetchHook() {
      if (fail) throw new Error("disconnected");
    },
  });
  await store.install();
  assert.equal(store.installed, false);
  assert.equal(store.loading, false);
  assert.deepEqual(commands, []);
  fail = false;
  await store.install();
  assert.equal(store.installed, true);
});

test("disabling WordNet during download does not install it afterwards", async () => {
  let release;
  const gate = new Promise((resolve) => {
    release = resolve;
  });
  const { store, commands } = fixture({ fetchHook: () => gate });
  const install = store.install();
  store.setEnabled(false);
  const clear = store.clear();
  release();
  await Promise.all([install, clear]);
  assert.equal(store.installed, false);
  assert.equal(store.loading, false);
  assert.deepEqual(commands, ["clearWordNet"]);
});

const settle = () => new Promise((resolve) => setImmediate(resolve));

test("a cached copy is read without downloading, and a download is cached", async () => {
  const { store, downloads, written } = fixture({
    cache: { [NOUN_PATH]: "cached noun" },
  });
  const payload = await store.fetchPayload();
  assert.equal(payload.noun, "cached noun");
  assert.equal(store.pristine["WordNetMappings30-noun.txt"], "cached noun");
  assert.ok(!downloads.includes(NOUN_PATH));
  assert.equal(downloads.length, 7);
  await settle();
  assert.deepEqual([...written].sort(), [...downloads].sort());
});

test("WordNet is downloaded at the commit the KB's upstream files are read at", async () => {
  const { store, downloads } = fixture({ pinned: "abc123" });
  await store.fetchPayload();
  assert.equal(downloads.length, 8);
  assert.ok(downloads.every((url) => url.startsWith("abc123:")));
});

test("the native engine is named the cached files rather than sent them", async () => {
  const cached = (name) => `WordNetMappings/${name}`;
  const cache = Object.fromEntries(
    [
      "WordNetMappings30-noun.txt",
      "WordNetMappings30-verb.txt",
      "WordNetMappings30-adj.txt",
      "WordNetMappings30-adv.txt",
      "index.sense",
      "noun.exc",
      "verb.exc",
    ].map((name) => [cached(name), `${name} text`]),
  );
  const { store, sent, flushTimers } = fixture({
    native: true,
    cache,
    edits: { [cached("WordNetMappings30-verb.txt")]: "edited verb" },
  });
  await store.install();
  await settle();
  const files = JSON.parse(JSON.stringify(sent[0]));
  assert.deepEqual(files.noun, {
    file: `sumo-cache/${cached("WordNetMappings30-noun.txt")}`,
  });
  assert.deepEqual(files.indexSense, {
    file: `sumo-cache/${cached("index.sense")}`,
  });
  assert.equal(files.verb, "edited verb", "an edit is sent as text");
  assert.equal(files.exceptions, "noun.exc text\nverb.exc text");
  assert.equal(files.firstNames, FIRST_NAMES, "downloaded just now: sent");

  await store.applyUpstream(cached("WordNetMappings30-adj.txt"), "new adj");
  await settle();
  flushTimers();
  assert.equal(cache[cached("WordNetMappings30-adj.txt")], "new adj");
  assert.equal(
    JSON.stringify(sent[1].adj),
    JSON.stringify({
      file: `sumo-cache/${cached("WordNetMappings30-adj.txt")}`,
    }),
    "named once its new copy is cached",
  );
});

test("an update check's text replaces the loaded copy and retires its edit", async () => {
  const { store, commands, written, forgotten, flushTimers } = fixture({
    edits: { [NOUN_PATH]: "edited" },
  });
  await store.install();
  assert.equal(store.sourcePaths().length, 8);
  assert.equal(store.currentText(NOUN_PATH), "edited");
  assert.equal(
    store.currentText("WordNetMappings/index.sense"),
    "mapping text",
  );

  await store.applyUpstream(NOUN_PATH, NOUN);
  await store.applyUpstream("WordNetMappings/noun.exc", "dogs dog");
  assert.equal(store.fileText(NOUN_PATH), NOUN);
  assert.equal(store.pristine["WordNetMappings30-noun.txt"], NOUN);
  assert.deepEqual(forgotten, [NOUN_PATH]);
  assert.equal(store.payload.exceptions, "dogs dog\nmapping text");
  assert.equal(
    store.files.find((f) => f.name === "noun.exc").size,
    "dogs dog".length,
  );
  await settle();
  assert.ok(written.includes(NOUN_PATH));
  // The test's timers do not debounce: each update's reload runs.
  flushTimers();
  assert.deepEqual(commands, ["loadWordNet", "loadWordNet", "loadWordNet"]);
});

test("the native engine builds an unedited cached lexicon without the texts being read", async () => {
  const path = (name) => `WordNetMappings/${name}`;
  const names = [
    "WordNetMappings30-noun.txt",
    "WordNetMappings30-verb.txt",
    "WordNetMappings30-adj.txt",
    "WordNetMappings30-adv.txt",
    "index.sense",
    "noun.exc",
    "verb.exc",
  ];
  const cache = Object.fromEntries(names.map((n) => [path(n), `${n} text`]));
  const { store, sent, reads, downloads, commands } = fixture({
    native: true,
    cache,
  });
  await store.install();
  assert.equal(store.installed, true);
  assert.deepEqual(reads, [], "nothing read");
  assert.deepEqual(downloads, []);
  assert.equal(store.payload, null);
  const files = JSON.parse(JSON.stringify(sent[0]));
  assert.deepEqual(files.noun, { file: `sumo-cache/${path(names[0])}` });
  assert.deepEqual(files.indexSense, {
    file: `sumo-cache/${path("index.sense")}`,
  });
  assert.deepEqual(files.exceptions, [
    { file: `sumo-cache/${path("noun.exc")}` },
    { file: `sumo-cache/${path("verb.exc")}` },
  ]);
  assert.equal(files.firstNames, undefined, "not cached: left out");

  // A replaced session gets it again, still unread.
  await store.reinstall();
  assert.deepEqual(commands, ["loadWordNet", "loadWordNet"]);
  assert.deepEqual(reads, []);

  // An edit needs the texts: they are read then.
  await store
    .setMappings("WordNetMappings30-noun.txt", 1, "x", [])
    .catch(() => {});
  assert.ok(reads.includes(path(names[0])));
  assert.equal(store.fileText(path(names[0])), `${names[0]} text`);
});

test("a lexicon whose files are not all cached yet is read and sent as before", async () => {
  const { store, downloads, written } = fixture({ native: true });
  await store.install();
  assert.equal(store.installed, true);
  assert.equal(downloads.length, 8);
  assert.notEqual(store.payload, null, "read");
  assert.equal(written.length, 8, "and cached for next time");
});
