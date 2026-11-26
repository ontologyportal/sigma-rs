<script setup lang="ts">
/**
 * Saved changes can be pushed to their source branch or proposed upstream
 * to `ontologyportal/sumo` through a pull request.
 *
 * The panel acts on a SELECTION, not on whichever file the editor happens to
 * show: every tracked change (see stores/changes.ts) is listed with a
 * checkbox, and the chosen files go up as one commit. What gets pushed is
 * each file's SAVED text, so a buffer with unsaved edits is refused rather
 * than silently contributing a stale version of a file the user is still
 * typing in.
 *
 * One submission is one branch. A selection spanning two open pull requests
 * has no single branch to commit on and is refused by name; a selection that
 * touches exactly one adds its commit to that branch, which updates the open
 * PR in place instead of opening a competing second one.
 */
import { computed, reactive, ref, watch } from "vue";
import GitLabLogin from "../GitLabLogin.vue";
import { gitlabPush } from "../../api/gitlab";
import BusyButton from "../BusyButton.vue";
import StatusLine from "../StatusLine.vue";
import { useStatus } from "../../composables/useStatus";
import { SUMO } from "../../constants";
import {
  contributeFiles,
  pushFiles,
  createBranchPullRequest,
} from "../../api/github";
import { useAuthStore } from "../../stores/auth";
import {
  useChangesStore,
  isActionable,
  hasRepoPath,
  type ChangeRow,
} from "../../stores/changes";
import { GitOrigin, type Origin } from "../../models/Origin";
import { useKBStore } from "../../stores/kb";
import { useProjectStore } from "../../stores/project";
import { errMsg } from "../../utils/format";

const props = defineProps<{
  /** Whether the panel is showing; opening it refreshes the change list. */
  open: boolean;
  /** The file in the editor, or null for a scratch buffer. */
  current: { name: string; origin: Origin } | null;
  /** True when the editor holds edits that have not been saved. */
  dirty: boolean;
}>();

const emit = defineEmits<{
  /** Show the diff / conflict dialog for a tracked change. */
  diff: [row: ChangeRow];
}>();

const auth = useAuthStore();
const changes = useChangesStore();

const rowKey = (r: { name: string; origin: string }) => `${r.origin}:${r.name}`;
const textOf = (r: ChangeRow) => changes.trackedText(r);

// Which rows go in the next pull request, and the repo path chosen for each
// local file. Keyed by `origin:name` and reset when the row disappears.
const selected = reactive(new Set<string>());
const known = new Set<string>();
const localPaths = reactive(new Map<string, string>());

const rows = computed(() => changes.rows.filter((r) => r.origin !== "project"));
/** The desktop project's changed files: saved to disk, committed with git
 *  rather than pushed from here. */
const projectRows = computed(() =>
  changes.rows.filter((r) => r.origin === "project"),
);
const projectBranch = computed(() => useProjectStore().git?.branch ?? null);

/**
 * Seed the selection for rows appearing for the first time: actionable changes
 * default to included, everything else (a file already in review, a local
 * scratch file that may never be meant for upstream) defaults to excluded.
 * An explicit tick by the user is never overridden.
 */
function syncSelection(list: ChangeRow[]) {
  const live = new Set(list.map(rowKey));
  for (const set of [selected, known]) {
    for (const k of [...set]) if (!live.has(k)) set.delete(k);
  }
  for (const k of [...localPaths.keys()])
    if (!live.has(k)) localPaths.delete(k);
  for (const r of list) {
    const k = rowKey(r);
    if (known.has(k)) continue;
    known.add(k);
    if (isActionable(r)) selected.add(k);
  }
}

watch(rows, syncSelection, { immediate: true });

const STATE_LABEL: Record<ChangeRow["state"], string> = {
  modified: "modified",
  amended: "changed since PR",
  review: "in review",
  local: "local only",
};

const groups = computed(() =>
  [
    {
      label: "From repositories",
      rows: rows.value.filter((r) => r.origin === "sumo"),
    },
    {
      label: "Local uploads and new files",
      rows: rows.value.filter((r) => r.origin !== "sumo"),
    },
  ].filter((g) => g.rows.length),
);

