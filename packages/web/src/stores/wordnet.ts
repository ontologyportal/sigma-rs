/** The WordNet-SUMO synonym lexicon: fetching the upstream mapping files and
 *  installing/clearing them in the worker's session. They are files of the
 *  upstream SUMO repo like its KIF constituents (see `WORDNET_DIR`): read at
 *  the commit those are, kept beside them in the KB cache, and brought up to
 *  date by the same update check (stores/kb.ts `checkGitSource`).
 *
 *  The four mapping files are also tracked changes (see stores/changes.ts),
 *  named by repo path: the WordNet tab rewrites a synset's anchors here, the
 *  saved text outranks upstream on the next fetch, and the Contribute panel
 *  proposes it like any edited constituent. */

import { defineStore } from "pinia";
import { toRaw } from "vue";
import { call } from "../services/sigma";
import { fetchText } from "../services/sources";
import {
  cachedFilePath,
  hasCachedText,
  readCachedText,
  writeCachedText,
} from "../services/kb-cache";
import { NATIVE_ENGINE, WORDNET_DIR, WORDNET_ENABLED_KEY } from "../constants";
import { GitOrigin } from "../models/Origin";
import { useChangesStore } from "./changes";
import { useKBStore } from "./kb";
import {
  rewriteAnchors,
  synsetKey,
  type Anchor,
} from "../utils/wordnetMappings";
import type { WordNetFiles } from "sigmakee/sdk";

/** The four required mapping files, in `(file name, pos)` order -- mirrors
 *  `MAPPING_FILES` in crates/sdk/src/lexicon.rs. */
type MappingPos = "noun" | "verb" | "adj" | "adv";
const MAPPING_FILES: [string, MappingPos][] = [
  ["WordNetMappings30-noun.txt", "noun"],
  ["WordNetMappings30-verb.txt", "verb"],
  ["WordNetMappings30-adj.txt", "adj"],
  ["WordNetMappings30-adv.txt", "adv"],
];
const INDEX_SENSE = "index.sense";
const EXC_FILES = ["noun.exc", "verb.exc"];
/** CELT's proper-name list -- mirrors `load_first_name_genders` in
 *  crates/sdk/src/lexicon.rs. */
const FIRST_NAMES = "FirstNames.csv";
let installation: Promise<void> | null = null;
/** The texts being read, while they are. */
let reading: Promise<WordNetPayload> | null = null;
/** How long after the last mapping edit the worker's lexicon is rebuilt. */
const RELOAD_DELAY_MS = 800;
let reloadTimer: ReturnType<typeof setTimeout> | null = null;
let saving: Promise<unknown> = Promise.resolve();
/** Each mapping file's text split into lines, kept in step with edits so a
 *  one-line rewrite never re-splits a 15 MB file. */
const lineCache = new Map<string, { text: string; lines: string[] }>();

/** A mapping file's repo path -- also its tracked-change name. */
export const wordnetPath = (file: string) => `${WORDNET_DIR}/${file}`;

const fileByPath = (path: string) =>
  MAPPING_FILES.find(([file]) => wordnetPath(file) === path);

/** Whether `name` is one of the four tracked mapping files. */
export const isWordNetFile = (name: string) => !!fileByPath(name);

/** Every file the lexicon is built from, by repo path. */
const SOURCE_FILES = [
  ...MAPPING_FILES.map(([file]) => file),
  INDEX_SENSE,
  ...EXC_FILES,
  FIRST_NAMES,
].map(wordnetPath);

/** Whether repo path `path` is one of the files the lexicon is built from. */
export const isWordNetSource = (path: string) => SOURCE_FILES.includes(path);

/** Upstream's text of each source file read this session. */
const upstream = new Map<string, string>();
/** The source files whose cached copy is `upstream`'s text. */
const onDisk = new Set<string>();

/** The cache was cleared: no source file has a cached copy any more. */
export function forgetCachedCopies() {
  onDisk.clear();
}

/** Upstream's `path`: its cached copy, else fetched at the commit the KB's
 *  own upstream files are read at, and cached. */
async function readUpstream(path: string): Promise<string> {
  const cached = await readCachedText(path);
  if (cached !== null) {
    upstream.set(path, cached);
    onDisk.add(path);
    return cached;
  }
  const origin = GitOrigin.default();
  const text = await fetchText(
    origin.rawUrl(path, useKBStore().pinnedRef(origin)),
  );
  upstream.set(path, text);
  keep(path, text);
  return text;
}

