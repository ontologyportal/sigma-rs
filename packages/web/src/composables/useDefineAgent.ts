/**
 * The define-a-term dialogue's loop: each user message goes to the model
 * (`/api/define`, one turn per call) with the current draft; the tools it
 * calls run here, against the loaded knowledge base, and their results go
 * back until it asks the user something, proposes statements, or answers
 * in plain text. It may set the draft's fields itself; other statements are
 * proposals, which hold the dialogue until the user confirms, rejects or
 * corrects them -- a confirmed one joins the draft. A proposal may name terms
 * with no article yet: the user writes those articles first, or sets the
 * statement aside with the wanted terms.
 */
import { computed, onScopeDispose, ref, shallowRef } from "vue";
import { ExplainError } from "../api/explain";
import {
  DEFINE_LIMITS,
  defineTurn,
  type DefineMessage,
  type DefineToolCall,
} from "../api/define";
import { call } from "../services/sigma";
import { useAuthStore } from "../stores/auth";
import { useKBStore } from "../stores/kb";
import { useWantedStore } from "../stores/wanted";
import { symbolsOf } from "../utils/chat";
import { entriesForLanguage } from "../utils/doc";
import { errMsg } from "../utils/format";
import {
  draftKif,
  draftSummary,
  isSymbolName,
  lemmaOf,
  renameSymbol,
  senseLine,
  type GlossedSense,
  type TermDraft,
} from "../utils/termArticle";
import { readEnglish } from "./useChatReplies";

export type DefineEntry =
  | { kind: "user"; text: string }
  | { kind: "ai"; text: string }
  | { kind: "question"; text: string; choices: string[] }
  | {
      kind: "step";
      text: string;
      /** A statement the checker found problems with, and what they are:
       *  checked at the model's asking, or held back from the user. */
      kif?: string;
      problems?: string[];
    }
  | {
      kind: "proposal";
      kif: string;
      why: string;
      /** Terms it names that have no article yet. */
      missing: string[];
      /** `corrected`: the user said what to change instead; `later`: set
       *  aside until its missing terms have articles. */
      status: "pending" | "accepted" | "rejected" | "corrected" | "later";
    }
  | { kind: "error"; text: string };

/** A dialogue as the model reads it, kept to carry it on later: its id and
 *  the messages sent so far (with their signatures). */
export interface DefineConversation {
  session: string;
  messages: DefineMessage[];
  tokens?: number;
}

/** What passed between the helper and the model, in order and whole (the
 *  model's own copy drops old exchanges to fit), for auditing: what was
 *  sent as the user, each reply with the tools it called, each tool's
 *  result as the model read it, and failures. `note`s mark where a new
 *  conversation began. `at` is when, in ms since the epoch. */
export type TranscriptItem =
  | { role: "user" | "error" | "note"; content: string; at: number }
  | {
      role: "assistant";
      content: string;
      tool_calls?: DefineToolCall[];
      model: string;
      tokens?: number;
      at: number;
    }
  | {
      role: "tool";
      tool_call_id: string;
      name: string;
      content: string;
      at: number;
    };

/** Model turns per user message before the loop gives the user the floor. */
const MAX_TURNS = 8;
/** Longest tool result sent back, in characters. */
const MAX_RESULT = 2400;
const SIBLINGS = 12;
/** Statements the article's own fields write, with why they are refused as
 *  proposals. */
const FIELD_RELATIONS: Record<string, string> = {
  documentation: "set the description with update_draft instead.",
  termFormat: "set the English name with update_draft instead.",
  subclass: "set the kind and parent with update_draft instead.",
  instance: "set the kind and parent with update_draft instead.",
  externalImage: "images are added by the user.",
};

const clip = (s: string, n: number) =>
  s.length > n ? `${s.slice(0, n - 1)}…` : s;

/** A refusal from the AI endpoint, in the user's terms. */
export function defineErrorText(e: unknown): string {
  if (!(e instanceof ExplainError)) return errMsg(e);
  switch (e.code) {
    case "unauthorized":
      return "Sign in with GitHub to get AI help.";
    case "rate_limited":
      return e.retryAfter && e.retryAfter > 120
        ? "You have used today's AI help. It resets at 00:00 UTC."
        : "Too many requests right now. Try again in a minute.";
    case "paused":
      return "AI help is paused until 00:00 UTC: today's AI allowance is used up.";
    default:
      return e.message;
  }
}