const countText = computed(() => {
  const n = rows.value.length + projectRows.value.length;
  return n ? `(${n})` : "(none)";
});
const chosen = computed(() =>
  rows.value.filter((r) => selected.has(rowKey(r))),
);

const openPrs = (list: ChangeRow[]) =>
  new Map(
    list
      .filter((r) => r.proposed)
      .map((r) => [r.proposed!.number, r.proposed!]),
  );

const submitLabel = computed(() => {
  const prs = openPrs(chosen.value);
  return prs.size === 1
    ? `Update pull request #${[...prs.keys()][0]}`
    : "Create pull request";
});
const pushTarget = computed(() => {
  const sources: GitOrigin[] = [];
  for (const row of chosen.value) {
    const origin = changes.trackedOrigin(row);
    const pushed = changes.record(row.name, row.origin)?.pushed;
    if (row.origin === "sumo") {
      if (origin?.kind !== "sumo") return null;
      sources.push(origin as GitOrigin);
    } else if (pushed) {
      sources.push(
        new GitOrigin(
          pushed.service ?? "github",
          pushed.owner,
          pushed.repo,
          pushed.branch,
          pushed.server,
        ),
      );
    }
  }
  if (!sources.length) {
    if (props.current?.origin.kind === "sumo")
      sources.push(props.current.origin as GitOrigin);
    else
      sources.push(
        ...useKBStore()
          .constituents.filter((c) => c.origin.kind === "sumo")
          .map((c) => c.origin as GitOrigin),
      );
  }
  return sources.length && sources.every((s) => s.id === sources[0].id)
    ? sources[0]
    : null;
});
const pushLabel = computed(() =>
  pushTarget.value ? `Push to ${pushTarget.value.branch}` : "Push to branch",
);
const canSubmit = computed(() => chosen.value.length > 0);

/** A title that describes the selection, not whatever file is open. */
function defaultTitle(list: ChangeRow[]) {
  if (list.length === 1) return `Update ${list[0].name}`;
  return list.length ? `Update ${list.length} SUMO files` : "Update SUMO";
}

const listOpen = ref(false);
const title = ref("");
const body = ref("");
const status = useStatus();
const submitBusy = ref(false);

type Result =
  | { kind: "text"; text: string }
  | { kind: "error"; text: string }
  | { kind: "push"; url: string; target: GitOrigin; count: number }
  | {
      kind: "pr";
      amended: boolean;
      url: string;
      number: number;
      branch: string;
      forked: boolean;
      what: string;
    };
const result = ref<Result | null>(null);

const pathId = (r: ChangeRow) => `ghPath-${rowKey(r)}`;
const pathOf = (r: ChangeRow) => {
  const source = changes.trackedOrigin(r);
  return (
    localPaths.get(rowKey(r)) ??
    (source?.kind === "sumo" ? (source as GitOrigin).pathOf(r.name) : r.path)
  );
};

function toggle(r: ChangeRow, e: Event) {
  const k = rowKey(r);
  if ((e.target as HTMLInputElement).checked) selected.add(k);
  else selected.delete(k);
}

function setPath(r: ChangeRow, e: Event) {
  localPaths.set(rowKey(r), (e.target as HTMLInputElement).value);
}

/**
 * Why `picked` cannot go up as one commit without replacing something, or
 * null. A file not yet in the repo is ADDED, so its path must be free
 * upstream; two selected files must not share a path either. Compared
 * case-insensitively, since a checkout on macOS or Windows cannot hold both.
 * Reads `changes.upstreamShas`, so the caller refreshes the tree first.
 */
function pathConflict(picked: ChangeRow[]): string | null {
  const seen = new Map<string, string>();
  for (const r of picked) {
    const p = pathOf(r).trim().toLowerCase();
    const other = seen.get(p);
    if (other)
      return `${other} and ${r.name} would both be written to ${pathOf(r).trim()} — give one a different path.`;
    seen.set(p, r.name);
  }
  const adding = picked.filter((r) => !hasRepoPath(r));
  if (!adding.length) return null;
  const upstream = Object.keys(changes.upstreamShas);
  if (!upstream.length)
    return "Couldn't read the repository to check for name conflicts — try again.";
  const taken = new Set(upstream.map((p) => p.toLowerCase()));
  const clash = adding.find((r) => taken.has(pathOf(r).trim().toLowerCase()));
  return clash
    ? `${pathOf(clash).trim()} already exists in the repository — choose another path for ${clash.name}, or open the repository's copy to edit it.`
    : null;
}

