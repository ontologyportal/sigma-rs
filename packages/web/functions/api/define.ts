// GET  /api/define -- whether AI help is available on this deployment.
// POST /api/define -- one model turn of the define-a-term dialogue; see
// _utils/define-handler.ts.

import type { ExplainAvailability } from "../_utils/explain";
import { explainEnabled } from "../_utils/explain-handler";
import { handleDefine, type DefineEnv } from "../_utils/define-handler";

export const onRequestGet: PagesFunction<DefineEnv> = async (context) => {
  const body: ExplainAvailability = { enabled: explainEnabled(context.env) };
  return new Response(JSON.stringify(body), {
    headers: {
      "Content-Type": "application/json",
      "Cache-Control": "no-store",
    },
  });
};

export const onRequestPost: PagesFunction<DefineEnv> = (context) =>
  handleDefine(context.request, context.env);
