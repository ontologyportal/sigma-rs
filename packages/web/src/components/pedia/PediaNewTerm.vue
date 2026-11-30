<script setup lang="ts">
/** A new term, written as its article and saved as the statements its
 *  fields stand for into a KB file, by default after the parent's
 *  definition. Started from a search's words, it offers WordNet's sense and
 *  parents for them. */
import { computed, reactive, ref, toRefs, useId, watch } from "vue";
import { defineAvailable } from "../../api/define";
import { ownModel } from "../../api/ownModel";
import BaseDialog from "../BaseDialog.vue";
import BusyButton from "../BusyButton.vue";
import Card from "../Card.vue";
import CiteRow from "../CiteRow.vue";
import DefineDialogue from "./DefineDialogue.vue";
import { readEnglish } from "../../composables/useChatReplies";
import { LocalOrigin } from "../../models/Origin";
import { navigate } from "../../router";
import { call } from "../../services/sigma";
import { useAuthStore } from "../../stores/auth";
import { useKBStore } from "../../stores/kb";
import { useLibraryStore } from "../../stores/library";
import { useWantedStore } from "../../stores/wanted";
import { definitionSite, insertLine, symbolsOf } from "../../utils/chat";
import { errMsg, isPlainFileName } from "../../utils/format";
import { highlightKif } from "../../utils/highlight-kif";
import { isFormula, parensBalanced } from "../../utils/kifInput";
import {
  draftKif,
  isSymbolName,
  lemmaOf,
  linkPhrase,
  linkTerms,
  posName,
  renameSymbol,
  respellings,
  senseParent,
  sensesOf,
  senseTerm,
  statementsOf,
  suggestedParents,
  type GlossedSense,
  type Respelling,
  type AmbiguousPhrase,
  termName,
  type SuggestedParent,
  type TermDraft,
  type TermKind,
  type WantedStatement,
  wordsOf,
} from "../../utils/termArticle";

const props = defineProps<{
  /** The words searched for, which name the term and its English name. */
  words: string;
  /** The article whose draft needs this term, when it is written for one:
   *  saving then hands the name back instead of opening the article. */
  forTerm?: string;
  /** The draft to write, when its owner keeps it (the chat). */
  draft?: TermDraft;
  /** Shown as a card in the chat: saving hands the name back, and the AI
   *  helper is asked for rather than opened beside the form. */
  inChat?: boolean;
  /** The chat's AI helper is already working on this draft. */
  aiRunning?: boolean;
  /** The chat's AI helper talked about this draft before and stopped, as
   *  when the app closed: asking for it carries that conversation on. */
  aiPaused?: boolean;
  /** Write the article on a missing term now, the owner's way; resolves to
   *  the name it was saved under, or null. */
  defineNow?: (term: string) => Promise<string | null>;
}>();
const emit = defineEmits<{ saved: [name: string]; ai: [] }>();

const kb = useKBStore();
const auth = useAuthStore();
const wanted = useWantedStore();

/** The AI helper: offered with the user's own model, or where the
 *  deployment has one (which needs sign-in); open on demand. */
const siteAi = ref(false);
void defineAvailable().then((on) => (siteAi.value = on));
const aiOffered = computed(() => !!ownModel.value || siteAi.value);
const aiReady = computed(() => !!ownModel.value || auth.githubSignedIn);
const helping = ref(false);

/** Statements set aside until this term had an article: those in SUO-KIF
 *  start the draft, those in English wait to be read with it, and all leave
 *  the wanted list once it is saved. */
const offered = ref(wanted.waitingFor(termName(props.words)));
const offeredKif = () =>
  offered.value
    .map((w) => w.kif)
    .filter(Boolean)
    .join("\n");
const offeredEnglish = computed(() =>
  offered.value.filter((w) => !w.kif && w.english),
);

/** The article being written; the AI helper fills it in too. */
const draft =
  props.draft ??
  reactive<TermDraft>({
    name: termName(props.words),
    kind: "class",
    parent: "",
    description: "",
    label: props.words.trim(),
    image: "",
    more: offeredKif(),
  });
if (props.draft && !draft.more.trim()) draft.more = offeredKif();
const { name, kind, parent, description, label, image, more } = toRefs(draft);

const parentList = `new-term-parents-${useId()}`;

