import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";
import { parse } from "@vue/compiler-sfc";
import ts from "typescript";

const { descriptor } = parse(
  readFileSync(new URL("./KbManagerSettings.vue", import.meta.url), "utf8"),
);
const source = ts.transpileModule(
  descriptor.scriptSetup.content +
    "\nexports.controls = { shown, errors, sections, kbMoved, label, origin, set, onText, onChoice, choose };",
  {
    compilerOptions: {
      module: ts.ModuleKind.CommonJS,
      target: ts.ScriptTarget.ES2022,
    },
  },
).outputText;

const row = (field, extra = {}) => ({
  field,
  name: field.replace(/_/g, "-"),
  flag: true,
  env: null,
  help: `${field} help`,
  kind: "str",
  value: "",
  nullable: false,
  pick: null,
  app: false,
  found: null,
  problem: null,
  ...extra,
});

const INFO = {
  config: "/home/u/KBs/config.xml",
  exists: true,
  chosen: true,
  firstRun: false,
  kb: "SUMO",
  kbDir: "/home/u/sumo",
};

const OPTIONS = {
  info: INFO,
  options: [
    row("vampire", {
      kind: "path",
      pick: "file",
      app: true,
      value: "vampire",
      env: "SIGMA_VAMPIRE",
      found: "/opt/bin/vampire",
    }),
    row("disable_selection", { name: "full-kb", kind: "bool", value: false }),
    row("real_numbers", { kind: "bool", nullable: true, value: null }),
    row("warning", { kind: "list", value: [] }),
    row("limit", { kind: "int", value: 64 }),
    row("graphviz_dir", { kind: "path", pick: "folder", flag: false }),
    row("strategy", { kind: "json", value: {} }),
  ],
};

/** The tab over a fake project service: `set` answers each change (by
 *  default with OPTIONS), `picks` are the user's picks in turn, and every
 *  call is logged in `calls`. */
function fixture({ set, picks = [], loaded = INFO } = {}) {
  const calls = [];
  let mounted;
  const services = {
    projectOptions: async () => {
      calls.push(["options"]);
      return structuredClone(OPTIONS);
    },
    setProjectOptions: async (values) => {
      calls.push(["set", structuredClone(values)]);
      return set ? set(values) : structuredClone(OPTIONS);
    },
    pickPath: async (what, from) => {
      calls.push(["pick", what, from]);
      return picks.shift() ?? null;
    },
  };
  const imports = {
    vue: {
      ref: (value) => ({ value }),
      reactive: (value) => value,
      computed: (get) => ({
        get value() {
          return get();
        },
      }),
      onMounted: (f) => {
        mounted = f;
      },
    },
    "../../services/project": services,
    "../../stores/project": { useProjectStore: () => ({ info: loaded }) },
    "../../utils/format": { errMsg: (e) => e.message },
  };
  const exports = {};
  vm.runInNewContext(source, {
    exports,
    require: (name) => imports[name],
  });
  return { controls: exports.controls, calls, mount: () => mounted() };
}

const byField = (controls, field) =>
  controls.shown.value.options.find((o) => o.field === field);
const input = (value) => ({ target: { value } });

test("the app's options come first, the command's after; JSON ones are not shown", async () => {
  const { controls, mount } = fixture();
  await mount();
  const [app, cli] = controls.sections.value;
  assert.deepEqual(
    app.options.map((o) => o.field),
    ["vampire"],
  );
  assert.deepEqual(
    cli.options.map((o) => o.field),
    ["disable_selection", "real_numbers", "warning", "limit", "graphviz_dir"],
  );
  assert.equal(controls.kbMoved.value, false);
});

test("labels and origins come from the option's name", async () => {
  const { controls, mount } = fixture();
  await mount();
  const label = (field) => controls.label(byField(controls, field));
  assert.equal(label("disable_selection"), "Full KB");
  assert.equal(label("real_numbers"), "Real numbers");
  assert.equal(controls.label(row("eprover", { name: "eprover" })), "E prover");
  assert.equal(
    controls.origin(byField(controls, "vampire")),
    "sumo --vampire, $SIGMA_VAMPIRE",
  );
  assert.equal(
    controls.origin(byField(controls, "graphviz_dir")),
    "config.xml only",
  );
});

test("a typed change is sent as the option's kind", async () => {
  const { controls, calls, mount } = fixture();
  await mount();
  await controls.onText(byField(controls, "warning"), input("E005, E010  all"));
  await controls.onText(byField(controls, "limit"), input("12"));
  await controls.onText(byField(controls, "vampire"), input(""));
  await controls.onChoice(byField(controls, "real_numbers"), input("true"));
  await controls.onChoice(byField(controls, "real_numbers"), input(""));
  assert.deepEqual(calls.slice(1), [
    ["set", { warning: ["E005", "E010", "all"] }],
    ["set", { limit: 12 }],
    ["set", { vampire: "" }],
    ["set", { real_numbers: true }],
    ["set", { real_numbers: null }],
  ]);
});

test("a number field left empty is not sent", async () => {
  const { controls, calls, mount } = fixture();
  await mount();
  await controls.onText(byField(controls, "limit"), input(" "));
  assert.equal(calls.length, 1);
  assert.equal(controls.errors.limit, "Enter a number.");
});

test("choosing a path starts at the prover found, and a cancel sets nothing", async () => {
  const { controls, calls, mount } = fixture({
    picks: ["/usr/local/bin/vampire"],
  });
  await mount();
  await controls.choose(byField(controls, "vampire"));
  assert.deepEqual(calls.slice(1), [
    ["pick", "file", "/opt/bin/vampire"],
    ["set", { vampire: "/usr/local/bin/vampire" }],
  ]);
  await controls.choose(byField(controls, "graphviz_dir"));
  assert.deepEqual(calls.at(-1), ["pick", "folder", null]);
});

test("a refused change is shown on its option, and the others stay", async () => {
  const { controls, mount } = fixture({
    set: () => {
      throw new Error("invalid value: integer `-1`, expected usize");
    },
  });
  await mount();
  await controls.onText(byField(controls, "limit"), input("-1"));
  assert.match(controls.errors.limit, /expected usize/);
  assert.equal(byField(controls, "limit").value, 64);
});

test("a preference that moves the KB's folder asks for a restart", async () => {
  const moved = structuredClone(OPTIONS);
  moved.info.kbDir = "/elsewhere/sumo";
  const { controls, mount } = fixture({ set: () => moved });
  await mount();
  await controls.set(row("base_dir"), "/elsewhere");
  assert.equal(controls.kbMoved.value, true);
});
