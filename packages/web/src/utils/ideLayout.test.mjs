import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";
import ts from "typescript";

const TAB_GROUPS = [
  {
    label: "Explore",
    tabs: [
      ["browse", "Browse"],
      ["visualize", "Visualize"],
    ],
  },
  {
    label: "Develop",
    tabs: [
      ["edit", "Edit"],
      ["diagnostics", "Diagnostics"],
    ],
  },
  {
    label: "Manage",
    tabs: [
      ["kb", "Knowledge base"],
      ["problems", "Inference Tests"],
    ],
  },
];

const exports = {};
vm.runInNewContext(
  ts.transpileModule(
    readFileSync(new URL("./ideLayout.ts", import.meta.url), "utf8"),
    {
      compilerOptions: {
        module: ts.ModuleKind.CommonJS,
        target: ts.ScriptTarget.ES2022,
      },
    },
  ).outputText,
  { exports, require: () => ({ TAB_GROUPS }) },
);
const {
  paneRole,
  PANE_VIEWS,
  MANAGE_TABS,
  viewLabel,
  closedViews,
  parseSavedLayout,
  pickTargetGroup,
  ideCommand,
  IDE_KEYS,
  IDE_KEY_HELP,
  stepRegion,
  readingOrder,
} = exports;

const layout = (panels) =>
  JSON.stringify({
    grid: { root: {}, width: 1, height: 1, orientation: "HORIZONTAL" },
    panels: Object.fromEntries(panels.map((id) => [id, { id }])),
  });

test("edit is the editor, the Manage group is the dialog, the rest are panes", () => {
  assert.equal(paneRole("edit"), "editor");
  assert.equal(paneRole("kb"), "manage");
  assert.equal(paneRole("problems"), "manage");
  assert.equal(paneRole("browse"), "pane");
  assert.equal(paneRole("diagnostics"), "pane");
  assert.deepEqual([...MANAGE_TABS], ["kb", "problems"]);
});

test("pane views keep nav order and leave out the editor and Manage", () => {
  assert.deepEqual(
    PANE_VIEWS.map(([t]) => t),
    ["browse", "visualize", "diagnostics"],
  );
});

test("viewLabel is the nav label, falling back to the tab name", () => {
  assert.equal(viewLabel("kb"), "Knowledge base");
  assert.equal(viewLabel("nope"), "nope");
});

test("closedViews lists only views not open anywhere", () => {
  assert.deepEqual(
    closedViews(["edit", "visualize"]).map(([t]) => t),
    ["browse", "diagnostics"],
  );
  assert.deepEqual(closedViews(["browse", "visualize", "diagnostics"]), []);
  assert.equal(closedViews([]).length, 3);
});

test("parseSavedLayout accepts a snapshot holding the editor and known views", () => {
  const raw = layout(["edit", "browse"]);
  assert.equal(JSON.stringify(parseSavedLayout(raw)), raw);
  assert.ok(parseSavedLayout(layout(["edit"])));
});

test("parseSavedLayout rejects missing, malformed, and stale snapshots", () => {
  assert.equal(parseSavedLayout(null), null);
  assert.equal(parseSavedLayout(""), null);
  assert.equal(parseSavedLayout("{not json"), null);
  assert.equal(parseSavedLayout("42"), null);
  assert.equal(parseSavedLayout("null"), null);
  assert.equal(parseSavedLayout(JSON.stringify({ panels: {} })), null);
  assert.equal(parseSavedLayout(JSON.stringify({ grid: {} })), null);
  assert.equal(parseSavedLayout(layout(["browse"])), null, "no editor");
  assert.equal(parseSavedLayout(layout(["edit", "kb"])), null, "manage tab");
  assert.equal(parseSavedLayout(layout(["edit", "gone"])), null, "unknown");
});

test("pickTargetGroup prefers the active non-editor group", () => {
  assert.equal(pickTargetGroup("2", "1", ["1", "2", "3"]), "2");
  assert.equal(pickTargetGroup("1", "1", ["1", "2", "3"]), "2");
  assert.equal(pickTargetGroup(undefined, "1", ["1", "3"]), "3");
  assert.equal(pickTargetGroup("1", "1", ["1"]), null);
  assert.equal(pickTargetGroup(undefined, undefined, []), null);
});

const key = (key, code, mods = {}) => ({
  key,
  code,
  ctrlKey: false,
  shiftKey: false,
  altKey: false,
  metaKey: false,
  ...mods,
});

test("ideCommand maps the IDE shortcuts", () => {
  assert.equal(ideCommand(key("F6", "F6")), "nextRegion");
  assert.equal(ideCommand(key("F6", "F6", { shiftKey: true })), "prevRegion");
  assert.equal(
    ideCommand(key("`", "Backquote", { ctrlKey: true })),
    "toggleEditorFocus",
  );
  assert.equal(
    ideCommand(key("~", "Backquote", { ctrlKey: true, shiftKey: true })),
    "toggleExpand",
  );
  assert.equal(
    ideCommand(key("\\", "Backslash", { ctrlKey: true })),
    "addPane",
  );
  assert.equal(ideCommand(key("Escape", "Escape")), "restore");
});

test("ideCommand matches physical keys, whatever character they type", () => {
  assert.equal(
    ideCommand(key("^", "Backquote", { ctrlKey: true })),
    "toggleEditorFocus",
  );
  assert.equal(ideCommand(key("#", "Backslash", { ctrlKey: true })), "addPane");
});

test("ideCommand leaves every other key to the page", () => {
  assert.equal(ideCommand(key("`", "Backquote")), null, "bare backtick types");
  assert.equal(ideCommand(key("\\", "Backslash")), null);
  assert.equal(
    ideCommand(key("|", "Backslash", { ctrlKey: true, shiftKey: true })),
    null,
    "Ctrl+Shift+\\ is the editor's jump-to-bracket",
  );
  assert.equal(ideCommand(key("`", "Backquote", { metaKey: true })), null);
  assert.equal(ideCommand(key("F6", "F6", { ctrlKey: true })), null);
  assert.equal(ideCommand(key("F6", "F6", { altKey: true })), null);
  assert.equal(ideCommand(key("Escape", "Escape", { shiftKey: true })), null);
  assert.equal(ideCommand(key("m", "KeyM", { ctrlKey: true })), null);
});

test("every command has keys and help text", () => {
  const commands = IDE_KEY_HELP.map(([c]) => c);
  assert.deepEqual([...commands].sort(), Object.keys(IDE_KEYS).sort());
  for (const [, help] of IDE_KEY_HELP) assert.ok(help.length);
});

test("stepRegion wraps both ways and enters from outside", () => {
  assert.equal(stepRegion(0, 3, 1), 1);
  assert.equal(stepRegion(2, 3, 1), 0);
  assert.equal(stepRegion(0, 3, -1), 2);
  assert.equal(stepRegion(-1, 3, 1), 0);
  assert.equal(stepRegion(-1, 3, -1), 2);
  assert.equal(stepRegion(0, 1, 1), 0);
});

test("readingOrder sorts rows top to bottom, then left to right", () => {
  const boxes = {
    below: { top: 500, left: 8 },
    right: { top: 60, left: 900 },
    editor: { top: 58, left: 8 },
    bar: { top: 0, left: 0 },
  };
  assert.deepEqual(
    readingOrder(Object.keys(boxes), (k) => boxes[k]),
    ["bar", "editor", "right", "below"],
  );
  assert.deepEqual(
    readingOrder([], () => ({ top: 0, left: 0 })),
    [],
  );
});
