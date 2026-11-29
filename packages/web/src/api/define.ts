/**
 * Client for `/api/define` (functions/api/define.ts): one model turn of the
 * define-a-term dialogue. Gated and metered like `/api/explain`, whose
 * client this shares.
 */

import {
  buildDefineMessages,
  defineToolsInput,
  readDefineOutput,
  type DefineRequest,
  type DefineResponse,
} from "../../functions/_utils/define";
import { aiAvailable, noteAiUse, postAi } from "./explain";
import { tokensOf } from "../../functions/_utils/explain";
import { ownChat, ownModel } from "./ownModel";

export { DEFINE_LIMITS } from "../../functions/_utils/define";
export type {
  DefineMessage,
  DefineToolCall,
  DefineToolName,
} from "../../functions/_utils/define";

/** Whether this deployment offers AI help defining terms. */
export const defineAvailable = () => aiAvailable("/api/define");

/** One model turn: the site's model, or the user's own with the same prompt
 *  and tools. Throws `ExplainError`. */
export async function defineTurn(
  req: DefineRequest,
  token: string | null,
  signal?: AbortSignal,
): Promise<DefineResponse> {
  const own = ownModel.value;
  if (!own) {
    const res = await postAi<DefineResponse>("/api/define", req, token, signal);
    noteAiUse(res.model, res.tokens);
    return res;
  }
  const raw = await ownChat(
    own,
    { messages: buildDefineMessages(req), tools: defineToolsInput() },
    signal,
  );
  const out = readDefineOutput(raw);
  const native = (raw as { native?: unknown[] }).native;
  const res: DefineResponse = {
    text: out.text,
    toolCalls: out.toolCalls,
    model: own.model,
    ...tokensOf(out),
    ...(native ? { native } : {}),
  };
  noteAiUse(res.model, res.tokens);
  return res;
}
