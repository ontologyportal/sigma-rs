/**
 * The desktop app's KB project: where its config.xml is, which of the
 * loaded files are the project's, their content on disk and their git
 * state. When a project KB is open, its files are the KB -- loaded from and
 * saved to disk, never remembered in localStorage -- and git, not the edit
 * store, says what changed (stores/changes.ts).
 *
 * config.xml's settings -- the native prover section, the default backend
 * and the language -- are the app's at boot, and the app's changes go back
 * to it. With no project (the user chose none) there is no config.xml, and
 * the settings stay the app's own.
 */

import { defineStore } from "pinia";
import { watch } from "vue";
import { ProjectOrigin } from "../models/Origin";
import {
  PROJECTS,
  changeProjectSettings,
  openProject,
  projectStatus,
  readProjectFile,
  saveProjectFile,
  type GitState,
  type OpenedProject,
  type ProjectInfo,
  type ProjectSettings,
} from "../services/project";
import { useTestsStore } from "./tests";
import { useKBStore } from "./kb";
import { useProverStore } from "./prover";

/** How long the Ask/Tell settings sit still before they go to config.xml. */
const SETTINGS_DELAY_MS = 600;

function writeSettings(patch: Parameters<typeof changeProjectSettings>[0]) {
  changeProjectSettings(patch).catch((e) =>
    console.warn("config.xml was not updated:", e),
  );
}

export const useProjectStore = defineStore("project", {
  state: () => ({
    info: null as ProjectInfo | null,
    /** True when the KB came from the project's config.xml. */
    active: false,
    git: null as GitState | null,
    /** Each project file's content hash on disk, as last seen. */
    shas: {} as Record<string, string | null>,
  }),
  actions: {
    /** Read config.xml and the KB it names; null in builds without
     *  projects. The KB is the project's when it lists any file. */
    async open(): Promise<OpenedProject | null> {
      if (!PROJECTS) return null;
      const opened = await openProject();
      this.info = opened.info;
      this.git = opened.git;
      this.shas = Object.fromEntries(opened.files.map((f) => [f.name, f.sha]));
      this.active = opened.files.length > 0;
      if (this.active && opened.tests)
        await useTestsStore().syncProject(opened.tests);
      return opened;
    },

    /**
     * Take config.xml's settings (when it has any), then keep config.xml
     * up to date with the Ask/Tell prover settings and the backend. Only a
     * change is written: what was just read in is not written back. Call
     * once, at boot.
     */
    async syncSettings(settings: ProjectSettings | null): Promise<void> {
      if (!PROJECTS) return;
      const prover = useProverStore();
      if (settings) {
        useKBStore().uiLanguage = settings.language;
        await prover.adoptProjectSettings(settings.native, settings.backend);
      } else await prover.loadDefaults();
      const current = () => ({
        backend: prover.backend,
        native: prover.projectNative(),
      });
      let sent = JSON.stringify(current());
      let timer: ReturnType<typeof setTimeout> | undefined;
      watch(
        current,
        (now) => {
          clearTimeout(timer);
          timer = setTimeout(() => {
            const text = JSON.stringify(now);
            if (!this.info?.config || !now.native || text === sent) return;
            sent = text;
            writeSettings({ backend: now.backend, native: now.native });
          }, SETTINGS_DELAY_MS);
        },
        { deep: true },
      );
    },

    /** The user picked a language: config.xml's too. */
    saveLanguage(language: string): void {
      if (PROJECTS && this.info?.config) writeSettings({ language });
    },

    /** Write a project file to disk. */
    async save(name: string, text: string): Promise<void> {
      this.shas[name] = await saveProjectFile(name, text);
    },

    /**
     * Pick up what changed outside the app -- another editor, the CLI, a
     * `git pull`: reload every file whose content on disk moved, and
     * refresh the git state. Best effort; run when the window regains
     * focus.
     */
    async refresh(): Promise<void> {
      if (!this.active) return;
      const status = await projectStatus();
      this.git = status.git;
      if (status.tests) await useTestsStore().syncProject(status.tests);
      const kb = useKBStore();
      const moved: { name: string; text: string; origin: ProjectOrigin }[] = [];
      for (const [name, sha] of Object.entries(status.files)) {
        if (sha === null || sha === this.shas[name]) continue;
        const now = await readProjectFile(name);
        this.shas[name] = now.sha;
        if (kb.find(name, "project")?.text !== now.text)
          moved.push({ name, text: now.text, origin: new ProjectOrigin() });
      }
      if (moved.length) await kb.applyUpdates(moved);
    },
  },
});
