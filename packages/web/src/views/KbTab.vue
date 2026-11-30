<script setup lang="ts">
/** Knowledge base tab, in four sub-tabs (`?view=`): the unified constituent
 *  table (with the standard-set presets and the Import dialog in its
 *  header), the Sources card, the contradiction sources, and the WordNet
 *  panel. */
import { computed, onActivated, onMounted, ref, watch } from "vue";
import { onBeforeRouteLeave } from "vue-router";
import ProviderIcon from "../components/ProviderIcon.vue";
import { useAuthStore } from "../stores/auth";
import { gitlabRequest, coordinates } from "../api/gitlab";
import { fetchRepoBranches } from "../api/github";
import { Constituent } from "../models/Constituent";
import { GitOrigin } from "../models/Origin";
import { useKBStore } from "../stores/kb";
import { useLibraryStore } from "../stores/library";
import { useProjectStore } from "../stores/project";
import { useStatus } from "../composables/useStatus";
import { useTabQuery } from "../composables/useTabQuery";
import { updateParams } from "../router";
import { formatSize } from "../utils/format";
import BaseDialog from "../components/BaseDialog.vue";
import Card from "../components/Card.vue";
import DropMenu from "../components/DropMenu.vue";
import StatusLine from "../components/StatusLine.vue";
import ConstituentTable from "../components/kb/ConstituentTable.vue";
import ContradictionSourcesCard from "../components/kb/ContradictionSourcesCard.vue";
import ImportDialog from "../components/kb/ImportDialog.vue";
import SourcesCard from "../components/kb/SourcesCard.vue";
import WordNetPanel from "../components/kb/WordNetPanel.vue";
import SubTabs from "../components/SubTabs.vue";

const auth = useAuthStore();
const kb = useKBStore();
const project = useProjectStore();
const library = useLibraryStore();

onMounted(() => library.loadCatalogs());
onActivated(() => library.loadCatalogs());
// Accepting an update moves a pinned source's commit: list its files anew.
watch(
  () => library.repos.map((r) => library.catalogRef(r)).join("|"),
  () => library.loadCatalogs(),
);

type View = "constituents" | "sources" | "contradictions" | "wordnet";
const VIEWS: { value: View; label: string }[] = [
  { value: "constituents", label: "Constituents" },
  { value: "sources", label: "Sources" },
  { value: "contradictions", label: "Contradictions" },
  { value: "wordnet", label: "WordNet" },
];
const { query, str } = useTabQuery(["kb"]);
const view = computed<View>(() => {
  const v = str(query.value.view);
  return VIEWS.some((o) => o.value === v) ? (v as View) : "constituents";
});
function setView(v: View) {
  updateParams(v === "constituents" ? {} : { view: v });
}

const tableLog = useStatus();

const activeGitOrigin = computed(
  () =>
    kb.constituents.find((c) => c.origin.kind === "sumo")?.origin as
      GitOrigin | undefined,
);
const syncing = ref(false);

async function syncRepository() {
  const origin = activeGitOrigin.value;
  if (!origin || syncing.value || presetsBusy.value || kb.promoting) return;
  syncing.value = true;
  tableLog.set(`Checking ${origin.label} for updates...`);
  try {
    const { updatedCount, keptCount } = await kb.syncGitSource(origin);
    const updated = updatedCount === 1 ? "file" : "files";
    const kept = keptCount === 1 ? "file" : "files";
    tableLog.set(
      (updatedCount || keptCount
        ? `Updated ${updatedCount} ${updated}.`
        : "Already up to date.") +
        (keptCount ? ` Kept local changes in ${keptCount} ${kept}.` : ""),
    );
  } catch (e) {
    tableLog.fail(e);
  } finally {
    syncing.value = false;
  }
}

