import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";
import { parse } from "@vue/compiler-sfc";
import ts from "typescript";

const { descriptor } = parse(
  readFileSync(new URL("./LoginDialog.vue", import.meta.url), "utf8"),
);
const source = ts.transpileModule(
  descriptor.scriptSetup.content +
    "\nexports.controls = { token, busy, error, device, useToken, chooseRepository, signInWithDevice };",
  {
    compilerOptions: {
      module: ts.ModuleKind.CommonJS,
      target: ts.ScriptTarget.ES2022,
    },
  },
).outputText;

/** A page that can be hidden and shown, as an app switch does. */
function fakeDocument() {
  const listeners = new Set();
  return {
    hidden: false,
    addEventListener: (_, f) => listeners.add(f),
    removeEventListener: (_, f) => listeners.delete(f),
    show() {
      this.hidden = false;
      for (const f of [...listeners]) f();
    },
  };
}

function fixture(loginWithToken = async () => {}, device = {}, page) {
  const exports = {};
  const document = page ?? fakeDocument();
  let reset;
  const navigation = [];
  const auth = { loginWithToken, ...device };
  const imports = {
    vue: {
      ref: (value) => ({ value }),
      watch: (_, callback) => {
        reset = callback;
      },
      onBeforeUnmount() {},
    },
    "../stores/auth": { useAuthStore: () => auth },
    "../router": { navigate: (...args) => navigation.push(args) },
    "../utils/format": { errMsg: (e) => e.message },
    "../constants": { NATIVE_ENGINE: true },
  };
  vm.runInNewContext(source, {
    exports,
    require: (name) => imports[name],
    AbortController,
    document,
    clearTimeout,
    // Polling waits GitHub's interval; the tests need not.
    setTimeout: (callback) => queueMicrotask(callback),
  });
  return { ...exports.controls, auth, navigation, reset: () => reset() };
}

test("closing the dialog clears the token and cancels pending validation", async () => {
  let signal;
  let complete;
  const f = fixture((_, pendingSignal) => {
    signal = pendingSignal;
    return new Promise((resolve) => {
      complete = resolve;
    });
  });
  f.token.value = "test-token";
  const pending = f.useToken();
  assert.equal(f.busy.value, true);
  f.reset();
  assert.equal(signal.aborted, true);
  assert.equal(f.token.value, "");
  assert.equal(f.busy.value, false);
  complete();
  await pending;
});

test("validation errors leave the form open for correction", async () => {
  const f = fixture(async () => {
    throw new Error("Token rejected");
  });
  f.token.value = "test-token";
  await f.useToken();
  assert.equal(f.error.value, "Token rejected");
  assert.equal(f.busy.value, false);
});

test("choose repository leaves sign-in and opens the GitHub selector even when GitLab is connected", () => {
  const f = fixture();
  f.auth.gitlabUser = {
    login: "company-user",
    server: "https://gitlab.nps.edu",
  };
  f.auth.loginDialogOpen = true;
  f.chooseRepository();
  assert.equal(f.auth.loginDialogOpen, false);
  assert.equal(f.navigation[0][0], "kb");
  assert.equal(f.navigation[0][1].chooseRepo, "github");
  assert.equal(f.navigation[0][1].server, undefined);
});

const started = {
  userCode: "ABCD-1234",
  verificationUri: "https://github.com/login/device",
  expiresIn: 900,
  interval: 5,
};

test("a device sign-in shows the code and polls until GitHub approves", async () => {
  const outcomes = [{ status: "pending", interval: 10 }, { status: "done" }];
  let shown;
  const dialog = fixture(undefined, {
    startDeviceSignIn: async () => started,
    pollDeviceSignIn: async () => {
      shown = dialog.device.value;
      return outcomes.shift();
    },
  });
  await dialog.signInWithDevice();
  assert.equal(shown.userCode, "ABCD-1234", "the code shows while waiting");
  assert.equal(outcomes.length, 0, "polled until approved");
  assert.equal(dialog.device.value, null);
  assert.equal(dialog.busy.value, false);
  assert.equal(dialog.error.value, "");
});

test("a declined device sign-in explains itself", async () => {
  const dialog = fixture(undefined, {
    startDeviceSignIn: async () => started,
    pollDeviceSignIn: async () => ({ status: "denied" }),
  });
  await dialog.signInWithDevice();
  assert.match(dialog.error.value, /declined/);
  assert.equal(dialog.busy.value, false);
});

test("a failed poll is tried again rather than ending the sign-in", async () => {
  const outcomes = [
    new Error("Could not reach GitHub"),
    new Error("Load failed"),
    { status: "done" },
  ];
  const dialog = fixture(undefined, {
    startDeviceSignIn: async () => started,
    pollDeviceSignIn: async () => {
      const next = outcomes.shift();
      if (next instanceof Error) throw next;
      return next;
    },
  });
  await dialog.signInWithDevice();
  assert.equal(outcomes.length, 0, "polled past the failures");
  assert.equal(dialog.error.value, "");
});

test("no poll goes out while the app is in the background", async () => {
  const page = fakeDocument();
  page.hidden = true;
  let polls = 0;
  const dialog = fixture(
    undefined,
    {
      startDeviceSignIn: async () => started,
      pollDeviceSignIn: async () => {
        polls += 1;
        return { status: "done" };
      },
    },
    page,
  );
  const signingIn = dialog.signInWithDevice();
  for (let i = 0; i < 5; i++) await new Promise((r) => setImmediate(r));
  assert.equal(polls, 0, "hidden: no poll, however long it waits");
  page.show();
  await signingIn;
  assert.equal(polls, 1, "shown again: polled at once");
  assert.equal(dialog.error.value, "");
});

test("failures that persist end the sign-in with their message", async () => {
  let polls = 0;
  const dialog = fixture(undefined, {
    startDeviceSignIn: async () => started,
    pollDeviceSignIn: async () => {
      polls += 1;
      throw new Error("Could not reach GitHub");
    },
  });
  await dialog.signInWithDevice();
  assert.equal(polls, 5);
  assert.equal(dialog.error.value, "Could not reach GitHub");
  assert.equal(dialog.device.value, null);
  assert.equal(dialog.busy.value, false);
});

test("closing the dialog stops polling and cancels the device sign-in", async () => {
  let polls = 0;
  let cancelled = 0;
  let dialog;
  dialog = fixture(undefined, {
    startDeviceSignIn: async () => started,
    pollDeviceSignIn: async () => {
      polls += 1;
      dialog.reset();
      return { status: "pending", interval: 5 };
    },
    cancelDeviceSignIn: async () => {
      cancelled += 1;
    },
  });
  await dialog.signInWithDevice();
  assert.equal(polls, 1, "no poll after closing");
  assert.equal(cancelled, 1);
  assert.equal(dialog.device.value, null);
});
