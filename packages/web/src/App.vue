<script setup lang="ts">
import {
  computed,
  defineAsyncComponent,
  onBeforeUnmount,
  onMounted,
  ref,
  watch,
} from "vue";
import { useRoute, type LocationQuery } from "vue-router";
import LoadingScreen from "./components/LoadingScreen.vue";
import SettingsDialog from "./components/SettingsDialog.vue";
import LoginDialog from "./components/LoginDialog.vue";
import LogoutDialog from "./components/LogoutDialog.vue";
import VersionDialog from "./components/VersionDialog.vue";
import ReleaseHistoryDialog from "./components/ReleaseHistoryDialog.vue";
import SourcesChangedDialog from "./components/SourcesChangedDialog.vue";
import TabNav from "./components/TabNav.vue";
import AppFooter from "./components/AppFooter.vue";
import { PROMOTE_TABS } from "./constants";
import { navigate, revisit, router, type TabName } from "./router";
import { installFlushOnHide } from "./services/kb-cache";
import { useAuthStore } from "./stores/auth";
import { useBootStore } from "./stores/boot";
import { useKBStore } from "./stores/kb";
import { useShellStore } from "./stores/shell";
import { IDE_KEYS } from "./utils/ideLayout";

const kb = useKBStore();
const boot = useBootStore();
const shell = useShellStore();
const auth = useAuthStore();
const logoSrc = computed(
  () =>
    `${import.meta.env.BASE_URL}${shell.isDark ? "logo-darkmode.png" : "logo.png"}`,
);
const route = useRoute();

/** The IDE layout: a thin app bar over a dock of panes around the editor.
 *  Loaded on demand, so the tabbed layouts never fetch the dock. */
const ide = computed(() => shell.effectiveLayout === "ide");
const IdeDock = defineAsyncComponent(
  () => import("./components/ide/IdeDock.vue"),
);
const ManageDialog = defineAsyncComponent(
  () => import("./components/ide/ManageDialog.vue"),
);

const currentTab = computed(() => (route.name as TabName) ?? "browse");
const onSources = computed(
  () => currentTab.value === "kb" && route.query.view === "sources",
);

/** Load-time notice for constituents whose source couldn't be fetched. */
const sourceNoticeDismissed = ref(false);
const sourceNotice = computed(() => {
  const stale = kb.constituents.filter((c) => c.stale).map((c) => c.name);
  const missing = kb.unavailable.map((u) => u.name);
  const parts: string[] = [];
  if (stale.length)
    parts.push(
      `${stale.join(", ")} couldn't be fetched, so ${stale.length === 1 ? "its" : "their"} last saved ${stale.length === 1 ? "copy is" : "copies are"} in use (marked stale).`,
    );
  if (missing.length)
    parts.push(
      `${missing.join(", ")} couldn't be fetched and ${missing.length === 1 ? "has" : "have"} no saved copy, so ${missing.length === 1 ? "it isn't" : "they aren't"} loaded.`,
    );
  return parts.join(" ");
});

// A promote-gated tab that is showing when promotion starts is evicted to
// Browse and restored once the KB is usable again. `router.replace`, not
// `push`: an automatic eviction is not a navigation the user should have to
// hit Back through. IDE panes gate their own views instead.
let evicted: { name: TabName; query: LocationQuery } | null = null;

watch(
  () => kb.promoting,
  (promoting) => {
    if (ide.value) return;
    const current = currentTab.value;
    if (promoting) {
      if (PROMOTE_TABS.includes(current)) {
        evicted = { name: current, query: { ...route.query } };
        router.replace({ name: "browse" });
      }
    } else if (evicted && current === "browse") {
      router.replace({ name: evicted.name, query: evicted.query });
      evicted = null;
    }
  },
);

function onKeydown(e: KeyboardEvent) {
  const t = e.target;
  const typing =
    t instanceof HTMLInputElement ||
    t instanceof HTMLTextAreaElement ||
    t instanceof HTMLSelectElement ||
    (t instanceof HTMLElement && t.isContentEditable);
  if (e.key === "/" && !e.ctrlKey && !e.metaKey && !e.altKey && !typing) {
    e.preventDefault();
    navigate("browse");
    shell.requestSearchFocus();
  }
}

let removeFlush: (() => void) | null = null;

onMounted(() => {
  shell.init();
  shell.loadVersion();
  auth.init();
  removeFlush = installFlushOnHide();
  document.addEventListener("keydown", onKeydown);
});

onBeforeUnmount(() => {
  removeFlush?.();
  document.removeEventListener("keydown", onKeydown);
});
</script>

