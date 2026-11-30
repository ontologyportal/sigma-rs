/**
 * Replying to what the user says, as the chat does: a term is looked up, a
 * formula or English statement is told to the active chat, a question is
 * proved against what it was told, and the slash commands open their tabs.
 * Shared by the chat layout's conversation and the encyclopedia layout's
 * search bar, which keep their exchanges in the same chats.
 */
import type {
  CeltChoice,
  CeltOptions,
  CeltSentence,
  CeltTranslation,
} from "sigmakee/sdk";
import { CELT_OPTIONS_KEY } from "../constants";
import { navigate } from "../router";
import { call } from "../services/sigma";
import { useChatStore, type NewMessage } from "../stores/chat";
import { useKBStore } from "../stores/kb";
import {
  CHAT_COMMANDS,
  definitionSite,
  parseChatInput,
  type ChatCommand,
} from "../utils/chat";
import { errMsg } from "../utils/format";
import { statementsOf, type TermDraft } from "../utils/termArticle";

/** A definition being written in the chat, which statements go to. */
export interface Drafting {
  id: string;
  draft: TermDraft;
  /** Its article so far, as the context its sentences are read in. */
  article: string;
  /** Everything it would save, which its questions are proved with. */
  all: string;
}

/** The words a refused sentence has no term for, when that is why. */
function unknownWords(s: CeltSentence): string | null {
  if (s.code !== "unknown-name" && s.code !== "unknown-word") return null;
  return /"([^"]+)"/.exec(s.reason ?? "")?.[1] ?? null;
}

/** Translate English with the Translate tab's translator and saved options;
 *  `context` (KIF) is read with the KB, so its terms, classes and English
 *  labels count. */
export async function readEnglish(
  text: string,
  context = "",
): Promise<CeltTranslation> {
  let options: CeltOptions = {};
  try {
    options = JSON.parse(localStorage.getItem(CELT_OPTIONS_KEY) || "{}");
  } catch {
    /* storage unavailable or corrupt: the defaults */
  }
  return (await call("translateCelt", { text, options, context })).translation;
}