const activeRepository = computed(() => {
  const source = activeGitOrigin.value ?? library.defaultRepo;
  const provider = source.service ?? "github";
  const host =
    provider === "gitlab"
      ? source.server || "https://gitlab.com"
      : "https://github.com";
  return {
    provider,
    name: `${source.owner}/${source.repo}`,
    url: `${host}/${source.owner.split("/").map(encodeURIComponent).join("/")}/${encodeURIComponent(source.repo)}`,
  };
});

const summary = computed(() => {
  const loaded = kb.constituents.length;
  const bytes = kb.constituents.reduce((sum, c) => sum + c.text.length, 0);
  return `${loaded} loaded · ${library.size} in library · ${formatSize(bytes)} loaded`;
});

// -- Standard constituent sets ------------------------------------------------
//
// File lists mirror the Sigma XML configuration. Order is preserved from it:
// ingest is order-independent here (everything is promoted together at the
// end), but keeping it makes the two lists diffable against the source.

const PRESETS: Record<string, { label: string; files: string[] }> = {
  minimal: {
    label: "Minimal SUMO",
    files: [
      "Merge.kif",
      "Mid-level-ontology.kif",
      "english_format.kif",
      "domainEnglishFormat.kif",
    ],
  },
  full: {
    label: "Full SUMO",
    files: Constituent.defaults().map((c) => c.name),
  },
};

const presetsBusy = ref(false);
const presetBtn = ref<HTMLElement | null>(null);
const presetMenuOpen = ref(false);
const importOpen = ref(false);
const repoProviders = computed(() =>
  auth.gitlabUser ? (["github", "gitlab"] as const) : (["github"] as const),
);
function selectRepoProvider(provider: "github" | "gitlab") {
  if (
    branchesBusy.value ||
    presetsBusy.value ||
    (provider === "gitlab" && !auth.gitlabUser)
  )
    return;
  service.value = provider;
  if (provider === "gitlab") server.value = auth.gitlabUser!.server;
}
function switchRepository() {
  if (service.value === "gitlab" && !auth.gitlabUser) service.value = "github";
  branchMenuOpen.value = false;
  branches.value = [];
  branchError.value = "";
  repoFormOpen.value = true;
}
const repoFormOpen = ref(false);
const loadedOrigin = kb.constituents.find((c) => c.origin.kind === "sumo")
  ?.origin as GitOrigin | undefined;
const service = ref<"github" | "gitlab">(
  loadedOrigin?.service ?? library.defaultRepo.service ?? "github",
);
watch(
  () => auth.gitlabUser,
  (user) => {
    if (!repoFormOpen.value || service.value !== "gitlab") return;
    if (user) server.value = user.server;
    else service.value = "github";
  },
);
const listedService = ref(service.value);
const server = ref(loadedOrigin?.server ?? library.defaultRepo.server ?? "");
const listedServer = ref(server.value);
const owner = ref(loadedOrigin?.owner ?? library.defaultRepo.owner);
const repo = ref(loadedOrigin?.repo ?? library.defaultRepo.repo);
const branch = ref(loadedOrigin?.branch ?? library.defaultRepo.branch);
const branchBtn = ref<HTMLElement | null>(null);
const branchMenuOpen = ref(false);
const repository = ref(`${owner.value}/${repo.value}`);
const listedRepo = ref(repository.value);
watch(service, () => {
  repository.value = "";
  branches.value = [];
  branchError.value = "";
});
const branches = ref<string[]>([]);
const branchSearch = ref("");
const branchesBusy = ref(false);
const branchError = ref("");
watch(
  [service, server, repository],
  () => {
    branches.value = [];
    branchError.value = "";
  },
  { flush: "sync" },
);
const filteredBranches = computed(() =>
  branches.value.filter((name) =>
    name.toLowerCase().includes(branchSearch.value.toLowerCase()),
  ),
);

watch(
  () => str(query.value.chooseRepo),
  (provider) => {
    if (provider !== "github" && provider !== "gitlab") return;
    service.value =
      provider === "gitlab" && !auth.gitlabUser ? "github" : provider;
    if (provider === "gitlab") server.value = str(query.value.server);
    repository.value = "";
    branches.value = [];
    branchError.value = "";
    repoFormOpen.value = true;
    void updateParams({
      ...query.value,
      chooseRepo: undefined,
      server: undefined,
    });
    branchMenuOpen.value = false;
  },
  { immediate: true },
);