/** Cache `text` as upstream's `path`, without waiting for the write. */
function keep(path: string, text: string) {
  onDisk.delete(path);
  writeCachedText(path, text).then(
    () => {
      if (upstream.get(path) === text) onDisk.add(path);
    },
    (e) => console.warn(`WordNet: ${path} was not cached`, e),
  );
}

/** `payload` as the engine takes it. The native engine reads a file whose
 *  cached copy is current from disk itself rather than be sent megabytes of
 *  text (on Android, in thousands of pieces). */
function forEngine(payload: WordNetPayload): WordNetFiles {
  const files = { ...toRaw(payload) };
  if (!NATIVE_ENGINE) return files;
  const slot = (path: string, text: string | undefined) =>
    text !== undefined && upstream.get(path) === text && onDisk.has(path)
      ? ({ file: cachedFilePath(path) } as unknown as string)
      : text;
  for (const [file, pos] of MAPPING_FILES)
    files[pos] = slot(wordnetPath(file), files[pos])!;
  files.indexSense = slot(wordnetPath(INDEX_SENSE), files.indexSense);
  return files;
}

/** What the native engine is sent to build the lexicon from the cached
 *  files alone, none of them read here: null when a mapping file has a
 *  saved edit (sent as text) or is not cached yet. */
async function cachedForEngine(): Promise<WordNetFiles | null> {
  if (!NATIVE_ENGINE) return null;
  const changes = useChangesStore();
  const ref = async (name: string) => {
    const path = wordnetPath(name);
    return (await hasCachedText(path))
      ? ({ file: cachedFilePath(path) } as unknown as string)
      : undefined;
  };
  if (MAPPING_FILES.some(([file]) => changes.record(wordnetPath(file), "sumo")))
    return null;
  const [noun, verb, adj, adv, indexSense, firstNames, ...exceptions] =
    await Promise.all(
      [
        ...MAPPING_FILES.map(([file]) => file),
        INDEX_SENSE,
        FIRST_NAMES,
        ...EXC_FILES,
      ].map(ref),
    );
  if (!noun || !verb || !adj || !adv) return null;
  return {
    noun,
    verb,
    adj,
    adv,
    indexSense,
    firstNames,
    // The engine joins a list's texts, as `exceptionsText` does.
    exceptions: exceptions.filter(Boolean) as unknown as string,
  };
}

/** The exception lists' texts, joined as the engine takes them. */
const exceptionsText = () =>
  EXC_FILES.flatMap((name) => upstream.get(wordnetPath(name)) ?? []).join("\n");

function linesOf(file: string, text: string): string[] {
  const cached = lineCache.get(file);
  if (cached?.text === text) return cached.lines;
  const lines = text.split("\n");
  lineCache.set(file, { text, lines });
  return lines;
}

/** Byte size of `text` as UTF-8 -- `.length` undercounts any non-ASCII
 *  content (rare in these files, but the glosses do carry the occasional
 *  accented name or symbol). */
function byteSize(text: string): number {
  return new TextEncoder().encode(text).length;
}

export interface WordNetFile {
  name: string;
  size: number;
}

/** The mapping-file texts the `loadWordNet` RPC installs -- the SDK's own
 *  shape, so the payload this store assembles is the payload the worker
 *  takes. */
type WordNetPayload = WordNetFiles;

