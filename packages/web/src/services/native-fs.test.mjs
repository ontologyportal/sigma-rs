import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";
import ts from "typescript";

const source = ts.transpileModule(
  readFileSync(new URL("./native-fs.ts", import.meta.url), "utf8"),
  {
    compilerOptions: {
      module: ts.ModuleKind.CommonJS,
      target: ts.ScriptTarget.ES2022,
    },
  },
).outputText;

/** The stand-in over an in-memory app: paths joined with "/" -> base64
 *  contents (files) or null (folders), with the app's error strings. */
function fixture() {
  const store = new Map([["", null]]);
  const requests = [];
  const app = async (path, body) => {
    assert.equal(path, "/fs");
    requests.push(body);
    const key = body.path?.join("/");
    const parent = body.path?.slice(0, -1).join("/");
    const missing = () => {
      throw new Error(`NotFoundError: ${key} does not exist`);
    };
    switch (body.op) {
      case "root":
        return "/Users/someone/Library/Application Support/x/files";
      case "dir":
        if (store.has(key)) {
          if (store.get(key) !== null)
            throw new Error("TypeMismatchError: file");
        } else if (body.create) store.set(key, null);
        else missing();
        return null;
      case "file":
        if (!store.has(key)) {
          if (!body.create) missing();
          store.set(key, "");
        }
        return null;
      case "read":
        if (!store.has(key) || store.get(key) === null) missing();
        return store.get(key);
      case "write":
        if (!store.has(parent)) missing();
        store.set(key, body.data);
        return null;
      case "remove":
        if (!store.has(key)) missing();
        for (const k of [...store.keys()])
          if (k === key || k.startsWith(key + "/")) store.delete(k);
        return null;
      case "list":
        return [...store.keys()]
          .filter((k) => k && k.split("/").slice(0, -1).join("/") === key)
          .map((k) => ({
            name: k.split("/").pop(),
            kind: store.get(k) === null ? "directory" : "file",
          }));
    }
    throw new Error("TypeError: unknown op");
  };
  const exports = {};
  vm.runInNewContext(source, {
    exports,
    require: (name) => {
      assert.equal(name, "./native");
      return { nativeRequest: app };
    },
    Blob,
    File,
    DOMException,
    TypeError,
    btoa,
    atob,
  });
  return { ...exports, store, requests };
}

test("files written through the stand-in are stored whole, as UTF-8", async () => {
  const { nativeFileRoot, store } = fixture();
  const root = nativeFileRoot();
  const library = await root.getDirectoryHandle("library", { create: true });
  const handle = await library.getFileHandle("a.kif", { create: true });
  const writable = await handle.createWritable();
  await writable.write("(documentation Café ");
  await writable.write(new TextEncoder().encode('EnglishLanguage "x")'));
  assert.equal(store.get("library/a.kif"), "", "nothing stored before close");
  await writable.close();
  const stored = Buffer.from(store.get("library/a.kif"), "base64").toString(
    "utf8",
  );
  assert.equal(stored, '(documentation Café EnglishLanguage "x")');
  const again = await (await library.getFileHandle("a.kif")).getFile();
  assert.equal(await again.text(), stored);
  assert.equal(again.name, "a.kif");
});

test("binary contents round-trip", async () => {
  const { nativeFileRoot } = fixture();
  const root = nativeFileRoot();
  const bytes = new Uint8Array(70000).map((_, i) => i % 256);
  const w = await (
    await root.getFileHandle("blob.bin", { create: true })
  ).createWritable();
  await w.write(bytes);
  await w.close();
  const back = new Uint8Array(
    await (
      await (await root.getFileHandle("blob.bin")).getFile()
    ).arrayBuffer(),
  );
  assert.deepEqual([...back], [...bytes]);
});

test("listing walks folders the way the backup does", async () => {
  const { nativeFileRoot } = fixture();
  const root = nativeFileRoot();
  const edits = await root.getDirectoryHandle("edits", { create: true });
  await edits.getFileHandle("one.kif", { create: true });
  await root.getFileHandle("loose.kif", { create: true });
  const seen = [];
  for await (const [name, handle] of root.entries()) {
    seen.push(`${name}:${handle.kind}`);
    if (handle.kind === "directory")
      for await (const child of handle.keys()) seen.push(`  ${child}`);
  }
  assert.deepEqual(
    seen.sort(),
    ["  one.kif", "edits:directory", "loose.kif:file"].sort(),
  );
  await root.removeEntry("edits", { recursive: true });
  const names = [];
  for await (const name of root.keys()) names.push(name);
  assert.deepEqual(names, ["loose.kif"]);
});

test("the app's errors surface as the DOMExceptions the browser throws", async () => {
  const { nativeFileRoot, nativeFileLocation } = fixture();
  const root = nativeFileRoot();
  await assert.rejects(root.getFileHandle("missing.kif"), (e) => {
    assert.equal(e.name, "NotFoundError");
    assert.match(e.message, /missing\.kif does not exist/);
    return true;
  });
  await root.getFileHandle("f", { create: true });
  await assert.rejects(root.getDirectoryHandle("f"), {
    name: "TypeMismatchError",
  });
  assert.match(await nativeFileLocation(), /Application Support/);
});
