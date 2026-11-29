/** A new term written as an encyclopedia article: its fields, the statements
 *  they stand for, and the parents WordNet suggests for the words it was
 *  searched by. */
import { mappingsForWord } from "./wordnetMappings";

/** A class (`subclass`) or an individual (`instance`). */
export type TermKind = "class" | "individual";

export interface TermArticle {
  name: string;
  kind: TermKind;
  parents: string[];
  /** `documentation`, in the article's language. */
  description: string;
  /** `termFormat`, in the article's language. */
  label: string;
  /** `externalImage`. */
  image: string;
}

/** A SUO-KIF constant (`Annapolis`, `ToyDog`). */
export function isSymbolName(name: string): boolean {
  return /^[A-Za-z][A-Za-z0-9_-]*$/.test(name);
}

/** The term searched words name: each word capitalized and run together, as
 *  SUMO spells its terms ("toy dog" -> `ToyDog`). */
export function termName(words: string): string {
  return words
    .replace(/^[^A-Za-z]+/, "")
    .split(/[^A-Za-z0-9_-]+/)
    .filter(Boolean)
    .map((w) => w[0].toUpperCase() + w.slice(1))
    .join("");
}

/** `text` as a KIF string literal; it cannot hold a double quote. */
function kifString(text: string): string {
  return `"${text.trim().replace(/"/g, "'")}"`;
}

/** The statements an article stands for, one per line, its empty fields
 *  left out. */
export function termArticleKif(a: TermArticle, language: string): string {
  const head = a.kind === "class" ? "subclass" : "instance";
  return [
    ...a.parents.filter(Boolean).map((p) => `(${head} ${a.name} ${p})`),
    a.description.trim() &&
      `(documentation ${a.name} ${language} ${kifString(a.description)})`,
    a.label.trim() &&
      `(termFormat ${language} ${a.name} ${kifString(a.label)})`,
    a.image.trim() && `(externalImage ${a.name} ${kifString(a.image)})`,
  ]
    .filter(Boolean)
    .join("\n");
}

/** A parent WordNet places `words` under: the synset of that name maps to
 *  `symbol` as an instance of it, or as a narrower class. */
export interface SuggestedParent {
  symbol: string;
  kind: TermKind;
  gloss: string;
}

/** The parents the search hits' WordNet mappings suggest for `words`. */
export function suggestedParents(
  hits: readonly {
    symbol: string;
    wordnet: { words: string; mapping: string; gloss: string }[];
  }[],
  words: string,
): SuggestedParent[] {
  const out: SuggestedParent[] = [];
  for (const h of hits)
    for (const m of mappingsForWord(h.wordnet, words)) {
      const kind: TermKind | null =
        m.mapping === "instance"
          ? "individual"
          : m.mapping === "subsuming"
            ? "class"
            : null;
      if (kind && !out.some((p) => p.symbol === h.symbol && p.kind === kind))
        out.push({ symbol: h.symbol, kind, gloss: m.gloss });
    }
  return out;
}

/** A WordNet sense as `Session.wordnetSenses` returns it, for linking. */
export interface LinkSense {
  /** `"united_states#n#1"`: the lemma found. */
  label: string;
  pos: string;
  mappings: readonly { term: string; suffix: string }[];
}

/** A WordNet sense with its gloss, as `Session.wordnetSenses` returns it. */
export interface GlossedSense extends LinkSense {
  gloss: string;
  /** The synset's words as WordNet spells them, e.g. `["Monterey"]`. */
  words?: readonly string[];
}

/** The lemma a sense was found under, as words: `"monterey#n#1"` is
 *  `"monterey"`, `"united_states#n#1"` `"united states"`. */
export const lemmaOf = (label: string) =>
  (label.split("#")[0] ?? "").replace(/_/g, " ");

const sameWords = (a: string, b: string) =>
  a
    .trim()
    .toLowerCase()
    .replace(/[\s_]+/g, " ") ===
  b
    .trim()
    .toLowerCase()
    .replace(/[\s_]+/g, " ");

/** What a sense's SUMO mapping makes a new term for it: an instance or kind
 *  of the mapped term; null when it maps to an existing term itself (`=`) or
 *  to nothing usable. */
export function senseParent(s: GlossedSense): SuggestedParent | null {
  for (const m of s.mappings) {
    if (m.suffix === "@")
      return { symbol: m.term, kind: "individual", gloss: s.gloss };
    if (m.suffix === "+")
      return { symbol: m.term, kind: "class", gloss: s.gloss };
  }
  return null;
}

/** A noun WordNet knows under another spelling than the one typed. */
export interface Respelling {
  words: string;
  gloss: string;
  parent: SuggestedParent | null;
  /** The existing SUMO term the sense is (`=`), if any. */
  same: string | null;
}