export function useChatReplies(
  opts: {
    onPropose?: () => void;
    /** Open the new-article form for `words`; awaited, so a navigation it
     *  starts has landed when `say` returns. True when it says so itself. */
    onDefine?: (words: string) => unknown;
    /** The definition statements go to instead of the chat's context. */
    drafting?: () => Drafting | null;
  } = {},
) {
  const chat = useChatStore();
  const kb = useKBStore();

  const note = (text: string, extra: Partial<NewMessage> = {}) =>
    chat.post({ kind: "note", text, ...extra } as NewMessage);

  /** Post `text` as the user's message and the replies to it, read as
   *  `command`. Returns the user message's id. */
  async function say(
    text: string,
    command: ChatCommand = parseChatInput(text),
  ): Promise<string> {
    const id = chat.post({ kind: "user", text });
    try {
      await answer(command);
    } catch (e) {
      note(errMsg(e), { error: true });
    }
    return id;
  }

  async function answer(c: ChatCommand) {
    if ("arg" in c && !c.arg && c.cmd !== "unknown") {
      const takes = CHAT_COMMANDS.find(([name]) => name === c.cmd)?.[1];
      note(`Type /${c.cmd} followed by a ${takes}.`);
      return;
    }
    switch (c.cmd) {
      case "term":
        chat.post({ kind: "term", symbol: c.arg });
        return;
      case "tell": {
        const d = opts.drafting?.();
        if (d) addToDraft(d, c.arg, "", []);
        else await tell(c.arg);
        return;
      }
      case "ask":
        chat.post({ kind: "ask", query: c.arg });
        return;
      case "english":
        await english(c.arg);
        return;
      case "edit":
        await edit(c.arg);
        return;
      case "wordnet":
        void navigate("wordnet", { q: c.arg });
        note(`Opened WordNet for “${c.arg}”.`, {
          open: { tab: "wordnet", query: { q: c.arg }, label: "Open again" },
        });
        return;
      case "audit":
        void navigate("audit");
        note("Opened Audit.", { open: { tab: "audit", label: "Open again" } });
        return;
      case "define":
        if (!opts.onDefine) throw new Error("/define is not offered here.");
        if ((await opts.onDefine(c.arg)) !== true)
          note(`Opened a new article for “${c.arg}”.`);
        return;
      case "propose":
        opts.onPropose?.();
        note("Your saved changes are in the Changes panel.");
        return;
      case "help":
        note(
          CHAT_COMMANDS.map(
            ([name, takes, does]) =>
              `/${name}${takes ? ` ${takes}` : ""}: ${does}`,
          ).join("\n") +
            "\nWithout a command, a formula is told (asked when a ? follows it), a single word is looked up, and anything else is read as English.",
        );
        return;
      case "unknown":
        note(`There is no /${c.arg} command. Type /help for the list.`, {
          error: true,
        });
    }
  }

  /** Tell `kif` to the chat, unless it does not parse; it is checked with
   *  what the chat was told before. */
  async function tell(kif: string, english?: string) {
    const { query } = await call("validateScratch", {
      assertions: chat.active.context.join("\n"),
      query: kif,
    });
    const errors = query.filter((d) => d.severity === "error");
    if (errors.length) {
      note(`Not told: ${errors.map((d) => d.message).join("; ")}`, {
        error: true,
      });
      return;
    }
    chat.tell(kif);
    chat.post({ kind: "told", kif, english });
  }

  /** Read English: statements are told, questions asked, and the readings'
   *  side assertions join the context. */
  async function english(text: string) {
    const d = opts.drafting?.() ?? null;
    const translation = await readEnglish(
      text,
      [...chat.active.context, d?.article ?? ""].join("\n"),
    );
    if (!translation.available || translation.error) {
      note(
        translation.error ||
          "Reading English needs the WordNet lexicon, which is not loaded. Type a formula or a /command instead.",
        { error: true },
      );
      return;
    }
    for (const s of translation.sentences) {
      if (!s.kif) {
        const words = opts.onDefine ? unknownWords(s) : null;
        note(
          words
            ? `I couldn't read “${s.text}”: ${words} has no term yet.`
            : `Could not read “${s.text}”: ${s.reason}`,
          words ? { offer: { words, sentence: s.text } } : { error: true },
        );
        continue;
      }
      for (const decl of s.declared)
        if (!chat.active.context.includes(decl)) chat.tell(decl);
      if (s.kind === "question")
        chat.post({
          kind: "ask",
          query: s.kif,
          english: s.text,
          ...(d ? { with: d.all } : {}),
        });
      else if (d) addToDraft(d, s.kif, s.text, s.choices);
      else await tell(s.kif, s.text);
    }
  }

  /** Add `kif` to the definition's statements, said as `text`. */
  function addToDraft(
    d: Drafting,
    kif: string,
    text: string,
    choices: CeltChoice[],
  ) {
    if (!statementsOf(d.draft.more).includes(kif))
      d.draft.more = [d.draft.more.trim(), kif].filter(Boolean).join("\n");
    chat.post({ kind: "drafted", define: d.id, text, kif, choices });
  }

  /** Open the statements defining `term` in the editor. */
  async function edit(term: string) {
    const { page } = await call("manpage", { symbol: term });
    const site = page && definitionSite(page.references);
    if (!site) {
      note(`${term} is not defined in a loaded file.`, { error: true });
      return;
    }
    const query = { file: site.file, l: String(site.line) };
    void navigate("edit", query);
    note(
      `Opened ${term}'s definition: ${kb.byFile(site.file)?.name ?? site.file}, line ${site.line}.`,
      { open: { tab: "edit", query, label: "Open again" } },
    );
  }

  return { say };
}