async function onOpened() {
  status.clear();
  if (!title.value) title.value = defaultTitle(chosen.value);
  // Costs at most one tree read plus one read per tracked pull request, and
  // only when something is actually tracked (both are no-ops otherwise).
  await changes.refreshProposals();
  await changes.refreshUpstreamShas({ force: true });
}

watch(
  () => props.open,
  (on) => {
    if (on) onOpened();
  },
);

async function push() {
  if (submitBusy.value) return;
  const picked = [...chosen.value];
  const target = pushTarget.value;
  if (!picked.length || !target) {
    status.set("Select files from one repository and branch to push.", true);
    return;
  }
  const open = props.current;
  if (
    open &&
    picked.some((r) => r.name === open.name && r.origin === open.origin.kind) &&
    props.dirty
  ) {
    status.set(
      `Save ${open.name} first - the editor has unsaved changes.`,
      true,
    );
    return;
  }
  if (target.service !== "gitlab" && !auth.token) {
    auth.openLoginDialog();
    return;
  }
  submitBusy.value = true;
  result.value = null;
  try {
    const files = picked.map((r) => {
      const origin = changes.trackedOrigin(r);
      const rec = changes.record(r.name, r.origin);
      if (origin?.kind === "sumo" && !rec?.baseBlobSha)
        throw new Error(
          `Cannot verify the original version of ${r.name}. Reload it before pushing.`,
        );
      return {
        path:
          origin?.kind === "sumo"
            ? (origin as GitOrigin).pathOf(r.name)
            : pathOf(r).trim(),
        content: textOf(r),
        baseBlobSha:
          origin?.kind === "sumo" || rec?.pushed ? rec!.baseBlobSha : null,
      };
    });
    const pushed = await (target.service === "gitlab"
      ? gitlabPush(target, files, title.value.trim() || defaultTitle(picked))
      : pushFiles({
          token: auth.token!,
          owner: target.owner,
          repo: target.repo,
          branch: target.branch,
          files,
          title: title.value.trim() || defaultTitle(picked),
          onStep: (message) => status.set(message),
        }));
    await changes.markPushed(
      picked.map((r, i) => ({
        name: r.name,
        origin: r.origin,
        path: files[i].path,
        blobSha: pushed.blobShas[i],
      })),
      target,
    );
    result.value = {
      kind: "push",
      url: pushed.url,
      target,
      count: files.length,
    };
    status.clear();
  } catch (e) {
    status.clear();
    result.value = { kind: "error", text: errMsg(e) };
  } finally {
    submitBusy.value = false;
  }
}

async function proposePushedBranch() {
  if (submitBusy.value || result.value?.kind !== "push") return;
  if (!auth.token) {
    auth.openLoginDialog();
    return;
  }
  const pushed = result.value;
  if (pushed.target.service === "gitlab") {
    status.set("GitLab commits stay in their source repository.", true);
    return;
  }
  submitBusy.value = true;
  try {
    const pr = await createBranchPullRequest({
      token: auth.token!,
      headOwner: pushed.target.owner,
      branch: pushed.target.branch,
      title: title.value.trim() || "Update SUMO",
      body: body.value.trim(),
    });
    result.value = {
      kind: "pr",
      amended: false,
      url: pr.html_url,
      number: pr.number,
      branch: pushed.target.branch,
      forked: pushed.target.owner !== SUMO.owner,
      what: `${pushed.count} files`,
    };
  } catch (e) {
    status.fail(e);
  } finally {
    submitBusy.value = false;
  }
}

