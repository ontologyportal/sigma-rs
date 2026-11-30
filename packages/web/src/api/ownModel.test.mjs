import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";
import ts from "typescript";

const source = ts.transpileModule(
  readFileSync(new URL("./ownModel.ts", import.meta.url), "utf8"),
  {
    compilerOptions: {
      module: ts.ModuleKind.CommonJS,
      target: ts.ScriptTarget.ES2022,
    },
  },
).outputText;

class ExplainError extends Error {
  constructor(code, message, retryAfter = null) {
    super(message);
    this.code = code;
    this.retryAfter = retryAfter;
  }
}

/** The module with `reply(url, init)` as the network, `stored` in its
 *  localStorage and `anthropic` as its Anthropic adapter. */
function load(reply, stored = {}, anthropic = {}) {
  const requests = [];
  const storage = new Map(Object.entries(stored));
  const exports = {};
  vm.runInNewContext(source, {
    exports,
    URL,
    JSON,
    require: (name) =>
      name === "vue"
        ? { ref: (value) => ({ value }) }
        : name === "./anthropic"
          ? anthropic
          : { ExplainError },
    localStorage: {
      getItem: (k) => storage.get(k) ?? null,
      setItem: (k, v) => storage.set(k, v),
      removeItem: (k) => storage.delete(k),
    },
    fetch: async (url, init) => {
      requests.push({ url, init });
      return reply(url, init);
    },
  });
  return { m: exports, requests, storage };
}

const json = (status, body, headers = {}) =>
  new Response(JSON.stringify(body), { status, headers });
const MODEL = {
  api: "openai",
  baseUrl: "https://api.example.com/v1/",
  key: " sk-1 ",
  model: "m1",
};

test("a chat goes to the endpoint with the key and only portable fields", async () => {
  const { m, requests } = load(() => json(200, { choices: [] }));
  await m.ownChat(MODEL, {
    messages: [{ role: "user", content: "hi", native: [{ type: "text" }] }],
    tools: [],
  });
  const [{ url, init }] = requests;
  assert.equal(url, "https://api.example.com/v1/chat/completions");
  assert.equal(init.headers.Authorization, "Bearer sk-1");
  assert.deepEqual(JSON.parse(init.body), {
    model: "m1",
    messages: [{ role: "user", content: "hi" }],
    tools: [],
  });
  const local = load(() => json(200, {}));
  await local.m.ownChat({ ...MODEL, key: "" }, { messages: [] });
  assert.equal(local.requests[0].init.headers.Authorization, undefined);
});

test("provider failures become the AI features' errors", async () => {
  const fail = async (reply) => {
    try {
      await load(reply).m.ownChat(MODEL, { messages: [] });
    } catch (e) {
      return e;
    }
    assert.fail("expected an error");
  };
  const key = await fail(() =>
    json(401, { error: { message: "Incorrect API key" } }),
  );
  assert.equal(key.code, "failed");
  assert.match(key.message, /rejected the key: Incorrect API key/);
  const busy = await fail(() => json(429, {}, { "Retry-After": "7" }));
  assert.equal(busy.code, "rate_limited");
  assert.equal(busy.retryAfter, 7);
  const other = await fail(() =>
    json(404, { error: { message: "no such model" } }),
  );
  assert.match(other.message, /HTTP 404: no such model/);
  const cors = await fail(() => {
    throw new TypeError("Failed to fetch");
  });
  assert.match(cors.message, /api\.example\.com.*CORS/);
});

test("the provider is named by its preset, else its host", () => {
  const { m } = load(() => json(200, {}));
  assert.equal(m.ownModelProvider(MODEL), "api.example.com");
  assert.equal(
    m.ownModelProvider({
      ...MODEL,
      api: "anthropic",
      baseUrl: "https://api.anthropic.com/",
    }),
    "Anthropic",
  );
  assert.equal(
    m.ownModelProvider({ ...MODEL, baseUrl: "http://localhost:11434/v1" }),
    "Ollama on this computer",
  );
});

test("model ids are listed sorted", async () => {
  const { m, requests } = load(() =>
    json(200, { data: [{ id: "zeta" }, { id: "alpha" }, { nope: 1 }] }),
  );
  assert.deepEqual([...(await m.ownModelIds(MODEL))], ["alpha", "zeta"]);
  assert.equal(requests[0].url, "https://api.example.com/v1/models");
});

test("the choice is kept in this browser", () => {
  const { m, storage } = load(() => json(200, {}), {
    sumoOwnModel: JSON.stringify({ baseUrl: "u", key: "k", model: "x" }),
  });
  assert.deepEqual(
    { ...m.ownModel.value },
    { api: "openai", baseUrl: "u", key: "k", model: "x" },
  );
  m.setOwnModel(null);
  assert.equal(m.ownModel.value, null);
  assert.equal(storage.has("sumoOwnModel"), false);
  m.setOwnModel({ api: "anthropic", baseUrl: "b", key: "", model: "y" });
  assert.equal(JSON.parse(storage.get("sumoOwnModel")).model, "y");
  assert.equal(
    load(() => json(200, {}), { sumoOwnModel: storage.get("sumoOwnModel") }).m
      .ownModel.value.api,
    "anthropic",
  );
  assert.equal(
    load(() => json(200, {}), { sumoOwnModel: "{bad" }).m.ownModel.value,
    null,
  );
});

test("an Anthropic model goes through its adapter, loaded on demand", async () => {
  const seen = [];
  const { m, requests } = load(
    () => json(200, {}),
    {},
    {
      anthropicChat: async (...args) => (seen.push(args), { choices: [] }),
      anthropicModelIds: async () => ["claude-opus-5-5"],
    },
  );
  const claude = { ...MODEL, api: "anthropic" };
  await m.ownChat(claude, { messages: [] });
  assert.equal(seen[0][0], claude);
  assert.deepEqual([...(await m.ownModelIds(claude))], ["claude-opus-5-5"]);
  assert.equal(requests.length, 0);
});
