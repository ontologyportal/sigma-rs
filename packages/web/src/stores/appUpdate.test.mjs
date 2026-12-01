import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";
import ts from "typescript";
import { createPinia, setActivePinia, defineStore } from "pinia";

const source = ts.transpileModule(
  readFileSync(new URL("./appUpdate.ts", import.meta.url), "utf8"),
  {
    compilerOptions: {
      module: ts.ModuleKind.CommonJS,
      target: ts.ScriptTarget.ES2022,
    },
  },
).outputText;

const KEY = "sumoBrowserAppUpdatePref";
const NEWER = { version: "2.5.0", notes: null, date: "2026-12-01T10:00:00Z" };

const status = (over = {}) => ({
  version: "2.4.1",
  unavailable: null,
  update: null,
  downloading: false,
  downloaded: 0,
  total: null,
  ready: false,
  ...over,
});

/** The store over a fake updater: `check` answers each check (by default
 *  with NEWER found), `download` each download (by default: done), and
 *  every request is logged in `calls`. */
function fixture({
  pref = null,
  initial = status(),
  check = async () => status({ update: NEWER }),
  download = async () => status({ update: NEWER, ready: true }),
  polls = [],
  updates = true,
} = {}) {
  setActivePinia(createPinia());
  const saved = new Map(pref ? [[KEY, pref]] : []);
  const calls = [];
  const services = {
    APP_UPDATES: updates,
    appUpdateStatus: async () => {
      calls.push("status");
      return polls.shift() ?? current;
    },
    checkAppUpdate: async () => {
      calls.push("check");
      return (current = await check());
    },
    downloadAppUpdate: async () => {
      calls.push("download");
      return (current = await download());
    },
    installAppUpdate: async () => {
      calls.push("install");
      return null;
    },
  };
  let current = initial;
  const exports = {};
  vm.runInNewContext(source, {
    exports,
    setTimeout,
    localStorage: {
      getItem: (k) => saved.get(k) ?? null,
      setItem: (k, v) => saved.set(k, v),
    },
    require: (name) => {
      if (name === "pinia") return { defineStore };
      if (name === "../constants") return { APP_UPDATE_PREF_KEY: KEY };
      if (name === "../services/update") return services;
      if (name === "../utils/format") return { errMsg: (e) => e.message };
      throw new Error(`unexpected import ${name}`);
    },
  });
  return { store: exports.useAppUpdateStore(), calls, saved };
}

test("by default a new version is announced, not downloaded", async () => {
  const { store, calls } = fixture();
  assert.equal(store.pref, "auto-check");
  await store.start();
  assert.deepEqual(calls, ["status", "check"]);
  assert.equal(store.notice, "available");
  assert.equal(store.found.version, "2.5.0");
});

test("auto-update downloads in the background and says so once it is ready", async () => {
  const { store, calls } = fixture({ pref: "auto-update" });
  const started = store.start();
  assert.equal(store.notice, null, "nothing to say while it downloads");
  await started;
  assert.deepEqual(calls.slice(0, 3), ["status", "check", "download"]);
  assert.ok(!calls.includes("install"), "installed when the app quits");
  assert.equal(store.notice, "ready");
});

test("no-check, or a build that cannot update, looks for nothing", async () => {
  const quiet = fixture({ pref: "no-check" });
  await quiet.store.start();
  assert.deepEqual(quiet.calls, ["status"]);

  const keyless = fixture({
    initial: status({ unavailable: "This build has no update key" }),
  });
  await keyless.store.start();
  assert.deepEqual(keyless.calls, ["status"]);

  const web = fixture({ updates: false });
  await web.store.start();
  assert.deepEqual(web.calls, []);
});

test("a failed check is shown only when the user asked", async () => {
  const offline = async () => {
    throw new Error("Could not reach GitHub");
  };
  const { store } = fixture({ check: offline });
  await store.start();
  assert.equal(store.error, "");
  await store.check();
  assert.equal(store.error, "Could not reach GitHub");
  assert.equal(store.checked, false);
});

test("install downloads first, and installs only a verified download", async () => {
  const { store, calls } = fixture();
  await store.start();
  await store.install();
  assert.deepEqual(calls.slice(2), ["download", "status", "install"]);

  const bad = fixture({
    download: async () => {
      throw new Error("signature mismatch");
    },
  });
  await bad.store.start();
  await bad.store.install();
  assert.ok(!bad.calls.includes("install"));
  assert.equal(bad.store.error, "signature mismatch");
  assert.equal(bad.store.installing, false);
});

test("a download already under way is followed to its end", async () => {
  const running = status({
    update: NEWER,
    downloading: true,
    downloaded: 5,
    total: 10,
  });
  const { store } = fixture({
    download: async () => running,
    polls: [running, status({ update: NEWER, ready: true })],
  });
  await store.start();
  await store.download();
  assert.equal(store.status.ready, true);
  assert.equal(store.notice, "ready");
});

test("progress is the share downloaded, when the size is known", () => {
  const { store } = fixture();
  store.status = status({
    update: NEWER,
    downloading: true,
    downloaded: 3,
    total: 12,
  });
  assert.equal(store.progress, 0.25);
  store.status = status({ update: NEWER, downloading: true, downloaded: 3 });
  assert.equal(store.progress, null);
});

test("a dismissed version stays quiet until a newer one", async () => {
  const { store } = fixture();
  await store.start();
  store.dismiss();
  assert.equal(store.notice, null);
  store.status = status({ update: { ...NEWER, version: "2.6.0" } });
  assert.equal(store.notice, "available");
});

test("choosing auto-update is remembered and fetches the version found", async () => {
  const { store, calls, saved } = fixture();
  await store.start();
  store.setPref("auto-update");
  assert.equal(saved.get(KEY), "auto-update");
  await new Promise((done) => setTimeout(done, 0));
  assert.ok(calls.includes("download"));
});
