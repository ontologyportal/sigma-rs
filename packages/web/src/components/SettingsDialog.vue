<script setup lang="ts">
import { computed, ref, watch } from "vue";
import AppFooter from "./AppFooter.vue";
import BaseDialog from "./BaseDialog.vue";
import GitLabLogin from "./GitLabLogin.vue";
import OwnModelSettings from "./OwnModelSettings.vue";
import { clearCache } from "../services/kb-cache";
import { downloadBackup } from "../services/backup";
import { useKBStore } from "../stores/kb";
import { useShellStore } from "../stores/shell";
import {
  AVAILABLE_LAYOUTS,
  NATIVE_ENGINE,
  WIDE_LAYOUTS,
} from "../constants/index.ts";
import { TAB_FOCUS_KEY } from "../services/monaco";
import { nativeFileLocation } from "../services/native-fs";
import {
  PROJECTS,
  chooseProject,
  cliStatus,
  forgetProject,
  installCli,
  projectInfo,
  type CliStatus,
  type ProjectInfo,
} from "../services/project";
import { useProjectStore } from "../stores/project";
import { errMsg } from "../utils/format";
import { IDE_KEYS, IDE_KEY_HELP } from "../utils/ideLayout";

const kb = useKBStore();
const shell = useShellStore();
const project = useProjectStore();
const gitlabBusy = ref(false);

function onThemeChange(e: Event) {
  const v = (e.target as HTMLSelectElement).value;
  shell.setTheme(v === "light" || v === "dark" ? v : null);
}

const layoutLabel = (l: string) =>
  l === "ide"
    ? "IDE"
    : l === "pedia"
      ? "Encyclopedia"
      : l[0].toUpperCase() + l.slice(1);

const languageOptions = computed(() =>
  kb.languages.length
    ? kb.languages
    : [
        {
          symbol: kb.symbols.defaultLanguage,
          label: kb.symbols.defaultLanguage,
        },
      ],
);

const versionText = computed(() => {
  const v = shell.version;
  return v ? `v${v.version} (build ${v.build}, ${v.commit})` : "dev build";
});

const cacheCleared = ref(false);

async function onClearCache() {
  await clearCache();
  cacheCleared.value = true;
  setTimeout(() => {
    cacheCleared.value = false;
  }, 2000);
}

/** The native apps' file folder, shown so it can be found on disk. */
const fileLocation = ref("");
watch(
  () => shell.settingsOpen,
  async (open) => {
    if (open && NATIVE_ENGINE && !fileLocation.value)
      fileLocation.value = await nativeFileLocation().catch(() => "");
  },
);

/** The desktop app's config.xml and the KB it names. */
const projectShown = ref<ProjectInfo | null>(null);
const projectBusy = ref(false);
const projectNote = ref("");
watch(
  () => shell.settingsOpen,
  async (open) => {
    if (!open || !PROJECTS) return;
    projectNote.value = "";
    cliLog.value = [];
    [projectShown.value, cliShown.value] = await Promise.all([
      projectInfo().catch(() => null),
      cliStatus().catch(() => null),
    ]);
  },
);

/** The bundled `sumo` command-line tool, and what installing it did. */
const cliShown = ref<CliStatus | null>(null);
const cliBusy = ref(false);
const cliLog = ref<string[]>([]);

async function onInstallCli() {
  cliBusy.value = true;
  cliLog.value = [];
  try {
    const { log, status } = await installCli();
    cliLog.value = [...log, "Open a new terminal to use sumo there."];
    cliShown.value = status;
    projectShown.value = await projectInfo().catch(() => projectShown.value);
  } catch (e) {
    cliLog.value = [errMsg(e)];
  } finally {
    cliBusy.value = false;
  }
}

/** Switch to another project (or back to the default one): the KB is the
 *  project's, so the app starts over with it. */
async function switchProject(next: () => Promise<ProjectInfo | null>) {
  projectBusy.value = true;
  projectNote.value = "";
  try {
    const info = await next();
    if (!info) return;
    projectShown.value = info;
    projectNote.value = "Opening the project...";
    location.reload();
  } catch (e) {
    projectNote.value = errMsg(e);
  } finally {
    projectBusy.value = false;
  }
}

const backupBusy = ref(false);
const backupLabel = ref("");

async function onBackup() {
  backupBusy.value = true;
  backupLabel.value = "";
  try {
    const n = await downloadBackup();
    backupLabel.value = `${n} file${n === 1 ? "" : "s"} saved`;
  } catch (e) {
    backupLabel.value = errMsg(e);
  } finally {
    backupBusy.value = false;
    setTimeout(() => {
      backupLabel.value = "";
    }, 4000);
  }
}
</script>

