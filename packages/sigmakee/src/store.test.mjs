// End-to-end check of the file store against a BUILT package: run the build
// first, or point SIGMAKEE_DIST at another build directory. Skipped when no
// build is present.
import assert from "node:assert/strict";
import { existsSync, mkdtempSync, rmSync, statSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

const dist =
  process.env.SIGMAKEE_DIST ?? new URL("../dist", import.meta.url).pathname;
const built = existsSync(join(dist, "engine_bg.wasm"));

const KIF = `
(documentation Dog EnglishLanguage "A loyal animal.")
(subclass Dog Animal)
(instance Rex Dog)
`;

test("a persisted KB reopens from its store file", { skip: !built }, async () => {
  const { init, Session, Source } = await import(join(dist, "sdk.mjs"));
  const { storeFile } = await import(join(dist, "node.mjs"));
  await init({ module_or_path: await readFile(join(dist, "engine_bg.wasm")) });

  const dir = mkdtempSync(join(tmpdir(), "sigmakee-store-"));
  const path = join(dir, "kb.store");
  try {
    const first = storeFile(path);
    const writer = new Session();
    writer.openStore(first);
    const report = await writer.ingest(Source.kif(KIF, "dogs.kif"));
    assert.deepEqual(report.errors, []);
    writer.persist();
    writer.closeStore();
    first.close();
    assert.ok(statSync(path).size > 0);

    const second = storeFile(path);
    const reader = new Session();
    reader.openStore(second);
    const hits = reader.search("loyal");
    assert.deepEqual(
      hits.map((h) => h.symbol),
      ["Dog"],
    );
    assert.ok(reader.manpage("Rex"), "a term from the store resolves");
    reader.closeStore();
    assert.deepEqual(reader.search("loyal"), [], "a closed session is empty");
    second.close();
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test("persist without an opened store is an error", { skip: !built }, async () => {
  const { init, Session } = await import(join(dist, "sdk.mjs"));
  await init({ module_or_path: await readFile(join(dist, "engine_bg.wasm")) });
  assert.throws(() => new Session().persist(), /no database is attached/);
});
