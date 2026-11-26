/**
 * Tracked local changes: which loaded constituents differ from upstream, where
 * their unpushed text lives, and which ones are already proposed as a pull
 * request.
 *
 * Identity is the git blob SHA (`sha1("blob <len>\0<bytes>")`), computed here
 * from text the page already holds -- recording the version an edit started
 * from costs no API call, and one recursive tree read (`fetchSumoTree`)
 * supplies the current SHA of every upstream path at once.
 *
 * Every state the UI shows is DERIVED from three SHAs (base / saved /
 * upstream) plus an optional pull-request stamp; no state name is ever
 * stored. That is what makes a merged pull request resolve itself: upstream's
 * blob comes to match the saved one, and the record is simply dropped, with
 * no dependence on the PR poll having run.
 *
 * The desktop app's `project` files keep no records: they are saved to disk,
 * and their rows come from git -- the blob in `HEAD` as the base, the file on
 * disk as saved, the branch's upstream as upstream (stores/project.ts).
 *
 * `sumo`-origin text lives in its own OPFS directory, deliberately NOT in the
 * KB snapshot cache: that cache is discarded wholesale whenever upstream's
 * HEAD moves (see services/kb-cache.ts), which would otherwise take every
 * unpushed edit with it.
 */

import { defineStore } from "pinia";
import { gitlabTree, gitlabText } from "../api/gitlab";
import { EDITS_KEY, rawUrl } from "../constants";
import { GitOrigin, originForKind, type OriginKind } from "../models/Origin";
import {
  fetchBlobText,
  fetchPullRequest,
  fetchSumoTree,
  fetchRepoTree,
} from "../api/github";
import type { PullRequest } from "../api/github";
import { useBootStore } from "./boot";
import { useKBStore } from "./kb";
import {
  isTestFile,
  testDialect,
  useTestsStore,
  type SavedTest as SavedTarget,
} from "./tests";
import { isWordNetFile, useWordNetStore } from "./wordnet";
import { useProjectStore } from "./project";

const EDITS_DIR = "edits";

/** Encode a constituent name into a single OPFS-safe path segment: some SUMO
 *  constituents live in a repo subdirectory (`development/Muscles.kif`), and
 *  `getFileHandle` accepts exactly one path component. */
export function opfsSafeName(name: string): string {
  return encodeURIComponent(name);
}

const key = (name: string, origin: OriginKind) => `${origin}:${name}`;

export interface ProposedInfo {
  number: number;
  url: string;
  branch: string;
  headOwner: string;
  blobSha: string;
}

export interface PrClosedInfo {
  number: number;
  url: string;
  merged: boolean;
}

/** One tracked constituent. `path` is where it goes upstream (== name for
 *  'sumo'); `baseBlobSha` is the upstream version this edit started from and
 *  `savedBlobSha` what is actually stored right now. */
export interface ChangeRecord {
  name: string;
  origin: OriginKind;
  path: string;
  baseBlobSha: string | null;
  savedBlobSha: string | null;
  savedAt: number;
  proposed: ProposedInfo | null;
  prClosed: PrClosedInfo | null;
  /** Destination of a directly pushed local upload or URL file. */
  pushed?: {
    service?: "github" | "gitlab";
    server?: string;
    owner: string;
    repo: string;
    branch: string;
  };
}

/**
 * One row per file the user has something unpushed in, carrying a derived
 * state:
 *   modified - differs from upstream, not proposed
 *   amended  - proposed, then edited again (the PR is behind the local copy)
 *   review   - proposed, unchanged since
 *   local    - a local upload or new file, never proposed
 * plus an orthogonal `stale` flag: upstream moved under an edit that started
 * from an older version.
 */
export interface ChangeRow {
  name: string;
  origin: OriginKind;
  path: string;
  baseBlobSha?: string | null;
  savedBlobSha?: string | null;
  savedAt?: number;
  proposed: ProposedInfo | null;
  prClosed?: PrClosedInfo | null;
  upstream: string | null;
  stale: boolean;
  state: "modified" | "amended" | "review" | "local";
}

