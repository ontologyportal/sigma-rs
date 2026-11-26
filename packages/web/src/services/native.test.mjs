import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";
import ts from "typescript";

const source = ts.transpileModule(
  readFileSync(new URL("./native.ts", import.meta.url), "utf8"),
  {
    compilerOptions: {
      module: ts.ModuleKind.CommonJS,
      target: ts.ScriptTarget.ES2022,
    },
  },
).outputText;

function load(userAgent, hostname) {
  const exports = {};
  vm.runInNewContext(source, {
    exports,
    navigator: { userAgent },
    location: { hostname, protocol: "http:" },
  });
  return exports;
}

test("desktop webviews get one POST to the custom scheme", () => {
  const { requests } = load("Macintosh", "localhost");
  const out = requests("/call", '{"a":1}');
  assert.equal(out.length, 1);
  assert.equal(out[0].url, "engine://localhost/call");
  assert.equal(out[0].body, '{"a":1}');
});

test("Android carries the body in URL pieces that join back exactly", () => {
  const { requests } = load("Linux; Android 15", "tauri.localhost");
  // Long enough for several pieces, with multibyte characters at the cuts.
  const body = JSON.stringify({ text: "(instance é中 ?X)\n".repeat(9000) });
  const out = requests("/call", body);
  assert.ok(out.length > 2, `${out.length} pieces`);
  const ids = new Set();
  let joined = "";
  out.forEach((request, i) => {
    const url = new URL(request.url);
    assert.equal(url.origin + url.pathname, "http://engine.localhost/call");
    assert.equal(request.body, undefined);
    const raw = request.url.split("&part=")[1];
    assert.doesNotMatch(raw, /%.?$/, "no piece ends inside an escape");
    ids.add(url.searchParams.get("id"));
    assert.equal(
      url.searchParams.get("last"),
      i === out.length - 1 ? "1" : "0",
    );
    joined += raw;
  });
  assert.equal(ids.size, 1, "one call id across the pieces");
  assert.equal(decodeURIComponent(joined), body);
});

test("an empty body is still one request", () => {
  const { requests } = load("Android", "tauri.localhost");
  const out = requests("/github", "");
  assert.equal(out.length, 1);
  assert.match(out[0].url, /last=1&part=$/);
});