async function listBranches() {
  if (branchesBusy.value) return;
  let value = repository.value.trim();
  if (service.value === "gitlab" && /^https?:\/\//i.test(value)) {
    try {
      const project = new URL(value);
      if (project.protocol !== "https:" || project.username || project.password)
        throw new Error();
      const parts = project.pathname.split("/").filter(Boolean);
      const separator = parts.indexOf("-");
      value = (separator < 0 ? parts : parts.slice(0, separator))
        .join("/")
        .replace(/\.git$/, "");
      server.value = project.origin;
      repository.value = value;
    } catch {
      branchError.value =
        "Enter an HTTPS GitLab project URL or namespace/project path.";
      return;
    }
  }
  if (
    !(
      service.value === "gitlab"
        ? /^[\w.-]+(?:\/[\w.-]+)+$/
        : /^[\w.-]+\/[\w.-]+$/
    ).test(value)
  ) {
    branchError.value =
      "Enter a project path including its name, such as group/project. A group URL alone has no branches.";
    return;
  }
  branchesBusy.value = true;
  branchError.value = "";
  branches.value = [];
  branchSearch.value = "";
  try {
    const parts = value.split("/");
    const name = parts.pop()!;
    const account = parts.join("/");
    const provider = service.value;
    const host = server.value;
    const names =
      provider === "gitlab"
        ? await gitlabRequest<string[]>(
            "branches",
            coordinates({
              owner: account,
              repo: name,
              branch: branch.value,
              server: host || undefined,
            }),
          )
        : await fetchRepoBranches(account, name);
    if (
      service.value !== provider ||
      server.value !== host ||
      repository.value.trim() !== value
    )
      return;
    branches.value = names;
    listedService.value = provider;
    listedServer.value = host;
    listedRepo.value = value;
    return true;
  } catch (e) {
    branchError.value = e instanceof Error ? e.message : String(e);
  } finally {
    branchesBusy.value = false;
  }
}

async function loadSelectedRepository() {
  if (branchesBusy.value || presetsBusy.value) return;
  if (service.value === "gitlab" && !auth.gitlabUser) return;
  if (!(await listBranches())) return;
  const initialBranch = branches.value.includes("master")
    ? "master"
    : branches.value.includes("main")
      ? "main"
      : "";
  if (!initialBranch) {
    branchError.value = "This repository has no master or main branch.";
    return;
  }
  await selectBranch(initialBranch);
}

async function toggleBranches() {
  branchMenuOpen.value = !branchMenuOpen.value;
  if (branchMenuOpen.value) {
    const active = kb.constituents.find((c) => c.origin.kind === "sumo")
      ?.origin as GitOrigin | undefined;
    const source = active ?? library.defaultRepo;
    service.value = source.service ?? "github";
    await Promise.resolve();
    server.value = source.server ?? "";
    repository.value = `${owner.value}/${repo.value}`;
    await listBranches();
  }
}

async function selectBranch(name: string) {
  const parts = listedRepo.value.split("/");
  const repositoryName = parts.pop()!;
  const account = parts.join("/");
  branchMenuOpen.value = false;
  await loadPreset(
    currentPaths.value.length ? "current" : "minimal",
    new GitOrigin(
      listedService.value,
      account,
      repositoryName,
      name,
      listedServer.value || undefined,
    ),
  );
}
onBeforeRouteLeave(() => !presetsBusy.value);

const currentPaths = computed(() => {
  if (
    !kb.constituents.length ||
    kb.constituents.some((c) => c.origin.kind !== "sumo")
  )
    return [];
  const origins = new Set(
    kb.constituents.map((c) => (c.origin as GitOrigin).id),
  );
  if (origins.size !== 1) return [];
  return kb.constituents.map((c) => (c.origin as GitOrigin).pathOf(c.name));
});