/** The noun senses found for `typed` under other spellings -- WordNet's
 *  nearest spellings of a word it does not know -- at most `most`. */
export function respellings(
  senses: readonly GlossedSense[],
  typed: string,
  most = 5,
): Respelling[] {
  const out: Respelling[] = [];
  for (const s of senses) {
    const lemma = lemmaOf(s.label);
    if (s.pos !== "n" || !lemma || sameWords(lemma, typed)) continue;
    const words = s.words?.find((w) => sameWords(w, lemma)) ?? lemma;
    if (out.some((r) => sameWords(r.words, words) && r.gloss === s.gloss))
      continue;
    out.push({
      words,
      gloss: s.gloss,
      parent: senseParent(s),
      same: senseTerm(s),
    });
    if (out.length === most) break;
  }
  return out;
}

/** The senses WordNet files under `typed` itself, not another spelling. */
export const sensesOf = (senses: readonly GlossedSense[], typed: string) =>
  senses.filter((s) => sameWords(lemmaOf(s.label), typed));

/** The existing SUMO term a sense is (`=`), if any. */
export const senseTerm = (s: GlossedSense) =>
  s.mappings.find((m) => m.suffix === "=")?.term ?? null;

export const posName = (pos: string) =>
  ({ n: "noun", v: "verb", a: "adjective", s: "adjective", r: "adverb" })[
    pos
  ] ?? pos;

/** One sense as the AI helper reads it. */
export function senseLine(s: GlossedSense): string {
  const pos = posName(s.pos);
  const parent = senseParent(s);
  const same = senseTerm(s);
  const maps = parent
    ? ` -> ${parent.kind === "individual" ? "an instance of" : "a kind of"} ${parent.symbol}`
    : same
      ? ` -> the existing term ${same}`
      : "";
  return `${lemmaOf(s.label)} (${pos}): ${s.gloss}${maps}`;
}

/** A phrase WordNet maps to several terms, for the user to pick from. */
export interface AmbiguousPhrase {
  phrase: string;
  terms: string[];
}

/** Words that are never linked on their own. */
const UNLINKED = new Set(
  "a an the of in on at to by for from with and or but not is are was were be been it its as that this these those one".split(
    " ",
  ),
);
/** Longest phrase tried, in words. */
const PHRASE_WORDS = 4;

/** `text` with each phrase whose most frequent noun sense WordNet maps to a
 *  SUMO term as its equivalent written as that term's `&%Term` link, longest
 *  phrase first ("United States Naval Academy" is a phrase of its own, so
 *  its "United States" stays unlinked). A phrase whose other senses map to
 *  other terms is listed for the user instead, the first sense's term
 *  first. Text already linked is left as it is. */