const KINDS: { value: TermKind; label: string }[] = [
  { value: "class", label: "a kind of" },
  { value: "individual", label: "an instance of" },
];

const english = ref("");

const kif = computed(() => draftKif(draft, kb.uiLanguage));
const preview = computed(() => highlightKif(kif.value).replace(/\n$/, ""));

// -- WordNet's sense of the searched words, and the parents it suggests ---------

const suggestions = ref<SuggestedParent[]>([]);
/** The words last looked up; "" until the lookup is back. */
const looked = ref("");
/** WordNet's senses of the words looked up. */
const senses = ref<GlossedSense[]>([]);
/** What WordNet knows by another spelling, when it does not know the words
 *  -- a misspelled lookup, say. */
const respelled = ref<Respelling[]>([]);
async function suggest(words = props.words.trim()) {
  if (!words) return;
  const [{ hits }, found] = await Promise.all([
    call("search", { query: words, limit: 20, language: kb.uiLanguage }),
    call("wordnetSenses", { query: words, limit: 20 }),
  ]);
  looked.value = words;
  chosen.value = null;
  choosing.value = false;
  senses.value = sensesOf(found.senses.items as GlossedSense[], words);
  suggestions.value = suggestedParents(hits, words);
  respelled.value = senses.value.length
    ? []
    : respellings(found.senses.items, words);
  const first =
    senses.value.map(senseParent).find(Boolean) ?? suggestions.value[0];
  if (first && !parent.value) use(first);
}
void suggest();

/** The sense the user picked; "none" when it is none of WordNet's. */
const chosen = ref<GlossedSense | "none" | null>(null);
const choosing = ref(false);
/** The sense the article is about: the one picked, else the first whose
 *  place in SUMO is the article's parent. */
const sense = computed(() => {
  if (chosen.value) return chosen.value;
  return (
    senses.value.find((s) => {
      const p = senseParent(s);
      return p && p.symbol === parent.value.trim() && p.kind === kind.value;
    }) ?? null
  );
});
const senseMaps = (s: GlossedSense) => {
  const p = senseParent(s);
  return p
    ? `→ ${p.kind === "individual" ? "an instance of" : "a kind of"} ${p.symbol}`
    : "";
};

function pickSense(s: GlossedSense | "none") {
  chosen.value = s;
  choosing.value = false;
  const p = s === "none" ? null : senseParent(s);
  if (p) use(p, true);
}

/** Take WordNet's spelling: the name and English name follow it. */
function respell(r: Respelling) {
  name.value = termName(r.words);
  label.value = r.words;
  if (r.parent) use(r.parent);
  void suggest(r.words);
}

/** The user typed the description: picking a sense no longer replaces it
 *  with that sense's gloss. */
const wroteDescription = ref(false);
function use(s: SuggestedParent, again = false) {
  kind.value = s.kind;
  parent.value = s.symbol;
  if (!description.value.trim() || (again && !wroteDescription.value))
    description.value = s.gloss;
}

// -- The description's terms, linked as WordNet maps them ---------------------

const descriptionBox = ref<HTMLTextAreaElement | null>(null);
/** Words WordNet maps to several terms, for the user to pick one. */
const ambiguous = ref<AmbiguousPhrase[]>([]);
/** A phrase's own senses: a near spelling ("a town" -> Motown) is not it. */
const sensesFor = async (query: string) =>
  (await call("wordnetSenses", { query, limit: 50, exact: true })).senses.items;

let linkSeq = 0;
async function linkDescription() {
  const seq = ++linkSeq;
  const text = description.value;
  const r = await linkTerms(text, sensesFor);
  if (seq !== linkSeq || description.value !== text) return;
  description.value = r.text;
  ambiguous.value = r.ambiguous;
}
// Filled in by a WordNet pick or the AI helper, not typed: link it now.
watch(description, () => {
  if (document.activeElement !== descriptionBox.value) void linkDescription();
});

function pick(a: AmbiguousPhrase, term: string) {
  description.value = linkPhrase(description.value, a.phrase, term);
  ambiguous.value = ambiguous.value.filter((x) => x !== a);
}

// -- Name and parent checks, and the file to write to ---------------------------

