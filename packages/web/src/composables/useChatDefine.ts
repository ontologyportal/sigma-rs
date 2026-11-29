/**
 * Defining terms in the chat. Each definition is a `define` message holding
 * its article's draft; the newest open one is the one being defined, and
 * what the user says goes to it (see ChatTab). A definition started for a
 * term another one's statements miss pauses that one until it is created or
 * stopped, then hands the name back. The AI helper, asked for with one tap,
 * runs per definition and posts its entries as chat messages.
 */
import {
  computed,
  effectScope,
  ref,
  shallowReactive,
  watch,
  type EffectScope,
  type InjectionKey,
} from "vue";
import type { CeltChoice } from "sigmakee/sdk";
import { modelLabel } from "../api/explain";
import { ownModel } from "../api/ownModel";
import { useChatStore, type ChatMessage } from "../stores/chat";
import { useKBStore } from "../stores/kb";
import {
  draftKif,
  lemmaOf,
  statementsOf,
  renameSymbol,
  termName,
  wordsOf,
} from "../utils/termArticle";
import { readEnglish } from "./useChatReplies";
import { useDefineAgent, type DefineEntry } from "./useDefineAgent";

export type DefineMessage = Extract<ChatMessage, { kind: "define" }>;
export type DraftedMessage = Extract<ChatMessage, { kind: "drafted" }>;
type Agent = ReturnType<typeof useDefineAgent>;

/** Start defining `words` wherever the reply that offers it is shown: in
 *  the chat, or the encyclopedia's new-article page. `sentence` is what
 *  they were said in. */
export const DEFINE_TERM: InjectionKey<
  (words: string, sentence?: string) => void
> = Symbol("defineTerm");

/** The AI helpers running, by definition id. */
const agents = shallowReactive(
  new Map<string, { agent: Agent; scope: EffectScope }>(),
);
/** Who waits for a definition started for a missing term. */
const waiters = new Map<string, (saved: string | null) => void>();
/** Each open card's Create, by definition id. */
const creators = new Map<string, () => Promise<void>>();
/** Read a sentence again, as if the user said it (ChatTab's `say`). */
let reread: ((text: string) => unknown) | null = null;
/** The user answers the AI helper in their own words. */
const ownWords = ref(false);

/** The English language the draft's labels are written in. */
const labelLanguage = (ui: string) =>
  ui.startsWith("English") ? ui : "EnglishLanguage";

