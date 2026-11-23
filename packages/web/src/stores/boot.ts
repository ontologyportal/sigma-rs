/** Startup: boots the worker, opens OPFS, then either restores the KB from
 *  the OPFS snapshot cache or fetches + ingests every saved constituent --
 *  driving the LoadingScreen's progress bar until the app is usable. */

import { defineStore } from "pinia";
import { nextTick } from "vue";
import { call, connectVampire, replaceWorker } from "../services/sigma";
import { startFreshStore, tryRestore } from "../services/kb-cache";
import { BASE } from "../constants";
import { useKBStore } from "./kb";
import { useWordNetStore } from "./wordnet";
import { useTestsStore } from "./tests";
import { useChangesStore } from "./changes";
import { useContradictionsStore } from "./contradictions";
import { useLibraryStore } from "./library";
import { cacheFeatureAssets } from "../services/asset-cache";

let recovery: Promise<void> | null = null;

export const useBootStore = defineStore("boot", {
  state: () => ({
    /** True once the KB is loaded and the app is usable (promote+validate
     *  may still be running in the background). */
    finished: false,
    /** True if boot threw -- `error` then holds the message to show. */
    failed: false,
    error: "",
    /** Saved constituents skipped during boot because fetching or ingesting
     *  them failed. These are non-fatal: the app opens with the files that
     *  loaded successfully. */
    loadErrors: [] as string[],
    assetCacheWarning: "",
    assetCacheState: "idle" as "idle" | "caching" | "ready" | "failed",
    msg: "Starting the engine...",
    step: 0,
    total: 1,
    /** OPFS root, opened once at boot. */
    opfsRoot: null as FileSystemDirectoryHandle | null,
    /** True while `recoverWorker` replaces a crashed engine. */
    recovering: false,
  }),
  actions: {
    progress(msg: string) {
      this.msg = msg;
      this.step += 1;
    },
    resetProgress(total: number) {
      this.step = 0;
      this.total = Math.max(1, total);
    },

    /** Boot the worker's wasm engine, then connect the page-owned Vampire
     *  worker to it. The Vampire runner asset resolves against this URL:
     *  the workers' own files sit in the bundle's asset directory, so they
     *  cannot derive the base themselves. */
    async bootWorker() {
      const baseUrl = new URL(BASE, location.href).href;
      const { symbols } = await call("boot");
      const kb = useKBStore();
      kb.symbols = symbols;
      kb.uiLanguage = symbols.defaultLanguage;
      connectVampire(baseUrl);
    },

    /** Replace a worker whose wasm instance trapped (a panic, or running out
     *  of memory) and reload the KB into the fresh one from the texts already
     *  in memory. Concurrent callers share one recovery. */
    recoverWorker(): Promise<void> {
      if (recovery) return recovery;
      this.recovering = true;
      recovery = (async () => {
        try {
          replaceWorker();
          await this.bootWorker();
          const kb = useKBStore();
          await kb.rebuildSession();
          await kb.reprocess();
        } finally {
          this.recovering = false;
          recovery = null;
        }
      })();
      return recovery;
    },

    /** Reconcile tracked local changes against upstream in the background.
     *  Not awaited: both steps are no-ops when nothing is tracked, and
     *  neither should hold up a page that is already usable. */
    syncChanges() {
      const changes = useChangesStore();
      (async () => {
        await changes.refreshProposals();
        await changes.refreshUpstreamShas({ force: true });
      })().catch(() => {
        /* offline or rate-limited: the badge keeps the last known state */
      });
    },

    async start() {
      const kb = useKBStore();
      const wordnet = useWordNetStore();
      const tests = useTestsStore();
      this.assetCacheWarning = "";
      this.assetCacheState = "idle";
      try {
        this.failed = false;
        this.error = "";
        this.loadErrors = [];
        this.msg = "Starting the engine...";
        await this.bootWorker();
        this.opfsRoot = await navigator.storage.getDirectory();
        await useLibraryStore()
          .adoptLegacy()
          .catch(() => {
            /* an unsupported browser: nothing to adopt */
          });

        // A cache hit is a short, fixed sequence (restore, WordNet fetch +
        // install, cache restored); a miss is one step per saved constituent
        // plus two for WordNet.
        await useLibraryStore().recoverSavedRepos();
        this.resetProgress(4);
        const restored = await tryRestore((msg) => this.progress(msg));
        if (!restored) {
          await startFreshStore();
          this.resetProgress(kb.saved.length + 2);
          this.progress("Fetching WordNet lexicon...");
          await wordnet.install();
          this.progress("Loading WordNet lexicon...");
          this.loadErrors = await kb.loadSavedConstituents((name, i, total) => {
            this.progress(`Fetching ${name} (${i}/${total})`);
          });
        }

        this.finished = true;
        if (import.meta.env.PROD) {
          this.assetCacheState = "caching";
          void nextTick()
            .then(() => cacheFeatureAssets())
            .then(() => {
              this.assetCacheState = "ready";
            })
            .catch(() => {
              this.assetCacheState = "failed";
              this.assetCacheWarning =
                "Disconnect protection is incomplete. You can keep using the app while connected; some tabs or tools may still need the server.";
            });
        }
        // Off the critical path: the app is usable (browse/search) before
        // the KB is fully axiomatized or the tests are back.
        const ready = restored ? Promise.resolve() : kb.reprocess();
        if (restored) kb.refreshLangSelect();
        void tests.load();
        this.syncChanges();
        // Not awaited, same reasoning as syncChanges: a per-source network
        // check (git commit / URL hash) that must never hold up a page
        // that's already usable.
        kb.checkForUpdates().catch(() => {
          /* offline or rate-limited: sources keep their last known state */
        });
        // Once the KB is axiomatized: bring back the recorded contradictions
        // (each re-resolved against the live KB), then look for newly
        // reported ones. Same off-the-critical-path reasoning.
        const contradictions = useContradictionsStore();
        ready
          .then(() => contradictions.restoreFindings())
          .then(() => contradictions.checkForUpdates())
          .catch(() => {
            /* offline, rate-limited, or no OPFS: findings keep this session's state */
          });
      } catch (e) {
        this.failed = true;
        this.error =
          String((e && (e as Error).message) || e) +
          "  (Try checking your network connection.)";
      }
    },
  },
});
