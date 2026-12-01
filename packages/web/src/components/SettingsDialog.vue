<script setup lang="ts">
/** The settings dialog: a tab per area. The desktop app's Project and KB
 *  Manager tabs edit its config.xml; `shell.openSettings` picks the tab. */
import { computed, ref, watch } from "vue";
import AppFooter from "./AppFooter.vue";
import BaseDialog from "./BaseDialog.vue";
import GitLabLogin from "./GitLabLogin.vue";
import OwnModelSettings from "./OwnModelSettings.vue";
import SubTabs from "./SubTabs.vue";
import KbManagerSettings from "./settings/KbManagerSettings.vue";
import ProjectSettings from "./settings/ProjectSettings.vue";
import UpdateSettings from "./settings/UpdateSettings.vue";
import { clearCache } from "../services/kb-cache";
import { downloadBackup } from "../services/backup";
import { useKBStore } from "../stores/kb";
import { useShellStore, type SettingsTab } from "../stores/shell";
import {
  AVAILABLE_LAYOUTS,
  NATIVE_ENGINE,
  WIDE_LAYOUTS,
} from "../constants/index.ts";
import { TAB_FOCUS_KEY } from "../services/monaco";
import { nativeFileLocation } from "../services/native-fs";
import { PROJECTS } from "../services/project";
import { APP_UPDATES } from "../services/update";
import { useProjectStore } from "../stores/project";
import { errMsg } from "../utils/format";
import { IDE_KEYS, IDE_KEY_HELP } from "../utils/ideLayout";

const kb = useKBStore();
const shell = useShellStore();
const project = useProjectStore();
const gitlabBusy = ref(false);

/** Whether config.xml's preferences can be edited: a project is open. */
const hasConfig = computed(() => PROJECTS && !!project.info?.config);

const tabs = computed(() =>
  (
    [
      { value: "general", label: "General" },
      PROJECTS && { value: "project", label: "Project" },
      hasConfig.value && { value: "kbManager", label: "KB Manager" },
      { value: "accounts", label: "Accounts & AI" },
      { value: "keyboard", label: "Keyboard" },
      { value: "data", label: "Data" },
    ] as const
  ).filter((t) => !!t),
);

/** The open tab; one this build does not have opens General. */
const tab = computed<SettingsTab>({
  get: () =>
    tabs.value.some((t) => t.value === shell.settingsTab)
      ? shell.settingsTab
      : "general",
  set: (t) => {
    shell.settingsTab = t;
  },
});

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
    class="settings"
    width="min(720px, 94vw)"
    :dismissible="!gitlabBusy"
  >
    <template #heading>
      <div class="settings-head">
        <h3>Settings</h3>
        <SubTabs v-model="tab" :options="tabs" />
      </div>
    </template>
    <div v-if="shell.settingsOpen" class="panels">
      <div v-show="tab === 'general'" role="tabpanel" aria-label="General">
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
          {{ layoutLabel(shell.layout) }} needs a wider screen; using
          Comfortable until then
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
            <option
              v-for="l in languageOptions"
              :key="l.symbol"
              :value="l.symbol"
            >
              {{ l.label }}
            </option>
          </select>
        </div>
        <UpdateSettings v-if="APP_UPDATES" />
      </div>
      <ProjectSettings
        v-if="PROJECTS"
        v-show="tab === 'project'"
        role="tabpanel"
      />
      <KbManagerSettings
        v-if="hasConfig"
        v-show="tab === 'kbManager'"
        role="tabpanel"
      />
      <div
        v-show="tab === 'accounts'"
        role="tabpanel"
        aria-label="Accounts & AI"
      >
        <fieldset class="group">
          <legend>AI model</legend>
          <OwnModelSettings />
        </fieldset>
        <fieldset class="group">
          <legend>Sign in with an external provider</legend>
          <GitLabLogin settings @busy="gitlabBusy = $event" />
        </fieldset>
      </div>
      <div v-show="tab === 'keyboard'" role="tabpanel" aria-label="Keyboard">
        <dl class="keys">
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
        <p v-if="shell.effectiveLayout !== 'ide'" class="hint keys-note">
          The IDE layout has more shortcuts.
        </p>
      </div>
      <div v-show="tab === 'data'" role="tabpanel" aria-label="Data">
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
      </div>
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
/* One size for every tab, so switching does not resize the dialog; the
   tab scrolls under the heading and above the buttons. */
dialog.settings {
  height: min(680px, 90dvh);
}
dialog.settings[open] {
  display: flex;
  flex-direction: column;
  overflow: hidden;
}
.settings-head {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  column-gap: 16px;
}
.settings-head h3 {
  margin: 0 0 14px;
  font-size: 14px;
}
.panels {
  flex: 1 1 auto;
  min-height: 0;
  overflow-y: auto;
  overscroll-behavior: contain;
  /* Room for focus rings at the scrolling edge. */
  margin: 0 -4px;
  padding: 2px 4px;
}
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
.group {
  min-width: 0;
  margin: 0 0 22px;
  padding: 0;
  border: none;
}
.group legend {
  margin-bottom: 6px;
  padding: 0;
  font-size: 13px;
  font-weight: 600;
}
.keys {
  display: grid;
  grid-template-columns: max-content 1fr;
  gap: 8px 12px;
  margin: 0;
  font-size: 13px;
}
.keys dt,
.keys dd {
  margin: 0;
}
.keys dd {
  color: var(--muted);
}
.keys kbd {
  font-family: var(--mono);
  font-size: 11px;
  padding: 1px 5px;
  border: 1px solid var(--line);
  border-radius: 4px;
  background: var(--card);
  white-space: nowrap;
}
.keys-note {
  margin: 14px 0 0;
  font-size: 12px;
}
.maintenance {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px;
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
