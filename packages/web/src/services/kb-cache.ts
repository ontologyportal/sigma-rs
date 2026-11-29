/**
 * KB boot cache (OPFS).
 *
 * Boot's expensive work is re-fetching every 'sumo'-origin file over HTTP and
 * re-running ingest+promote+validate from scratch. The engine can keep its KB
 * in a store directory instead (session.openStoreDir()/persist()), reading
 * sentences from it on demand; this cache pairs that store with a cached copy of each
 * 'sumo' file's text
 * (needed for the Edit tab / file-size display, which read `constituents[i]
 * .text` regardless of how the KB itself got built) so a matching boot can
 * skip BOTH the network fetch and the ingest+promote -- not just one of them.
 *
 * Validity: the cached upstream commit SHA must match the CURRENT SHA
 * (`sumo`-origin content is pinned to a commit, not versioned per-file), and
 * a fingerprint of the exact (name, origin) set loaded -- plus each tracked
 * local edit's content -- must match (a different file set, or a different
 * edit on top of it, obviously needs a different store). `file`-origin
 * text has no commit to pin to, so its cache freshness instead relies on
 * every mutation path (ingest/update/remove/reset) funnelling through
 * promoteAndValidate, which rewrites the cache after every successful
 * promote -- there is no separate "invalidate" step, just "always keep the
 * cache as fresh as the last successful promote".
 *
 * In the native apps the engine keeps the store among the app's own files
 * (crates/desktop/src/engine.rs) rather than in OPFS.
 *
 * `url`-origin constituents have no version signal at all (an arbitrary
 * link's content can change with nothing to detect it against), so their
 * presence disables caching for that boot entirely rather than risk serving
 * stale content silently.
 */

import { call } from "./sigma";
import { fromOrigin } from "./sources";
import { fetchLastCommitInfo } from "../api/github";
import { Constituent } from "../models/Constituent";
import { GitOrigin, originId, parseOrigin } from "../models/Origin";
import { useBootStore } from "../stores/boot";
import { useKBStore } from "../stores/kb";
import { useChangesStore, opfsSafeName } from "../stores/changes";
import { forgetCachedCopies } from "../stores/wordnet";

const SUMO_CACHE_DIR = "sumo-cache";
const SUMO_CACHE_META = "meta.json";
const SUMO_CACHE_STORE = "kb.lsm";
// What this cache kept the KB in before the store directory: a whole-KB
// snapshot, then a single store file. Removed on save.
const LEGACY_STORES = ["snapshot.bin", "kb.store"];

// Folded into the fingerprint. The store holds each constituent under its
// engine name, which `engineFile` derives rather than `saved` recording -- so
// a change to that derivation leaves `saved` identical and must bump this, or
// an upgrade restores a session whose names the new code cannot find.
const ENGINE_NAMES_VERSION = "engine-names-2";

// A save costs WORKER time (blocking every query behind it) plus a write of
// everything that changed, and only ever pays off on the next boot -- so a
// burst of mutations coalesces into one write instead of one write each.
const KB_CACHE_SAVE_DELAY_MS = 5000;

// Lazily opened, separate from the top-level OPFS dir 'file'-origin uploads
// already use.
let sumoCacheDirHandle: FileSystemDirectoryHandle | null = null;

// Whether the worker's session is attached to the store file. False when the
// file could not be opened (OPFS unavailable, or another tab holds it): the
// session then lives in memory only and nothing is cached.
let storeAttached = false;

// name -> the exact text last written to the cache this session.
const cachedText = new Map<string, string>();

async function getSumoCacheDir(): Promise<FileSystemDirectoryHandle> {
  if (sumoCacheDirHandle) return sumoCacheDirHandle;
  const boot = useBootStore();
  if (!boot.opfsRoot) throw new Error("File system not initialized yet");
  sumoCacheDirHandle = await boot.opfsRoot.getDirectoryHandle(SUMO_CACHE_DIR, {
    create: true,
  });
  return sumoCacheDirHandle;
}

async function writeOpfsFile(
  dir: FileSystemDirectoryHandle,
  name: string,
  contents: string | Uint8Array<ArrayBuffer>,
) {
  const handle = await dir.getFileHandle(name, { create: true });
  const w = await handle.createWritable();
  await w.write(contents);
  await w.close();
}

async function readOpfsText(
  dir: FileSystemDirectoryHandle,
  name: string,
): Promise<string> {
  return (await (await dir.getFileHandle(name)).getFile()).text();
}

/** Stable fingerprint of the current constituent SET (name+origin pairs) --
 *  changes on add/remove, independent of any file's content -- plus the
 *  tracked local edits, so a revert (which puts a `sumo` file back to
 *  upstream's text, leaving the commit SHA and the file set both unchanged)
 *  still invalidates the snapshot it no longer matches. */