/** A row the user still has to do something about -- what the badge counts.
 *  Files in review are deliberately excluded: counting them would leave the
 *  badge permanently lit after any successful contribution. */
export const isActionable = (row: ChangeRow) =>
  row.state === "modified" || row.state === "amended";

/** The git blob SHA of `text`, or null where SubtleCrypto is unavailable (an
 *  insecure context) -- callers degrade to "no staleness detection", never to
 *  a wrong answer. */
export async function blobSha(text: string): Promise<string | null> {
  if (!globalThis.crypto?.subtle) return null;
  const body = new TextEncoder().encode(text);
  const header = new TextEncoder().encode(`blob ${body.length}\0`);
  const buf = new Uint8Array(header.length + body.length);
  buf.set(header);
  buf.set(body, header.length);
  const digest = await crypto.subtle.digest("SHA-1", buf);
  return [...new Uint8Array(digest)]
    .map((b) => b.toString(16).padStart(2, "0"))
    .join("");
}

function loadIndex(): Record<string, ChangeRecord> {
  try {
    return JSON.parse(localStorage.getItem(EDITS_KEY) || "null") || {};
  } catch {
    return {};
  }
}

// Lazily opened, separate from the top-level OPFS dir 'file'-origin uploads use.
let editsDir: FileSystemDirectoryHandle | null = null;

async function dir(): Promise<FileSystemDirectoryHandle> {
  if (editsDir) return editsDir;
  const boot = useBootStore();
  if (!boot.opfsRoot) throw new Error("File system not initialized yet");
  editsDir = await boot.opfsRoot.getDirectoryHandle(EDITS_DIR, {
    create: true,
  });
  return editsDir;
}

/** Where a tracked origin's unpushed text lives inside `edits/`. `sumo` keeps
 *  the bare name it has always used, so existing edits survive; other origins
 *  are prefixed, which `encodeURIComponent` makes unable to collide with it. */
function editFileName(name: string, origin: OriginKind): string {
  return opfsSafeName(origin === "sumo" ? name : `${origin}:${name}`);
}

/** Origins whose unpushed text `edits/` owns. `file` is excluded: an upload
 *  already lives in the library's own OPFS directory under its own name. */
function ownsText(origin: OriginKind): boolean {
  return origin === "sumo" || origin === "url";
}

/** Whether `rec.path` names a file in the repo, and so may be compared against
 *  `upstreamShas`. Always true for `sumo`; a local upload or url source only
 *  gets a repo path once `markProposed` has pushed it somewhere. */
export function hasRepoPath(
  rec: Pick<ChangeRecord, "origin" | "proposed"> & {
    prClosed?: PrClosedInfo | null;
  },
): boolean {
  return rec.origin === "sumo" || Boolean(rec.proposed || rec.prClosed);
}

async function writeEdit(name: string, origin: OriginKind, text: string) {
  const handle = await (
    await dir()
  ).getFileHandle(editFileName(name, origin), { create: true });
  const w = await handle.createWritable();
  await w.write(text);
  await w.close();
}