/** The name's own article, when it already has one. */
const taken = ref("");
/** The parent's article: missing, or where it is defined. */
const parentKnown = ref(true);
/** `file`'s value when the statements go to a new local file. */
const NEW_FILE = ":new";
const file = ref(kb.constituents.at(-1)?.file ?? NEW_FILE);
/** The file was picked by hand, so the parent's file no longer replaces it. */
const filePicked = ref(false);
const newFileName = ref("");
/** The new file's name: as typed, else named after the term. */
const newFile = computed(
  () => newFileName.value.trim() || `${name.value || "untitled"}.kif`,
);
const site = ref<{ file: string; line: number } | null>(null);

let nameSeq = 0;
watch(
  name,
  async (n) => {
    const seq = ++nameSeq;
    taken.value = "";
    if (!isSymbolName(n)) return;
    const { page } = await call("manpage", { symbol: n });
    if (seq === nameSeq && page) taken.value = page.name;
  },
  { immediate: true },
);

let parentSeq = 0;
watch(parent, async (p) => {
  const seq = ++parentSeq;
  const symbol = p.trim();
  if (!symbol) {
    parentKnown.value = true;
    return;
  }
  const { page } = await call("manpage", { symbol });
  if (seq !== parentSeq) return;
  parentKnown.value = !!page;
  const found = page && definitionSite(page.references);
  if (found && kb.byFile(found.file)) {
    site.value = found;
    if (!filePicked.value) file.value = found.file;
  }
});

/** Terms to complete the parent field with, from the search. */
const parentOptions = ref<string[]>([]);
let optionsSeq = 0;
watch(parent, async (p) => {
  const seq = ++optionsSeq;
  const query = p.trim();
  if (query.length < 2) return;
  const { hits } = await call("search", { query, limit: 8 });
  if (seq === optionsSeq) parentOptions.value = hits.map((h) => h.symbol);
});

// -- Further statements, and the terms they name that have no article -----------

/** The further statements, one by one, each read in English above its
 *  SUO-KIF. */
const statements = computed(() => statementsOf(more.value));

function removeStatement(i: number) {
  more.value = statements.value.filter((_, j) => j !== i).join("\n");
}

/** Whether each term looked up has an article. */
const hasArticle = new Map<string, boolean>();
/** Each statement's terms that have no article, this one's name aside. */
const missing = ref<Record<string, string[]>>({});
let missingSeq = 0;
async function findMissing() {
  const seq = ++missingSeq;
  const out: Record<string, string[]> = {};
  for (const s of statements.value) {
    const terms: string[] = [];
    for (const t of symbolsOf(s, true)) {
      if (t === name.value || !isSymbolName(t)) continue;
      if (!hasArticle.has(t))
        hasArticle.set(t, !!(await call("manpage", { symbol: t })).page);
      if (!hasArticle.get(t)) terms.push(t);
    }
    if (terms.length) out[s] = terms;
  }
  if (seq === missingSeq) missing.value = out;
}
watch([statements, name], findMissing, { immediate: true });

/** The term being written now for this draft, over it. */
const definingNow = ref("");
const definingOpen = ref(false);
let definedNow: ((name: string | null) => void) | null = null;

/** Write the article on `term` now, in a form over this one. Resolves to
 *  the name it was saved under, or null when it was not. */
function defineOver(term: string): Promise<string | null> {
  definedNow?.(null);
  definingNow.value = term;
  definingOpen.value = true;
  return new Promise((resolve) => (definedNow = resolve));
}
function endDefining(saved: string | null) {
  definingOpen.value = false;
  if (saved) {
    hasArticle.set(saved, true);
    definingNow.value = "";
  }
  definedNow?.(saved);
  definedNow = null;
}

/** Write `term`'s article now; the statements here follow its name. */
async function defineMissing(term: string) {
  const saved = await (props.defineNow ?? defineOver)(term);
  if (!saved) return;
  if (saved !== term) more.value = renameSymbol(more.value, term, saved);
  void findMissing();
}

/** Set statement `i` aside until its terms have articles. */
const setAsideNote = ref("");
function later(i: number) {
  const kif = statements.value[i];
  const terms = missing.value[kif] ?? [];
  wanted.setAside({ kif, missing: terms, for: name.value });
  offered.value = offered.value.filter((w) => w.kif !== kif);
  removeStatement(i);
  setAsideNote.value = `Set aside until ${terms.join(" and ")} ${terms.length > 1 ? "have articles" : "has an article"}: it waits under Wanted terms in Your changes.`;
}