export async function linkTerms(
  text: string,
  senses: (phrase: string) => Promise<readonly LinkSense[]>,
): Promise<{ text: string; ambiguous: AmbiguousPhrase[] }> {
  const words = [...text.matchAll(/&%[A-Za-z0-9_-]+|[A-Za-z][A-Za-z'-]*/g)];
  const linked = (i: number) => words[i][0].startsWith("&%");
  const edits: { start: number; end: number; term: string }[] = [];
  const ambiguous: AmbiguousPhrase[] = [];
  for (let i = 0; i < words.length;) {
    let used = 1;
    if (!linked(i)) {
      // The longest run of plain words from i, separated by spaces only.
      let run = 1;
      while (
        run < PHRASE_WORDS &&
        i + run < words.length &&
        !linked(i + run) &&
        /^ +$/.test(
          text.slice(
            words[i + run - 1].index + words[i + run - 1][0].length,
            words[i + run].index,
          ),
        )
      )
        run++;
      for (let n = run; n >= 1; n--) {
        const start = words[i].index;
        const end = words[i + n - 1].index + words[i + n - 1][0].length;
        const phrase = text.slice(start, end);
        const key = phrase.toLowerCase();
        if (n === 1 && (key.length < 3 || UNLINKED.has(key))) break;
        // A lookup with no exact sense falls back to longer lemmas.
        const found = (await senses(phrase)).filter((s) => {
          const lemma = s.label.split("#")[0].replace(/_/g, " ").toLowerCase();
          return lemma === key || !lemma.startsWith(key);
        });
        if (!found.length) continue;
        const nouns = found.filter((s) => s.pos === "n");
        const equivalents = (list: readonly LinkSense[]) =>
          list
            .flatMap((s) => s.mappings)
            .filter((m) => m.suffix === "=")
            .map((m) => m.term);
        // The most frequent sense decides; the others only make it doubtful.
        const first = equivalents(nouns.filter((s) => s.label.endsWith("#1")));
        const terms = [...new Set([...first, ...equivalents(nouns)])];
        if (first.length && terms.length === 1)
          edits.push({ start, end, term: terms[0] });
        else if (first.length) ambiguous.push({ phrase, terms });
        used = n;
        break;
      }
    }
    i += used;
  }
  let out = text;
  for (const e of edits.reverse())
    out = `${out.slice(0, e.start)}&%${e.term}${out.slice(e.end)}`;
  return { text: out, ambiguous };
}

/** `text` with the first unlinked `phrase` written as `&%term`. */
export function linkPhrase(text: string, phrase: string, term: string) {
  const at = new RegExp(
    `(?<![&%\\w])${phrase.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}(?!\\w)`,
    "i",
  ).exec(text);
  return at
    ? `${text.slice(0, at.index)}&%${term}${text.slice(at.index + at[0].length)}`
    : text;
}

/** The article form's state: one parent, and further statements as text. */
export interface TermDraft extends Omit<TermArticle, "parents"> {
  parent: string;
  /** Further SUO-KIF statements, one or more per line. */
  more: string;
}

/** Everything a draft would save. */
export function draftKif(d: TermDraft, language: string): string {
  return [
    termArticleKif({ ...d, parents: [d.parent.trim()] }, language),
    d.more.trim(),
  ]
    .filter(Boolean)
    .join("\n");
}

/** The top-level formulas in `text`, in order, each as written; strings and
 *  `;` comments are looked past, and anything outside a formula is dropped. */
export function statementsOf(text: string): string[] {
  const out: string[] = [];
  let depth = 0;
  let start = -1;
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (c === '"') {
      for (i++; i < text.length && text[i] !== '"'; i++)
        if (text[i] === "\\") i++;
    } else if (c === ";" && depth === 0) {
      const nl = text.indexOf("\n", i);
      i = nl < 0 ? text.length : nl;
    } else if (c === "(") {
      if (depth++ === 0) start = i;
    } else if (c === ")" && depth > 0 && --depth === 0) {
      out.push(text.slice(start, i + 1));
    }
  }
  return out;
}

/** The draft as the AI helper reads it, with the statements the user
 *  turned down. */
export function draftSummary(d: TermDraft, rejected: readonly string[] = []) {
  const parent = d.parent.trim();
  return [
    "[Draft]",
    `name: ${d.name || "(none)"}`,
    `is: ${parent ? `${d.kind === "class" ? "a subclass of" : "an instance of"} ${parent}` : "(not set)"}`,
    `description: ${d.description.trim() || "(none)"}`,
    `English name: ${d.label.trim() || "(none)"}`,
    `other statements: ${d.more.trim() ? `\n${d.more.trim()}` : "(none)"}`,
    ...(rejected.length
      ? [`statements the user rejected:\n${rejected.join("\n")}`]
      : []),
  ].join("\n");
}

/** The words a term's name stands for: `PublicAquarium` is
 *  `"public aquarium"`, so `termName` gives the name back. */
export const wordsOf = (symbol: string) =>
  symbol
    .replace(/([a-z0-9])([A-Z])/g, "$1 $2")
    .replace(/([A-Z])([A-Z][a-z])/g, "$1 $2")
    .replace(/[_-]+/g, " ")
    .toLowerCase()
    .trim();

/** `kif` with every use of the term `from` (not inside a string) renamed
 *  `to`. */
export function renameSymbol(kif: string, from: string, to: string): string {
  return kif.replace(/"(?:\\.|[^"\\])*"|[^\s()"]+/g, (tok) =>
    tok === from ? to : tok,
  );
}

/** A statement set aside until the terms it names have articles: its
 *  SUO-KIF, or, when it could not be read yet, its English. */
export interface WantedStatement {
  kif: string;
  english?: string;
  /** The terms it uses that have no article yet. */
  missing: string[];
  /** The article it was written for. */
  for: string;
}

/** `list` with `s` set aside as well; a statement already set aside takes
 *  the new missing terms. */
export function setAside(
  list: readonly WantedStatement[],
  s: WantedStatement,
): WantedStatement[] {
  const rest = list.filter((w) => wantedKey(w) !== wantedKey(s));
  return s.missing.length ? [...rest, { ...s, missing: [...s.missing] }] : rest;
}

/** What tells set-aside statements apart: the SUO-KIF, else the English. */
export const wantedKey = (w: WantedStatement) => w.kif || `en:${w.english}`;

/** The terms statements wait for, each with those statements, in the order
 *  they were first wanted. */
export function wantedTerms(
  list: readonly WantedStatement[],
): { name: string; statements: WantedStatement[] }[] {
  const out: { name: string; statements: WantedStatement[] }[] = [];
  for (const w of list)
    for (const name of w.missing) {
      const t = out.find((x) => x.name === name);
      if (t) t.statements.push(w);
      else out.push({ name, statements: [w] });
    }
  return out;
}