async function submit() {
  if (
    chosen.value.some(
      (r) => (changes.trackedOrigin(r) as GitOrigin)?.service === "gitlab",
    )
  ) {
    status.set("Push GitLab files to their GitLab source branch.", true);
    return;
  }
  const token = auth.token;
  result.value = null;

  // Everything that can be judged without the network first, so an unusable
  // selection is reported as such rather than as "you're not logged in".
  let picked = chosen.value;
  if (!picked.length) {
    status.set("Tick at least one file to include.", true);
    return;
  }

  // What goes up is the SAVED text; an unsaved buffer would be pushed as its
  // last-saved version without the user realizing.
  const open = props.current;
  if (open && selected.has(`${open.origin.kind}:${open.name}`) && props.dirty) {
    status.set(
      `Save ${open.name} first — the editor has unsaved changes.`,
      true,
    );
    return;
  }

  // One submission is one branch. Checked before anything touches the network
  // so an impossible selection fails immediately.
  const prs = openPrs(picked);
  if (prs.size > 1) {
    const names = [...prs.keys()].map((n) => `#${n}`).join(" and ");
    status.set(
      `The selected files belong to different pull requests (${names}) — a single commit can only go on one branch, so submit them separately.`,
      true,
    );
    return;
  }

  const missingPath = picked.find((r) => !pathOf(r)?.trim());
  if (missingPath) {
    status.set(`Give ${missingPath.name} a path in the repository.`, true);
    return;
  }

  // Defensive: the GitHub button already gates opening this panel on being
  // signed in, but a session can expire while the panel is open.
  if (!token) {
    auth.openLoginDialog();
    return;
  }

  submitBusy.value = true;
  try {
    // Authoritative staleness check: the panel's own check may be minutes old,
    // and this is the last moment before a write.
    status.set("Checking for upstream changes…");
    const adding = picked.some((r) => !hasRepoPath(r));
    await changes.refreshUpstreamShas({ force: true, always: adding });
    const fresh = chosen.value;
    const landed = picked.filter(
      (c) => !fresh.some((f) => rowKey(f) === rowKey(c)),
    );
    picked = fresh;
    if (!picked.length) {
      status.clear();
      result.value = {
        kind: "text",
        text: landed.length
          ? `Nothing left to submit — upstream already has ${landed.map((r) => r.name).join(", ")}.`
          : "Nothing selected to submit.",
      };
      return;
    }
    const stale = picked.find((r) => r.stale);
    if (stale) {
      status.set(
        `${stale.name} changed upstream — resolve it before submitting.`,
        true,
      );
      emit("diff", stale);
      return;
    }
    const conflict = pathConflict(picked);
    if (conflict) {
      status.set(conflict, true);
      return;
    }
    // Recomputed post-refresh: the file that carried the pull request may have
    // landed in the meantime and dropped out of the selection.
    const existing = [...openPrs(picked).values()][0] ?? null;

    const files = picked.map((r) => ({
      name: r.name,
      origin: r.origin,
      path: pathOf(r).trim(),
      content: textOf(r),
    }));
    const prTitle = title.value.trim() || defaultTitle(picked);
    const pr = await contributeFiles({
      token,
      owner: SUMO.owner,
      repo: SUMO.repo,
      files,
      title: prTitle,
      body: body.value.trim(),
      existing,
      onStep: (s) => status.set(s),
    });
    changes.markProposed(
      files.map((f, i) => ({ ...f, blobSha: pr.blobShas[i] })),
      pr,
    );
    status.clear();
    const what = `${files.length} file${files.length === 1 ? "" : "s"}`;
    result.value = {
      kind: "pr",
      amended: pr.amended,
      url: pr.url,
      number: pr.number,
      branch: pr.branch,
      forked: pr.forked,
      what,
    };
  } catch (e) {
    status.clear();
    result.value = { kind: "error", text: errMsg(e) };
  } finally {
    submitBusy.value = false;
  }
}
</script>