export function useChatDefine(owner?: { reread: (text: string) => unknown }) {
  const chat = useChatStore();
  const kb = useKBStore();

  const all = () =>
    chat.chats.flatMap((c) =>
      c.messages.filter((m): m is DefineMessage => m.kind === "define"),
    );
  const byId = (id: string) => all().find((d) => d.id === id) ?? null;

  /** The definition being written: the newest open one in this chat. */
  const active = computed(() => {
    const messages = chat.active.messages;
    for (let i = messages.length - 1; i >= 0; i--) {
      const m = messages[i];
      if (m.kind === "define" && m.status === "open") return m;
    }
    return null;
  });

  /** The definitions from the outermost paused one to the active one. */
  const stack = computed(() => {
    const out: { id: string; name: string }[] = [];
    for (let d = active.value; d; d = d.parent ? byId(d.parent) : null)
      out.unshift({ id: d.id, name: d.draft.name });
    return out;
  });

  const agentFor = (id: string) => agents.get(id)?.agent;
  /** Definition `id`'s AI transcript; [] before its helper first ran. */
  const transcriptOf = (id: string) => byId(id)?.transcript ?? [];
  /** The active definition's AI helper, when it has one. */
  const activeAgent = computed(() =>
    active.value ? agentFor(active.value.id) : undefined,
  );

  /** The article so far, without its further statements, as the context
   *  a sentence about the term is read in. */
  const articleOf = (d: DefineMessage) =>
    draftKif({ ...d.draft, more: "" }, labelLanguage(kb.uiLanguage));

  function start(
    words: string,
    opts: { parent?: string; term?: string; sentence?: string } = {},
  ): string {
    const name = termName(words);
    const parent = opts.parent ? byId(opts.parent) : null;
    chat.post({
      kind: "note",
      text: parent
        ? `${parent.draft.name} paused · defining ${name}`
        : `Defining ${name}`,
      rule: true,
    });
    return chat.post({
      kind: "define",
      status: "open",
      draft: {
        name,
        kind: "class",
        parent: "",
        description: "",
        label: words.trim(),
        image: "",
        more: "",
      },
      ...(opts.parent ? { parent: opts.parent } : {}),
      ...(opts.term ? { term: opts.term } : {}),
      ...(opts.sentence ? { sentence: opts.sentence } : {}),
    });
  }

  /** Write the article on `term`, missing from `from`'s statements, now:
   *  resolves to the name it was saved under, or null when stopped. */
  function defineNow(from: string, term: string): Promise<string | null> {
    const id = start(wordsOf(term), { parent: from, term });
    return new Promise((resolve) => waiters.set(id, resolve));
  }

  function end(id: string, saved: string | null) {
    const d = byId(id);
    if (!d) return;
    d.status = saved ? "created" : "stopped";
    agents.get(id)?.scope.stop();
    agents.delete(id);
    disconnect(d);
    if (saved) chat.post({ kind: "term", symbol: saved });
    else
      chat.post({
        kind: "note",
        text: `Stopped defining ${d.draft.name}`,
        rule: true,
      });
    const parent = d.parent ? byId(d.parent) : null;
    if (parent?.status === "open") {
      if (saved && d.term && saved !== d.term)
        parent.draft.more = renameSymbol(parent.draft.more, d.term, saved);
      chat.post({
        kind: "note",
        text: `Back to ${parent.draft.name}`,
        rule: true,
      });
    }
    waiters.get(id)?.(saved);
    waiters.delete(id);
    chat.persist();
    if (saved && d.sentence) void reread?.(d.sentence);
  }

  /** The card's article was saved as `name`. */
  const created = (id: string, name: string) => end(id, name);
  /** Stop defining, keeping the draft to resume. */
  const stop = (id: string) => end(id, null);

  function resume(id: string) {
    const d = byId(id);
    if (!d || d.status !== "stopped") return;
    d.status = "open";
    chat.post({ kind: "note", text: `Defining ${d.draft.name}`, rule: true });
  }

  /** Save the active definition's article, as its card's Create does. */
  async function create() {
    const d = active.value;
    if (d) await creators.get(d.id)?.();
  }
  function registerCreate(id: string, save: () => Promise<void>) {
    creators.set(id, save);
    return () => creators.delete(id);
  }

  /** The model the AI helper talks through, as the chat names it. */
  const helperName = () => {
    const model = ownModel.value?.model;
    return model ? modelLabel(model) : "SigmaKEE's AI";
  };

  /** Say in the chat that definition `d`'s helper no longer answers, once:
   *  as it ends, or, closed with the app, when the chat is next open. */
  function disconnect(d: DefineMessage) {
    if (!d.connected) return;
    d.connected = false;
    const text = `Disconnected from ${helperName()}`;
    d.transcript = [
      ...(d.transcript ?? []),
      { role: "note", content: text, at: Date.now() },
    ];
    chat.post({ kind: "note", text, rule: true, transcript: d.id });
  }

  /** Start the AI helper on definition `id`; its entries join the chat. */
  function startAi(id: string) {
    const d = byId(id);
    if (!d || agents.has(id)) return;
    const text = `Now chatting with ${helperName()} about ${d.draft.name}`;
    const earlier = [
      ...(d.transcript ?? []),
      { role: "note" as const, content: text, at: Date.now() },
    ];
    d.transcript = earlier;
    const scope = effectScope(true);
    const agent = scope.run(() =>
      useDefineAgent(d.draft, {
        post: (entry) => chat.post({ kind: "defineAi", define: id, entry }),
        record: (items) => (d.transcript = [...earlier, ...items]),
        keep: (conversation) => (d.ai = conversation),
      }),
    );
    if (!agent) return;
    agents.set(id, { agent, scope });
    d.connected = true;
    chat.post({ kind: "note", text, rule: true, transcript: id });
    void agent.send(`Help me define ${d.draft.name}.`);
  }

  /** Carry on definition `id`'s AI conversation where it was left, as
   *  after a restart: its entries in the chat answer to it again, and what
   *  the user says next goes to it. No model is asked until then. */
  function continueAi(id: string) {
    const d = byId(id);
    if (!d?.ai || agents.has(id)) return;
    const entries: DefineEntry[] = chat.chats.flatMap((c) =>
      c.messages.flatMap((m) =>
        m.kind === "defineAi" && m.define === id ? [m.entry] : [],
      ),
    );
    const base = d.transcript ?? [];
    const resumed = {
      role: "note" as const,
      content: `Reconnected to ${helperName()}`,
      at: Date.now(),
    };
    const scope = effectScope(true);
    const agent = scope.run(() =>
      useDefineAgent(d.draft, {
        post: (entry) => chat.post({ kind: "defineAi", define: id, entry }),
        record: (items) => (d.transcript = [...base, resumed, ...items]),
        keep: (conversation) => (d.ai = conversation),
        resume: { conversation: d.ai!, entries },
      }),
    );
    if (!agent) return;
    agents.set(id, { agent, scope });
    d.connected = true;
    chat.post({
      kind: "note",
      text: `Reconnected to ${helperName()}`,
      rule: true,
      transcript: id,
    });
  }

  /** Read `m`'s sentence again with `word` meaning `term`: the choice
   *  joins the chat's context as an English label, so the rest of the
   *  chat reads the word that way too. False when it cannot be read so. */
  async function rechoose(
    m: DraftedMessage,
    choice: CeltChoice,
    term: string,
  ): Promise<boolean> {
    const d = byId(m.define);
    if (!d) return false;
    const word = (lemmaOf(choice.sense) || choice.word).toLowerCase();
    const label = (k: string) =>
      k.startsWith("(termFormat ") && k.endsWith(` "${word}")`);
    const earlier = chat.active.context.filter(label);
    for (const k of earlier) chat.untell(k);
    const pin = `(termFormat ${labelLanguage(kb.uiLanguage)} ${term} "${word}")`;
    chat.tell(pin);
    const t = await readEnglish(
      m.text,
      [...chat.active.context, articleOf(d)].join("\n"),
    );
    const s = t.sentences[0];
    if (!t.available || t.error || !s?.kif || t.sentences.length !== 1) {
      chat.untell(pin);
      for (const k of earlier) chat.tell(k);
      return false;
    }
    d.draft.more = statementsOf(d.draft.more)
      .map((k) => (k === m.kif ? s.kif! : k))
      .join("\n");
    chat.update(m.id, { kif: s.kif, choices: s.choices });
    return true;
  }

  if (owner) {
    reread = owner.reread;
    // A helper the app closed on, in the chat now open.
    watch(
      active,
      (d) => {
        if (d && !agents.has(d.id)) disconnect(d);
      },
      { immediate: true },
    );
    // Drafts and the helper's verdicts change in place: keep them.
    let pending: ReturnType<typeof setTimeout> | undefined;
    watch(
      () => chat.active.messages,
      () => {
        clearTimeout(pending);
        pending = setTimeout(() => chat.persist(), 400);
      },
      { deep: true },
    );
  }

  return {
    active,
    stack,
    activeAgent,
    agentFor,
    transcriptOf,
    ownWords,
    articleOf,
    start,
    defineNow,
    created,
    stop,
    resume,
    create,
    registerCreate,
    startAi,
    continueAi,
    rechoose,
  };
}
