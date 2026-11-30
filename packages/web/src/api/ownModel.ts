/**
 * A model of the user's own for the AI features (Define, Explain): any
 * OpenAI-compatible chat-completions endpoint, or Anthropic's Messages API
 * (src/api/anthropic.ts), called from this browser with the user's key
 * instead of through the site's `/api/*` endpoints. The prompts, tools and
 * reply parsing are the site's own (functions/_utils), so only the transport
 * differs; the key is kept in this browser and sent only to the endpoint it
 * belongs to.
 */
import { ref } from "vue";
import { ExplainError } from "./explain";

export interface OwnModel {
  /** Which API the endpoint speaks. */
  api: "openai" | "anthropic";
  /** Up to and including the API version, e.g. `https://api.openai.com/v1`
   *  (Anthropic's: `https://api.anthropic.com`). */
  baseUrl: string;
  /** Empty for a local server that needs none. */
  key: string;
  model: string;
}

/** Endpoints that answer requests from a web page (CORS). */
export const OWN_MODEL_PRESETS = [
  { label: "OpenAI", api: "openai", baseUrl: "https://api.openai.com/v1" },
  {
    label: "Anthropic",
    api: "anthropic",
    baseUrl: "https://api.anthropic.com",
  },
  {
    label: "OpenRouter",
    api: "openai",
    baseUrl: "https://openrouter.ai/api/v1",
  },
  {
    label: "Ollama on this computer",
    api: "openai",
    baseUrl: "http://localhost:11434/v1",
  },
] as const;

/** Who serves `m`: its preset's name, else the endpoint's host. */
export function ownModelProvider(m: OwnModel): string {
  const url = m.baseUrl.trim().replace(/\/+$/, "");
  const preset = OWN_MODEL_PRESETS.find(
    (p) => p.api === m.api && p.baseUrl === url,
  );
  if (preset) return preset.label;
  try {
    return new URL(url).host || url;
  } catch {
    return url;
  }
}

const STORAGE_KEY = "sumoOwnModel";

function load(): OwnModel | null {
  try {
    const m = JSON.parse(localStorage.getItem(STORAGE_KEY) || "null");
    return m && typeof m.baseUrl === "string" && typeof m.model === "string"
      ? {
          api: m.api === "anthropic" ? "anthropic" : "openai",
          baseUrl: m.baseUrl,
          key: String(m.key ?? ""),
          model: m.model,
        }
      : null;
  } catch {
    return null;
  }
}

/** The model in use; null for the site's. */
export const ownModel = ref<OwnModel | null>(load());

/** Use `m` from now on (null: the site's model again). */
export function setOwnModel(m: OwnModel | null) {
  ownModel.value = m;
  try {
    if (m) localStorage.setItem(STORAGE_KEY, JSON.stringify(m));
    else localStorage.removeItem(STORAGE_KEY);
  } catch {
    /* storage unavailable: kept for this page only */
  }
}

const endpoint = (m: OwnModel, path: string) =>
  `${m.baseUrl.trim().replace(/\/+$/, "")}${path}`;

async function send(
  m: OwnModel,
  path: string,
  init: RequestInit,
): Promise<unknown> {
  const headers: Record<string, string> = {
    Accept: "application/json",
    ...(init.body ? { "Content-Type": "application/json" } : {}),
    ...(m.key.trim() ? { Authorization: `Bearer ${m.key.trim()}` } : {}),
  };
  let res: Response;
  try {
    res = await fetch(endpoint(m, path), { ...init, headers });
  } catch (e) {
    if (init.signal?.aborted) throw e;
    throw new ExplainError(
      "failed",
      `Could not reach ${new URL(endpoint(m, path)).host}. Check the address; the server must also accept requests from web pages (CORS).`,
    );
  }
  if (res.ok) return res.json();
  let detail = "";
  try {
    const body = (await res.json()) as { error?: { message?: unknown } };
    if (typeof body.error?.message === "string") detail = body.error.message;
  } catch {
    /* not JSON */
  }
  if (res.status === 401 || res.status === 403)
    throw new ExplainError(
      "failed",
      `Your model's provider rejected the key${detail ? `: ${detail}` : "."}`,
    );
  if (res.status === 429) {
    const after = Number(res.headers.get("Retry-After"));
    throw new ExplainError(
      "rate_limited",
      detail || "Your model's provider is rate limiting.",
      Number.isFinite(after) && after > 0 ? after : null,
    );
  }
  throw new ExplainError(
    "failed",
    `Your model's provider answered HTTP ${res.status}${detail ? `: ${detail}` : "."}`,
  );
}

/** One chat completion: the raw reply in the OpenAI shape, read with the
 *  same parsers as the site's. Only the portable fields are sent (no token
 *  cap, temperature or reasoning effort, which providers name and limit
 *  differently). An Anthropic reply also carries `native`, which the caller
 *  hands back on the assistant message of the next request. */
export async function ownChat(
  m: OwnModel,
  body: { messages: unknown[]; tools?: unknown[] },
  signal?: AbortSignal,
): Promise<unknown> {
  if (m.api === "anthropic")
    return (await import("./anthropic")).anthropicChat(m, body, signal);
  const messages = (body.messages as { native?: unknown }[]).map(
    ({ native: _, ...rest }) => rest,
  );
  return send(m, "/chat/completions", {
    method: "POST",
    body: JSON.stringify({ model: m.model, ...body, messages }),
    signal,
  });
}

/** The model ids the endpoint lists, sorted; empty when it lists none. */
export async function ownModelIds(m: OwnModel): Promise<string[]> {
  if (m.api === "anthropic")
    return (await import("./anthropic")).anthropicModelIds(m);
  const out = (await send(m, "/models", { method: "GET" })) as {
    data?: { id?: unknown }[];
  };
  return (out.data ?? [])
    .map((d) => d.id)
    .filter((id): id is string => typeof id === "string")
    .sort();
}