<template>
  <div class="settings">
    <!-- Every tracked change, collapsed by default: the badge says how
       many there are, this says which. -->
    <div class="gh-changes">
      <button
        class="gh-changes-toggle"
        type="button"
        :aria-expanded="listOpen"
        @click="listOpen = !listOpen"
      >
        <span class="tri">{{ listOpen ? "▾" : "▸" }}</span> Files changed
        <span class="hint">{{ countText }}</span>
      </button>
      <div v-show="listOpen" class="gh-changes-list">
        <div v-if="!rows.length && !projectRows.length" class="hint">
          No changes yet — files you edit and save appear here until they are
          pushed.
        </div>
        <template v-for="g in groups" :key="g.label">
          <div class="gh-group">{{ g.label }}</div>
          <template v-for="r in g.rows" :key="rowKey(r)">
            <div class="gh-row" :class="{ stale: r.stale }">
              <input
                type="checkbox"
                :checked="selected.has(rowKey(r))"
                :aria-label="`Include ${r.name}`"
                @change="toggle(r, $event)"
              />
              <span class="gh-row-name mono">{{ r.name }}</span>
              <span class="gh-chip" :class="'st-' + r.state">{{
                STATE_LABEL[r.state]
              }}</span>
              <span v-if="r.stale" class="gh-chip st-stale"
                >upstream changed</span
              >
              <a
                v-if="r.proposed"
                class="gh-chip st-pr"
                :href="r.proposed.url"
                target="_blank"
                rel="noopener"
                >#{{ r.proposed.number }} ↗</a
              >
              <a
                v-if="r.prClosed"
                class="gh-chip st-closed"
                :href="r.prClosed.url"
                target="_blank"
                rel="noopener"
                >#{{ r.prClosed.number }}
                {{ r.prClosed.merged ? "merged" : "closed" }} ↗</a
              >
              <span class="gh-row-gap"></span>
              <a
                v-if="r.origin === 'sumo'"
                class="gh-act"
                @click="emit('diff', r)"
                >{{ r.stale ? "resolve" : "diff" }}</a
              >
            </div>
            <div
              v-if="r.origin !== 'sumo' && selected.has(rowKey(r))"
              class="gh-row-path"
            >
              <label :for="pathId(r)">Path in repository</label>
              <input
                type="text"
                :id="pathId(r)"
                class="gh-path"
                :value="pathOf(r)"
                spellcheck="false"
                @input="setPath(r, $event)"
              />
            </div>
          </template>
        </template>
        <template v-if="projectRows.length">
          <div class="gh-group">
            In the project folder<template v-if="projectBranch">
              (branch {{ projectBranch }})</template
            >
          </div>
          <div
            v-for="r in projectRows"
            :key="rowKey(r)"
            class="gh-row"
            :class="{ stale: r.stale }"
          >
            <span class="gh-row-name mono">{{ r.name }}</span>
            <span class="gh-chip" :class="'st-' + r.state">{{
              STATE_LABEL[r.state]
            }}</span>
            <span v-if="r.stale" class="gh-chip st-stale"
              >upstream changed</span
            >
            <span class="gh-row-gap"></span>
            <a class="gh-act" @click="emit('diff', r)">{{
              r.stale ? "resolve" : "diff"
            }}</a>
          </div>
          <div class="hint">Saved to disk. Commit them with git.</div>
        </template>
      </div>
    </div>
    <p v-if="pushTarget" class="hint intro">
      Push saved files directly to <code>{{ pushTarget.label }}</code
      ><template v-if="pushTarget.service !== 'gitlab'"
        >, or propose them to upstream SUMO through a pull request.</template
      >
      <template v-else>. Push saved edits to this GitLab branch.</template>
    </p>
    <p v-else class="hint intro">
      Opens a pull request against <code>ontologyportal/sumo</code> with the
      ticked files, as one commit. You will be forked automatically if you lack
      push access.
    </p>
    <GitLabLogin
      v-if="pushTarget?.service === 'gitlab'"
      :server="pushTarget.server"
      :fixed-server="true"
    />
    <div class="settings-grid">
      <div>
        <label for="ghTitle">Commit / pull request title</label>
        <input
          id="ghTitle"
          v-model="title"
          type="text"
          placeholder="Update Merge.kif"
        />
      </div>
    </div>
    <div class="mt">
      <label for="ghBody">Description</label>
      <textarea
        id="ghBody"
        v-model="body"
        rows="3"
        placeholder="What changed and why."
      ></textarea>
    </div>
    <div class="inline between mt">
      <StatusLine :text="status.text" :error="status.error" />
      <div class="inline tight">
        <BusyButton
          :busy="submitBusy"
          :label="pushLabel"
          busy-label="Pushing..."
          :disabled="!canSubmit || !pushTarget"
          @click="push"
        />
        <BusyButton
          v-if="
            pushTarget?.service !== 'gitlab' &&
            !chosen.some(
              (r) =>
                (changes.trackedOrigin(r) as GitOrigin)?.service === 'gitlab',
            )
          "
          :busy="submitBusy"
          :label="
            result?.kind === 'push'
              ? 'Create pull request from this branch'
              : submitLabel
          "
          busy-label="Submitting…"
          :disabled="!canSubmit && result?.kind !== 'push'"
          @click="result?.kind === 'push' ? proposePushedBranch() : submit()"
        />
      </div>
    </div>
    <div class="hint mt-sm">
      <template v-if="result?.kind === 'pr'">
        <template v-if="result.amended"
          >Added {{ result.what }} to
          <a :href="result.url" target="_blank" rel="noopener"
            >pull request #{{ result.number }} ↗</a
          >
          on <code>{{ result.branch }}</code
          >.</template
        >
        <template v-else
          >Opened
          <a :href="result.url" target="_blank" rel="noopener"
            >pull request #{{ result.number }} ↗</a
          >
          with {{ result.what }} from <code>{{ result.branch }}</code
          >{{ result.forked ? " (via your fork)" : "" }}.</template
        >
      </template>
      <template v-else-if="result?.kind === 'push'">
        Pushed {{ result.count }} file(s) to
        <code>{{ result.target.label }}</code
        >.
        <a :href="result.url" target="_blank" rel="noopener">View commit</a>
      </template>
      <span v-else-if="result?.kind === 'error'" class="bad">{{
        result.text
      }}</span>
      <template v-else-if="result">{{ result.text }}</template>
    </div>
  </div>
