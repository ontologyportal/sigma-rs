/**
 * Page chrome that belongs to no tab: the theme, the bug-report link, the
 * settings modal, the version-change notice, and the "/" search shortcut.
 */

import { defineStore } from "pinia";
import type { SharedProofReport } from "../utils/proofReport";
import {
  APP_REPO,
  SEEN_VERSION_KEY,
  THEME_KEY,
  LAYOUT_KEY,
  PEDIA_LANGUAGE_KEY,
  AVAILABLE_LAYOUTS,
  NARROW_LAYOUT_QUERY,
  WIDE_LAYOUTS,
} from "../constants";
import { fetchAppRelease, fetchAppReleases } from "../api/github";
import { extractReleaseSection } from "../utils/releaseNotes";
import { renderMarkdown } from "../utils/markdown";
import { errMsg, fmtDate } from "../utils/format";

/** The deployed build's identity, from `version.json`. */
export interface AppVersion {
  version: string;
  build: string;
  commit: string;
}

/** One release in the settings dialog's history (`loadMoreReleases`). */
export interface ReleaseEntry {
  version: string;
  /** Publication date, already formatted for display; empty if unpublished. */
  date: string;
  /** The release's page on GitHub. */
  url: string;
  notesHtml: string | null;
}

/** This app's release tags are `sigmakee-v<version>`; the repo's other
 *  components (e.g. `sumo-lsp-v*`) release under their own prefixes. */
const RELEASE_TAG_PREFIX = "sigmakee-v";

/** How many releases the history shows at first and adds per "Load more". */
const RELEASE_PAGE_SIZE = 5;

export type Theme = "light" | "dark";
export type Layout = (typeof AVAILABLE_LAYOUTS)[number];
export type PediaLanguage = "english" | "kif";
/** The settings dialog's tabs; `project` and `kbManager` are the desktop
 *  app's. */
export type SettingsTab =
  "general" | "project" | "kbManager" | "accounts" | "keyboard" | "data";

const DARK_QUERY = "(prefers-color-scheme: dark)";

function applyTheme(theme: Theme | null) {
  if (theme) document.documentElement.dataset.theme = theme;
  else delete document.documentElement.dataset.theme;
}

function applyLayout(layout: Layout) {
  document.documentElement.dataset.layout = layout;
}

