/**
 * A model of the user's own on Anthropic's Messages API, behind the OpenAI
 * chat shape the AI features build (functions/_utils) and read: requests are
 * converted to Messages and replies back to `choices`, so the prompts, tools
 * and parsers stay the site's. A reply also carries Claude's own content
 * blocks as `native`; a dialogue sends them back on the assistant turn
 * unchanged, since Claude's thinking blocks are only valid verbatim.
 *
 * Loaded on demand (src/api/ownModel.ts), keeping the SDK out of the main
 * bundle.
 */
import Anthropic from "@anthropic-ai/sdk";
import { ExplainError } from "./explain";
import type { OwnModel } from "./ownModel";

type MessageParam = Anthropic.Beta.BetaMessageParam;
type Block = Anthropic.Beta.BetaContentBlockParam;
type Tool = Anthropic.Beta.BetaTool;

/** A chat message in the OpenAI shape, as buildMessages and
 *  buildDefineMessages write them. */
interface ChatMessage {
  role: string;
  content?: unknown;
  tool_calls?: {
    id: string;
    function: { name: string; arguments: string };
  }[];
  tool_call_id?: string;
  /** Claude's content blocks for this assistant turn, as it returned them. */
  native?: unknown[];
}

interface ChatTool {
  function: { name: string; description?: string; parameters?: unknown };
}

const MAX_TOKENS = 16000;

const parseArgs = (text: string): Record<string, unknown> => {
  try {
    const v = JSON.parse(text || "{}");
    return v && typeof v === "object" && !Array.isArray(v) ? v : {};
  } catch {
    return {};
  }
};

/** The Messages request for an OpenAI-shaped chat: system messages lifted
 *  out, tool results folded into the next user turn, and each assistant turn
 *  replayed from its `native` blocks when it has them. */
export function toAnthropic(body: { messages: unknown[]; tools?: unknown[] }): {
  system: string;
  messages: MessageParam[];
  tools?: Tool[];
} {
  const system: string[] = [];
  const messages: MessageParam[] = [];
  const userBlocks = (): Block[] => {
    const last = messages.at(-1);
    if (last?.role === "user" && Array.isArray(last.content))
      return last.content;
    const content: Block[] = [];
    messages.push({ role: "user", content });
    return content;
  };
  for (const raw of body.messages as ChatMessage[]) {
    const text = typeof raw.content === "string" ? raw.content : "";
    if (raw.role === "system") {
      if (text) system.push(text);
    } else if (raw.role === "tool") {
      userBlocks().push({
        type: "tool_result",
        tool_use_id: raw.tool_call_id ?? "",
        content: text,
      });
    } else if (raw.role === "assistant") {
      const answered = new Set((raw.tool_calls ?? []).map((c) => c.id));
      const content: Block[] = raw.native?.length
        ? // A call the parser dropped (an unknown tool) gets no result.
          (raw.native as Block[]).filter(
            (b) => b.type !== "tool_use" || answered.has(b.id),
          )
        : [
            ...(text ? [{ type: "text" as const, text }] : []),
            ...(raw.tool_calls ?? []).map((c) => ({
              type: "tool_use" as const,
              id: c.id,
              name: c.function.name,
              input: parseArgs(c.function.arguments),
            })),
          ];
      if (content.length) messages.push({ role: "assistant", content });
    } else if (text) {
      userBlocks().push({ type: "text", text });
    }
  }
  const tools = (body.tools as ChatTool[] | undefined)?.map((t) => ({
    name: t.function.name,
    description: t.function.description,
    input_schema: (t.function.parameters ?? {
      type: "object",
    }) as Tool["input_schema"],
  }));
  return { system: system.join("\n\n"), messages, tools };
}

/** A Messages reply in the OpenAI shape, plus its blocks as `native`. */
export function fromAnthropic(msg: Anthropic.Beta.BetaMessage) {
  if (msg.stop_reason === "refusal")
    throw new ExplainError("failed", "Claude declined to answer this.");
  let text = "";
  const tool_calls = [];
  for (const b of msg.content) {
    if (b.type === "text") text += b.text;
    else if (b.type === "tool_use")
      tool_calls.push({
        id: b.id,
        type: "function",
        function: { name: b.name, arguments: JSON.stringify(b.input ?? {}) },
      });
  }
  return {
    choices: [
      {
        message: {
          content: text,
          ...(tool_calls.length ? { tool_calls } : {}),
        },
      },
    ],
    usage: {
      prompt_tokens: msg.usage.input_tokens,
      completion_tokens: msg.usage.output_tokens,
    },
    native: msg.content as unknown[],
  };
}