</template>

<style scoped>
/* Contribute panel: the collapsible list of tracked changes */
.gh-changes {
  margin-bottom: 12px;
  padding-bottom: 12px;
  border-bottom: 1px solid var(--line);
}
.gh-changes-toggle {
  font: inherit;
  font-size: 13px;
  display: inline-flex;
  align-items: center;
  gap: 7px;
  background: none;
  border: none;
  color: var(--fg);
  cursor: pointer;
  padding: 2px 0;
}
.gh-changes-toggle:hover {
  color: var(--accent);
}
.gh-changes-toggle .tri {
  color: var(--muted);
  font-size: 11px;
  width: 10px;
}
.gh-changes-list {
  margin-top: 8px;
}
.gh-group {
  font-size: 10px;
  text-transform: uppercase;
  letter-spacing: 0.07em;
  color: var(--muted);
  margin: 10px 0 4px;
}
.gh-group:first-child {
  margin-top: 0;
}
.gh-row {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 5px 6px;
  border-radius: 6px;
}
.gh-row:hover {
  background: color-mix(in srgb, var(--accent) 7%, transparent);
}
.gh-row.stale {
  background: color-mix(in srgb, var(--warn) 9%, transparent);
}
.gh-row input[type="checkbox"] {
  width: auto;
  margin: 0;
  flex: 0 0 auto;
}
.gh-row-name {
  font-size: 13px;
  overflow-wrap: anywhere;
}
.gh-row-gap {
  flex: 1 1 auto;
}
.gh-act {
  font-size: 12px;
  cursor: pointer;
  flex: 0 0 auto;
}
.gh-chip {
  font-size: 10px;
  padding: 1px 7px;
  border-radius: 9px;
  font-weight: 600;
  white-space: nowrap;
  background: color-mix(in srgb, var(--muted) 18%, transparent);
  color: var(--muted);
}
.gh-chip.st-modified {
  background: color-mix(in srgb, var(--accent) 18%, transparent);
  color: var(--accent);
}
.gh-chip.st-amended {
  background: color-mix(in srgb, var(--op) 20%, transparent);
  color: var(--op);
}
.gh-chip.st-stale {
  background: color-mix(in srgb, var(--warn) 22%, transparent);
  color: var(--warn);
}
.gh-chip.st-pr {
  background: color-mix(in srgb, var(--ok) 18%, transparent);
  color: var(--ok);
}
.gh-row-path {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 0 6px 8px 30px;
}
.gh-row-path label {
  font-size: 11px;
  color: var(--muted);
  margin: 0;
  flex: 0 0 auto;
}
.gh-row-path input {
  font-family: var(--mono);
  font-size: 12px;
  padding: 3px 6px;
  flex: 1 1 auto;
}
.intro {
  margin: 0 0 10px;
}
</style>
