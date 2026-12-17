import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";
import ts from "typescript";

const source = ts.transpileModule(
  readFileSync(new URL("./handlers.ts", import.meta.url), "utf8"),
  {
    compilerOptions: {
      module: ts.ModuleKind.CommonJS,
      target: ts.ScriptTarget.ES2022,
    },
  },
).outputText;

test("batch proofs return only verdicts and leave interactive proof options intact", async () => {
  const exports = {};
  let settings;
  let session;
  const full = {
    status: "Proved",
    proved: true,
    proof: "large proof",
    inputTptp: "large problem",
  };
  class Session {
    configure(config) {
      settings = config;
    }
    flushSession(tag) {
      session = tag;
    }
    ask() {
      return full;
    }
  }
  const sdk = {
    init: async () => {},
    sumoSymbols: () => [],
    Session,
    Config: class {},
    Backend: { Native: "native" },
  };
  vm.runInNewContext(source, { exports, require: () => sdk });
  const { handlers } = exports;
  await handlers.boot();
  for (const backend of ["native", "vampire", "e"]) {
    const args = {
      query: "(p)",
      config: { backend, wantProof: true, profile: true },
    };
    const { result } = handlers.proveTest(args);
    assert.deepEqual({ ...result }, { status: "Proved", proved: true });
    assert.equal(session, "__tq_test__");
    assert.equal(settings.keepTptp, false);
    assert.equal(settings.wantProof, false);
    assert.equal(settings.profile, false);
    assert.equal(handlers.prove(args).result, full);
    assert.equal(session, "user-assertions");
    assert.equal(settings.keepTptp, backend !== "native");
    assert.equal(settings.wantProof, true);
    assert.equal(settings.profile, true);
  }
});