/** The history without thinking blocks: the documented one-time recovery
 *  when the API refuses their signatures, as after the dialogue dropped
 *  its oldest turns to fit. */
const withoutThinking = (messages: MessageParam[]): MessageParam[] =>
  messages.map((m) =>
    m.role === "assistant" && Array.isArray(m.content)
      ? {
          ...m,
          content: m.content.filter(
            (b) => b.type !== "thinking" && b.type !== "redacted_thinking",
          ),
        }
      : m,
  );

function client(m: OwnModel) {
  return new Anthropic({
    apiKey: m.key.trim(),
    baseURL: m.baseUrl.trim().replace(/\/+$/, "").replace(/\/v1$/, ""),
    // The key is the user's own, typed into this page for this page.
    dangerouslyAllowBrowser: true,
  });
}

/** The provider's own message, without the SDK's status and body dump. */
const detail = (e: InstanceType<typeof Anthropic.APIError>) => {
  const body = e.error as { error?: { message?: unknown } } | undefined;
  return typeof body?.error?.message === "string"
    ? body.error.message
    : e.message;
};

/** The SDK's error as the AI features' `ExplainError`. */
function explained(e: unknown, m: OwnModel): unknown {
  if (e instanceof Anthropic.APIUserAbortError) return e;
  if (
    e instanceof Anthropic.AuthenticationError ||
    e instanceof Anthropic.PermissionDeniedError
  )
    return new ExplainError(
      "failed",
      `Your model's provider rejected the key: ${detail(e)}`,
    );
  if (e instanceof Anthropic.RateLimitError) {
    const after = Number(e.headers?.get("retry-after"));
    return new ExplainError(
      "rate_limited",
      detail(e),
      Number.isFinite(after) && after > 0 ? after : null,
    );
  }
  if (e instanceof Anthropic.APIConnectionError) {
    let host = m.baseUrl;
    try {
      host = new URL(m.baseUrl.trim()).host;
    } catch {
      /* shown as typed */
    }
    return new ExplainError("failed", `Could not reach ${host}.`);
  }
  if (e instanceof Anthropic.APIError)
    return new ExplainError(
      "failed",
      `Your model's provider answered HTTP ${e.status}: ${detail(e)}`,
    );
  return e;
}

/** One chat completion on Claude, in and out in the OpenAI shape. */
export async function anthropicChat(
  m: OwnModel,
  body: { messages: unknown[]; tools?: unknown[] },
  signal?: AbortSignal,
) {
  const { system, messages, tools } = toAnthropic(body);
  const api = client(m);
  const create = (history: MessageParam[]) =>
    api.beta.messages.create(
      {
        model: m.model.trim(),
        max_tokens: MAX_TOKENS,
        ...(system ? { system } : {}),
        messages: history,
        ...(tools?.length ? { tools } : {}),
        cache_control: { type: "ephemeral" },
        // On a policy decline, the model's server-defined substitute answers;
        // a model without one runs alone.
        betas: ["server-side-fallback-2026-07-01"],
        fallbacks: "default",
      },
      { signal },
    );
  try {
    try {
      return fromAnthropic(await create(messages));
    } catch (e) {
      if (
        !(e instanceof Anthropic.BadRequestError) ||
        !/thinking|signature/i.test(e.message)
      )
        throw e;
      return fromAnthropic(await create(withoutThinking(messages)));
    }
  } catch (e) {
    throw explained(e, m);
  }
}

/** The model ids the account can use, sorted. */
export async function anthropicModelIds(m: OwnModel): Promise<string[]> {
  const ids: string[] = [];
  try {
    for await (const model of client(m).models.list()) ids.push(model.id);
  } catch (e) {
    throw explained(e, m);
  }
  return ids.sort();
}