function constituentsFingerprint(): string {
  const files = useKBStore()
    .saved.map((c) => `${originId(c.origin)}:${c.name}`)
    .sort()
    .join("|");
  return `${ENGINE_NAMES_VERSION}#${files}#${useChangesStore().fingerprint}`;
}

/** `false` when any loaded constituent has no stable version signal to cache
 *  against (`url` origin, or a git repo other than upstream -- only
 *  upstream's commit SHA is checked) -- caching is skipped entirely for that
 *  boot. A desktop project's KB is never cached: it is read from disk, and
 *  `saved` (what the fingerprint covers) is not what it holds. */
function kbCacheEligible(): boolean {
  const { saved, constituents } = useKBStore();
  const upstream = originId(GitOrigin.default());
  return (
    saved.length > 0 &&
    constituents.every((c) => c.origin.kind !== "project") &&
    saved.every(
      (c) => c.origin.kind === "file" || originId(c.origin) === upstream,
    )
  );
}

/**
 * Attempt a cache-hit boot: open the KB from the cached store and
 * populate `kb.constituents` from cached ('sumo') / OPFS ('file') text,
 * skipping the fetch+ingest+promote loop entirely.
 *
 * Returns `true` on success -- the caller skips straight past the fetch loop
 * and `reprocess()`. Returns `false` for any reason at all (no cache yet, a
 * stale one, a corrupt read, an unsupported browser) and touches no state
 * the normal boot path wouldn't also set, so the caller can unconditionally
 * fall through to it. Progress is reported through `onProgress` only once
 * the hit is confirmed, so a miss (the common case) leaves the boot store's
 * counters untouched for the fetch loop.
 */
export async function tryRestore(
  onProgress: (msg: string) => void,
): Promise<boolean> {
  if (!kbCacheEligible()) return false;
  const kb = useKBStore();
  // A pinned upstream (auto-check / no-check) is loaded at its accepted
  // commit, not the tip, so the cache is valid exactly when it holds that
  // commit -- however far upstream has moved since.
  const pinned = kb.pinnedRef(GitOrigin.default());
  // Offline / rate-limited: trust whatever's cached rather than fail the
  // whole boot -- the normal path needs this same network access anyway, so a
  // cache miss here doesn't cost anything a fresh boot wasn't already risking.
  let info: { sha: string | null } | null = null;
  if (!pinned)
    try {
      info = await fetchLastCommitInfo();
    } catch {
      info = null;
    }
  try {
    const dir = await getSumoCacheDir();
    const meta = JSON.parse(await readOpfsText(dir, SUMO_CACHE_META));
    if (
      pinned ? meta.commitSha !== pinned : info && meta.commitSha !== info.sha
    )
      return false;
    if (meta.fingerprint !== constituentsFingerprint()) return false;
    // A file served from its saved copy last time must be fetched again,
    // so its source gets another chance: take the normal boot path.
    if (meta.stale && Object.keys(meta.stale).length) return false;

    onProgress("Restoring from cache...");
    const { files } = await call("openStore", {
      dir: SUMO_CACHE_DIR,
      name: SUMO_CACHE_STORE,
      reset: false,
    });
    storeAttached = true;
    // The metadata can outlive the store it describes (a restored backup, a
    // store emptied for a rebuild that never finished).
    if (files === 0) return false;
    const built: Constituent[] = [];
    for (const { name, origin: json } of kb.saved) {
      const origin = parseOrigin(json, name);
      const text =
        origin.kind === "sumo"
          ? await readOpfsText(dir, opfsSafeName(name))
          : await fromOrigin(name, origin);
      if (origin.kind === "sumo") cachedText.set(name, text);
      built.push(new Constituent(name, origin, text));
    }
    kb.constituents = built;
    // The restored KB is already promoted -- this is the read-only structural
    // pass reprocess() would otherwise run, not a rebuild, so it's cheap.
    kb.diagnostics = (await call("validate")).diagnostics;
    onProgress("Cache restored");
    return true;
  } catch {
    return false; // no cache dir yet, a missing/corrupt entry, openStore rejected, ...
  }
}

/**
 * Start the normal (cache-miss) boot on an empty store, so the KB it builds
 * can be saved for the next boot. Best effort: when the store cannot be
 * opened the session stays in memory and saving is skipped.
 */
export async function startFreshStore(): Promise<void> {
  try {
    await call("openStore", {
      dir: SUMO_CACHE_DIR,
      name: SUMO_CACHE_STORE,
      reset: true,
    });
    storeAttached = true;
  } catch (e) {
    storeAttached = false;
    console.warn("KB cache: store unavailable, running in memory", e);
  }
}

/** The copy of upstream file `name` kept by the last cache save, or null
 *  when there is none -- the fallback when its source can't be fetched. */