const problem = computed(() => {
  if (!isSymbolName(name.value))
    return "A name starts with a letter and has only letters, digits, - and _.";
  if (taken.value) return "";
  if (!parent.value.trim()) return "Say what it is a kind or an instance of.";
  if (!isSymbolName(parent.value.trim()) || !parentKnown.value)
    return `There is no term ${parent.value.trim()}.`;
  const lacking = [...new Set(Object.values(missing.value).flat())];
  if (lacking.length)
    return `${lacking.join(", ")} ${lacking.length > 1 ? "have" : "has"} no article yet: define ${lacking.length > 1 ? "them" : "it"} now, or set the statement aside for later.`;
  return newFileProblem.value;
});

const library = useLibraryStore();
const newFileProblem = computed(() => {
  if (file.value !== NEW_FILE) return "";
  const n = newFile.value;
  if (!isPlainFileName(n)) return "Enter a file name without path separators.";
  if (!/\.kif$/i.test(n)) return "End the file name in .kif.";
  if (kb.find(n) || library.entry(n, "file"))
    return `${n} already exists. Choose a different name.`;
  return "";
});

// -- Saving ---------------------------------------------------------------------

const busy = ref(false);
const error = ref("");

/** Add what was typed: SUO-KIF as it is, English through the translator. */
async function addStatement() {
  const t = english.value.trim();
  if (!t) return;
  if (!isFormula(t)) return translate();
  if (!parensBalanced(t)) {
    error.value = "That statement's parentheses don't balance.";
    return;
  }
  error.value = "";
  more.value = [more.value.trim(), t].filter(Boolean).join("\n");
  english.value = "";
}

/** Translate an English statement onto the end of the SUO-KIF ones. The
 *  article so far is read with it, so the translator knows the new term.
 *  True once it is added. */
async function translate(text = english.value): Promise<boolean> {
  error.value = "";
  busy.value = true;
  try {
    const t = await readEnglish(
      text,
      draftKif({ ...draft, more: "" }, kb.uiLanguage),
    );
    if (!t.available || t.error)
      throw new Error(t.error || "The translator is not loaded.");
    const refused = t.sentences.find((s) => !s.kif);
    if (refused?.reason?.includes(`"${name.value}"`) && !parent.value.trim())
      throw new Error(
        `Say what ${name.value} is a kind or an instance of first, so the translator can read sentences about it.`,
      );
    if (refused)
      throw new Error(`Could not read “${refused.text}”: ${refused.reason}`);
    more.value = [more.value.trim(), ...t.sentences.map((s) => s.kif)]
      .filter(Boolean)
      .join("\n");
    if (text === english.value) english.value = "";
    return true;
  } catch (e) {
    error.value = errMsg(e);
    return false;
  } finally {
    busy.value = false;
  }
}

/** Read a sentence set aside in English into the draft. */
async function addWaiting(w: WantedStatement) {
  if (!w.english || !(await translate(w.english))) return;
  offered.value = offered.value.filter((o) => o !== w);
  wanted.drop([w]);
}

async function save() {
  error.value = "";
  busy.value = true;
  try {
    const { assertions } = await call("validateScratch", {
      assertions: kif.value,
    });
    const errors = assertions.filter((d) => d.severity === "error");
    if (errors.length) throw new Error(errors.map((d) => d.message).join("; "));
    if (file.value === NEW_FILE) {
      const n = newFile.value;
      await kb.updateConstituentText(n, `${kif.value}\n`, new LocalOrigin());
      file.value = kb.find(n, "file")?.file ?? NEW_FILE;
    } else {
      const c = kb.byFile(file.value);
      if (!c) throw new Error(`${file.value} is no longer loaded.`);
      // Looked up again: an article written meanwhile may have moved it.
      const { page } = await call("manpage", { symbol: parent.value.trim() });
      const at = page && definitionSite(page.references);
      const after = at?.file === c.file ? at.line : c.text.split("\n").length;
      await kb.updateConstituentText(
        c.name,
        insertLine(c.text, after, kif.value),
        c.origin,
      );
    }
    wanted.drop([
      ...offered.value,
      ...statements.value.map((kif) => ({ kif, missing: [], for: "" })),
    ]);
    if (props.forTerm || props.inChat) emit("saved", name.value);
    else await navigate("browse", { sym: name.value });
  } catch (e) {
    error.value = errMsg(e);
  } finally {
    busy.value = false;
  }
}

