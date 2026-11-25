// The OPFS pool against an in-memory stand-in for the browser's handles.
import assert from "node:assert/strict";
import { test } from "node:test";

import { opfsStoreDir } from "./opfs.mjs";

/** A file's synchronous access handle, over a growable byte array. */
class FakeHandle {
  constructor(file) {
    this.file = file;
    this.closed = false;
  }
  getSize() {
    return this.file.bytes.length;
  }
  read(buffer, { at }) {
    const got = this.file.bytes.subarray(at, at + buffer.length);
    buffer.set(got);
    return got.length;
  }
  write(bytes, { at }) {
    const end = at + bytes.length;
    if (end > this.file.bytes.length) {
      const grown = new Uint8Array(end);
      grown.set(this.file.bytes);
      this.file.bytes = grown;
    }
    this.file.bytes.set(bytes, at);
    return bytes.length;
  }
  truncate(size) {
    const kept = new Uint8Array(size);
    kept.set(this.file.bytes.subarray(0, size));
    this.file.bytes = kept;
  }
  flush() {}
  close() {
    this.closed = true;
  }
}

/** A directory of fake files; `refuse` names files whose handle cannot be opened. */
function fakeDirectory({ refuse = new Set() } = {}) {
  const files = new Map();
  const handles = [];
  return {
    handles,
    files,
    async *entries() {
      for (const name of files.keys()) yield [name, { kind: "file" }];
    },
    async getFileHandle(name, { create } = {}) {
      if (!files.has(name)) {
        if (!create) throw new Error(`NotFoundError: ${name}`);
        files.set(name, { bytes: new Uint8Array(0) });
      }
      const file = files.get(name);
      return {
        async createSyncAccessHandle() {
          if (refuse.has(name))
            throw new Error(`NoModificationAllowedError: ${name} is held`);
          const handle = new FakeHandle(file);
          handles.push(handle);
          return handle;
        },
      };
    },
    async removeEntry(name) {
      files.delete(name);
    },
  };
}

test("a handle to a removed file fails even once its pooled file is reused", async () => {
  const pool = await opfsStoreDir(fakeDirectory(), { capacity: 4 });
  const { dir } = pool;
  const written = dir.create("run-1");
  dir.append(written, new Uint8Array([1, 2, 3]));
  const reader = dir.open("run-1");
  dir.remove("run-1");
  for (let n = 0; n < 4; n++) {
    const other = dir.create(`run-${n + 2}`);
    dir.append(other, new Uint8Array([9, 9, 9]));
  }
  assert.throws(() => dir.read(reader, new Uint8Array(3), 0), /NotFound/);
  assert.throws(() => dir.size(written), /NotFound/);
  pool.close();
});

test("a closed handle fails and the file stays readable through others", async () => {
  const pool = await opfsStoreDir(fakeDirectory(), { capacity: 4 });
  const { dir } = pool;
  const written = dir.create("run-1");
  dir.append(written, new Uint8Array([4, 5]));
  const reader = dir.open("run-1");
  dir.close(reader);
  assert.throws(() => dir.size(reader), /NotFound/);
  const buffer = new Uint8Array(2);
  pool.readFile("run-1", buffer, 0);
  assert.deepEqual([...buffer], [4, 5]);
  assert.equal(dir.size(dir.open("run-1")), 2);
  pool.close();
});

test("a pool that fails to open closes the handles it had opened", async () => {
  const directory = fakeDirectory();
  const first = await opfsStoreDir(directory, { capacity: 4 });
  first.close();
  const held = [...directory.files.keys()].sort()[2];
  const refusing = fakeDirectory({ refuse: new Set([held]) });
  for (const [name, file] of directory.files) refusing.files.set(name, file);
  await assert.rejects(opfsStoreDir(refusing, { capacity: 4 }), /is held/);
  assert.ok(refusing.handles.length > 0, "some handles were opened");
  assert.ok(
    refusing.handles.every((handle) => handle.closed),
    "every opened handle is closed again",
  );
});