export const useChangesStore = defineStore("changes", {
  state: () => ({
    /** The record index, mirrored to localStorage. */
    index: loadIndex(),
    /** Upstream's current blob SHA per repo path, from the last tree read. */
    upstreamShas: {} as Record<string, string>,
  }),
  getters: {
    /** The tracking record for one constituent, or null if it has none. */
    record:
      (state) =>
      (name: string, origin: OriginKind): ChangeRecord | null =>
        state.index[key(name, origin)] || null,

    /** Upstream's current blob SHA for a repo path, or null when unknown (no
     *  tree read has succeeded yet). */
    upstreamSha:
      (state) =>
      (path: string): string | null =>
        state.upstreamShas[path] ?? null,

    /** Stable fingerprint of what is tracked and at which content -- folded
     *  into the KB snapshot cache's own fingerprint so a revert cannot be
     *  shadowed by a snapshot taken before it. The WordNet mapping files are
     *  left out: the snapshot never holds the lexicon. */
    fingerprint: (state) =>
      Object.values(state.index)
        .filter((r) => !isWordNetFile(r.name))
        .map((r) => `${r.origin}:${r.name}:${r.savedBlobSha || ""}`)
        .sort()
        .join("|"),

    /** Rows for every loaded constituent, imported test, and fetched WordNet
     *  mapping file with something unpushed (see `ChangeRow`), sorted by
     *  origin then name. */
    rows(state): ChangeRow[] {
      const kb = useKBStore();
      const files = [
        ...kb.constituents,
        ...useTestsStore().tests,
        ...useWordNetStore().trackedFiles,
      ];
      const loaded = new Set(files.map((c) => key(c.name, c.origin.kind)));
      const rows: ChangeRow[] = [];
      for (const rec of Object.values(state.index)) {
        if (!loaded.has(key(rec.name, rec.origin))) continue; // no longer in the KB
        if (rec.pushed && !rec.proposed && rec.savedBlobSha === rec.baseBlobSha)
          continue;
        const up = hasRepoPath(rec)
          ? (state.upstreamShas[rec.path] ?? null)
          : null;
        rows.push({
          ...rec,
          upstream: up,
          stale: Boolean(rec.baseBlobSha && up && up !== rec.baseBlobSha),
          state: rec.proposed
            ? rec.savedBlobSha === rec.proposed.blobSha
              ? "review"
              : "amended"
            : rec.origin === "sumo" || rec.pushed
              ? "modified"
              : "local",
        });
      }
      const git = useProjectStore().git;
      const disk = useProjectStore().shas;
      for (const c of git ? kb.constituents : []) {
        const file = git!.files[c.name];
        if (c.origin.kind !== "project" || !file) continue;
        const saved = disk[c.name] ?? null;
        if (file.head && saved === file.head) continue;
        rows.push({
          name: c.name,
          origin: "project",
          path: c.name,
          baseBlobSha: file.head,
          savedBlobSha: saved,
          proposed: null,
          prClosed: null,
          upstream: file.upstream,
          stale: Boolean(
            file.head && file.upstream && file.upstream !== file.head,
          ),
          // Never committed: a new file.
          state: file.head ? "modified" : "local",
        });
      }
      for (const c of files) {
        if (c.origin.kind !== "file" || state.index[key(c.name, c.origin.kind)])
          continue;
        rows.push({
          name: c.name,
          origin: "file",
          path: c.name,
          state: "local",
          stale: false,
          proposed: null,
          prClosed: null,
          upstream: null,
        });
      }
      return rows.sort(
        (a, b) =>
          a.origin.localeCompare(b.origin) || a.name.localeCompare(b.name),
      );
    },

    actionableCount(): number {
      return this.rows.filter(isActionable).length;
    },
  },
  actions: {
    /** The current text of a tracked file: a loaded constituent's, an
     *  imported test's, or a WordNet mapping file's. */
    trackedText(row: { name: string; origin: OriginKind }): string {
      if (isWordNetFile(row.name))
        return useWordNetStore().fileText(row.name) ?? "";
      if (isTestFile(row.name))
        return (
          useTestsStore().tests.find(
            (t) => t.name === row.name && t.origin.kind === row.origin,
          )?.text ?? ""
        );
      return useKBStore().find(row.name, row.origin)?.text ?? "";
    },

    /** The full source of a loaded constituent, test, or mapping file. */
    trackedOrigin(row: { name: string; origin: OriginKind }) {
      return [
        ...useKBStore().constituents,
        ...useTestsStore().tests,
        ...useWordNetStore().trackedFiles,
      ].find((c) => c.name === row.name && c.origin.kind === row.origin)
        ?.origin;
    },

    /** Save `text` as a tracked file through the store that owns it -- the
     *  KB for a constituent, the tests store for a test, the WordNet store
     *  for a mapping file. */
    async saveTracked(
      row: { name: string; origin: OriginKind },
      text: string,
    ): Promise<void> {
      if (isWordNetFile(row.name)) {
        await useWordNetStore().saveFile(row.name, text);
        return;
      }
      if (!isTestFile(row.name)) {
        await useKBStore().updateConstituentText(
          row.name,
          text,
          originForKind(row.origin),
        );
        return;
      }
      const tests = useTestsStore();
      const t = tests.tests.find(
        (t) => t.name === row.name && t.origin.kind === row.origin,
      );
      if (!t) throw new Error(`${row.name} is not imported`);
      await tests.saveCurrent(text, testDialect(row.name), {
        name: t.name,
        origin: { ...t.origin } as SavedTarget["origin"],
      });
    },

    persist(): void {
      localStorage.setItem(EDITS_KEY, JSON.stringify(this.index));
    },

    /** Drop a record and any text it owns. Does not persist -- callers batch that. */
    async dropRecord(rec: ChangeRecord): Promise<void> {
      if (ownsText(rec.origin)) {
        try {
          await (await dir()).removeEntry(editFileName(rec.name, rec.origin));
        } catch {
          /* nothing written yet, or already gone */
        }
      }
      delete this.index[key(rec.name, rec.origin)];
    },

    /**
     * Refresh tracked paths from their source repository branches, then drop
     * any record whose saved content is what upstream already holds (a landed
     * pull request, or an edit someone else committed verbatim).
     *
     * Best effort: a failed or rate-limited read leaves the previous SHAs in
     * place and reports nothing, since "we could not check" must not read as
     * "nothing changed upstream" anywhere downstream -- `upstreamSha`
     * returning null is what suppresses the stale flag.
     */
    async refreshUpstreamShas({
      force = false,
      always = false,
    }: { force?: boolean; always?: boolean } = {}): Promise<void> {
      // A record without a repo path must not be what sends us to the GitHub
      // API -- an unauthenticated read can come back 401/403 and prompt for a
      // login the user has no reason to be asked for. `always` is for a
      // caller that needs the tree regardless and is already signed in.
      const tracked = Object.values<ChangeRecord>(this.index);
      if (!always && !tracked.some(hasRepoPath)) return;
      let tree: Awaited<ReturnType<typeof fetchSumoTree>>;
      try {
        tree = await fetchSumoTree({ force });
      } catch {
        tree = [];
      }
      this.upstreamShas = Object.fromEntries(
        tree.filter((e) => e.type === "blob").map((e) => [e.path, e.sha]),
      );
      const sourceTrees = new Map<
        string,
        Promise<Awaited<ReturnType<typeof fetchRepoTree>>>
      >();
      for (const rec of tracked) {
        const origin = this.trackedOrigin(rec);
        if (origin?.kind !== "sumo") continue;
        const git = origin as GitOrigin;
        if (git.isDefault) continue;
        delete this.upstreamShas[rec.path];
        try {
          let pending = sourceTrees.get(git.id);
          if (!pending) {
            pending =
              git.service === "gitlab"
                ? gitlabTree(git)
                : fetchRepoTree(git.owner, git.repo, git.branch, { force });
            sourceTrees.set(git.id, pending);
          }
          const entries = await pending;
          const entry = entries.find(
            (e) => e.type === "blob" && e.path === git.pathOf(rec.name),
          );
          if (entry?.sha) this.upstreamShas[rec.path] = entry.sha;
        } catch {
          /* Retain local edits when their source is unavailable. */
        }
      }
      let dropped = false;
      for (const rec of Object.values<ChangeRecord>(this.index)) {
        // An unproposed url record's path is just its name; one that happens
        // to match a repo file would otherwise be dropped here, deleting an
        // edit that has nothing to do with that file.
        if (!hasRepoPath(rec)) continue;
        const up = this.upstreamSha(rec.path);
        if (up && up === rec.savedBlobSha) {
          await this.dropRecord(rec);
          dropped = true;
        }
      }
      if (dropped) this.persist();
    },

    /**
     * Poll the open pull requests this page opened. Merged ones normally clear
     * via the blob comparison above; this exists for the other endings --
     * closed without merging (the change is still the user's to carry), and
     * merged with modifications (upstream differs from what was pushed, so the
     * file goes back to looking modified and needs the reason shown).
     */
    async refreshProposals(): Promise<void> {
      const numbers = new Set(
        Object.values<ChangeRecord>(this.index)
          .filter((r) => r.proposed)
          .map((r) => r.proposed!.number),
      );
      let changed = false;
      for (const n of numbers) {
        let pr: PullRequest;
        try {
          pr = await fetchPullRequest(n);
        } catch {
          continue;
        }
        if (pr.state !== "closed") continue;
        for (const rec of Object.values<ChangeRecord>(this.index)) {
          if (rec.proposed?.number !== n) continue;
          rec.prClosed = {
            number: n,
            url: rec.proposed.url,
            merged: Boolean(pr.merged),
          };
          rec.proposed = null;
          changed = true;
        }
      }
      if (changed) this.persist();
    },

    /**
     * The unpushed text for a constituent whose origin `edits/` owns, or null
     * if it has none. `fromOrigin` consults this before fetching, which is what
     * keeps local work alive across a boot that re-fetches from upstream.
     */
    async readEdit(name: string, origin: OriginKind): Promise<string | null> {
      if (!ownsText(origin)) return null;
      if (!this.index[key(name, origin)]) return null; // untracked: never touch OPFS
      try {
        const handle = await (
          await dir()
        ).getFileHandle(editFileName(name, origin));
        return await (await handle.getFile()).text();
      } catch {
        return null;
      }
    },

    /** Stop tracking a constituent entirely (it was removed from the KB). */
    async forget(name: string, origin: OriginKind): Promise<void> {
      const rec = this.index[key(name, origin)];
      if (!rec) return;
      await this.dropRecord(rec);
      this.persist();
    },

    /**
     * Record that `text` was saved as `name`/`origin`, storing the text itself
     * for the origins `edits/` owns (local uploads already live in OPFS under
     * their own name).
     *
     * `pristine` is the content the buffer started from, used ONCE to stamp
     * the upstream version this edit descends from; later saves keep the
     * original stamp, so a file edited five times is still compared against
     * what upstream held when the user first touched it.
     *
     * Saving content that matches the recorded base, or that matches what
     * upstream holds now, stops the tracking instead of extending it -- which
     * makes "revert to upstream" and "take upstream's newer copy" the same
     * operation as an ordinary save, with no separate code path to keep
     * consistent.
     *
     * Returns the record, or null if nothing is tracked.
     */
    async recordSave(
      name: string,
      origin: OriginKind,
      text: string,
      pristine?: string,
    ): Promise<ChangeRecord | null> {
      const k = key(name, origin);
      const rec = this.index[k];
      // Local uploads are only tracked once they have been proposed upstream --
      // before that there is nothing to compare them against.
      if (!ownsText(origin) && !rec) return null;

      const path = rec?.path || name;
      const sha = await blobSha(text);
      const base =
        rec?.baseBlobSha ??
        (pristine === undefined ? null : await blobSha(pristine));
      // What upstream holds NOW. A url source not yet pushed to the repo has
      // no repo path, so its version signal is the content hash
      // `checkUrlSource` records instead.
      const up = rec?.pushed
        ? null
        : origin === "url" && !(rec && hasRepoPath(rec))
          ? (useKBStore().updateBaselines[`url:${name}`] ?? null)
          : this.upstreamSha(path);
      const backToUpstream =
        sha && ((up && sha === up) || (base && sha === base && !rec?.proposed));
      if (backToUpstream) {
        if (rec?.pushed) {
          if (ownsText(origin)) await writeEdit(name, origin, text);
          rec.savedBlobSha = sha;
          this.persist();
          return rec;
        }
        if (rec) {
          await this.dropRecord(rec);
          this.persist();
        }
        return null;
      }

      if (ownsText(origin)) await writeEdit(name, origin, text);
      this.index[k] = {
        name,
        origin,
        path,
        baseBlobSha: base,
        savedBlobSha: sha,
        savedAt: Date.now(),
        proposed: rec?.proposed || null,
        prClosed: rec?.prClosed || null,
        pushed: rec?.pushed,
      };
      this.persist();
      return this.index[k];
    },

    /**
     * Accept upstream's current version as the base of a tracked edit: the
     * user has seen that upstream moved and chose to keep their copy anyway,
     * so it stops reading as stale. Keeping local changes over a moved
     * upstream means the next pull request intentionally replaces the newer
     * upstream text. No-op when the record or upstream's SHA is unknown.
     */
    acknowledgeUpstream(name: string, origin: OriginKind): void {
      const rec = this.index[key(name, origin)];
      if (!rec) return;
      const up = this.upstreamSha(rec.path);
      if (!up || rec.baseBlobSha === up) return;
      rec.baseBlobSha = up;
      this.persist();
    },

    /** Clear uploaded edits while preserving saves made during the push.
     *  Local files retain their destination and base for subsequent pushes. */
    async markPushed(
      entries: {
        name: string;
        origin: OriginKind;
        path: string;
        blobSha: string;
      }[],
      target: {
        service?: "github" | "gitlab";
        server?: string;
        owner: string;
        repo: string;
        branch: string;
      },
    ) {
      for (const entry of entries) {
        const rec = this.record(entry.name, entry.origin);
        if (entry.origin !== "sumo") {
          this.index[key(entry.name, entry.origin)] = {
            name: entry.name,
            origin: entry.origin,
            path: entry.path,
            baseBlobSha: entry.blobSha,
            savedBlobSha: await blobSha(this.trackedText(entry)),
            savedAt: rec?.savedAt ?? Date.now(),
            proposed: rec?.proposed ?? null,
            prClosed: rec?.prClosed ?? null,
            pushed: {
              service: target.service,
              server: target.server,
              owner: target.owner,
              repo: target.repo,
              branch: target.branch,
            },
          };
        } else if (rec) {
          if (rec.savedBlobSha === entry.blobSha) await this.dropRecord(rec);
          else rec.baseBlobSha = entry.blobSha;
        }
      }
      this.persist();
    },

    /** Stamp every file just pushed with the pull request now carrying it. */
    markProposed(
      entries: {
        name: string;
        origin: OriginKind;
        path: string;
        blobSha: string;
      }[],
      pr: { number: number; url: string; branch: string; headOwner: string },
    ): void {
      for (const e of entries) {
        const k = key(e.name, e.origin);
        const rec: ChangeRecord = this.index[k] || {
          name: e.name,
          origin: e.origin,
          path: e.path,
          baseBlobSha: null,
          savedBlobSha: e.blobSha,
          savedAt: Date.now(),
          proposed: null,
          prClosed: null,
        };
        rec.path = e.path;
        rec.savedBlobSha = e.blobSha;
        rec.prClosed = null;
        rec.proposed = {
          number: pr.number,
          url: pr.url,
          branch: pr.branch,
          headOwner: pr.headOwner,
          blobSha: e.blobSha,
        };
        this.index[k] = rec;
      }
      this.persist();
    },

    /**
     * Upstream's current content for a tracked path. Read by blob SHA where
     * one is known, so the text is exactly the version the staleness check
     * compared against rather than whatever the raw CDN is serving this second.
     */
    async fetchUpstreamText(path: string): Promise<string> {
      const rec = Object.values(this.index).find((rec) => rec.path === path);
      const origin = rec ? this.trackedOrigin(rec) : undefined;
      const git = origin?.kind === "sumo" ? (origin as GitOrigin) : undefined;
      if (git?.service === "gitlab")
        return gitlabText(git, git.pathOf(rec!.name));
      const sha = this.upstreamSha(path);
      if (sha) {
        const text = await fetchBlobText(sha, git?.owner, git?.repo);
        if (text !== null) return text;
      }
      const r = await fetch(
        git ? git.rawUrl(git.pathOf(rec!.name)) : rawUrl(path),
      );
      if (!r.ok) throw new Error(`${path}: HTTP ${r.status}`);
      return r.text();
    },
  },
});
