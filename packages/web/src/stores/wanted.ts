/**
 * Wanted terms: statements set aside because they name terms that have no
 * article yet, kept until those articles are written. Kept in localStorage,
 * on this device only.
 */
import { defineStore } from "pinia";
import { WANTED_KEY } from "../constants";
import {
  setAside,
  wantedKey,
  wantedTerms,
  type WantedStatement,
} from "../utils/termArticle";

function load(): WantedStatement[] {
  try {
    const raw: unknown = JSON.parse(localStorage.getItem(WANTED_KEY) || "[]");
    return Array.isArray(raw)
      ? raw.filter(
          (w): w is WantedStatement =>
            typeof w?.kif === "string" &&
            (w.english === undefined || typeof w.english === "string") &&
            typeof w?.for === "string" &&
            Array.isArray(w?.missing) &&
            w.missing.every((m: unknown) => typeof m === "string"),
        )
      : [];
  } catch {
    return [];
  }
}

export const useWantedStore = defineStore("wanted", {
  state: () => ({ statements: load() }),
  getters: {
    terms: (s) => wantedTerms(s.statements),
  },
  actions: {
    persist() {
      try {
        localStorage.setItem(WANTED_KEY, JSON.stringify(this.statements));
      } catch {
        /* storage unavailable or full */
      }
    },
    setAside(s: WantedStatement) {
      this.statements = setAside(this.statements, s);
      this.persist();
    },
    /** The statements waiting for `name`. */
    waitingFor(name: string): WantedStatement[] {
      return this.statements.filter((w) => w.missing.includes(name));
    },
    /** Drop `statements`: written into an article, or let go. */
    drop(statements: readonly WantedStatement[]) {
      if (!statements.length) return;
      const keys = new Set(statements.map(wantedKey));
      this.statements = this.statements.filter((w) => !keys.has(wantedKey(w)));
      this.persist();
    },
    /** Stop wanting `name`, with the statements that cannot be said
     *  without it. */
    forget(name: string) {
      this.drop(this.waitingFor(name));
    },
  },
});
