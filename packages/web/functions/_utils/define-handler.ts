// The handler behind /api/define (functions/api/define.ts): one model turn of
// the define-a-term dialogue (see _utils/define.ts). The browser runs the
// loop and the tools; this adds the fixed system prompt and tool list and
// meters the call exactly as /api/explain does (explain-handler.ts): same
// bindings, sign-in, per-IP limiter and global daily neuron budget, with a
// per-user daily count of its own. Responses are not cached, as every turn
// differs; the model's prompt cache is, as each turn's prompt starts with the
// previous one, and the request's session id keeps a dialogue on one
// instance.
//
// The browser sends the whole dialogue each turn, so each assistant turn
// returned is signed (HMAC over the login, session and turn) and a request
// whose assistant turns do not all carry their signature is refused: the
// model only ever sees its own earlier turns, not ones written to steer it.
// The key is derived from GITHUB_OAUTH_CLIENT_SECRET, which sign-in needs
// anyway; without it the feature is off.
//
// Bindings and vars beyond explain's:
//   DEFINE_MODEL       model id (default DEFINE_DEFAULT_MODEL)
//   DEFINE_USER_DAILY  model turns per user per UTC day (default 150)

import {
  DEFINE_LIMITS,
  buildDefineMessages,
  defineToolsInput,
  readDefineOutput,
  validateDefineRequest,
  type DefineResponse,
  type DefineToolCall,
} from "./define";
import { estimateTokens, modelInputs, tokensOf } from "./explain";
import {
  admit,
  fail,
  json,
  meteredRun,
  positiveInt,
  type AiFeature,
  type ExplainEnv,
} from "./explain-handler";

export interface DefineEnv extends ExplainEnv {
  DEFINE_MODEL?: string;
  DEFINE_USER_DAILY?: string;
  GITHUB_OAUTH_CLIENT_SECRET?: string;
}

const utf8 = new TextEncoder();
const HMAC = { name: "HMAC", hash: "SHA-256" };

/** The turn-signing key: an HMAC of a fixed label under the OAuth secret,
 *  so the secret itself signs nothing. Null without the secret. */
export async function turnKey(env: DefineEnv): Promise<CryptoKey | null> {
  if (!env.GITHUB_OAUTH_CLIENT_SECRET) return null;
  const base = await crypto.subtle.importKey(
    "raw",
    utf8.encode(env.GITHUB_OAUTH_CLIENT_SECRET),
    HMAC,
    false,
    ["sign"],
  );
  const derived = await crypto.subtle.sign(
    "HMAC",
    base,
    utf8.encode("sigmakee /api/define turns v1"),
  );
  return crypto.subtle.importKey("raw", derived, HMAC, false, [
    "sign",
    "verify",
  ]);
}

const turnData = (
  login: string,
  session: string,
  content: string,
  calls: readonly DefineToolCall[] = [],
) =>
  utf8.encode(
    JSON.stringify([
      login,
      session,
      content,
      calls.map((c) => [c.id, c.name, c.arguments]),
    ]),
  );

/** An assistant turn's signature, base64url. */
export async function signTurn(
  key: CryptoKey,
  login: string,
  session: string,
  content: string,
  calls?: readonly DefineToolCall[],
): Promise<string> {
  const mac = new Uint8Array(
    await crypto.subtle.sign(
      "HMAC",
      key,
      turnData(login, session, content, calls),
    ),
  );
  return btoa(String.fromCharCode(...mac))
    .replace(/\+/g, "-")
    .replace(/\//g, "_")
    .replace(/=+$/, "");
}

async function turnSigned(
  key: CryptoKey,
  login: string,
  session: string,
  m: { content: string; tool_calls?: DefineToolCall[]; sig?: string },
): Promise<boolean> {
  const b64 = (m.sig ?? "").replace(/-/g, "+").replace(/_/g, "/") + "=";
  let mac: Uint8Array;
  try {
    mac = Uint8Array.from(atob(b64), (ch) => ch.charCodeAt(0));
  } catch {
    return false;
  }
  return crypto.subtle.verify(
    "HMAC",
    key,
    mac,
    turnData(login, session, m.content, m.tool_calls),
  );
}

/** GLM 4.7 Flash: native tool calls, about 11 neurons a turn at the start
 *  of a dialogue (2026-11-27), and allowed on Workers AI's free plan. */
export const DEFINE_DEFAULT_MODEL = "@cf/zai-org/glm-4.7-flash";
const DEFAULT_USER_DAILY = 150;

const feature = (env: DefineEnv): AiFeature => ({
  prefix: "define:",
  // A single answer can take several turns of tool calls in a few seconds.
  minuteKey: null,
  userDaily: positiveInt(env.DEFINE_USER_DAILY, DEFAULT_USER_DAILY),
  words: {
    unavailable: "AI help is not enabled here.",
    signIn: "Sign in with GitHub to get AI help.",
    daily: "Daily AI help limit reached.",
    paused: "AI help is paused for today.",
  },
});

export async function handleDefine(
  request: Request,
  env: DefineEnv,
  now = Date.now(),
): Promise<Response> {
  const f = feature(env);
  const a = await admit(request, env, f, DEFINE_LIMITS.maxBodyBytes);
  if (a instanceof Response) return a;
  const checked = validateDefineRequest(a.body);
  if (!checked.ok) return fail(400, "invalid", checked.reason);
  const key = await turnKey(env);
  if (!key) return fail(503, "unavailable", f.words.unavailable);
  const session = checked.request.session ?? "";
  for (const m of checked.request.messages)
    if (m.role === "assistant" && !(await turnSigned(key, a.login, session, m)))
      return fail(
        400,
        "invalid",
        "The dialogue was changed outside the app. Start it again.",
      );

  const model = env.DEFINE_MODEL || DEFINE_DEFAULT_MODEL;
  const messages = buildDefineMessages(checked.request);
  const tools = defineToolsInput();
  let out: ReturnType<typeof readDefineOutput> | null = null;
  const run = await meteredRun(
    env,
    a,
    f,
    {
      model,
      inputs: {
        ...modelInputs(model, messages, {
          maxTokens: DEFINE_LIMITS.maxOutputTokens,
        }),
        tools,
      },
      promptTokens: estimateTokens(
        JSON.stringify(messages).length + JSON.stringify(tools).length,
      ),
      maxOutputTokens: DEFINE_LIMITS.maxOutputTokens,
      session,
      usage: (raw) => {
        out = readDefineOutput(raw);
        return { input: out.inputTokens, output: out.outputTokens };
      },
    },
    now,
  );
  if (run instanceof Response) return run;
  const o = out as ReturnType<typeof readDefineOutput> | null;
  if (!o || (!o.text && !o.toolCalls.length))
    return fail(502, "failed", "The model returned nothing.");
  const res: DefineResponse = {
    text: o.text,
    toolCalls: o.toolCalls,
    model,
    sig: await signTurn(key, a.login, session, o.text, o.toolCalls),
    ...tokensOf(o),
  };
  return json(200, res);
}
