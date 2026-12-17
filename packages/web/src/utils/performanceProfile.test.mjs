import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";
import ts from "typescript";
const exports = {};
vm.runInNewContext(
  ts.transpileModule(
    readFileSync(new URL("./performanceProfile.ts", import.meta.url), "utf8"),
    {
      compilerOptions: {
        module: ts.ModuleKind.CommonJS,
        target: ts.ScriptTarget.ES2022,
      },
    },
  ).outputText,
  { exports },
);
const { performanceSeries } = exports;
test("profile counts attempts separately and accumulates only passes fastest first", () => {
  const ok = (elapsedMs) => ({ cls: "ok", elapsedMs });
  const tests = [
    { results: { native: ok(500), e: ok(20) } },
    { results: { native: { cls: "bad", elapsedMs: 700 } } },
    { results: { native: ok(10) } },
    { results: { native: { cls: "mut", elapsedMs: 20 } } },
  ];
  const s = performanceSeries(tests, "native");
  assert.equal(s.attempted, 4);
  assert.equal(s.passed, 2);
  assert.deepEqual(
    Array.from(s.points, (p) => [p.ms, p.passed]),
    [
      [0, 0],
      [10, 1],
      [510, 2],
    ],
  );
  assert.equal(performanceSeries(tests, "e").total, 20);
  tests[0].results.native = ok(0);
  assert.equal(performanceSeries(tests, "native").total, 10);
  for (const t of tests) t.results = {};
  assert.equal(performanceSeries(tests, "native").attempted, 0);
});