async function loadPreset(key: string, target?: GitOrigin) {
  if (presetsBusy.value || syncing.value) return;
  presetMenuOpen.value = false;
  const preset =
    key === "current"
      ? { label: "Current constituent set", files: currentPaths.value }
      : PRESETS[key];
  const origin =
    target ??
    new GitOrigin(
      service.value,
      owner.value.trim(),
      repo.value.trim(),
      branch.value.trim(),
      server.value || undefined,
    );
  if (!origin.owner || !origin.repo || !origin.branch) {
    tableLog.set("Enter an owner or namespace, repository, and branch.", true);
    return;
  }
  if (
    !window.confirm(
      `Load ${preset.label} from ${origin.label}? This replaces the whole knowledge base and discards its local edits and any saved edits for the incoming files. Push or export work you want to keep first.`,
    )
  )
    return;
  presetsBusy.value = true;
  try {
    const total = preset.files.length;
    tableLog.set(`Fetching ${preset.label} — 0/${total}…`);
    const { failed } = await kb.loadBranch(origin, preset.files, (n) =>
      tableLog.set(`Fetching ${preset.label} — ${n}/${total}…`),
    );
    if (!failed.length) {
      service.value = origin.service;
      server.value = origin.server ?? "";
      owner.value = origin.owner;
      repo.value = origin.repo;
      branch.value = origin.branch;
      repoFormOpen.value = false;
    }

    tableLog.set(
      failed.length
        ? `${preset.label}: loaded ${kb.constituents.length}/${total}, ${failed.length} failed — ${failed[0]}`
        : `${origin.label}: ${preset.label} loaded — ${kb.constituents.length} constituents.`,
      failed.length > 0,
    );
  } catch (e) {
    tableLog.fail(e);
  } finally {
    presetsBusy.value = false;
  }
}
</script>

