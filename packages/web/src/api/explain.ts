/**
 * Client for `/api/explain` (functions/api/explain.ts): an English
 * explanation of one proof from the deployment's model. Request building and
 * validation come from the same module the server validates with, so a
 * request the client sends is one the server accepts, and the client can
 * tell in advance when a proof is too large to explain.
 */

import type {
  ExplainAvailability,
  ExplainErrorBody,
  ExplainErrorCode,
  ExplainRequest,
  ExplainResponse,
} from "../../functions/_utils/explain";
import { reactive } from "vue";
import {
  buildMessages,
  readModelOutput,
  tokensOf,
} from "../../functions/_utils/explain";
import { NATIVE_ENGINE } from "../constants";
import { ownChat, ownModel } from "./ownModel";
import { siteFetch } from "../services/native";

export {
  LIMITS as EXPLAIN_LIMITS,
  canonicalJson,
  toExplainRequest,
  validateExplainRequest,
} from "../../functions/_utils/explain";
export type {
  ExplainKind,
  ExplainRequest,
  ExplainResponse,
} from "../../functions/_utils/explain";

export class ExplainError extends Error {
  code: ExplainErrorCode;
  /** Seconds until a retry can succeed, for `rate_limited`. */
  retryAfter: number | null;
  constructor(
    code: ExplainErrorCode,
    message: string,
    retryAfter: number | null = null,
  ) {
    super(message);
    this.name = "ExplainError";
    this.code = code;
    this.retryAfter = retryAfter;
  }
}

/** This page's AI use, for the "chatting with" line under each AI input: the
 *  model that last answered and the tokens spent since the page loaded. */
export const aiSession = reactive({ model: "", tokens: 0 });

/** Count one reply's tokens and remember the model that gave it. */
export function noteAiUse(model: string, tokens = 0) {
  aiSession.model = model;
  aiSession.tokens += tokens;
}

/** A model id as people say it: path prefixes dropped, and Claude ids
 *  spelled out (`claude-opus-5-5` is "Claude Opus 5.5"). */
export function modelLabel(id: string): string {
  const bare = id.trim().split("/").pop() ?? "";
  const claude = /^claude-([a-z]+)-(\d+)(?:-(\d))?$/.exec(bare);
  if (!claude) return bare;
  const [, family, major, minor] = claude;
  return `Claude ${family[0].toUpperCase()}${family.slice(1)} ${major}${minor ? `.${minor}` : ""}`;
}

const FALLBACK_CODE: Record<number, ExplainErrorCode> = {
  400: "invalid",
  401: "unauthorized",
  403: "forbidden",
  429: "rate_limited",
  503: "unavailable",
};

const availability = new Map<string, Promise<boolean>>();

/** Whether this deployment serves the AI endpoint `path`, asked once per
 *  page. False when the API is not deployed (plain `vite` dev answers with
 *  the SPA's HTML) or the model binding is missing. */
export function aiAvailable(path: string): Promise<boolean> {
  let known = availability.get(path);
  if (!known) {
    known = (
      NATIVE_ENGINE
        ? siteFetch(path)
        : fetch(path, { headers: { Accept: "application/json" } })
    )
      .then(async (res) => {
        if (!res.ok) return false;
        const body = (await res.json()) as ExplainAvailability;
        return body.enabled === true;
      })
      .catch(() => false);
    availability.set(path, known);
  }
  return known;
}

/** Whether this deployment can explain proofs. */
export const explainAvailable = () => aiAvailable("/api/explain");

/** POST `body` to the AI endpoint `path`. The session cookie goes along on
 *  its own; `token` (a personal access token sign-in has no session) is sent
 *  as a bearer token. Throws `ExplainError`. */
export async function postAi<T>(
  path: string,
  body: unknown,
  token: string | null,
  signal?: AbortSignal,
): Promise<T> {
  const headers: Record<string, string> = {
    "Content-Type": "application/json",
    Accept: "application/json",
  };
  if (token) headers.Authorization = `Bearer ${token}`;
  let res: Response;
  try {
    res = NATIVE_ENGINE
      ? await siteFetch(path, { body: JSON.stringify(body), token })
      : await fetch(path, {
          method: "POST",
          headers,
          body: JSON.stringify(body),
          signal,
        });
  } catch (e) {
    if (signal?.aborted) throw e;
    throw new ExplainError("failed", "Could not reach the AI service.");
  }
  if (res.ok) return (await res.json()) as T;
  let err: Partial<ExplainErrorBody> = {};
  try {
    err = (await res.json()) as ExplainErrorBody;
  } catch {
    /* not JSON: fall back to the status */
  }
  const code = err.error ?? FALLBACK_CODE[res.status] ?? "failed";
  if (code === "unavailable") availability.set(path, Promise.resolve(false));
  const header = Number(res.headers.get("Retry-After"));
  const retryAfter =
    err.retryAfter ?? (Number.isFinite(header) && header > 0 ? header : null);
  throw new ExplainError(
    code,
    err.message || `The request failed (HTTP ${res.status}).`,
    retryAfter,
  );
}

/** Explain `req` with the site's model, or the user's own with the same
 *  prompt. Throws `ExplainError`. */
export async function explainProof(
  req: ExplainRequest,
  token: string | null,
  signal?: AbortSignal,
): Promise<ExplainResponse> {
  const own = ownModel.value;
  let res: ExplainResponse;
  if (!own) res = await postAi("/api/explain", req, token, signal);
  else {
    const out = readModelOutput(
      await ownChat(own, { messages: buildMessages(req) }, signal),
    );
    if (!out.text)
      throw new ExplainError("failed", "The model returned nothing.");
    res = {
      explanation: out.text,
      cached: false,
      model: own.model,
      ...tokensOf(out),
    };
  }
  noteAiUse(res.model, res.tokens);
  return res;
}
