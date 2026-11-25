// End-to-end check of the directory store against a BUILT package: run the build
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

test(
  "persist without an opened store is an error",
  { skip: !built },
  async () => {
    const { init, Session } = await import(join(dist, "sdk.mjs"));
    await init({
      module_or_path: await readFile(join(dist, "engine_bg.wasm")),
    });
    assert.throws(() => new Session().persist(), /no database is attached/);
  },
);

test(
  "a persisted KB reopens from its store directory",
  { skip: !built },
  async () => {
    const { init, Session, Source } = await import(join(dist, "sdk.mjs"));
    const { storeDir } = await import(join(dist, "node.mjs"));
    await init({
      module_or_path: await readFile(join(dist, "engine_bg.wasm")),
    });

    const dir = mkdtempSync(join(tmpdir(), "sigmakee-store-dir-"));
    try {
      const first = storeDir(dir);
      const writer = new Session();
      writer.openStoreDir(first);
      const report = await writer.ingest(Source.kif(KIF, "dogs.kif"));
      assert.deepEqual(report.errors, []);
      writer.persist();
      writer.closeStore();
      first.closeAll();
      assert.ok(statSync(join(dir, "MANIFEST-A")).size > 0);

      const second = storeDir(dir);
      const reader = new Session();
      reader.openStoreDir(second);
      assert.deepEqual(
        reader.search("loyal").map((h) => h.symbol),
        ["Dog"],
      );
      assert.ok(reader.manpage("Rex"), "a term from the store resolves");
      const more = await reader.ingest(
        Source.kif("(instance Fido Dog)", "more.kif"),
      );
      assert.deepEqual(more.errors, []);
      reader.persist();
      reader.closeStore();
      second.closeAll();

      const third = storeDir(dir);
      const again = new Session();
      again.openStoreDir(third);
      assert.ok(again.manpage("Fido"), "a later save is kept");
      again.closeStore();
      third.closeAll();
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  },
);

test(
  "a save syncs the directory, and a directory without syncDir still saves",
  { skip: !built },
  async () => {
    const { init, Session, Source } = await import(join(dist, "sdk.mjs"));
    const { storeDir } = await import(join(dist, "node.mjs"));
    await init({
      module_or_path: await readFile(join(dist, "engine_bg.wasm")),
    });

    const dir = mkdtempSync(join(tmpdir(), "sigmakee-store-sync-"));
    try {
      const files = storeDir(dir);
      let syncs = 0;
      const counted = {
        ...files,
        syncDir() {
          syncs++;
          files.syncDir();
        },
      };
      const writer = new Session();
      writer.openStoreDir(counted);
      const opened = syncs;
      assert.ok(opened > 0, "opening syncs the directory");
      await writer.ingest(Source.kif(KIF, "dogs.kif"));
      writer.persist();
      assert.ok(syncs > opened, "a save syncs the directory");
      writer.closeStore();
      files.closeAll();

      const plain = storeDir(dir);
      const { syncDir, ...withoutSync } = plain;
      assert.equal(typeof syncDir, "function");
      const reader = new Session();
      reader.openStoreDir(withoutSync);
      await reader.ingest(Source.kif("(instance Fido Dog)", "more.kif"));
      reader.persist();
      reader.closeStore();
      plain.closeAll();

      const check = storeDir(dir);
      const again = new Session();
      again.openStoreDir(check);
      assert.ok(again.manpage("Rex") && again.manpage("Fido"));
      again.closeStore();
      check.closeAll();
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  },
);
