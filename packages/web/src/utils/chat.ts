/**
 * The chat layout's input reading and KB-file edits. Pure: no Vue, no DOM.
 */

import { isFormula } from "./kifInput";

/** What a chat message asks for. */
export type ChatCommand =
  | {
      cmd: "ask" | "tell" | "term" | "wordnet" | "edit" | "define" | "english";
      arg: string;
    }
  | { cmd: "propose" | "audit" | "help" }
  | { cmd: "unknown"; arg: string };

/** The slash commands, `[name, what it takes, what it does]`. */
export const CHAT_COMMANDS = [
  ["ask", "formula", "prove it from what this chat was told"],
  ["tell", "formula", "add it to this chat's context"],
  ["term", "term", "look a term up"],
  ["wordnet", "word", "find its word senses and their SUMO mappings"],
  ["edit", "term", "open the term's definition in the editor"],
  ["define", "name", "write a new term's article, with AI help"],
  ["propose", "", "review your KB changes and propose them upstream"],
  ["audit", "", "check the KB for contradictions"],
  ["help", "", "list these commands"],
] as const;

const TAKES_ARG = new Set(["ask", "tell", "term", "wordnet", "edit", "define"]);

/** Read a chat message: a slash command; else a formula is told (asked when
 *  a `?` follows it), a single word is looked up as a term, and anything else
 *  is read as English. */
export function parseChatInput(text: string): ChatCommand {
  const t = text.trim();
  const slash = /^\/(\w+)\s*([\s\S]*)$/.exec(t);
  if (slash) {
    const cmd = slash[1].toLowerCase();
    const arg = slash[2].trim();
    if (TAKES_ARG.has(cmd))
      return {
        cmd: cmd as "ask" | "tell" | "term" | "wordnet" | "edit" | "define",
        arg,
      };
    if (cmd === "propose" || cmd === "audit" || cmd === "help") return { cmd };
    return { cmd: "unknown", arg: cmd };
  }
  const question = /^([\s\S]*\))\s*\?$/.exec(t);
  if (question && isFormula(question[1]))
    return { cmd: "ask", arg: question[1].trim() };
  if (isFormula(t)) return { cmd: "tell", arg: t };
  if (/^[A-Za-z][\w-]*$/.test(t)) return { cmd: "term", arg: t };
  return { cmd: "english", arg: t };
}

/** The operators the parser reads as logic, not as KB relations. */
const LOGICAL = new Set([
  "and",
  "or",
  "not",
  "=>",
  "<=>",
  "exists",
  "forall",
  "equal",
]);

/** The constants a formula mentions, capitalized ones (classes and
 *  instances, the likely subjects) first, without variables, numbers or
 *  strings, and without its top-level relation unless `withHead`. */
export function symbolsOf(kif: string, withHead = false): string[] {
  const tokens = kif.replace(/"(?:\\.|[^"\\])*"/g, " ").match(/[^\s()]+/g);
  const seen = new Set<string>();
  for (const tok of (tokens ?? []).slice(withHead ? 0 : 1))
    if (!/^[?@]/.test(tok) && !LOGICAL.has(tok) && !/^-?\d/.test(tok))
      seen.add(tok);
  const all = [...seen];
  const upper = (s: string) => /^[A-Z]/.test(s);
  return [...all.filter(upper), ...all.filter((s) => !upper(s))];
}

/** The relations that place a term in the taxonomy. */
const PLACING = new Set([
  "subclass",
  "instance",
  "subrelation",
  "subAttribute",
]);

/** Where a term is defined: the file placing it in the taxonomy (as the
 *  first argument of `subclass`, `instance`, ...), and the last such line
 *  there, after which a new statement about it belongs. Null when no loaded
 *  file does. */
export function definitionSite(
  refs: readonly {
    kif: string;
    file: string | null;
    line: number | null;
    arg_pos: number | null;
  }[],
): { file: string; line: number } | null {
  let site: { file: string; line: number } | null = null;
  for (const r of refs) {
    const head = /^\(\s*([^\s()]+)/.exec(r.kif)?.[1] ?? "";
    if (!r.file || !r.line || r.arg_pos !== 1 || !PLACING.has(head)) continue;
    if (!site) site = { file: r.file, line: r.line };
    else if (r.file === site.file) site.line = Math.max(site.line, r.line);
  }
  return site;
}

/** `text` with `kif` as a new line after 1-based line `line` (at the end
 *  when the file is shorter). */
export function insertLine(text: string, line: number, kif: string): string {
  const lines = text.split("\n");
  lines.splice(Math.min(line, lines.length), 0, kif);
  return lines.join("\n");
}

/** Where the formula starting on 1-based line `line` of `text` lies: from
 *  its opening paren to just past the matching close, looking past strings
 *  and comments. Null when no complete formula starts there. */
export function formulaSpan(
  text: string,
  line: number,
): { start: number; end: number } | null {
  let from = 0;
  for (let n = 1; n < line; n++) {
    from = text.indexOf("\n", from) + 1;
    if (from === 0) return null;
  }
  const start = text.indexOf("(", from);
  if (start < 0 || text.slice(from, start).trim()) return null;
  let depth = 0;
  for (let i = start; i < text.length; i++) {
    const c = text[i];
    if (c === '"') {
      for (i++; i < text.length && text[i] !== '"'; i++)
        if (text[i] === "\\") i++;
    } else if (c === ";") {
      i = text.indexOf("\n", i);
      if (i < 0) return null;
    } else if (c === "(") depth++;
    else if (c === ")" && --depth === 0) return { start, end: i + 1 };
  }
  return null;
}

/** `text` with the span replaced by `kif`; an empty `kif` deletes the
 *  formula, and its line when nothing else is on it. */
export function replaceSpan(
  text: string,
  span: { start: number; end: number },
  kif: string,
): string {
  if (kif) return text.slice(0, span.start) + kif + text.slice(span.end);
  const lineStart = text.lastIndexOf("\n", span.start - 1) + 1;
  const newline = text.indexOf("\n", span.end);
  const lineEnd = newline < 0 ? text.length : newline;
  if (
    !text.slice(lineStart, span.start).trim() &&
    !text.slice(span.end, lineEnd).trim()
  )
    return text.slice(0, lineStart) + text.slice(lineEnd + 1);
  return text.slice(0, span.start) + text.slice(span.end);
}

/** `text` without the line `kif` that `insertLine` put at 1-based line
 *  `line` -- looked for elsewhere if edits since moved it -- or null when it
 *  is gone. */
export function removeLine(
  text: string,
  line: number,
  kif: string,
): string | null {
  const lines = text.split("\n");
  const at = lines[line - 1] === kif ? line - 1 : lines.indexOf(kif);
  if (at < 0) return null;
  lines.splice(at, 1);
  return lines.join("\n");
}
