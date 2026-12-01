import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";
import { parse } from "@vue/compiler-sfc";
import ts from "typescript";

const { descriptor } = parse(
  readFileSync(new URL("./SettingsDialog.vue", import.meta.url), "utf8"),
);
const source = ts.transpileModule(
  descriptor.scriptSetup.content + "\nexports.controls = { tabs, tab };",
  {
    compilerOptions: {
      module: ts.ModuleKind.CommonJS,
      target: ts.ScriptTarget.ES2022,
    },
  },
).outputText;

/** The dialog's tabs in a build with or without projects, with the
 *  project store's `info` and the shell's chosen tab. */
function fixture({ projects, info = null, settingsTab = "general" }) {
  const shell = { settingsTab, settingsOpen: true };
  const imports = {
    vue: {
      ref: (value) => ({ value }),
      computed: (opts) =>
        typeof opts === "function"
          ? {
              get value() {
                return opts();
              },
            }
          : {
              get value() {
                return opts.get();
              },
              set value(v) {
                opts.set(v);
              },
            },
      watch: () => {},
    },
    "../stores/shell": { useShellStore: () => shell },
    "../stores/kb": { useKBStore: () => ({}) },
    "../stores/project": { useProjectStore: () => ({ info }) },
    "../services/project": { PROJECTS: projects },
    "../constants/index.ts": {},
  };
  const exports = {};
  vm.runInNewContext(source, {
    exports,
    require: (name) => imports[name] ?? {},
  });
  return { ...exports.controls, shell };
}

const values = (tabs) => Array.from(tabs.value, (t) => t.value);

test("the browser's settings have no project tabs", () => {
  const { tabs } = fixture({ projects: false });
  assert.deepEqual(values(tabs), ["general", "accounts", "keyboard", "data"]);
});

test("the desktop app's project has a KB Manager tab", () => {
  const { tabs } = fixture({
    projects: true,
    info: { config: "/home/u/KBs/config.xml" },
  });
  assert.deepEqual(values(tabs), [
    "general",
    "project",
    "kbManager",
    "accounts",
    "keyboard",
    "data",
  ]);
});

test("with no project, a link to the KB Manager tab opens General", () => {
  const { tabs, tab, shell } = fixture({
    projects: true,
    info: { config: null },
    settingsTab: "kbManager",
  });
  assert.ok(!values(tabs).includes("kbManager"));
  assert.equal(tab.value, "general");
  tab.value = "keyboard";
  assert.equal(shell.settingsTab, "keyboard");
});