<template>
  <SubTabs :model-value="view" :options="VIEWS" @update:model-value="setView" />

  <Card
    v-show="view === 'constituents'"
    title="Constituents"
    class="constituents-card"
    :description="summary"
  >
    <template v-if="!project.active" #header>
      <a
        class="active-repository"
        :href="activeRepository.url"
        :title="activeRepository.url"
        target="_blank"
        rel="noopener noreferrer"
        aria-label="Current repository"
      >
        <ProviderIcon :provider="activeRepository.provider" :size="22" />
        <span>{{ activeRepository.name }}</span>
      </a>
    </template>
    <p v-if="project.active" class="hint project-source">
      The <strong>{{ project.info?.kb }}</strong> KB of
      <code>{{ project.info?.config }}</code
      >, from <code>{{ project.info?.kbDir }}</code
      >. Choose another project folder in Settings.
    </p>
    <div v-else class="constituent-actions">
      <button
        ref="branchBtn"
        class="branch-button"
        type="button"
        :title="branch"
        :disabled="presetsBusy || syncing"
        :aria-expanded="branchMenuOpen"
        aria-haspopup="menu"
        @click="toggleBranches"
      >
        <svg class="tile-icon" viewBox="0 0 24 24" aria-hidden="true">
          <circle cx="6" cy="5" r="2" />
          <circle cx="6" cy="19" r="2" />
          <circle cx="18" cy="7" r="2" />
          <path d="M6 7v10M18 9a6 6 0 0 1-6 6H6" />
        </svg>
        <span class="branch-label">Branch:</span>
        <span class="branch-name">{{ branch }}</span>
        <svg class="branch-caret" viewBox="0 0 24 24" aria-hidden="true">
          <path d="m6 9 6 6 6-6" />
        </svg>
      </button>
      <div class="action-tiles">
        <button
          class="action-tile"
          type="button"
          :disabled="presetsBusy || syncing"
          title="Import local files, a folder, or a file URL"
          @click="importOpen = true"
        >
          <svg class="tile-icon" viewBox="0 0 24 24" aria-hidden="true">
            <path d="M12 3v12M7 10l5 5 5-5" />
            <path d="M4 17v2a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-2" />
          </svg>
          <span>Import files</span>
        </button>
        <button
          ref="presetBtn"
          class="action-tile"
          type="button"
          :disabled="presetsBusy || syncing"
          :aria-expanded="presetMenuOpen"
          aria-haspopup="menu"
          @click="presetMenuOpen = !presetMenuOpen"
        >
          <svg class="tile-icon" viewBox="0 0 24 24" aria-hidden="true">
            <path d="m12 3 9 5-9 5-9-5 9-5Z" />
            <path d="m3 13 9 5 9-5" />
          </svg>
          <span>{{ presetsBusy ? "Loading…" : "Load a standard set" }}</span>
        </button>
        <button
          class="action-tile"
          type="button"
          :disabled="presetsBusy || syncing"
          title="Switch the active knowledge base to a GitHub or GitLab repository"
          @click="switchRepository"
        >
          <svg class="tile-icon" viewBox="0 0 24 24" aria-hidden="true">
            <path d="M16 3l4 4-4 4M20 7H8" />
            <path d="M8 21l-4-4 4-4M4 17h12" />
          </svg>
          <span>Switch repository</span>
        </button>
        <button
          class="action-tile"
          type="button"
          :disabled="!activeGitOrigin || syncing || presetsBusy || kb.promoting"
          :title="
            activeGitOrigin
              ? `Sync loaded files from ${activeGitOrigin.label}`
              : 'No repository files loaded'
          "
          @click="syncRepository"
        >
          <svg
            class="tile-icon"
            :class="{ spinning: syncing }"
            viewBox="0 0 24 24"
            aria-hidden="true"
          >
            <path d="M20 7v5h-5M4 17v-5h5" />
            <path d="M6 7a7 7 0 0 1 12-1l2 6M4 12l2 6a7 7 0 0 0 12-1" />
          </svg>
          <span>{{ syncing ? "Syncing..." : "Sync" }}</span>
        </button>
      </div>
    </div>
    <DropMenu v-model="branchMenuOpen" :anchor="branchBtn">
      <div class="branch-picker" @keydown.esc="branchMenuOpen = false">
        <strong>{{ listedRepo }}</strong>
        <label class="branch-filter"
          >Find a branch
          <input
            v-model="branchSearch"
            type="search"
            placeholder="Search branches"
            :disabled="branchesBusy"
          />
        </label>
        <p v-if="branchesBusy" class="hint" role="status">
          Loading branches...
        </p>
        <p v-else-if="branchError" class="hint" role="alert">
          {{ branchError }}
        </p>
        <div v-else class="branch-list">
          <button
            v-for="name in filteredBranches"
            :key="name"
            type="button"
            role="menuitemradio"
            :aria-checked="name === branch && listedRepo === `${owner}/${repo}`"
            @click="selectBranch(name)"
          >
            <span>{{ name }}</span>
            <span
              v-if="name === branch && listedRepo === `${owner}/${repo}`"
              class="hint"
              >Current</span
            >
          </button>
          <p v-if="!filteredBranches.length" class="hint">
            No matching branches.
          </p>
        </div>
        <p class="hint">
          Selecting a branch loads your current files, or Minimal SUMO if no
          single source is loaded.
        </p>
      </div>
    </DropMenu>
    <DropMenu v-model="presetMenuOpen" :anchor="presetBtn">
      <button
        v-for="(preset, key) in PRESETS"
        :key="key"
        type="button"
        role="menuitem"
        @click="loadPreset(key)"
      >
        {{ preset.label }}
      </button>
    </DropMenu>
    <StatusLine
      class="mb-sm"
      role="status"
      :text="tableLog.text"
      :error="tableLog.error"
    />
    <ConstituentTable @log="(text, error) => tableLog.set(text, error)" />
  </Card>

  <BaseDialog
    v-model="repoFormOpen"
    title="Switch repository"
    width="min(520px, 92vw)"
    :dismissible="!presetsBusy"
  >
    <div class="repository-dialog">
      <p class="hint">
        Choose the repository to use as your knowledge base. Switching replaces
        the current source and loads master or main automatically.
      </p>
      <form
        id="switch-repository-form"
        @submit.prevent="loadSelectedRepository"
      >
        <div
          class="repo-provider-tabs"
          role="tablist"
          aria-label="Repository provider"
        >
          <button
            v-for="provider in repoProviders"
            :key="provider"
            :id="`repo-${provider}-tab`"
            type="button"
            role="tab"
            :aria-selected="service === provider"
            aria-controls="repo-provider-panel"
            :disabled="branchesBusy || presetsBusy"
            @click="selectRepoProvider(provider)"
          >
            <ProviderIcon :provider="provider" :size="22" />
            {{ provider === "github" ? "GitHub" : "GitLab" }}
          </button>
        </div>
        <div
          id="repo-provider-panel"
          role="tabpanel"
          :aria-labelledby="`repo-${service}-tab`"
          class="repo-provider-panel"
        >
          <label
            >Repository
            <input
              v-model="repository"
              placeholder="namespace/project or full project URL"
              :disabled="branchesBusy"
            />
          </label>
          <p class="hint">
            Enter namespace/project, including any subgroups, or paste the full
            GitLab project URL.
          </p>
        </div>
      </form>
      <p v-if="branchError" class="hint" role="alert">{{ branchError }}</p>
    </div>
    <template #actions>
      <button
        class="btn ghost"
        :disabled="presetsBusy"
        @click="repoFormOpen = false"
      >
        Cancel
      </button>
      <button
        class="btn"
        :disabled="!repository.trim() || branchesBusy || presetsBusy"
        type="submit"
        form="switch-repository-form"
      >
        {{ presetsBusy || branchesBusy ? "Loading..." : "Switch repository" }}
      </button>
    </template>
  </BaseDialog>

  <ImportDialog
    v-model="importOpen"
    sources="files"
    @imported="(msg) => tableLog.set(msg)"
  />

  <SourcesCard v-show="view === 'sources'" />

  <ContradictionSourcesCard v-show="view === 'contradictions'" />

  <Card v-show="view === 'wordnet'" title="WordNet lexicon">
    <template #description>
      Powers synonym-aware search (results tagged "wn") — fetched from the same
      <code>ontologyportal/sumo</code> repo as the KIF constituents.
    </template>
    <WordNetPanel />
  </Card>
