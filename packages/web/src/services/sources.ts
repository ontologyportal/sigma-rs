/** Resolving a constituent's text from wherever its `Origin` says it lives:
 *  a git repo, an arbitrary URL, or the OPFS-backed local library. */

import { gitlabText } from "../api/gitlab";
import type { GitOrigin, Origin, RemoteOrigin } from "../models/Origin";
import { useChangesStore } from "../stores/changes";
import { readProjectFile } from "./project";
import { useLibraryStore } from "../stores/library";

export async function fetchText(url: string): Promise<string> {
  const r = await fetch(url);
  if (!r.ok) throw new Error(`${url}: HTTP ${r.status}`);
  return r.text();
}

/** `name`'s text from `origin`. A git origin is read at `ref` (a commit
 *  SHA) when given, else at its branch tip. `upstream` bypasses saved git
 *  edits when preparing an explicitly requested branch replacement. */
export async function fromOrigin(
  name: string,
  origin: Origin,
  ref?: string,
  upstream = false,
): Promise<string> {
  switch (origin.kind) {
    case "sumo": {
      // An unpushed local edit outranks upstream. The edit store is separate
      // from the KB snapshot cache for exactly this reason: an upstream commit
      // discards that cache and sends every 'sumo' file back through here,
      // which would otherwise silently restore the pre-edit text.
      const edited = upstream
        ? null
        : await useChangesStore().readEdit(name, "sumo");
      if (edited !== null) return edited;
      const git = origin as GitOrigin;
      return git.service === "gitlab"
        ? gitlabText(git, git.pathOf(name), ref)
        : fetchText(git.rawUrl(git.pathOf(name), ref));
    }
    case "url": {
      const edited = await useChangesStore().readEdit(name, "url");
      if (edited !== null) return edited;
      return fetchText((origin as RemoteOrigin).url || name);
    }
    case "file":
      return useLibraryStore().readLocal(name);
    case "project":
      return (await readProjectFile(name)).text;
  }
}

/** Fetch every file's text, up to `limit` at once, returning texts in list
 *  order. A per-file failure is captured rather than thrown so one bad file
 *  cannot abandon the rest -- sequential fetching would make Full SUMO a
 *  minutes-long wait. `pin` names the commit to read an origin at (see
 *  `fromOrigin`); omitted, every file is read at its branch tip. `upstream`
 *  bypasses saved git edits, as in `fromOrigin`. */
export async function fetchAllTexts(
  files: { name: string; origin: Origin }[],
  limit: number,
  onDone: (done: number) => void,
  pin?: (origin: Origin) => string | undefined,
  upstream = false,
): Promise<(string | Error)[]> {
  const out = new Array<string | Error>(files.length);
  let next = 0;
  let done = 0;
  const worker = async () => {
    for (let i = next++; i < files.length; i = next++) {
      try {
        const { name, origin } = files[i];
        out[i] = await fromOrigin(name, origin, pin?.(origin), upstream);
      } catch (e) {
        out[i] = e instanceof Error ? e : new Error(String(e));
      }
      onDone(++done);
    }
  };
  await Promise.all(
    Array.from({ length: Math.min(limit, files.length) }, worker),
  );
  return out;
}