export const useShellStore = defineStore("shell", {
  state: () => ({
    /** The explicit header choice (localStorage THEME_KEY); null follows the OS. */
    theme: null as Theme | null,
    /** The OS preference, kept current via matchMedia. */
    systemDark: false,
    version: null as AppVersion | null,
    settingsOpen: false,
    settingsTab: "general" as SettingsTab,
    /** Welcome on first visit, notice on upgrade. `notesHtml` fills in with
     *  the Web section of the GitHub release's notes when one is found for
     *  the new version; the dialog falls back to `body` until then (or
     *  forever, if none is found). */
    versionDialog: {
      open: false,
      title: "",
      body: "",
      notesHtml: null as string | null,
      /** The release's GitHub page, set alongside `notesHtml`. */
      releaseUrl: null as string | null,
    },
    /** Every release's notes, newest first, opened from the version number
     *  in the settings dialog. `entries` fills in `RELEASE_PAGE_SIZE` at a
     *  time: on first open, then per `loadMoreReleases`. */
    releaseHistory: {
      open: false,
      loading: false,
      error: null as string | null,
      entries: null as ReleaseEntry[] | null,
      /** The next GitHub page to fetch; null once the last one is in. */
      nextPage: 1 as number | null,
      /** Fetched releases past the last `RELEASE_PAGE_SIZE` boundary, shown
       *  by the next `loadMoreReleases`. */
      buffered: [] as ReleaseEntry[],
    },
    /** Bumped by `requestSearchFocus`; the Browse view watches it. */
    searchFocusRequest: 0,
    /** Bumped by `requestPane`; the IDE dock adds an empty pane. */
    paneRequest: 0,
    /** Bumped by `resetPanes`; the IDE dock rebuilds its default panes. */
    paneResetRequest: 0,
    /** Monaco's page-wide "Tab moves focus" mode (TAB_FOCUS_KEY toggles it):
     *  when on, Tab leaves a code editor instead of typing a tab. */
    tabMovesFocus: false,
    /** A confirmed report to load and replay in the Audit tab. */
    auditReportRequest: null as SharedProofReport | null,
    /** The saved layout preference (SettingsDialog); may not be what's
     *  actually applied -- see `effectiveLayout`. */
    layout: "comfortable" as Layout,
    /** True while the viewport is too narrow for "classic" or "ide", kept live
     *  via matchMedia. Drives `effectiveLayout`; never itself written to
     *  localStorage. */
    layoutNarrow: false,
    /** The encyclopedia layout's switch: the language its search bar reads
     *  and its articles show statements in. */
    pediaLanguage: "english" as PediaLanguage,
  }),
  getters: {
    /** Whether "Load more" has anything left to show in the release history. */
    hasMoreReleases: (state): boolean =>
      state.releaseHistory.nextPage !== null ||
      state.releaseHistory.buffered.length > 0,
    /** Whether the page currently renders dark: the explicit choice wins,
     *  the OS preference is the fallback. */
    isDark: (state): boolean =>
      state.theme ? state.theme === "dark" : state.systemDark,
    /** The layout actually applied: `layout` (the saved preference),
     *  unless the viewport is currently too narrow for "classic" or "ide"
     *  to render usably, in which case "comfortable" is forced without
     *  touching the saved preference -- widening the viewport again reverts
     *  to it with no further action. Everything branching on the layout
     *  reads this, never `layout` directly. */
    effectiveLayout: (state): Layout =>
      state.layoutNarrow && WIDE_LAYOUTS.includes(state.layout)
        ? "comfortable"
        : state.layout,
    /** Views stack their side panels into toggles instead of columns: in
     *  the comfortable layout, the IDE layout's panes and the chat, and in
     *  the encyclopedia layout on narrow screens (its articles are laid out
     *  in columns like the classic layout's where they fit). */
    isCompact(): boolean {
      const layout = this.effectiveLayout;
      return !(
        layout === "classic" ||
        (layout === "pedia" && !this.layoutNarrow)
      );
    },
  },
  actions: {
    /** Read the persisted theme, apply it, and follow the OS preference. */
    init() {
      let savedTheme: string | null = null;
      let savedLayout: string | null = null;
      try {
        savedTheme = localStorage.getItem(THEME_KEY);
        savedLayout = localStorage.getItem(LAYOUT_KEY);
        if (localStorage.getItem(PEDIA_LANGUAGE_KEY) === "kif")
          this.pediaLanguage = "kif";
      } catch {
        /* private mode */
      }
      this.theme =
        savedTheme === "dark" || savedTheme === "light" ? savedTheme : null;
      this.layout = AVAILABLE_LAYOUTS.includes(savedLayout as Layout)
        ? (savedLayout as Layout)
        : "comfortable";
      applyTheme(this.theme);

      // Set before the first changeLayout() call so its applyLayout() sees
      // the right effectiveLayout from the start, not just on the next
      // resize.
      const layoutMq = window.matchMedia?.(NARROW_LAYOUT_QUERY);
      if (layoutMq) {
        this.layoutNarrow = layoutMq.matches;
        layoutMq.addEventListener("change", (e) => {
          this.layoutNarrow = e.matches;
          applyLayout(this.effectiveLayout);
        });
      }
      this.changeLayout(this.layout);

      const mq = window.matchMedia?.(DARK_QUERY);
      if (!mq) return;
      this.systemDark = mq.matches;
      mq.addEventListener("change", (e) => {
        this.systemDark = e.matches;
      });
    },

    /** Open the settings dialog at `tab`. */
    openSettings(tab: SettingsTab = "general") {
      this.settingsTab = tab;
      this.settingsOpen = true;
    },

    /** Choose a theme and remember it; null follows the OS. */
    setTheme(theme: Theme | null) {
      this.theme = theme;
      try {
        if (theme) localStorage.setItem(THEME_KEY, theme);
        else localStorage.removeItem(THEME_KEY);
      } catch {
        /* private mode */
      }
      applyTheme(theme);
    },

    setPediaLanguage(language: PediaLanguage) {
      this.pediaLanguage = language;
      try {
        localStorage.setItem(PEDIA_LANGUAGE_KEY, language);
      } catch {
        /* private mode */
      }
    },

    changeLayout(layout: string | null) {
      const newLayout =
        layout && AVAILABLE_LAYOUTS.includes(layout as Layout)
          ? (layout as Layout)
          : "comfortable";
      this.layout = newLayout;
      try {
        localStorage.setItem(LAYOUT_KEY, this.layout);
      } catch {
        /* private mode */
      }
      applyLayout(this.effectiveLayout);
    },

    /** Fetch `version.json` (absent in local dev) and, when the version
     *  differs from the one last seen, open the version dialog. */
    async loadVersion() {
      let v: AppVersion | null = null;
      try {
        const r = await fetch("./version.json");
        v = r.ok ? await r.json() : null;
      } catch {
        /* local dev / no version.json published yet */
      }
      if (!v) return;
      this.version = v;
      if (this.checkVersionChange(v.version)) this.loadReleaseNotes(v.version);
    },

    /** Returns true for a genuine upgrade (as opposed to a first-ever
     *  visit), the case `loadVersion` fetches release notes for. */
    checkVersionChange(version: string): boolean {
      let seen: string | null;
      try {
        seen = localStorage.getItem(SEEN_VERSION_KEY);
      } catch {
        return false;
      }
      if (seen === version) return false;
      const upgraded = seen !== null;
      if (upgraded) {
        this.versionDialog.title = "New version available";
        this.versionDialog.body = `You are using a new version (v${version}).`;
      } else {
        this.versionDialog.title = "Welcome to SigmaKEE";
        this.versionDialog.body = "";
      }
      this.versionDialog.notesHtml = null;
      this.versionDialog.releaseUrl = null;
      this.versionDialog.open = true;
      try {
        localStorage.setItem(SEEN_VERSION_KEY, version);
      } catch {
        /* private mode */
      }
      return upgraded;
    },

    /** Best-effort fill-in of the version dialog's `notesHtml` from this
     *  app's GitHub release for `version` -- the dialog already shows the
     *  generic upgrade notice, so any failure here (no release yet, no
     *  "Web Updates" section, offline, rate-limited) just leaves it as is. */
    async loadReleaseNotes(version: string) {
      try {
        const release = await fetchAppRelease(
          `${RELEASE_TAG_PREFIX}${version}`,
        );
        if (!release?.body) return;
        const section = extractReleaseSection(release.body, "Web Updates");
        if (!section) return;
        this.versionDialog.notesHtml = renderMarkdown(section);
        this.versionDialog.releaseUrl = release.html_url;
      } catch {
        /* best effort -- see above */
      }
    },

    /** Opens the release history, fetching the first releases on first open
     *  (or after a failed attempt). */
    openReleaseHistory() {
      this.releaseHistory.open = true;
      if (!this.releaseHistory.entries && !this.releaseHistory.loading)
        this.loadMoreReleases();
    },

    /** Appends the next `RELEASE_PAGE_SIZE` published `sigmakee-v*`
     *  releases, fetching further pages when other components' releases
     *  crowd one out. Each shows its "Web Updates" section when it has one;
     *  releases that predate that convention show their whole body instead. */
    async loadMoreReleases() {
      const history = this.releaseHistory;
      if (history.loading || !this.hasMoreReleases) return;
      history.loading = true;
      history.error = null;
      try {
        while (
          history.nextPage !== null &&
          history.buffered.length < RELEASE_PAGE_SIZE
        ) {
          const page = await fetchAppReleases(
            history.nextPage,
            RELEASE_PAGE_SIZE,
          );
          for (const r of page) {
            if (r.draft || !r.tag_name.startsWith(RELEASE_TAG_PREFIX)) continue;
            const body = r.body ?? "";
            const notes = extractReleaseSection(body, "Web Updates") ?? body;
            history.buffered.push({
              version: r.tag_name.slice(RELEASE_TAG_PREFIX.length),
              date: r.published_at ? fmtDate(new Date(r.published_at)) : "",
              url: r.html_url,
              notesHtml: notes.trim() ? renderMarkdown(notes) : null,
            });
          }
          history.nextPage =
            page.length < RELEASE_PAGE_SIZE ? null : history.nextPage + 1;
        }
      } catch (e) {
        history.error = errMsg(e);
      } finally {
        const shown = history.buffered.splice(0, RELEASE_PAGE_SIZE);
        if (shown.length || !history.error)
          history.entries = [...(history.entries ?? []), ...shown];
        history.loading = false;
      }
    },

    /** No anonymous issue creation via the GitHub API, so this opens a
     *  prefilled "new issue" page against this app's own repo. */
    openBugReport() {
      const v = this.version;
      const body = [
        "",
        "",
        "---",
        `Version: ${v?.version ?? "unknown"} (build ${v?.build ?? "?"}, ${v?.commit ?? "?"})`,
        `URL: ${location.href}`,
        `User agent: ${navigator.userAgent}`,
      ].join("\n");
      const url =
        `https://github.com/${APP_REPO.owner}/${APP_REPO.repo}/issues/new?` +
        new URLSearchParams({ title: "", body, labels: "bug,web-ui" });
      window.open(url, "_blank", "noopener");
    },

    requestSearchFocus() {
      this.searchFocusRequest += 1;
    },

    requestPane() {
      this.paneRequest += 1;
    },

    resetPanes() {
      this.paneResetRequest += 1;
    },
  },
});