</template>

<style scoped>
.project-source {
  margin: 0 0 12px;
  overflow-wrap: anywhere;
}
.constituents-card :deep(.card-head) {
  align-items: center;
}

.active-repository {
  display: inline-flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
  max-width: 100%;
  font-size: 17px;
  font-weight: 600;
  text-decoration: none;
  color: var(--fg);
}
.active-repository span {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.active-repository:hover {
  text-decoration: underline;
}

.repo-provider-tabs {
  display: flex;
  gap: 4px;
  padding: 4px;
  border: 1px solid var(--line);
  border-radius: 10px;
  background: var(--bg);
}
.repo-provider-tabs button {
  flex: 1;
  display: flex;
  align-items: center;
  justify-content: center;
  gap: 10px;
  padding: 12px;
  font: inherit;
  font-weight: 600;
  color: var(--muted);
  border: 1px solid transparent;
  border-radius: 7px;
  background: transparent;
  cursor: pointer;
}
.repo-provider-tabs button[aria-selected="true"] {
  background: var(--card);
  color: var(--fg);
  border-color: var(--line);
}
.repo-provider-tabs button:disabled {
  opacity: 0.45;
  cursor: default;
}
.repo-provider-tabs button:focus-visible {
  outline: 2px solid currentColor;
  outline-offset: 2px;
}
.repo-provider-panel {
  display: grid;
  gap: 12px;
}

.repository-dialog,
.repository-dialog form,
.repository-dialog label {
  display: grid;
  gap: 12px;
}
.repository-dialog {
  gap: 18px;
}
.repository-dialog input,
.repository-dialog select {
  width: 100%;
  box-sizing: border-box;
}

/* The repository's controls: the branch as a picker field, then the four
   actions as an even grid of icon tiles -- one row on wide screens, two
   by two on phones. */
.constituent-actions {
  display: grid;
  gap: 10px;
  margin: 14px 0;
}
.branch-button {
  font: inherit;
  display: flex;
  align-items: center;
  gap: 8px;
  width: 100%;
  min-height: 44px;
  padding: 0 12px;
  border: 1px solid var(--line);
  border-radius: 10px;
  background: var(--bg);
  color: var(--fg);
  text-align: left;
  cursor: pointer;
}
.branch-button:hover:not(:disabled) {
  border-color: var(--accent);
}
.branch-label {
  flex-shrink: 0;
  color: var(--muted);
}
.branch-name {
  flex: 1 1 auto;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  min-width: 0;
  font-family: var(--mono);
  font-weight: 600;
}
.branch-caret {
  flex-shrink: 0;
  width: 18px;
  height: 18px;
  fill: none;
  stroke: var(--muted);
  stroke-width: 2;
  stroke-linecap: round;
  stroke-linejoin: round;
}
.action-tiles {
  display: grid;
  grid-template-columns: repeat(4, minmax(0, 1fr));
  gap: 8px;
}
.action-tile {
  font: inherit;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 6px;
  min-height: 72px;
  padding: 10px 8px;
  border: 1px solid var(--line);
  border-radius: 12px;
  background: var(--bg);
  color: var(--fg);
  font-size: 13px;
  font-weight: 500;
  line-height: 1.2;
  text-align: center;
  cursor: pointer;
  transition:
    border-color 0.15s,
    background-color 0.15s;
}
.action-tile:hover:not(:disabled),
.action-tile[aria-expanded="true"] {
  border-color: var(--accent);
  background: color-mix(in srgb, var(--accent) 6%, var(--bg));
}
.action-tile:disabled,
.branch-button:disabled {
  opacity: 0.5;
  cursor: default;
}
.tile-icon {
  flex-shrink: 0;
  width: 22px;
  height: 22px;
  fill: none;
  stroke: var(--accent);
  stroke-width: 1.75;
  stroke-linecap: round;
  stroke-linejoin: round;
}
.branch-button .tile-icon {
  width: 18px;
  height: 18px;
  stroke: var(--muted);
}
.tile-icon.spinning {
  animation: tile-spin 1s linear infinite;
}
@keyframes tile-spin {
  to {
    transform: rotate(360deg);
  }
}
@media (max-width: 760px) {
  .action-tiles {
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }
}

.branch-picker {
  width: min(340px, calc(100vw - 32px));
  padding: 10px;
  display: flex;
  flex-direction: column;
  gap: 12px;
  max-height: 70vh;
  overflow-y: auto;
}
.branch-picker label {
  display: flex;
  flex-direction: column;
  gap: 4px;
}
.branch-picker input {
  width: 100%;
  box-sizing: border-box;
}
.branch-picker p {
  margin: 0;
}
.branch-picker summary {
  cursor: pointer;
}
.branch-picker form {
  display: grid;
  gap: 10px;
  margin-top: 12px;
}
.branch-list {
  max-height: 240px;
  overflow-y: auto;
}
.branch-list button {
  display: flex;
  justify-content: space-between;
  gap: 12px;
  width: 100%;
  padding: 8px;
  border: 0;
  border-radius: 6px;
  background: transparent;
  color: var(--fg);
  text-align: left;
  cursor: pointer;
  overflow-wrap: anywhere;
}
.branch-list button:hover,
.branch-list button:focus-visible {
  background: color-mix(in srgb, var(--accent) 10%, transparent);
}
</style>
