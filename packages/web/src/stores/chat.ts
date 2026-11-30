/**
 * The chat layout's conversations. Each chat is a list of messages and a
 * context: the formulas told in it, which every question asked in it is
 * proved against (like Ask/Tell's assertions pane). Kept in localStorage as a
 * per-viewer convenience; proof results are held for the session only, since
 * they can be large and are cheap to prove again.
 */

import { defineStore } from "pinia";
import { shallowReactive } from "vue";
import type { AskResult, CeltChoice } from "sigmakee/sdk";
import type {
  DefineConversation,
  DefineEntry,
  TranscriptItem,
} from "../composables/useDefineAgent";
import type { TermDraft } from "../utils/termArticle";
import { CHAT_KEY, type TabName } from "../constants";

/** A told formula added to a KB file: where, so it can be taken out again. */
export interface AddedTo {
  /** The constituent's engine file name (`Constituent.file`). */
  file: string;
  /** The 1-based line the formula was written on. */
  line: number;
}

export type ChatMessage = { id: string } & (
  | { kind: "user"; text: string }
  | {
      kind: "note";
      text: string;
      error?: boolean;
      /** Shown as a rule across the log, as a conversation's turns are. */
      rule?: boolean;
      /** Words with no term, offered to be defined; `sentence` is what they
       *  were said in, read again once they have an article. */
      offer?: { words: string; sentence?: string };
      /** A tab the note links to, e.g. the editor it opened. */
      open?: { tab: TabName; query?: Record<string, string>; label: string };
      /** The definition whose AI transcript the note links to. */
      transcript?: string;
    }
  | { kind: "term"; symbol: string }
  /** A formula told to the chat; `added` once it is written into the KB. */
  | { kind: "told"; kif: string; english?: string; added?: AddedTo }
  /** A question; `status` is the prover's answer once there is one;
   *  `with` is proved from as well, such as an article being written. */
  | {
      kind: "ask";
      query: string;
      english?: string;
      status?: string;
      with?: string;
    }
  /** A term being defined in the chat, as its article's draft. `parent` is
   *  the definition it was started from, for the missing term `term` in its
   *  statements; `sentence` is read again once the article exists. */
  | {
      kind: "define";
      draft: TermDraft;
      status: "open" | "created" | "stopped";
      parent?: string;
      term?: string;
      sentence?: string;
      /** Its AI helper's transcript, across every conversation. */
      transcript?: TranscriptItem[];
      /** Its AI helper's conversation, carried on when the app restarts. */
      ai?: DefineConversation;
      /** Its AI helper was answering when last seen, so the chat has yet
       *  to say it stopped. */
      connected?: boolean;
    }
  /** One entry of a definition's AI dialogue. */
  | { kind: "defineAi"; define: string; entry: DefineEntry }
  /** A statement read into a definition's draft, with the terms its words
   *  were read as. */
  | {
      kind: "drafted";
      define: string;
      text: string;
      kif: string;
      choices: CeltChoice[];
    }
);

/** A message as posted, before it is given an id. */
export type NewMessage = ChatMessage extends infer M
  ? M extends unknown
    ? Omit<M, "id">
    : never
  : never;

export interface Chat {
  id: string;
  title: string;
  messages: ChatMessage[];
  /** The told formulas, in KIF, oldest first. */
  context: string[];
}

/** Chats kept, newest first, and messages kept per chat. */
const MAX_CHATS = 30;
const MAX_MESSAGES = 300;

/** Proof results by ask message id, for this session only. */
export const askResults = shallowReactive(new Map<string, AskResult>());

const newId = () =>
  `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}`;

/** A chat's name until it is renamed or its first message names it. */
const NEW_TITLE = "New chat";
const MAX_TITLE = 60;

const emptyChat = (): Chat => ({
  id: newId(),
  title: NEW_TITLE,
  messages: [],
  context: [],
});

function isChat(v: unknown): v is Chat {
  const c = v as Chat | null;
  return (
    !!c &&
    typeof c.id === "string" &&
    typeof c.title === "string" &&
    Array.isArray(c.messages) &&
    Array.isArray(c.context)
  );
}

function loadChats(): Chat[] {
  try {
    const raw: unknown = JSON.parse(localStorage.getItem(CHAT_KEY) || "[]");
    return Array.isArray(raw) ? raw.filter(isChat).slice(0, MAX_CHATS) : [];
  } catch {
    return [];
  }
}

export const useChatStore = defineStore("chat", {
  state: () => {
    const chats = loadChats();
    if (!chats.length) chats.push(emptyChat());
    return { chats, activeId: chats[0].id };
  },
  getters: {
    active(state): Chat {
      return state.chats.find((c) => c.id === state.activeId) ?? state.chats[0];
    },
  },
  actions: {
    persist() {
      try {
        localStorage.setItem(CHAT_KEY, JSON.stringify(this.chats));
      } catch {
        /* storage unavailable or full */
      }
    },
    /** Start a chat, unless the current one is still empty. */
    newChat() {
      if (!this.active.messages.length) return;
      const chat = emptyChat();
      this.chats = [chat, ...this.chats].slice(0, MAX_CHATS);
      this.activeId = chat.id;
      this.persist();
    },
    /** Delete the current chat (an empty one takes its place if it was the
     *  last). */
    removeActive() {
      for (const m of this.active.messages) askResults.delete(m.id);
      this.chats = this.chats.filter((c) => c.id !== this.activeId);
      if (!this.chats.length) this.chats.push(emptyChat());
      this.activeId = this.chats[0].id;
      this.persist();
    },
    /** Rename the current chat; a blank name keeps the old one. */
    rename(title: string) {
      const name = title.trim().slice(0, MAX_TITLE);
      if (!name) return;
      this.active.title = name;
      this.persist();
    },
    /** Add a message to the current chat; the first thing the user says
     *  names it, unless it was renamed first. Returns the message's id. */
    post(message: NewMessage): string {
      const chat = this.active;
      const id = newId();
      if (
        message.kind === "user" &&
        !chat.messages.length &&
        chat.title === NEW_TITLE
      )
        chat.title = message.text.slice(0, MAX_TITLE);
      chat.messages.push({ ...message, id } as ChatMessage);
      if (chat.messages.length > MAX_MESSAGES)
        for (const m of chat.messages.splice(
          0,
          chat.messages.length - MAX_MESSAGES,
        ))
          askResults.delete(m.id);
      this.persist();
      return id;
    },
    /** Change fields of a message, in whichever chat holds it (a proof can
     *  finish after its chat was left). */
    update(id: string, patch: Partial<NewMessage>) {
      const m = this.chats.flatMap((c) => c.messages).find((m) => m.id === id);
      if (!m) return;
      Object.assign(m, patch);
      this.persist();
    },
    tell(kif: string) {
      this.active.context.push(kif);
      this.persist();
    },
    /** Take one copy of `kif` out of the context. */
    untell(kif: string) {
      const i = this.active.context.lastIndexOf(kif);
      if (i < 0) return;
      this.active.context.splice(i, 1);
      this.persist();
    },
    clearContext() {
      this.active.context = [];
      this.persist();
    },
  },
});