<template>
  <BaseDialog
    v-model="shell.settingsOpen"
    title="Settings"
    width="min(640px, 92vw)"
    :dismissible="!gitlabBusy"
  >
    <div class="settings-row">
      <label for="appTheme">App Theme</label>
      <select
        id="appTheme"
        :value="shell.theme ?? 'system'"
        @change="onThemeChange"
      >
        <option value="system">System</option>
        <option value="light">Light</option>
        <option value="dark">Dark</option>
      </select>
    </div>
    <div class="settings-row">
      <label for="appLayout">App Layout</label>
      <select
        id="appLayout"
        @change="shell.changeLayout(shell.layout)"
        v-model="shell.layout"
      >
        <option
          v-for="l in AVAILABLE_LAYOUTS"
          :key="l"
          :value="l"
          :disabled="shell.layoutNarrow && WIDE_LAYOUTS.includes(l)"
        >
          {{ layoutLabel(l) }}
        </option>
      </select>
    </div>
    <div
      v-if="shell.effectiveLayout !== shell.layout"
      class="hint layout-narrow-note"
    >
      {{ layoutLabel(shell.layout) }} needs a wider screen; using Comfortable
      until then
    </div>
    <div v-else-if="shell.layout === 'ide'" class="settings-row">
      <label for="resetPanes">IDE panes</label>
      <button
        id="resetPanes"
        class="btn ghost"
        type="button"
        title="Close every pane and restore the editor with one empty pane"
        @click="shell.resetPanes()"
      >
        Reset panes
      </button>
    </div>
    <div class="settings-row">
      <label for="genericVarsToggle">Generic paraphrase variables</label>
      <input
        id="genericVarsToggle"
        v-model="kb.genericVars"
        type="checkbox"
        title='Show paraphrases as "an entity" / "the entity" instead of ?VarName'
      />
    </div>
    <div class="settings-row">
      <label for="langSelect">Language</label>
      <select
        id="langSelect"
        v-model="kb.uiLanguage"
        @change="project.saveLanguage(kb.uiLanguage)"
      >
        <option v-for="l in languageOptions" :key="l.symbol" :value="l.symbol">
          {{ l.label }}
        </option>
      </select>
    </div>
    <fieldset v-if="PROJECTS" class="project">
      <legend>Project</legend>
      <p v-if="projectShown?.config" class="hint">
        Settings are kept in <code>{{ projectShown.config }}</code
        ><template v-if="!projectShown.exists">
          (created when you change one)</template
        >.
        <template v-if="projectShown.kb">
          The KB is <strong>{{ projectShown.kb }}</strong
          >, from <code>{{ projectShown.kbDir }}</code
          >.
        </template>
      </p>
      <div class="project-actions">
        <button
          class="btn ghost"
          type="button"
          :disabled="projectBusy"
          title="Use the config.xml in a folder (or its KBs folder), or make one listing the folder's .kif files"
          @click="switchProject(chooseProject)"
        >
          Choose folder…
        </button>
        <button
          v-if="projectShown?.chosen"
          class="btn ghost"
          type="button"
          :disabled="projectBusy"
          title="Use the config.xml the sumo CLI finds: $SIGMA_HOME/KBs, then ~/.sigmakee/KBs"
          @click="switchProject(forgetProject)"
        >
          Use the default
        </button>
      </div>
      <p v-if="projectNote" class="hint">{{ projectNote }}</p>
      <template v-if="cliShown?.bundled">
        <p class="hint">
          <template v-if="cliShown.installed">
            The <code>sumo</code> command-line tool is installed at
            <code>{{ cliShown.installed }}</code
            >.
          </template>
          <template v-else>
            The <code>sumo</code> command-line tool can be installed in
            <code>{{ cliShown.home }}</code
            >, with a starter config.xml, as its installer would.
          </template>
        </p>
        <div class="project-actions">
          <button
            class="btn ghost"
            type="button"
            :disabled="cliBusy"
            title="Put sumo in $SIGMA_HOME/bin, set SIGMA_HOME and PATH for new terminals, and write a starter config.xml if there is none"
            @click="onInstallCli"
          >
            {{
              cliBusy
                ? "Installing…"
                : cliShown.installed
                  ? "Reinstall command-line tool"
                  : "Install command-line tool"
            }}
          </button>
        </div>
        <ul v-if="cliLog.length" class="hint cli-log">
          <li v-for="(line, i) in cliLog" :key="i">{{ line }}</li>
        </ul>
      </template>
    </fieldset>
    <fieldset class="keyboard">
      <legend>Keyboard</legend>
      <dl>
        <dt>
          <kbd>{{ TAB_FOCUS_KEY }}</kbd>
        </dt>
        <dd>
          In a code editor: switch Tab between typing a tab and moving focus
        </dd>
        <template v-if="shell.effectiveLayout === 'ide'">
          <template v-for="[command, help] in IDE_KEY_HELP" :key="command">
            <dt>
              <kbd>{{ IDE_KEYS[command] }}</kbd>
            </dt>
            <dd>{{ help }}</dd>
          </template>
        </template>
      </dl>
    </fieldset>
    <fieldset class="ai-model">
      <legend>AI model</legend>
      <OwnModelSettings v-if="shell.settingsOpen" />
    </fieldset>
    <fieldset class="external-provider">
      <legend>Sign in with an external provider</legend>
      <GitLabLogin
        v-if="shell.settingsOpen"
        settings
        @busy="gitlabBusy = $event"
      />
    </fieldset>
    <div class="maintenance">
      <button
        class="btn ghost clear-cache"
        type="button"
        title="Clear the cached KB build in this browser — the next load re-fetches and re-builds from scratch"
        @click="onClearCache"
      >
        {{ cacheCleared ? "cache cleared" : "Clear cache" }}
      </button>
      <button
        class="btn ghost"
        type="button"
        :disabled="backupBusy"
        title="Download everything this browser holds — local edits, uploaded files, the cached KB build, and the settings that index them — as one zip"
        @click="onBackup"
      >
        {{ backupBusy ? "Preparing…" : "Back up data" }}
      </button>
      <span v-if="backupLabel" class="hint">{{ backupLabel }}</span>
      <p v-if="fileLocation" class="hint file-location">
        Your files are kept in <code>{{ fileLocation }}</code>
      </p>
    </div>
    <template #actions>
      <button
        class="version"
        type="button"
        title="Show release notes for every version"
        :disabled="gitlabBusy"
        @click="shell.openReleaseHistory()"
      >
        {{ versionText }}
      </button>
      <button
        class="btn ghost"
        type="button"
        :disabled="gitlabBusy"
        @click="shell.settingsOpen = false"
      >
        Close
      </button>
    </template>
    <template v-if="shell.effectiveLayout === 'ide'" #footer>
      <AppFooter class="settings-footer" />
    </template>
  </BaseDialog>