<template>
  <LoadingScreen v-if="!boot.finished" />
  <template v-else>
    <main :class="{ ide }">
      <header :class="{ 'app-bar': ide }">
        <router-link
          :to="{ name: 'browse' }"
          class="brand"
          aria-label="Go to home page"
        >
          <img :src="logoSrc" alt="SigmaKEE logo" />
          <div class="brand-text">
            <h1>SigmaKEE</h1>
            <p v-if="!ide" class="sub">
              Explore the Suggested Upper Merged Ontology (SUMO)
            </p>
          </div>
        </router-link>
        <div v-if="ide" class="ide-actions">
          <button
            class="head-btn"
            type="button"
            :title="`Add an empty pane beside the focused one (${IDE_KEYS.addPane})`"
            @click="shell.requestPane()"
          >
            + Pane
          </button>
          <button
            class="head-btn"
            type="button"
            title="Knowledge base and Inference Tests"
            aria-haspopup="dialog"
            @click="revisit('kb')"
          >
            Manage
          </button>
        </div>
        <div class="head-meta">
          <div class="head-controls">
            <button
              class="head-btn"
              type="button"
              :title="
                auth.githubSignedIn ? 'Manage your GitHub account' : 'Sign in'
              "
              :aria-label="
                auth.githubSignedIn
                  ? `Manage GitHub account for ${auth.accountName}`
                  : 'Sign in'
              "
              aria-haspopup="dialog"
              @click="auth.openLoginDialog()"
            >
              <img
                v-if="auth.user?.avatarUrl"
                :src="auth.user.avatarUrl"
                alt=""
                width="20"
                height="20"
                class="user-avatar"
              />
              <span class="user-name">{{
                auth.githubSignedIn ? auth.accountName : "Sign in"
              }}</span>
            </button>
            <button
              class="head-btn"
              type="button"
              title="Report a bug"
              aria-label="Report a bug"
              @click="shell.openBugReport()"
            >
              <svg
                width="16"
                height="16"
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                stroke-width="2"
                stroke-linecap="round"
                stroke-linejoin="round"
                aria-hidden="true"
              >
                <rect x="7" y="7" width="10" height="12" rx="5" />
                <path d="M9 7V6a3 3 0 0 1 6 0v1" />
                <path d="M12 10v9" />
                <path d="M7 11H3" />
                <path d="M7 15H4" />
                <path d="M17 11h4" />
                <path d="M17 15h3" />
                <path d="m8.5 4 1.5 2" />
                <path d="m15.5 4-1.5 2" />
              </svg>
            </button>
            <button
              class="head-btn settings-btn"
              type="button"
              title="Settings"
              aria-label="Settings"
              aria-haspopup="dialog"
              @click="shell.settingsOpen = true"
            >
              ⚙
            </button>
          </div>
        </div>
      </header>
      <div v-if="boot.assetCacheWarning" class="recover-banner" role="status">
        {{ boot.assetCacheWarning }}
      </div>
      <div v-if="boot.recovering" class="recover-banner" role="status">
        The engine crashed (most likely out of memory) and is restarting —
        reloading the knowledge base…
      </div>

      <div
        v-if="sourceNotice && !sourceNoticeDismissed"
        class="recover-banner source-banner"
        role="status"
      >
        <span>
          {{ sourceNotice }}
          <a
            v-if="!onSources"
            href="#"
            @click.prevent="navigate('kb', { view: 'sources' })"
            >Review in Sources</a
          >
        </span>
        <button
          type="button"
          class="dismiss"
          aria-label="Dismiss"
          title="Dismiss"
          @click="sourceNoticeDismissed = true"
        >
          ×
        </button>
      </div>

      <template v-if="ide">
        <IdeDock />
        <ManageDialog />
      </template>
      <template v-else>
        <TabNav />

        <router-view v-slot="{ Component }">
          <keep-alive>
            <component :is="Component" />
          </keep-alive>
        </router-view>
      </template>
    </main>

    <footer v-if="!ide">
      <AppFooter />
    </footer>

    <div class="toast" v-show="kb.promoting" role="status">
      <span class="spin"></span>
      <span
        >Post-processing — some features may not be available until
        complete.</span
      >
    </div>

    <SettingsDialog />
    <LoginDialog />
    <LogoutDialog />
    <VersionDialog />
    <ReleaseHistoryDialog />
    <SourcesChangedDialog />
  </template>
</template>

<style scoped>
/* Header: the brand (logo + title + tagline) is one inseparable unit; the
   meta block (theme/bug/settings controls) sits to its right on wide screens
   and becomes a full-width row underneath on narrow ones. */