export async function readCachedText(name: string): Promise<string | null> {
  try {
    return await readOpfsText(await getSumoCacheDir(), opfsSafeName(name));
  } catch {
    return null;
  }
}

/** Whether a copy of upstream file `name` is kept, without reading it. */
export async function hasCachedText(name: string): Promise<boolean> {
  try {
    await (await getSumoCacheDir()).getFileHandle(opfsSafeName(name));
    return true;
  } catch {
    return false;
  }
}

/** Keep `text` as the copy of upstream file `name` (`readCachedText`'s). */
export async function writeCachedText(name: string, text: string) {
  await writeOpfsFile(await getSumoCacheDir(), opfsSafeName(name), text);
}

/** Where `writeCachedText` keeps `name`, among the native app's files. */
export const cachedFilePath = (name: string) =>
  `${SUMO_CACHE_DIR}/${opfsSafeName(name)}`;

let saveTimer: ReturnType<typeof setTimeout> | undefined;
let saveScheduled = false;

/**
 * Persist the current, just-promoted KB as the cache for next boot. Best
 * effort and fire-and-forget from the caller's perspective: any failure
 * (OPFS quota, an unsupported browser, offline) just means the next boot
 * does a normal fetch+ingest -- never surfaced to the user.
 */
async function save() {
  saveScheduled = false;
  if (!storeAttached || !kbCacheEligible()) return;
  try {
    // The commit the loaded upstream text is at: the pinned one, else the tip
    // (what an unpinned boot fetched).
    const sha =
      useKBStore().pinnedRef(GitOrigin.default()) ??
      (await fetchLastCommitInfo())?.sha;
    if (!sha) return;
    const dir = await getSumoCacheDir();
    for (const { name, origin, text } of useKBStore().constituents) {
      // Upstream text cannot change within a session and a local edit changes
      // it at most once per save, so the comparison writes each file about
      // once rather than on every promote.
      if (origin.kind !== "sumo" || cachedText.get(name) === text) continue;
      await writeOpfsFile(dir, opfsSafeName(name), text);
      cachedText.set(name, text);
    }
    await call("persist");
    for (const legacy of LEGACY_STORES)
      await dir.removeEntry(legacy).catch(() => {
        /* already gone */
      });
    const stale = Object.fromEntries(
      useKBStore()
        .constituents.filter((c) => c.stale)
        .map((c) => [c.name, c.stale]),
    );
    await writeOpfsFile(
      dir,
      SUMO_CACHE_META,
      JSON.stringify({
        commitSha: sha,
        fingerprint: constituentsFingerprint(),
        stale,
      }),
    );
  } catch (e) {
    console.warn("KB cache: failed to save", e);
  }
}

/** Queue a cache write, coalescing a burst of mutations into one. */
export function scheduleSave(): void {
  saveScheduled = true;
  clearTimeout(saveTimer);
  saveTimer = setTimeout(save, KB_CACHE_SAVE_DELAY_MS);
}

/** Write the cache now instead of waiting out the debounce. A deliberate,
 *  infrequent user action (saving an edit) can afford to await this --
 *  unlike the debounce this replaces, it can't be lost to a page refresh
 *  that beats the timer (the `visibilitychange` flush is best-effort: it
 *  fires `save()` without awaiting it, so it can lose the race against
 *  teardown too). */
export async function flushSave(): Promise<void> {
  clearTimeout(saveTimer);
  await save();
}

/** Leaving the page must not lose a pending write -- the whole point of the
 *  cache is the boot after this one. Installs the visibilitychange flush and
 *  returns its remover; the app shell calls this once on mount. */
export function installFlushOnHide(): () => void {
  const onVisibilityChange = () => {
    if (document.visibilityState === "hidden" && saveScheduled) {
      clearTimeout(saveTimer);
      save();
    }
  };
  document.addEventListener("visibilitychange", onVisibilityChange);
  return () =>
    document.removeEventListener("visibilitychange", onVisibilityChange);
}

/** Settings-dialog maintenance action -- a manual escape hatch for a stale/
 *  corrupt cache. Only clears the persisted OPFS cache; the live in-memory
 *  KB is untouched, so a fresh boot (a manual reload) is what actually
 *  exercises the change. */
export async function clearCache(): Promise<void> {
  try {
    // The store's files are open in the worker and cannot be removed under
    // it; without the metadata beside it the next boot rebuilds it from
    // scratch.
    const dir = await getSumoCacheDir();
    const names: string[] = [];
    for await (const name of dir.keys())
      if (name !== SUMO_CACHE_STORE) names.push(name);
    for (const name of names) await dir.removeEntry(name, { recursive: true });
  } catch {
    // Nothing cached yet is not a failure -- either way the cache is now clear.
  }
  cachedText.clear();
  forgetCachedCopies();
}