</template>

<style scoped>
.settings-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  margin-bottom: 18px;
}
.settings-row label {
  margin: 0;
  flex: 0 0 auto;
}
/* min-width: 0 lets the select shrink inside the flex row instead of its
   longest option (e.g. a long language name) pushing past the dialog's
   padding -- a fixed-width dialog can't grow to accommodate it. */
.settings-row select {
  flex: 1 1 auto;
  min-width: 0;
  max-width: 100%;
}
.layout-narrow-note {
  margin: -10px 0 18px;
  font-size: 12px;
}
.ai-model,
.external-provider,
.keyboard,
.project {
  min-width: 0;
  margin: 0 0 18px;
  padding: 0 12px 12px;
  border: 1px solid var(--line);
  border-radius: 8px;
}
.ai-model legend,
.external-provider legend,
.keyboard legend,
.cli-log {
  margin: 6px 0 0;
  padding-left: 18px;
}
.project legend {
  padding: 0 4px;
  font-size: 12px;
  font-weight: 600;
}
.project .hint {
  margin: 4px 0 8px;
  font-size: 12px;
  overflow-wrap: anywhere;
}
.project-actions {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
}
.keyboard dl {
  display: grid;
  grid-template-columns: max-content 1fr;
  gap: 6px 12px;
  margin: 4px 0 0;
  font-size: 12px;
}
.keyboard dt,
.keyboard dd {
  margin: 0;
}
.keyboard dd {
  color: var(--muted);
}
.keyboard kbd {
  font-family: var(--mono);
  font-size: 11px;
  padding: 1px 5px;
  border: 1px solid var(--line);
  border-radius: 4px;
  background: var(--card);
  white-space: nowrap;
}
.maintenance {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px;
  margin-bottom: 16px;
}
/* Share the row evenly, and stack rather than overflow on a narrow dialog. */
.maintenance .btn {
  flex: 1 1 140px;
}
.maintenance .hint {
  flex: 1 0 100%;
  font-size: 12px;
}
.file-location {
  margin: 0;
  overflow-wrap: anywhere;
}
.settings-footer {
  display: block;
  margin-top: 16px;
  padding-top: 12px;
  border-top: 1px solid var(--line);
  text-align: center;
  color: var(--muted);
}
.version {
  font-size: 11px;
  color: var(--muted);
  font-family: var(--mono);
  opacity: 0.7;
  background: none;
  border: none;
  padding: 0;
  cursor: pointer;
}
.version:hover {
  opacity: 1;
  text-decoration: underline;
}
</style>
