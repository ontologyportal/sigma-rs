import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";
import { parse } from "@vue/compiler-sfc";
import ts from "typescript";

const { descriptor } = parse(
  readFileSync(new URL("./ProjectSetup.vue", import.meta.url), "utf8"),
);
const source = ts.transpileModule(
  descriptor.scriptSetup.content +
    "\nexports.controls = { candidate, config, kbDir, error, canContinue, configNote, folderNote, browseConfig, browseKbDir, useProject, useSumo };",
  {
    compilerOptions: {
      module: ts.ModuleKind.CommonJS,
      target: ts.ScriptTarget.ES2022,
    },
  },
).outputText;

const FOUND = {
  config: "/home/u/sigma/KBs/config.xml",
  exists: true,
  kb: "SUMO",
  kbDir: "/home/u/sumo",
  kbDirExists: true,
  files: ["Merge.kif", "Mid-level-ontology.kif"],
  missing: [],
};

/** The panel over a fake project service: `inspect` answers each request
 *  from `answer`, and every call is logged in `calls`. */
function fixture({ answer = () => FOUND, picks = [], choose } = {}) {
  const calls = [];
  const emitted = [];
  let mounted;
  const services = {
    inspectProject: async (choice) => {
      calls.push(["inspect", structuredClone(choice)]);
      return answer(choice);
    },
    pickPath: async (what, from) => {
      calls.push(["pick", what, from]);
      return picks.shift() ?? null;
    },
    chooseProject: async (choice) => {
      calls.push(["choose", structuredClone(choice)]);
      if (choose) await choose(choice);
    },
    chooseNoProject: async () => {
      calls.push(["none"]);
    },
  };
  const imports = {
    vue: {
      ref: (value) => ({ value }),
      computed: (get) => ({
        get value() {
          return get();
        },
      }),
      onMounted: (f) => {
        mounted = f;
      },
    },
    "../constants": { SUMO: { owner: "ontologyportal", repo: "sumo" } },
    "../services/project": services,
    "../utils/format": { errMsg: (e) => e.message },
  };
  const exports = {};
  vm.runInNewContext(source, {
    exports,
    require: (name) => imports[name],
    defineEmits: () => (event) => emitted.push(event),
  });
  return { controls: exports.controls, calls, emitted, mount: () => mounted() };
}

test("starts from the config.xml sumo finds and continues with it", async () => {
  const { controls, calls, emitted, mount } = fixture();
  await mount();
  assert.deepEqual(calls, [
    ["inspect", { config: undefined, kbDir: undefined }],
  ]);
  assert.equal(controls.canContinue.value, true);
  assert.match(controls.configNote.value, /where the sumo command looks/);
  assert.match(controls.folderNote.value, /all 2 files are here/);
  await controls.useProject();
  assert.deepEqual(calls.at(-1), [
    "choose",
    { config: FOUND.config, kbDir: undefined },
  ]);
  assert.deepEqual(emitted, ["done"]);
});

test("a moved KB folder is inspected and then chosen with the config", async () => {
  const moved = {
    ...FOUND,
    kbDir: "/data/sumo",
    missing: ["Mid-level-ontology.kif"],
  };
  const { controls, calls, mount } = fixture({
    answer: (choice) =>
      choice.kbDir ? moved : { ...FOUND, missing: FOUND.files },
    picks: ["/data/sumo"],
  });
  await mount();
  assert.equal(
    controls.canContinue.value,
    false,
    "no file is where config.xml says",
  );
  await controls.browseKbDir();
  assert.deepEqual(calls[1], ["pick", "folder", FOUND.kbDir]);
  assert.deepEqual(calls[2], [
    "inspect",
    { config: FOUND.config, kbDir: "/data/sumo" },
  ]);
  assert.match(
    controls.folderNote.value,
    /1 of 2 files .* Missing: Mid-level-ontology\.kif/,
  );
  assert.equal(controls.canContinue.value, true);
  await controls.useProject();
  assert.deepEqual(calls.at(-1), [
    "choose",
    { config: FOUND.config, kbDir: "/data/sumo" },
  ]);
});

test("picking another config.xml forgets a moved KB folder", async () => {
  const { controls, calls, mount } = fixture({
    picks: ["/data/sumo", "/other/config.xml"],
  });
  await mount();
  await controls.browseKbDir();
  await controls.browseConfig();
  assert.equal(controls.kbDir.value, null);
  assert.deepEqual(calls.at(-1), ["inspect", { config: "/other/config.xml" }]);
});

test("with no config.xml anywhere, the KB folder is needed to go on", async () => {
  const none = {
    config: "/home/u/.sigmakee/KBs/config.xml",
    exists: false,
    kb: null,
    kbDir: null,
    kbDirExists: false,
    files: [],
    missing: [],
  };
  const { controls, mount } = fixture({ answer: () => none });
  await mount();
  assert.equal(controls.canContinue.value, false);
  assert.match(controls.configNote.value, /None found/);
  assert.equal(controls.folderNote.value, "");
});

test("a cancelled pick changes nothing", async () => {
  const { controls, calls, mount } = fixture();
  await mount();
  await controls.browseKbDir();
  assert.equal(controls.kbDir.value, null);
  assert.equal(calls.length, 2, "no inspect after the cancelled pick");
});

test("a failed choice is shown and boot does not go on", async () => {
  const { controls, emitted, mount } = fixture({
    choose: async () => {
      throw new Error("the KB SUMO has no files");
    },
  });
  await mount();
  await controls.useProject();
  assert.equal(controls.error.value, "the KB SUMO has no files");
  assert.deepEqual(emitted, []);
});

test("SUMO from GitHub chooses no project", async () => {
  const { controls, calls, emitted, mount } = fixture();
  await mount();
  await controls.useSumo();
  assert.deepEqual(calls.at(-1), ["none"]);
  assert.deepEqual(emitted, ["done"]);
});
