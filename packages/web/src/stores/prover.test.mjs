import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";
import ts from "typescript";
import * as vue from "vue";
import { createPinia, setActivePinia, defineStore } from "pinia";

const transpile = (path) =>
  ts.transpileModule(readFileSync(new URL(path, import.meta.url), "utf8"), {
    compilerOptions: {
      module: ts.ModuleKind.CommonJS,
      target: ts.ScriptTarget.ES2022,
    },
  }).outputText;

const options = {};
vm.runInNewContext(transpile("../utils/proverOptions.ts"), {
  exports: options,
});

const ENGINE_DEFAULTS = {
  selection: {},
  presets: [
    { name: "default", strategy: { pick_ratio: 5, demod: false } },
    {
      name: "goal-directed",
      strategy: { pick_ratio: 5, goal_dist: true },
    },
  ],
};

function fixture(saved, defaults = ENGINE_DEFAULTS) {
  setActivePinia(createPinia());
  const exports = {};
  vm.runInNewContext(transpile("./prover.ts"), {
    exports,
    require: (name) =>
      ({
        pinia: { defineStore },
        vue,
        "../constants": { PROVER_SETTINGS_KEY: "prover" },
        "../utils/proverOptions": options,
        "../services/sigma": { call: async () => defaults },
      })[name],
    localStorage: {
      getItem: () => JSON.stringify(saved),
      setItem() {},
    },
  });
  return exports.useProverStore();
}

test("a saved preset the engine no longer has falls back to the default", async () => {
  const store = fixture({
    profiles: {
      ask: {
        preset: "renamed-lane",
        strategy: { pick_ratio: 3, removed_knob: 1 },
      },
      audit: { preset: "goal-directed", strategy: {} },
    },
  });
  await store.loadDefaults();
  assert.equal(store.profiles.ask.preset, "default");
  assert.deepEqual(JSON.parse(JSON.stringify(store.profiles.ask.strategy)), {
    pick_ratio: 3,
  });
  assert.equal(store.profiles.audit.preset, "goal-directed");
  // The repaired profile builds a config instead of throwing.
  assert.equal(store.config("ask").strategy.pick_ratio, 3);
});

const SELECTION = {
  auto_budget: 2000,
  tolerance: 1.2,
  select_all: false,
  depth_limit: null,
  autoscale: true,
};

test("config.xml's prover section becomes the Ask/Tell profile and goes back unchanged", async () => {
  const store = fixture({}, { ...ENGINE_DEFAULTS, selection: SELECTION });
  const native = {
    timeLimitSecs: 45,
    maxSteps: 900,
    maxLits: 8,
    forwardClose: true,
    profile: false,
    wantProof: false,
    selection: { ...SELECTION, pinned_ownership: true },
    strategy: { pick_ratio: 7, demod: false },
  };
  await store.adoptProjectSettings(native, "e");
  assert.equal(store.backend, "e");
  const ask = JSON.parse(JSON.stringify(store.profiles.ask));
  assert.equal(ask.timeLimitSecs, 45);
  assert.equal(ask.maxSteps, 900);
  assert.equal(ask.wantProof, true, "the page always shows the proof");
  assert.equal(
    ask.selection.mode,
    "default",
    "a default selection adds no change",
  );
  assert.deepEqual(ask.strategy, { pick_ratio: 7 }, "only what differs");

  const back = JSON.parse(JSON.stringify(store.projectNative()));
  assert.equal(back.timeLimitSecs, 45);
  assert.deepEqual(back.selection, SELECTION, "only the keys the form sets");
  assert.deepEqual(back.strategy, { pick_ratio: 7, demod: false });
});

test("a percentage budget survives a config.xml with the default selection", async () => {
  const store = fixture(
    { profiles: { ask: { selection: { mode: "pct", pct: 25 } } } },
    { ...ENGINE_DEFAULTS, selection: SELECTION },
  );
  await store.adoptProjectSettings({ selection: SELECTION }, "native");
  assert.equal(store.profiles.ask.selection.mode, "pct");
  assert.equal(store.profiles.ask.selection.pct, 25);
  await store.adoptProjectSettings(
    { selection: { ...SELECTION, auto_budget: 500 } },
    "native",
  );
  assert.equal(store.profiles.ask.selection.mode, "axioms");
  assert.equal(store.profiles.ask.selection.axioms, 500);
  assert.equal(store.projectNative().selection.auto_budget, 500);
});