export function useDefineAgent(
  draft: TermDraft,
  opts: {
    /** Where each entry is shown as well, such as the chat's log. */
    post?: (e: DefineEntry) => void;
    /** Called with the whole transcript each time it grows. */
    record?: (transcript: TranscriptItem[]) => void;
    /** Called with the conversation each time the model has read more. */
    keep?: (conversation: DefineConversation) => void;
    /** Carry on an earlier conversation, whose entries are `entries`. */
    resume?: { conversation: DefineConversation; entries: DefineEntry[] };
  } = {},
) {
  const auth = useAuthStore();
  const kb = useKBStore();
  const wanted = useWantedStore();
  const entries = ref<DefineEntry[]>(opts.resume?.entries ?? []);
  const busy = ref(false);
  /** Tokens this dialogue has taken, as the model reported them. */
  const tokens = ref(opts.resume?.conversation.tokens ?? 0);
  /** The model answering, once one has. */
  const model = ref("");
  const messages = shallowRef<DefineMessage[]>(
    opts.resume?.conversation.messages ?? [],
  );
  const rejected: string[] = entries.value.flatMap((e) =>
    e.kind === "proposal" && e.status === "rejected" ? [e.kif] : [],
  );
  const session =
    opts.resume?.conversation.session ??
    `def_${crypto.randomUUID().replace(/-/g, "")}`;
  function keep(list: DefineMessage[]) {
    messages.value = list;
    opts.keep?.({ session, messages: list, tokens: tokens.value });
  }
  let ctrl: AbortController | null = null;

  const note = (e: DefineEntry) => {
    entries.value.push(e);
    opts.post?.(e);
  };
  const transcript = shallowRef<TranscriptItem[]>([]);
  type Unstamped = TranscriptItem extends infer T
    ? T extends TranscriptItem
      ? Omit<T, "at">
      : never
    : never;
  function record(item: Unstamped) {
    transcript.value = [
      ...transcript.value,
      { ...item, at: Date.now() } as TranscriptItem,
    ];
    opts.record?.(transcript.value);
  }

  // -- tools ------------------------------------------------------------------

  async function page(symbol: string) {
    return isSymbolName(symbol)
      ? (await call("manpage", { symbol })).page
      : null;
  }

  async function searchTerms(query: string) {
    const { hits } = await call("search", {
      query,
      limit: 8,
      language: kb.uiLanguage,
    });
    note({ kind: "step", text: `Searched for “${query}”` });
    return hits.length
      ? hits
          .map(
            (h) =>
              `${h.symbol} (${h.kinds.join(", ") || "not in the KB"}): ${clip(h.text, 160)}`,
          )
          .join("\n")
      : "No terms found.";
  }

  async function wordnetLookup(words: string) {
    const items = (await call("wordnetSenses", { query: words, limit: 10 }))
      .senses.items as GlossedSense[];
    note({ kind: "step", text: `Looked up “${words}” in WordNet` });
    if (!items.length)
      return `WordNet has no “${words}”, nor anything spelled like it.`;
    const typed = words.trim().toLowerCase();
    const elsewhere = items.every(
      (s) => lemmaOf(s.label).toLowerCase() !== typed,
    );
    return [
      elsewhere
        ? `WordNet has no “${words}”; its nearest spellings:`
        : `WordNet's senses of “${words}”:`,
      ...items.map((s) => clip(senseLine(s), 240)),
    ].join("\n");
  }

  async function describeTerm(symbol: string) {
    const p = await page(symbol);
    note({ kind: "step", text: `Read the article on ${symbol}` });
    if (!p) return `There is no term ${symbol}.`;
    const doc = entriesForLanguage(
      p.documentation,
      kb.uiLanguage,
      kb.symbols.defaultLanguage,
    )[0]?.text;
    const sig = p.domains
      .filter((d) => d.type)
      .map((d) => `arg ${d.position}: ${d.type}`);
    if (p.range?.type) sig.push(`value: ${p.range.type}`);
    const facts = p.references
      .filter((r) => r.arg_pos === 1)
      .slice(0, 15)
      .map((r) => clip(r.kif.replace(/\s+/g, " "), 200));
    return [
      `${p.name}: ${p.kinds.join(", ")}`,
      `parents: ${p.parents.map((x) => `${x.relation} ${x.parent}`).join(", ") || "(none)"}`,
      doc && `documentation: ${clip(doc, 400)}`,
      sig.length ? `argument types: ${sig.join("; ")}` : "",
      facts.length ? `statements about it:\n${facts.join("\n")}` : "",
    ]
      .filter(Boolean)
      .join("\n");
  }

  async function siblingPatterns(parent: string) {
    const p = await page(parent);
    note({ kind: "step", text: `Compared other kinds of ${parent}` });
    if (!p) return `There is no term ${parent}.`;
    const children = p.children.map((c) => c.parent);
    const sample = children.slice(0, SIBLINGS);
    const pages = await Promise.all(sample.map(page));
    const seen = new Map<string, { n: number; example: string }>();
    for (const c of pages) {
      if (!c) continue;
      const heads = new Set<string>();
      for (const r of c.references) {
        if (r.arg_pos !== 1) continue;
        const head = /^\(\s*([^\s()]+)/.exec(r.kif)?.[1];
        if (!head || heads.has(head)) continue;
        heads.add(head);
        const s = seen.get(head);
        if (s) s.n++;
        else
          seen.set(head, {
            n: 1,
            example: clip(r.kif.replace(/\s+/g, " "), 160),
          });
      }
    }
    const rows = [...seen.entries()]
      .sort((a, b) => b[1].n - a[1].n)
      .slice(0, 15)
      .map(([h, s]) => `${h}: ${s.n} of ${sample.length}, e.g. ${s.example}`);
    return [
      `${parent} has ${children.length} instances and subclasses${children.length ? `, e.g. ${sample.join(", ")}` : ""}.`,
      rows.length
        ? `Relations stated about them:\n${rows.join("\n")}`
        : "Little is stated about them.",
    ].join("\n");
  }

  async function translate(english: string) {
    const t = await readEnglish(
      english,
      draftKif({ ...draft, more: "" }, kb.uiLanguage),
    );
    const failed =
      !t.available || t.error
        ? [t.error || "The translator is not loaded."]
        : t.sentences.flatMap((s) => (s.kif ? [] : [s.reason ?? "not read"]));
    note(
      failed.length
        ? {
            kind: "step",
            text: `Could not translate “${english}”`,
            problems: failed.map((r) => `error: ${r}`),
          }
        : { kind: "step", text: `Translated “${english}”` },
    );
    if (!t.available || t.error) return failed[0];
    return t.sentences
      .map((s) =>
        s.kif ? s.kif : `Could not translate “${s.text}”: ${s.reason}`,
      )
      .join("\n");
  }

  /** Problems with `kif` read together with the draft, as `severity:
   *  message`; [] when none. */
  async function problems(kif: string, errorsOnly = false) {
    const all = [draftKif(draft, kb.uiLanguage), kif]
      .filter(Boolean)
      .join("\n");
    const { assertions } = await call("validateScratch", { assertions: all });
    return assertions
      .filter((d) =>
        errorsOnly ? d.severity === "error" : d.severity !== "hint",
      )
      .map((d) => `${d.severity}: ${d.message}`)
      .slice(0, 10);
  }
  const plural = (n: number, one: string) => `${n} ${one}${n === 1 ? "" : "s"}`;

  /** The terms `kif` uses that the knowledge base lacks, the new one aside. */
  async function unknownTerms(kif: string) {
    const name = draft.name.trim();
    const out: string[] = [];
    for (const s of symbolsOf(kif, true))
      if (s !== name && isSymbolName(s) && !(await page(s))) out.push(s);
    return out;
  }

  const notInKb = (terms: string[]) =>
    `${terms.join(", ")} ${terms.length > 1 ? "are" : "is"} not in the knowledge base. Use only existing terms; leave anything else in the description.`;
  const notYet = (terms: string[]) =>
    `${terms.join(", ")} ${terms.length > 1 ? "are" : "is"} not in the knowledge base yet: proposing it lets the user define ${terms.length > 1 ? "them" : "it"} or set the statement aside for later.`;
  const headOf = (kif: string) => /^\(\s*([^\s()]+)/.exec(kif)?.[1] ?? "";
  /** Why `kif` cannot be shown for its unknown terms: a new relation. */
  const newRelation = (kif: string, unknown: string[]) =>
    unknown.includes(headOf(kif))
      ? `${headOf(kif)} is not a relation in the knowledge base. Use an existing relation.`
      : "";

  /** `kif` with a variable for each of the `unknown` terms, so it is
   *  checked as if they were defined to fit. */
  const withHoles = (kif: string, unknown: string[]) =>
    unknown.reduce((k, t, i) => renameSymbol(k, t, `?NEW${i + 1}`), kif);

  async function checkKif(kif: string) {
    const unknown = await unknownTerms(kif);
    const relation = newRelation(kif, unknown);
    const found = relation ? [] : await problems(withHoles(kif, unknown));
    const shown = relation ? [`error: ${relation}`] : found;
    note(
      shown.length
        ? {
            kind: "step",
            text: `Checked a statement: ${plural(shown.length, "problem")}`,
            kif,
            problems: shown,
          }
        : { kind: "step", text: "Checked statements" },
    );
    const all = [
      ...(unknown.length ? [relation || notYet(unknown)] : []),
      ...found,
    ];
    return all.length ? all.join("\n") : "ok";
  }

  async function updateDraft(a: Record<string, unknown>) {
    const s = (v: unknown) => (typeof v === "string" ? v.trim() : "");
    const kind = a.kind === "class" || a.kind === "individual" ? a.kind : "";
    const asked = isSymbolName(s(a.parent)) ? s(a.parent) : "";
    const missing = asked && !(await page(asked)) ? asked : "";
    const fields: [keyof TermDraft, string, string][] = [
      ["name", "name", isSymbolName(s(a.name)) ? s(a.name) : ""],
      ["kind", "kind", kind],
      ["parent", "parent", missing ? "" : asked],
      ["description", "description", s(a.description)],
      ["label", "English name", s(a.english_name)],
    ];
    const set: string[] = [];
    for (const [key, label, value] of fields)
      if (value) {
        (draft as Record<keyof TermDraft, string>)[key] = value;
        set.push(label);
      }
    if (set.length) note({ kind: "step", text: `Filled in ${set.join(", ")}` });
    return [
      set.length
        ? `Updated ${set.join(", ")}.\n${draftSummary(draft)}`
        : "Nothing was updated: no valid field given.",
      ...(missing ? [`The parent was not set: ${notInKb([missing])}`] : []),
    ].join("\n");
  }

  async function proposeStatements(a: Record<string, unknown>) {
    const list = Array.isArray(a.statements) ? a.statements : [];
    const out: string[] = [];
    for (const raw of list.slice(0, 6)) {
      const kif = typeof raw?.kif === "string" ? raw.kif.trim() : "";
      const why = typeof raw?.why === "string" ? raw.why.trim() : "";
      if (!kif) continue;
      const head = headOf(kif);
      if (FIELD_RELATIONS[head]) {
        out.push(`Not shown, ${kif}: ${FIELD_RELATIONS[head]}`);
        continue;
      }
      const known = entries.value.some(
        (e) => e.kind === "proposal" && e.kif === kif,
      );
      if (known || draft.more.split("\n").some((l) => l.trim() === kif)) {
        out.push(`Already shown: ${kif}`);
        continue;
      }
      const unknown = await unknownTerms(kif);
      const relation = newRelation(kif, unknown);
      const found = relation
        ? [`error: ${relation}`]
        : await problems(withHoles(kif, unknown), true);
      if (found.length) {
        note({
          kind: "step",
          text: "Held back a statement the checker refused",
          kif,
          problems: found,
        });
        out.push(`Not shown, ${kif}: ${found.join("; ")}`);
        continue;
      }
      note({ kind: "proposal", kif, why, missing: unknown, status: "pending" });
      out.push(
        unknown.length ? `Shown: ${kif} (${notYet(unknown)})` : `Shown: ${kif}`,
      );
    }
    return out.join("\n") || "No statements given.";
  }

  /** Verdicts given since the model last heard from the user. */
  const decided: Extract<DefineEntry, { kind: "proposal" }>[] = [];
  const proposalText = (e: { kif: string; why: string }) =>
    e.why ? `${e.kif} (${e.why})` : e.kif;
  const verdictText = (e: Extract<DefineEntry, { kind: "proposal" }>) =>
    e.status === "accepted"
      ? "yes, added"
      : e.status === "later"
        ? `set aside until ${e.missing.join(" and ")} ${e.missing.length > 1 ? "have articles" : "has an article"}`
        : "no";
  const pending = () =>
    entries.value.filter(
      (e): e is Extract<DefineEntry, { kind: "proposal" }> =>
        e.kind === "proposal" && e.status === "pending",
    );

  /** Run one tool call; true for `ask_user`, which hands the turn over. */
  async function runTool(c: DefineToolCall): Promise<[string, boolean]> {
    let a: Record<string, unknown> = {};
    try {
      a = JSON.parse(c.arguments || "{}");
    } catch {
      return ["The arguments were not valid JSON.", false];
    }
    const s = (k: string) => (typeof a[k] === "string" ? (a[k] as string) : "");
    switch (c.name) {
      case "search_terms":
        return [await searchTerms(s("query")), false];
      case "wordnet_lookup":
        return [await wordnetLookup(s("words")), false];
      case "describe_term":
        return [await describeTerm(s("symbol")), false];
      case "sibling_patterns":
        return [await siblingPatterns(s("parent")), false];
      case "translate":
        return [await translate(s("english")), false];
      case "check_kif":
        return [await checkKif(s("kif")), false];
      case "update_draft":
        return [await updateDraft(a), false];
      case "propose_statements": {
        const before = pending().length;
        const result = await proposeStatements(a);
        // Shown proposals hold the dialogue until the user answers them.
        return pending().length > before
          ? [
              `${result}\nThe user now confirms, rejects or corrects these; their answer follows.`,
              true,
            ]
          : [result, false];
      }
      case "ask_user": {
        const choices = Array.isArray(a.choices)
          ? a.choices.filter((x): x is string => typeof x === "string")
          : [];
        note({
          kind: "question",
          text: s("question"),
          choices: choices.slice(0, 5),
        });
        return ["Shown to the user; their answer follows.", true];
      }
    }
  }

  // -- loop -------------------------------------------------------------------

  /** Drop the oldest exchanges (after the first message) to fit the limit. */
  function fit(list: DefineMessage[]): DefineMessage[] {
    const out = [...list];
    while (out.length > DEFINE_LIMITS.maxMessages - 10) {
      const next = out.findIndex((m, i) => i > 1 && m.role === "user");
      if (next < 0) break;
      out.splice(1, next - 1);
    }
    return out;
  }

  async function send(text: string) {
    const said = text.trim();
    if (!said || busy.value) return;
    note({ kind: "user", text: said });
    // Words typed while statements wait for a verdict are about them.
    const open = pending();
    for (const e of open) e.status = "corrected";
    const given = decided.splice(0);
    const about = open.length
      ? [
          "About what you proposed:",
          ...given.map((e) => `${proposalText(e)}: ${verdictText(e)}`),
          ...open.map(proposalText),
          "My answer: ",
        ].join("\n")
      : "";
    const content = clip(
      `${about}${said}\n\n${draftSummary(draft, rejected)}`,
      DEFINE_LIMITS.maxUserChars,
    );
    record({ role: "user", content });
    let list = fit([...messages.value, { role: "user", content }]);
    const start = list.length;
    const mine = new AbortController();
    ctrl = mine;
    busy.value = true;
    try {
      for (let turn = 0; turn < MAX_TURNS; turn++) {
        const res = await defineTurn(
          { messages: list, session },
          auth.token,
          mine.signal,
        );
        tokens.value += res.tokens ?? 0;
        model.value = res.model;
        if (res.text) note({ kind: "ai", text: res.text });
        record({
          role: "assistant",
          content: res.text,
          ...(res.toolCalls.length ? { tool_calls: res.toolCalls } : {}),
          model: res.model,
          ...(res.tokens ? { tokens: res.tokens } : {}),
        });
        list = [
          ...list,
          {
            role: "assistant",
            content: res.text,
            ...(res.toolCalls.length ? { tool_calls: res.toolCalls } : {}),
            ...(res.sig ? { sig: res.sig } : {}),
            ...(res.native ? { native: res.native } : {}),
          },
        ];
        if (!res.toolCalls.length) break;
        let asked = false;
        for (const c of res.toolCalls) {
          let result: string;
          try {
            const [r, ask] = await runTool(c);
            result = r;
            asked ||= ask;
          } catch (e) {
            result = `The tool failed: ${errMsg(e)}`;
          }
          const read = clip(result, MAX_RESULT);
          record({
            role: "tool",
            tool_call_id: c.id,
            name: c.name,
            content: read,
          });
          list.push({ role: "tool", tool_call_id: c.id, content: read });
        }
        keep(list);
        if (asked) break;
        if (turn === MAX_TURNS - 2) {
          const enough =
            "(That is enough looking up for now: ask me your next question with ask_user.)";
          record({ role: "user", content: enough });
          list.push({ role: "user", content: enough });
        }
      }
      if (
        !list.some(
          (m, i) =>
            i >= start &&
            m.role === "assistant" &&
            m.tool_calls?.some((c) => c.name === "ask_user"),
        ) &&
        !pending().length &&
        !entries.value.slice(-1).some((e) => e.kind === "ai")
      ) {
        const stopped =
          "The helper stopped without a question. Say how to go on.";
        record({ role: "error", content: stopped });
        note({ kind: "error", text: stopped });
      }
      keep(list);
    } catch (e) {
      if (!mine.signal.aborted) {
        record({ role: "error", content: errMsg(e) });
        note({ kind: "error", text: defineErrorText(e) });
      }
    } finally {
      if (ctrl === mine) {
        ctrl = null;
        busy.value = false;
      }
    }
  }

  /** Accept or reject a proposal, or set it aside until its missing terms
   *  have articles; accepting adds it to the draft. Once every waiting
   *  proposal has a verdict, the verdicts go to the model and the dialogue
   *  goes on. */
  function decide(
    e: Extract<DefineEntry, { kind: "proposal" }>,
    verdict: "accepted" | "rejected" | "later",
  ) {
    if (verdict === "accepted" && e.missing.length) return;
    e.status = verdict;
    if (verdict === "rejected") rejected.push(e.kif);
    else if (verdict === "later")
      wanted.setAside({ kif: e.kif, missing: e.missing, for: draft.name });
    else if (!draft.more.split("\n").some((l) => l.trim() === e.kif))
      draft.more = [draft.more.trim(), e.kif].filter(Boolean).join("\n");
    decided.push(e);
    if (pending().length || busy.value) return;
    const verdicts = decided.splice(0);
    const only = verdicts[0];
    void send(
      verdicts.length === 1 && verdict !== "later"
        ? `${verdict === "accepted" ? "Yes" : "No"}, “${only.why || only.kif}” is ${verdict === "accepted" ? "" : "not "}right.`
        : verdicts
            .map((v) => `“${v.why || v.kif}”: ${verdictText(v)}`)
            .join("\n"),
    );
  }

  /** `term`, missing from proposal `e`, now has an article, saved as
   *  `saved`; with nothing left missing, the proposal is accepted. */
  function defined(
    e: Extract<DefineEntry, { kind: "proposal" }>,
    term: string,
    saved: string,
  ) {
    if (saved !== term) e.kif = renameSymbol(e.kif, term, saved);
    e.missing = e.missing.filter((t) => t !== term);
    if (!e.missing.length && e.status === "pending") decide(e, "accepted");
  }

  function cancel() {
    ctrl?.abort();
    ctrl = null;
    busy.value = false;
  }
  onScopeDispose(cancel);

  /** The newest question's index; only its choices can still be picked. */
  const lastQuestion = computed(() =>
    entries.value.map((e) => e.kind).lastIndexOf("question"),
  );
  /** The answers offered to the question waiting on the user; none when it
   *  is open-ended or already answered. */
  const offered = computed(() => {
    const i = lastQuestion.value;
    const q = entries.value[i];
    if (busy.value || q?.kind !== "question") return [];
    return entries.value.slice(i + 1).some((e) => e.kind === "user")
      ? []
      : q.choices;
  });
  /** Proposed statements wait for the user's verdict, which holds the
   *  dialogue as a question does. */
  const awaiting = computed(() => !busy.value && pending().length > 0);

  return {
    entries,
    busy,
    tokens,
    model,
    transcript,
    lastQuestion,
    offered,
    awaiting,
    send,
    decide,
    defined,
    cancel,
  };
}