header {
  display: flex;
  justify-content: space-between;
  align-items: flex-start;
  gap: 12px 16px;
  flex-wrap: wrap;
}
.brand {
  display: flex;
  align-items: center;
  gap: 12px;
  min-width: 0;
  color: inherit;
}
.brand:hover {
  text-decoration: none;
}
.brand img {
  width: 50px;
  flex: 0 0 auto;
}
.brand-text {
  min-width: 0;
}
.head-meta {
  margin-left: auto;
  display: flex;
  flex-direction: column;
  align-items: flex-end;
  gap: 2px;
  text-align: right;
}
@media (max-width: 620px) {
  .brand img {
    width: 38px;
  }
  h1 {
    font-size: 18px;
  }
  .sub {
    font-size: 12px;
  }
  .head-meta {
    margin-left: 0;
    flex: 1 1 100%;
    flex-direction: row;
    align-items: center;
    justify-content: space-between;
    flex-wrap: wrap;
    gap: 4px 12px;
    text-align: left;
  }
}
.head-controls {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  margin-top: 6px;
}
@media (max-width: 620px) {
  .head-controls {
    margin-top: 0;
  }
}

/* Header controls: GitHub login/user-menu, bug report, settings -- one
   shared size and visual style so signing in doesn't change the row's
   rhythm. Widths differ (icon-only vs. icon+label vs. avatar+name), which
   is expected; height and style stay identical. */
.head-btn {
  font: inherit;
  font-size: 15px;
  line-height: 1;
  cursor: pointer;
  text-decoration: none;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 6px;
  height: 34px;
  box-sizing: border-box;
  padding: 0 10px;
  background: var(--bg);
  color: var(--muted);
  border: 1px solid var(--line);
  border-radius: 8px;
}
.head-btn:hover {
  color: var(--fg);
  border-color: var(--accent);
}
.head-btn svg {
  display: block;
}
.user-avatar {
  border-radius: 50%;
  display: block;
}
.user-name {
  max-width: 140px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
/* The gear glyph renders small relative to its em box compared to the SVG
   icons beside it (bug report) or the avatar (signed in) -- bump it alone. */
.settings-btn {
  font-size: 20px;
}

/* IDE layout: the header shrinks to a 50px app bar over the dock, which
   takes the rest of the viewport. */
main.ide {
  display: flex;
  flex-direction: column;
  height: 100vh;
  max-width: none;
  padding: 0;
  overflow: hidden;
}
header.app-bar {
  flex: 0 0 50px;
  height: 50px;
  align-items: center;
  flex-wrap: nowrap;
  padding: 0 12px;
  border-bottom: 1px solid var(--line);
  background: var(--card);
}
header.app-bar .brand {
  gap: 8px;
}
header.app-bar .brand img {
  width: 30px;
}
header.app-bar h1 {
  margin: 0;
  font-size: 16px;
}
header.app-bar .head-meta {
  margin-left: auto;
}
header.app-bar .head-controls {
  margin-top: 0;
}
header.app-bar .head-btn {
  height: 30px;
}
.ide-actions {
  display: flex;
  gap: 4px;
  margin-left: 12px;
}
main.ide .recover-banner {
  flex: 0 0 auto;
  margin: 0;
  border-radius: 0;
  padding: 4px 12px;
}

.toast {
  position: fixed;
  right: 16px;
  bottom: 16px;
  display: flex;
  align-items: center;
  gap: 10px;
  background: var(--card);
  border: 1px solid var(--line);
  border-radius: 10px;
  padding: 10px 14px;
  box-shadow: 0 4px 16px rgba(0, 0, 0, 0.2);
  font-size: 13px;
  color: var(--muted);
  z-index: 50;
}
.toast .spin {
  width: 15px;
  height: 15px;
  border: 2px solid var(--line);
  border-top-color: var(--accent);
  border-radius: 50%;
  animation: spin 0.8s linear infinite;
}
@keyframes spin {
  to {
    transform: rotate(360deg);
  }
}
.recover-banner {
  margin: 15px 0 12px;
  padding: 8px 12px;
  border-radius: 8px;
  border-left: 3px solid var(--warn);
  background: color-mix(in srgb, var(--warn) 12%, transparent);
  font-size: 13px;
}
.source-banner {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 10px;
}
.source-banner .dismiss {
  font: inherit;
  font-size: 16px;
  line-height: 1;
  background: none;
  border: none;
  color: var(--muted);
  cursor: pointer;
  padding: 0 2px;
}
.source-banner .dismiss:hover {
  color: var(--fg);
}
</style>