defineExpose({ save, problem });
</script>

<template>
  <div class="new-term-page" :class="{ helping, 'in-chat': inChat }">
    <Card class="new-term">
      <p class="hint top">New article</p>
      <input
        v-model.trim="name"
        class="name"
        type="text"
        aria-label="Name"
        spellcheck="false"
        placeholder="TermName"
      />
      <p v-if="taken" class="hint">
        There is already an article on
        <a href="#" @click.prevent="navigate('browse', { sym: taken })">{{
          taken
        }}</a
        >.
      </p>

      <template v-else>
        <button
          v-if="aiOffered && !helping && !aiRunning"
          type="button"
          class="ai-cta"
          :disabled="!aiReady"
          @click="inChat ? emit('ai') : (helping = true)"
        >
          <svg width="20" height="20" viewBox="0 0 24 24" aria-hidden="true">
            <path
              d="M10 3l1.6 4.4L16 9l-4.4 1.6L10 15l-1.6-4.4L4 9l4.4-1.6zM18 14l.8 2.2L21 17l-2.2.8L18 20l-.8-2.2L15 17l2.2-.8z"
            />
          </svg>
          <span>
            <strong>{{
              aiPaused ? "Continue with AI" : "Define with AI"
            }}</strong>
            <small>{{
              !aiReady
                ? "Sign in with GitHub, or set up your own model in Settings › AI model."
                : aiPaused
                  ? "Pick the conversation up where it left off."
                  : "Answer a few questions and it drafts this article with you."
            }}</small>
          </span>
        </button>
        <div v-if="senses.length" class="field">
          <h3>WordNet</h3>
          <div v-if="sense && !choosing" class="sense">
            <p v-if="sense === 'none'">
              None of WordNet's senses of “{{ looked }}”: this article stands on
              its own.
            </p>
            <p v-else>
              <strong>{{ lemmaOf(sense.label) }}</strong>
              <span class="pos"> ({{ posName(sense.pos) }})</span>
              {{ sense.gloss }}
              <span class="maps">{{ senseMaps(sense) }}</span>
              <template v-if="senseTerm(sense)">
                · already in SUMO as
                <a
                  href="#"
                  @click.prevent="
                    navigate('browse', { sym: senseTerm(sense) ?? '' })
                  "
                  >{{ senseTerm(sense) }}</a
                ></template
              >
            </p>
            <button type="button" class="link" @click="choosing = true">
              {{
                senses.length > 1
                  ? `Other senses (${senses.length - (sense === "none" ? 0 : 1)})`
                  : "Not this one"
              }}
            </button>
          </div>
          <template v-else>
            <p class="hint">Which “{{ looked }}” is this article about?</p>
            <ul class="senses">
              <li v-for="(s, k) in senses" :key="`${k}:${s.label}`">
                <button
                  type="button"
                  class="btn ghost small"
                  :aria-pressed="s === sense"
                  :aria-label="`${lemmaOf(s.label)}: ${s.gloss}`"
                  @click="pickSense(s)"
                >
                  {{ lemmaOf(s.label) }} ({{ posName(s.pos) }})
                </button>
                <span class="gloss"
                  >{{ s.gloss }} {{ senseMaps(s)
                  }}<template v-if="senseTerm(s)">
                    · already in SUMO as {{ senseTerm(s) }}</template
                  ></span
                >
              </li>
              <li>
                <button
                  type="button"
                  class="btn ghost small"
                  :aria-pressed="sense === 'none'"
                  @click="pickSense('none')"
                >
                  None of these
                </button>
              </li>
            </ul>
          </template>
        </div>
        <div v-else-if="suggestions.length" class="field">
          <h3>WordNet files “{{ looked }}” under</h3>
          <div class="chips">
            <button
              v-for="s in suggestions"
              :key="`${s.kind}:${s.symbol}`"
              type="button"
              class="btn ghost small"
              :aria-pressed="parent === s.symbol && kind === s.kind"
              :title="s.gloss"
              @click="use(s)"
            >
              {{ s.kind === "class" ? "a kind of" : "an instance of" }}
              {{ s.symbol }}
            </button>
          </div>
        </div>
        <div v-else-if="respelled.length" class="field">
          <h3>WordNet has no “{{ looked }}”. Did you mean</h3>
          <ul class="senses">
            <li v-for="r in respelled" :key="`${r.words}:${r.gloss}`">
              <button
                type="button"
                class="btn ghost small"
                :aria-label="`Use ${r.words}: ${r.gloss}`"
                @click="respell(r)"
              >
                {{ r.words }}
              </button>
              <span class="gloss"
                >{{ r.gloss
                }}<template v-if="r.same">
                  · already in SUMO as
                  <a
                    href="#"
                    @click.prevent="navigate('browse', { sym: r.same })"
                    >{{ r.same }}</a
                  ></template
                ></span
              >
            </li>
          </ul>
        </div>
        <div v-else-if="looked" class="field">
          <h3>WordNet</h3>
          <p class="hint">
            WordNet has no “{{ looked }}”: this article stands on its own.
          </p>
        </div>

        <div class="field">
          <h3>Is</h3>
          <div class="row">
            <div class="seg" role="radiogroup" aria-label="Kind">
              <button
                v-for="k in KINDS"
                :key="k.value"
                type="button"
                role="radio"
                :aria-checked="kind === k.value"
                @click="kind = k.value"
              >
                {{ k.label }}
              </button>
            </div>
            <input
              v-model.trim="parent"
              class="parent"
              type="text"
              :list="parentList"
              aria-label="Parent term"
              spellcheck="false"
              placeholder="City"
            />
            <datalist :id="parentList">
              <option v-for="o in parentOptions" :key="o" :value="o" />
            </datalist>
          </div>
        </div>

        <div class="field">
          <h3>Description</h3>
          <textarea
            ref="descriptionBox"
            v-model="description"
            rows="3"
            aria-label="Description"
            placeholder="What it is, in a sentence or two."
            @input="wroteDescription = true"
            @blur="linkDescription"
          />
          <div v-for="a in ambiguous" :key="a.phrase" class="chips">
            <span class="hint">“{{ a.phrase }}” is</span>
            <button
              v-for="t in a.terms"
              :key="t"
              type="button"
              class="btn ghost small"
              @click="pick(a, t)"
            >
              {{ t }}
            </button>
          </div>
        </div>

        <div class="field">
          <h3>English name</h3>
          <input
            v-model="label"
            type="text"
            aria-label="English name"
            placeholder="annapolis"
          />
        </div>

        <div class="field">
          <h3>Image</h3>
          <input
            v-model.trim="image"
            type="url"
            aria-label="Image URL"
            placeholder="https://upload.wikimedia.org/…"
          />
          <!-- CORS mode, as on the article: the deploy's COEP blocks no-cors images. -->
          <img
            v-if="image"
            :key="image"
            :src="image"
            alt="Image preview"
            crossorigin="anonymous"
            referrerpolicy="no-referrer"
            @error="(e) => ((e.target as HTMLElement).hidden = true)"
          />
        </div>

        <div class="field">
          <h3>More statements</h3>
          <ul v-if="offeredEnglish.length" class="waiting">
            <li v-for="w in offeredEnglish" :key="w.english">
              <span>Waiting: “{{ w.english }}”</span>
              <button
                type="button"
                class="btn ghost small"
                :disabled="busy"
                @click="addWaiting(w)"
              >
                Add
              </button>
            </li>
          </ul>
          <ol v-if="statements.length" class="statements">
            <CiteRow
              v-for="(s, i) in statements"
              :key="`${i}:${s}`"
              :kif="s"
              nl-first
            >
              <template #actions>
                <button
                  type="button"
                  class="btn ghost small"
                  :aria-label="`Remove ${s}`"
                  @click="removeStatement(i)"
                >
                  Remove
                </button>
              </template>
              <template v-if="missing[s]" #footer>
                <p class="red-links">
                  <template v-for="(t, j) in missing[s]" :key="t"
                    ><template v-if="j">, </template
                    ><strong class="red">{{ t }}</strong></template
                  >
                  {{ missing[s].length > 1 ? "have" : "has" }} no article yet.
                </p>
                <div class="chips">
                  <button
                    v-for="t in missing[s]"
                    :key="t"
                    type="button"
                    class="btn small"
                    @click="defineMissing(t)"
                  >
                    Define {{ missing[s].length > 1 ? t : "" }} now
                  </button>
                  <button
                    type="button"
                    class="btn ghost small"
                    @click="later(i)"
                  >
                    Later
                  </button>
                </div>
              </template>
            </CiteRow>
          </ol>
          <p v-if="setAsideNote" class="hint">{{ setAsideNote }}</p>
          <div class="row">
            <input
              v-model="english"
              class="english"
              type="text"
              aria-label="Add a statement"
              :placeholder="`In English or SUO-KIF, e.g. (located ${name || 'Term'} Maryland)`"
              @keydown.enter.prevent="addStatement"
            />
            <button
              class="btn ghost small"
              type="button"
              :disabled="busy || !english.trim()"
              @click="addStatement"
            >
              Add
            </button>
          </div>
        </div>

        <div class="field">
          <h3>Written as</h3>
          <pre class="kif" v-html="preview"></pre>
        </div>

        <div class="row actions">
          <label for="new-term-file" class="hint">Add to</label>
          <select id="new-term-file" v-model="file" @change="filePicked = true">
            <option v-for="c in kb.constituents" :key="c.file" :value="c.file">
              {{ c.name
              }}{{
                c.file === site?.file
                  ? `, after ${parent.trim()}`
                  : ", at the end"
              }}
            </option>
            <option :value="NEW_FILE">A new file…</option>
          </select>
          <input
            v-if="file === NEW_FILE"
            v-model="newFileName"
            class="new-file-name"
            aria-label="New file name"
            :placeholder="newFile"
            spellcheck="false"
          />
          <span class="spacer"></span>
          <BusyButton
            :busy="busy"
            label="Create article"
            busy-label="Saving…"
            :disabled="!!problem || !file"
            @click="save"
          />
        </div>
        <p v-if="error" class="error-text">{{ error }}</p>
        <p v-else-if="problem" class="hint">{{ problem }}</p>
      </template>
    </Card>
    <DefineDialogue
      v-if="helping"
      :draft="draft"
      :define-now="props.defineNow ?? defineOver"
      @close="helping = false"
    />
    <BaseDialog
      :model-value="definingOpen"
      width="min(1200px, 96vw)"
      class="define-dialog"
      @update:model-value="(open: boolean) => !open && endDefining(null)"
    >
      <template #heading>
        <div class="define-head">
          <h3>New article, for {{ name }}</h3>
          <button
            type="button"
            class="close"
            title="Close"
            aria-label="Close"
            @click="endDefining(null)"
          >
            &times;
          </button>
        </div>
      </template>
      <PediaNewTerm
        v-if="definingNow"
        :key="definingNow"
        :words="wordsOf(definingNow)"
        :for-term="name"
        @saved="endDefining"
      />
    </BaseDialog>
  </div>
