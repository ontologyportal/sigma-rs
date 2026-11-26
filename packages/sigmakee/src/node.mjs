/**
 * Node-side Vampire bridge for the `sigmakee/sdk` facade.
 *
 * The wasm engine's external prover layer drives Vampire through one global,
 * `globalThis.__sigmaRunVampireSync(tptp, args, timeoutMs)`, which must run
 * the prover synchronously and return `{ stdout, stderr, code }`. In Node that
 * is a `spawnSync` of the `vampire` binary; this module builds that bridge
 * (the browser package installs a worker-backed one instead).
 *
 *     import { init, Session, Backend } from "sigmakee/sdk";
 *     import { installVampireBridge, vampireBridge } from "sigmakee/node";
 *     installVampireBridge(vampireBridge({ vampirePath: "/usr/local/bin/vampire" }));
 *     const s = new Session({ backend: Backend.Vampire });
 */
import { spawnSync } from "node:child_process";
import {
  closeSync,
  fstatSync,
  fsyncSync,
  mkdirSync,
  mkdtempSync,
  openSync,
  readdirSync,
  readSync,
  rmSync,
  writeFileSync,
  writeSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

/**
 * A bridge that runs the `vampire` binary at `vampirePath` on each problem.
 * `args` is the engine's command line (it already carries `-t`); the
 * problem is written to a temporary file and appended as the input path.
 * @param {{ vampirePath?: string }} [opts]
 * @returns {(tptp: string, args: string, timeoutMs: number) => { stdout: string, stderr: string, code: number }}
 */
export function vampireBridge({ vampirePath = "vampire" } = {}) {
  return (tptp, args, timeoutMs) => {
    const dir = mkdtempSync(join(tmpdir(), "sigmakee-vampire-"));
    const input = join(dir, "input.p");
    try {
      writeFileSync(input, tptp);
      const r = spawnSync(
        vampirePath,
        [...String(args).split(/\s+/).filter(Boolean), input],
        {
          encoding: "utf8",
          timeout: timeoutMs > 0 ? timeoutMs : undefined,
          maxBuffer: 256 * 1024 * 1024,
        },
      );
      if (r.error) throw r.error;
      return {
        stdout: r.stdout ?? "",
        stderr: r.stderr ?? "",
        code: r.status ?? -1,
      };
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  };
}

/** Install `bridge` as the global the engine's Vampire runner calls. */
export function installVampireBridge(bridge) {
  globalThis.__sigmaRunVampireSync = bridge;
}

/**
 * Open (creating if absent) the directory at `path` as a store for
 * `Session.openStoreDir`. Call `closeAll()` once the session has closed it.
 * @param {string} path
 * @returns {import("./engine.js").StoreDirHandle & { closeAll(): void }}
 */
export function storeDir(path) {
  mkdirSync(path, { recursive: true });
  /** @type {Map<number, { fd: number, size: number }>} */
  const open = new Map();
  let next = 1;
  const file = (id) => {
    const f = open.get(id);
    if (!f) throw new Error(`NotFound: no open file ${id}`);
    return f;
  };
  return {
    list: () => readdirSync(path),
    create(name) {
      open.set(next, { fd: openSync(join(path, name), "w+"), size: 0 });
      return next++;
    },
    open(name) {
      let fd;
      try {
        fd = openSync(join(path, name), "r");
      } catch (e) {
        if (e.code === "ENOENT")
          throw new Error(`NotFound: no file ${name}`, { cause: e });
        throw e;
      }
      open.set(next, { fd, size: fstatSync(fd).size });
      return next++;
    },
    remove: (name) => rmSync(join(path, name), { force: true }),
    syncDir() {
      // Windows cannot open a directory as a file; its names need no sync.
      if (process.platform === "win32") return;
      const fd = openSync(path, "r");
      try {
        fsyncSync(fd);
      } finally {
        closeSync(fd);
      }
    },
    append(id, bytes) {
      const f = file(id);
      f.size += writeSync(f.fd, bytes, 0, bytes.length, f.size);
    },
    sync: (id) => fsyncSync(file(id).fd),
    size: (id) => fstatSync(file(id).fd).size,
    read(id, buffer, at) {
      const got = readSync(file(id).fd, buffer, 0, buffer.length, at);
      if (got !== buffer.length)
        throw new Error(`read ${got} of ${buffer.length} bytes`);
    },
    close(id) {
      const f = open.get(id);
      if (f) closeSync(f.fd);
      open.delete(id);
    },
    closeAll() {
      for (const f of open.values()) closeSync(f.fd);
      open.clear();
    },
  };
}