export const useWordNetStore = defineStore("wordnet", {
  state: () => ({
    /** Persisted on/off for the synonym-search lexicon. Defaults on; only
     *  the literal string 'false' turns it off. */
    enabled: localStorage.getItem(WORDNET_ENABLED_KEY) !== "false",
    /** [{ name, size }] the mapping files last fetched this session, for the
     *  Knowledge base tab's WordNet view. Empty before the first fetch resolves. */
    files: [] as WordNetFile[],
    /** The fetched-and-parsed payload, cached for the life of the page so a
     *  later reinstall (session rebuild, re-enabling) never re-fetches the
     *  ~23 MB of mapping text. */
    payload: null as WordNetPayload | null,
    installed: false,
    loading: false,
    /** Upstream text per mapping file name, for files fetched from upstream
     *  this session -- the base a first edit is stamped with. */
    pristine: {} as Record<string, string>,
    /** Bumped on every mapping edit, for views that derive from the texts. */
    revision: 0,
  }),
  getters: {
    /** The mapping files as tracked files, once fetched. */
    trackedFiles(state): { name: string; origin: GitOrigin; text: string }[] {
      const payload = state.payload;
      if (!payload) return [];
      const origin = GitOrigin.default();
      return MAPPING_FILES.map(([file, pos]) => ({
        name: wordnetPath(file),
        origin,
        text: payload[pos],
      }));
    },
  },
  actions: {
    setEnabled(enabled: boolean) {
      this.enabled = enabled;
      try {
        localStorage.setItem(WORDNET_ENABLED_KEY, String(enabled));
      } catch {
        /* private mode */
      }
    },

    /** Read (or reuse this session's read of) the files the lexicon is
     *  built from -- a saved edit, else upstream's cached copy, else a fetch
     *  -- and populate `files` with their sizes. */
    async fetchPayload(): Promise<WordNetPayload> {
      if (this.payload) return this.payload;
      reading ??= this.readPayload().finally(() => (reading = null));
      return reading;
    },

    /** `fetchPayload`'s one read of the texts. */
    async readPayload(): Promise<WordNetPayload> {
      const changes = useChangesStore();
      const pristine: Record<string, string> = {};
      const optional = (name: string) =>
        readUpstream(wordnetPath(name)).then(
          (text) => ({ name, text }),
          () => null,
        );
      // One round for all of them; Promise.all keeps the declared order, so
      // `files` stays in a stable order.
      const [texts, indexSense, excHits, firstNames] = await Promise.all([
        Promise.all(
          MAPPING_FILES.map(async ([name, pos]) => {
            const edited = await changes.readEdit(wordnetPath(name), "sumo");
            if (edited !== null) return [edited, pos, name] as const;
            const text = await readUpstream(wordnetPath(name));
            pristine[name] = text;
            return [text, pos, name] as const;
          }),
        ),
        optional(INDEX_SENSE),
        Promise.all(EXC_FILES.map(optional)).then((hits) =>
          hits.filter((r) => r !== null),
        ),
        optional(FIRST_NAMES),
      ]);
      const size = ({ name, text }: { name: string; text: string }) => ({
        name,
        size: byteSize(text),
      });

      const byPos = Object.fromEntries(texts.map(([text, pos]) => [pos, text]));
      this.payload = {
        noun: byPos.noun,
        verb: byPos.verb,
        adj: byPos.adj,
        adv: byPos.adv,
        indexSense: indexSense?.text,
        exceptions: excHits.map((r) => r.text).join("\n"),
        firstNames: firstNames?.text,
      };
      this.pristine = pristine;
      this.files = [
        ...texts.map(([text, , name]) => size({ name, text })),
        ...[indexSense, ...excHits, firstNames].flatMap((r) =>
          r ? [size(r)] : [],
        ),
      ];
      return this.payload;
    },

    /** The source files read this session, by repo path -- what the update
     *  check compares with upstream's next commit. */
    sourcePaths(): string[] {
      if (!this.payload) return [];
      return SOURCE_FILES.filter(
        (path) => isWordNetFile(path) || upstream.has(path),
      );
    },

    /** A source file's text as the lexicon is built from it, or null. */
    currentText(path: string): string | null {
      return this.fileText(path) ?? upstream.get(path) ?? null;
    },

    /** Take upstream's new text of source file `path` from an update check,
     *  as a KB file's update is taken (retiring a local edit of it), keep
     *  it cached, and rebuild the lexicon. */
    async applyUpstream(path: string, text: string): Promise<void> {
      const payload = this.payload;
      if (!payload || !isWordNetSource(path)) return;
      upstream.set(path, text);
      keep(path, text);
      const entry = fileByPath(path);
      if (entry) {
        const [file, pos] = entry;
        this.pristine[file] = text;
        payload[pos] = text;
        this.revision += 1;
        await useChangesStore().forget(path, "sumo");
      } else if (path === wordnetPath(INDEX_SENSE)) payload.indexSense = text;
      else if (path === wordnetPath(FIRST_NAMES)) payload.firstNames = text;
      else payload.exceptions = exceptionsText();
      const name = path.slice(WORDNET_DIR.length + 1);
      this.files = this.files.some((f) => f.name === name)
        ? this.files.map((f) =>
            f.name === name ? { name, size: byteSize(text) } : f,
          )
        : [...this.files, { name, size: byteSize(text) }];
      this.scheduleReload();
    },

    /** Fetch + install the lexicon into the worker's current session.
     *  Best-effort: WordNet synonym expansion is an optional search
     *  enhancement, never a hard dependency of a usable KB, so a fetch/
     *  install failure is logged and swallowed. No-op when disabled. */
    async install() {
      if (!this.enabled || this.installed) return;
      if (installation) return installation;
      this.loading = true;
      installation = (async () => {
        try {
          // The native engine reads cached files itself: the texts are
          // read here only once something needs them (`fetchPayload`).
          const files =
            (!this.payload && (await cachedForEngine())) ||
            forEngine(await this.fetchPayload());
          if (!this.enabled) return;
          await call("loadWordNet", files);
          this.installed = true;
        } catch (e) {
          console.warn("WordNet lexicon install failed:", e);
        } finally {
          this.loading = false;
          installation = null;
        }
      })();
      return installation;
    },

    /** Restore a used lexicon after session replacement, without first-use downloads. */
    async reinstall() {
      const used = this.installed || !!this.payload;
      this.installed = false;
      if (used) await this.install();
    },

    /** Drop the currently installed lexicon from the worker's session. */
    async clear() {
      await installation;
      if (reloadTimer) clearTimeout(reloadTimer);
      reloadTimer = null;
      await call("clearWordNet");
      this.installed = false;
    },

    /** A mapping file's current text by repo path, or null if not fetched. */
    fileText(path: string): string | null {
      const entry = fileByPath(path);
      return entry && this.payload ? this.payload[entry[1]] : null;
    },

    /** Line `line` (1-based) of mapping file `file` (a
     *  `WordNetMappings30-*.txt` name), or null if not loaded. */
    lineAt(file: string, line: number): string | null {
      const text = this.fileText(wordnetPath(file));
      return text === null ? null : (linesOf(file, text)[line - 1] ?? null);
    },

    /** Upstream's text for a mapping file: the copy fetched this session, or
     *  a fresh read when the session started from a saved edit. */
    async baseText(path: string): Promise<string> {
      const entry = fileByPath(path);
      const fetched = entry ? this.pristine[entry[0]] : undefined;
      return fetched ?? useChangesStore().fetchUpstreamText(path);
    },

    /**
     * Replace the SUMO anchors of the synset at `line` of mapping file `file`
     * (a `WordNetMappings30-*.txt` name, as `WordNetSense.file` reports it)
     * and save. `key` is the synset's id (`02084071-n`); a line that no
     * longer holds it -- the file was replaced since the sense was looked up
     * -- is refused rather than rewriting the wrong record.
     */
    async setMappings(
      file: string,
      line: number,
      key: string,
      anchors: Anchor[],
    ): Promise<void> {
      const path = wordnetPath(file);
      await this.fetchPayload();
      const text = this.fileText(path);
      if (text === null) throw new Error(`${file} is not loaded`);
      const lines = linesOf(file, text);
      const old = lines[line - 1];
      if (old === undefined || synsetKey(old) !== key)
        throw new Error(
          `${file} changed since ${key} was looked up -- search again.`,
        );
      const updated = rewriteAnchors(old, anchors);
      if (updated === old) return;
      lines[line - 1] = updated;
      const next = lines.join("\n");
      lineCache.set(file, { text: next, lines });
      await this.saveFile(path, next);
    },

    /**
     * Save a mapping file's full text: update the payload, record it as a
     * tracked change (stored in OPFS, so it survives a reload), and rebuild
     * the worker's lexicon once edits pause. Saves are serialized so two
     * quick edits never interleave their OPFS writes.
     */
    async saveFile(path: string, text: string): Promise<void> {
      if (this.installed) await this.fetchPayload();
      const entry = fileByPath(path);
      if (!entry || !this.payload)
        throw new Error(`${path} is not a loaded WordNet mapping file`);
      const [file, pos] = entry;
      this.payload[pos] = text;
      this.revision += 1;
      const pristine = this.pristine[file];
      const save = saving.then(() =>
        useChangesStore().recordSave(path, "sumo", text, pristine),
      );
      saving = save.catch(() => {});
      this.scheduleReload();
      await save;
    },

    /** Rebuild the worker's lexicon from the current texts after edits pause. */
    scheduleReload() {
      if (reloadTimer) clearTimeout(reloadTimer);
      reloadTimer = setTimeout(() => {
        reloadTimer = null;
        if (!this.installed || !this.payload) return;
        call("loadWordNet", forEngine(this.payload)).catch((e) =>
          console.warn("WordNet lexicon reload failed:", e),
        );
      }, RELOAD_DELAY_MS);
    },
  },
});
