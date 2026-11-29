import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";
import ts from "typescript";

const source = ts.transpileModule(
  readFileSync(new URL("./anthropic.ts", import.meta.url), "utf8"),
  {
    compilerOptions: {
      module: ts.ModuleKind.CommonJS,
      target: ts.ScriptTarget.ES2022,
      esModuleInterop: true,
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

/** The SDK's error classes and a client whose `beta.messages.create` is
 *  `reply(params)`; `made` records each client's options and each request. */
function sdk(reply) {
  class APIError extends Error {
    constructor(status, message, headers = new Headers()) {
      super(`${status} ${JSON.stringify({ error: { message } })}`);
      this.status = status;
      this.headers = headers;
      this.error = { type: "error", error: { message } };
    }
  }
  class BadRequestError extends APIError {}
  class AuthenticationError extends APIError {}
  class PermissionDeniedError extends APIError {}
  class RateLimitError extends APIError {}
  class APIConnectionError extends APIError {}
  class APIUserAbortError extends APIError {}
  const made = { options: [], requests: [] };
  class Anthropic {
    constructor(options) {
      made.options.push(options);
      this.beta = {
        messages: {
          create: async (params, opts) => {
            made.requests.push({ params, opts });
            return reply(params);
          },
        },
      };
      this.models = {
        list: async function* () {
          yield { id: "claude-sonnet-5-5" };
          yield { id: "claude-opus-5-5" };
        },
      };
    }
  }
  Object.assign(Anthropic, {
    APIError,
    BadRequestError,
    AuthenticationError,
    PermissionDeniedError,
    RateLimitError,
    APIConnectionError,
    APIUserAbortError,
  });
  return { Anthropic, made };
}

function load(reply = () => message([{ type: "text", text: "OK" }])) {
  const { Anthropic, made } = sdk(reply);
  const exports = {};
  vm.runInNewContext(source, {
    exports,
    URL,
    JSON,
    require: (name) =>
      name === "@anthropic-ai/sdk"
        ? { __esModule: true, default: Anthropic }
        : { ExplainError },
  });
  return { m: exports, made, Anthropic };
}

const message = (content, extra = {}) => ({
  content,
  stop_reason: "end_turn",
  usage: { input_tokens: 10, output_tokens: 2 },
  ...extra,
});
const MODEL = {
  api: "anthropic",
  baseUrl: "https://api.anthropic.com/v1/",
  key: " sk-ant ",
  model: "claude-opus-5-5",
};
const THINKING = { type: "thinking", thinking: "", signature: "sig-1" };
const CALL = {
  type: "tool_use",
  id: "toolu_1",
  name: "search_terms",
  input: { query: "city" },
};

test("an OpenAI-shaped chat becomes a Messages request", () => {
  const { m } = load();
  const out = m.toAnthropic({
    messages: [
      { role: "system", content: "Be brief." },
      { role: "user", content: "Define Annapolis." },
      {
        role: "assistant",
        content: "Looking.",
        tool_calls: [
          {
            id: "call_a",
            type: "function",
            function: { name: "search_terms", arguments: '{"query":"city"}' },
          },
          {
            id: "call_b",
            type: "function",
            function: { name: "describe_term", arguments: "not json" },
          },
        ],
      },
      { role: "tool", tool_call_id: "call_a", content: "City" },
      { role: "tool", tool_call_id: "call_b", content: "none" },
      { role: "user", content: "(ask me next)" },
      { role: "assistant", content: "" },
    ],
    tools: [
      {
        type: "function",
        function: {
          name: "search_terms",
          description: "Search.",
          parameters: { type: "object", properties: {} },
        },
      },
    ],
  });
  assert.equal(out.system, "Be brief.");
  assert.deepEqual(JSON.parse(JSON.stringify(out.messages)), [
    { role: "user", content: [{ type: "text", text: "Define Annapolis." }] },
    {
      role: "assistant",
      content: [
        { type: "text", text: "Looking." },
        {
          type: "tool_use",
          id: "call_a",
          name: "search_terms",
          input: { query: "city" },
        },
        { type: "tool_use", id: "call_b", name: "describe_term", input: {} },
      ],
    },
    {
      role: "user",
      content: [
        { type: "tool_result", tool_use_id: "call_a", content: "City" },
        { type: "tool_result", tool_use_id: "call_b", content: "none" },
        { type: "text", text: "(ask me next)" },
      ],
    },
  ]);
  assert.deepEqual(JSON.parse(JSON.stringify(out.tools)), [
    {
      name: "search_terms",
      description: "Search.",
      input_schema: { type: "object", properties: {} },
    },
  ]);
});

test("an assistant turn replays Claude's own blocks, less calls without results", () => {
  const { m } = load();
  const stray = { ...CALL, id: "toolu_2", name: "no_such_tool" };
  const native = [THINKING, { type: "text", text: "Hm." }, CALL, stray];
  const out = m.toAnthropic({
    messages: [
      { role: "user", content: "hi" },
      {
        role: "assistant",
        content: "Hm.",
        tool_calls: [
          {
            id: "toolu_1",
            function: { name: "search_terms", arguments: "{}" },
          },
        ],
        native,
      },
    ],
  });
  assert.deepEqual(JSON.parse(JSON.stringify(out.messages[1].content)), [
    THINKING,
    { type: "text", text: "Hm." },
    CALL,
  ]);
});

test("a reply reads back as OpenAI choices, with its blocks as native", () => {
  const { m } = load();
  const content = [THINKING, { type: "text", text: "A city." }, CALL];
  const out = m.fromAnthropic(message(content));
  assert.deepEqual(JSON.parse(JSON.stringify(out)), {
    choices: [
      {
        message: {
          content: "A city.",
          tool_calls: [
            {
              id: "toolu_1",
              type: "function",
              function: { name: "search_terms", arguments: '{"query":"city"}' },
            },
          ],
        },
      },
    ],
    usage: { prompt_tokens: 10, completion_tokens: 2 },
    native: content,
  });
  assert.throws(
    () => m.fromAnthropic(message([], { stop_reason: "refusal" })),
    /declined/,
  );
});

test("a chat calls the SDK from the browser with the user's key", async () => {
  const { m, made } = load();
  const out = await m.anthropicChat(MODEL, {
    messages: [
      { role: "system", content: "S" },
      { role: "user", content: "hi" },
    ],
  });
  assert.equal(out.choices[0].message.content, "OK");
  const [options] = made.options;
  assert.equal(options.apiKey, "sk-ant");
  assert.equal(options.baseURL, "https://api.anthropic.com");
  assert.equal(options.dangerouslyAllowBrowser, true);
  const { params } = made.requests[0];
  assert.equal(params.model, "claude-opus-5-5");
  assert.equal(params.system, "S");
  assert.equal(params.tools, undefined);
  assert.deepEqual({ ...params.cache_control }, { type: "ephemeral" });
  assert.equal(params.fallbacks, "default");
  assert.deepEqual([...params.betas], ["server-side-fallback-2026-07-01"]);
});

test("refused thinking signatures are retried once without thinking", async () => {
  let A;
  let n = 0;
  const l = load(() => {
    if (n++ === 0)
      throw new A.BadRequestError(400, "Invalid `signature` in `thinking`");
    return message([{ type: "text", text: "OK" }]);
  });
  A = l.Anthropic;
  const out = await l.m.anthropicChat(MODEL, {
    messages: [
      { role: "user", content: "hi" },
      {
        role: "assistant",
        content: "",
        native: [THINKING, { type: "text", text: "Hm." }],
      },
      { role: "user", content: "go on" },
    ],
  });
  assert.equal(out.choices[0].message.content, "OK");
  const [first, second] = l.made.requests;
  assert.equal(first.params.messages[1].content.length, 2);
  assert.deepEqual(JSON.parse(JSON.stringify(second.params.messages[1])), {
    role: "assistant",
    content: [{ type: "text", text: "Hm." }],
  });
});

test("SDK errors become the AI features' errors", async () => {
  const fail = async (make) => {
    let A;
    const l = load(() => {
      throw make(A);
    });
    A = l.Anthropic;
    try {
      await l.m.anthropicChat(MODEL, { messages: [] });
    } catch (e) {
      return e;
    }
    assert.fail("expected an error");
  };
  const key = await fail((A) => new A.AuthenticationError(401, "bad key"));
  assert.equal(key.code, "failed");
  assert.match(key.message, /rejected the key: bad key/);
  const busy = await fail(
    (A) =>
      new A.RateLimitError(
        429,
        "slow down",
        new Headers({ "retry-after": "9" }),
      ),
  );
  assert.equal(busy.code, "rate_limited");
  assert.equal(busy.retryAfter, 9);
  const other = await fail((A) => new A.BadRequestError(400, "no such model"));
  assert.match(other.message, /HTTP 400: no such model/);
  const net = await fail((A) => new A.APIConnectionError(undefined, "down"));
  assert.match(net.message, /Could not reach api\.anthropic\.com/);
});

test("model ids are listed sorted", async () => {
  const { m } = load();
  assert.deepEqual(
    [...(await m.anthropicModelIds(MODEL))],
    ["claude-opus-5-5", "claude-sonnet-5-5"],
  );
});
