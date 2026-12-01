/**
 * The desktop app's own updates: how they happen -- as for a KB source,
 * `auto-update` (download in the background, install when the app quits),
 * `auto-check` (say a new version is out, install when asked) or `no-check`
 * (only when the user checks) -- and the newest release found.
 */

import { defineStore } from "pinia";
import { APP_UPDATE_PREF_KEY } from "../constants";
import {
  APP_UPDATES,
  appUpdateStatus,
  checkAppUpdate,
  downloadAppUpdate,
  installAppUpdate,
  type AppUpdateStatus,
} from "../services/update";
import { errMsg } from "../utils/format";
import type { UpdatePref } from "./kb";

/** How often a download's progress is read. */
const POLL_MS = 400;

const PREFS: readonly UpdatePref[] = ["auto-update", "auto-check", "no-check"];

function loadPref(): UpdatePref {
  try {
    const saved = localStorage.getItem(APP_UPDATE_PREF_KEY) as UpdatePref;
    if (PREFS.includes(saved)) return saved;
  } catch {
    /* storage unavailable */
  }
  return "auto-check";
}

const pause = (ms: number) => new Promise((done) => setTimeout(done, ms));

export const useAppUpdateStore = defineStore("appUpdate", {
  state: () => ({
    pref: loadPref(),
    status: null as AppUpdateStatus | null,
    checking: false,
    /** Whether a check has finished since the app started. */
    checked: false,
    installing: false,
    /** The last check, download or install that failed, and why. */
    error: "",
    /** The version the user put off; no notice for it until another. */
    dismissed: null as string | null,
  }),
  getters: {
    /** The newer release found, if any. */
    found: (state) => state.status?.update ?? null,
    /** How much of the download is done, 0..1, when its size is known. */
    progress: (state): number | null => {
      const s = state.status;
      return s?.downloading && s.total ? s.downloaded / s.total : null;
    },
    /** The notice to show about the newer release: none once dismissed,
     *  or while a background download is still under way. */
    notice(state): "available" | "ready" | null {
      const s = state.status;
      if (!s?.update || state.dismissed === s.update.version) return null;
      if (s.ready) return "ready";
      return state.pref === "auto-update" ? null : "available";
    },
  },
  actions: {
    /** At boot, once the app is usable: look for a newer release as `pref`
     *  says, and under `auto-update` download it. Failures stay quiet. */
    async start(): Promise<void> {
      if (!APP_UPDATES) return;
      this.status = await appUpdateStatus().catch(() => null);
      if (this.pref === "no-check" || !this.status || this.status.unavailable)
        return;
      await this.check(false);
      if (this.pref === "auto-update" && this.found) await this.download();
    },

    /** Look for a newer release; a failure is shown only when the user
     *  asked (`manual`). */
    async check(manual = true): Promise<void> {
      this.checking = true;
      this.error = "";
      try {
        this.status = await checkAppUpdate();
        this.checked = true;
      } catch (e) {
        if (manual) this.error = errMsg(e);
      } finally {
        this.checking = false;
      }
    },

    /** Download the release found, following its progress; resolves once
     *  it is downloaded and verified, or failed. */
    async download(): Promise<void> {
      this.error = "";
      let settled = false;
      const request = downloadAppUpdate().finally(() => {
        settled = true;
      });
      try {
        // Another download may already be under way: then the request
        // answers at once, and the status says when that one is done.
        do {
          await Promise.race([request, pause(POLL_MS)]);
          this.status = await appUpdateStatus();
        } while (!settled || this.status.downloading);
        // Its failure, if it failed; the last status read is the newest.
        await request;
      } catch (e) {
        this.error = errMsg(e);
      }
    },

    /** Install the release found now, downloading it first if need be;
     *  the app restarts into the new version. */
    async install(): Promise<void> {
      this.installing = true;
      try {
        if (!this.status?.ready) await this.download();
        if (!this.status?.ready) return;
        await installAppUpdate();
      } catch (e) {
        this.error = errMsg(e);
      } finally {
        this.installing = false;
      }
    },

    /** Choose how updates happen; switching to `auto-update` downloads a
     *  release already found. */
    setPref(pref: UpdatePref): void {
      this.pref = pref;
      try {
        localStorage.setItem(APP_UPDATE_PREF_KEY, pref);
      } catch {
        /* storage unavailable */
      }
      const s = this.status;
      if (pref === "auto-update" && s?.update && !s.ready && !s.downloading)
        void this.download();
    },

    /** Put off the release found: no notice until a newer one. */
    dismiss(): void {
      this.dismissed = this.found?.version ?? null;
    },
  },
});