</template>

<style scoped>
.new-term-page.helping {
  display: grid;
  grid-template-columns: minmax(0, 1fr) minmax(300px, 420px);
  align-items: start;
  gap: 16px;
}
.new-term-page.helping > :deep(.define) {
  position: sticky;
  top: calc(var(--sticky-top, 0px) + 8px);
}
/* Phones: the dialogue comes first, the article it fills under it. */
@media (max-width: 760px) {
  .new-term-page.helping {
    display: flex;
    flex-direction: column-reverse;
  }
  .new-term-page.helping > :deep(.define) {
    position: static;
  }
}
.top {
  margin: 0;
}
.waiting {
  margin: 0 0 8px;
  padding: 0;
  list-style: none;
  font-size: 13px;
}
.waiting li {
  display: flex;
  align-items: center;
  gap: 8px;
}
.waiting span {
  flex: 1;
}
/* In the chat the card has no page of its own. */
.in-chat > .new-term {
  margin: 0;
  box-shadow: none;
}
.ai-cta {
  display: flex;
  align-items: center;
  gap: 10px;
  width: 100%;
  margin: 4px 0 8px;
  padding: 10px 12px;
  border: 1px solid color-mix(in srgb, var(--accent) 35%, var(--line));
  border-radius: 12px;
  background: color-mix(in srgb, var(--accent) 7%, var(--bg));
  color: var(--fg);
  font: inherit;
  text-align: left;
  cursor: pointer;
}
.ai-cta:hover:not(:disabled) {
  border-color: var(--accent);
}
.ai-cta:disabled {
  cursor: default;
  opacity: 0.75;
}
.ai-cta svg {
  flex: none;
  fill: var(--accent);
}
.ai-cta span {
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.ai-cta small {
  color: var(--muted);
  font-size: 12px;
}
.senses {
  display: flex;
  flex-direction: column;
  gap: 6px;
  margin: 0;
  padding: 0;
  list-style: none;
}
.senses li {
  display: flex;
  align-items: baseline;
  gap: 8px;
}
.senses .gloss {
  color: var(--muted);
  font-size: 13px;
}
.sense {
  padding: 8px 10px;
  border: 1px solid var(--line);
  border-radius: 8px;
  background: var(--bg);
  font-size: 14px;
}
.sense p {
  margin: 0 0 4px;
}
.sense .pos,
.sense .maps {
  color: var(--muted);
}
button.link {
  padding: 0;
  border: none;
  background: none;
  color: var(--accent);
  font: inherit;
  font-size: 13px;
  cursor: pointer;
}
.red-links {
  margin: 6px 0 4px;
  font-size: 13px;
}
.red {
  color: var(--bad);
  font-family: var(--mono);
}
.define-dialog {
  height: min(860px, 90vh);
}
.define-head {
  display: flex;
  align-items: center;
  margin-bottom: 12px;
}
.define-head h3 {
  margin: 0;
  font-size: 14px;
}
.close {
  margin-left: auto;
  font: inherit;
  font-size: 20px;
  line-height: 1;
  background: none;
  border: none;
  color: var(--muted);
  cursor: pointer;
}
.close:hover {
  color: var(--fg);
}
.statements {
  display: flex;
  flex-direction: column;
  gap: 8px;
  margin: 0 0 8px;
  padding: 0;
  list-style: none;
}
.statements > :deep(li) {
  position: relative;
  padding: 8px 84px 8px 10px;
  border: 1px solid var(--line);
  border-radius: 8px;
  background: var(--bg);
}
.statements :deep(.ref-meta) {
  position: absolute;
  top: 6px;
  right: 6px;
  margin: 0;
}
.name {
  width: 100%;
  box-sizing: border-box;
  margin: 2px 0 6px;
  padding: 4px 6px;
  font-family: Georgia, "Times New Roman", serif;
  font-size: 30px;
  font-weight: 600;
}
.field {
  margin: 12px 0;
}
.field h3 {
  font-size: 11px;
  text-transform: uppercase;
  letter-spacing: 0.04em;
  color: var(--muted);
  margin: 0 0 4px;
}
.field input,
.field textarea {
  box-sizing: border-box;
  width: 100%;
}
.row .english {
  flex: 1 1 240px;
  width: auto;
  min-width: 0;
}
.field textarea {
  font: inherit;
  resize: vertical;
  field-sizing: content;
  min-height: 60px;
}
.field img {
  display: block;
  max-width: 100%;
  max-height: 220px;
  margin-top: 8px;
  border-radius: 8px;
}
.chips {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
}
.field textarea + .chips,
.chips + .chips {
  align-items: center;
  margin-top: 6px;
}
.chips button[aria-pressed="true"] {
  color: var(--accent);
  border-color: var(--accent);
}
.row {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px;
}
.row .parent {
  flex: 1 1 200px;
  width: auto;
  min-width: 0;
  font-family: var(--mono);
}
.seg button {
  padding: 4px 12px;
  font-size: 13px;
}
.kif {
  margin: 0;
  padding: 8px 6px;
  min-height: 1.4em;
  background: var(--bg);
  font-family: var(--mono);
  font-size: 12px;
  white-space: pre-wrap;
  overflow-wrap: anywhere;
}
.actions select {
  flex: 0 1 320px;
  min-width: 0;
}
.actions .new-file-name {
  flex: 0 1 200px;
  min-width: 0;
}
.spacer {
  flex: 1 1 auto;
}
.error-text {
  margin: 6px 0 0;
  color: var(--bad);
  font-size: 13px;
}
</style>
