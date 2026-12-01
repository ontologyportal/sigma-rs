<script setup lang="ts">
import {
  computed,
  defineAsyncComponent,
  onBeforeUnmount,
  onMounted,
  ref,
  watch,
} from "vue";
import {
  useRoute,
  type LocationQuery,
  type RouteLocationNormalizedLoaded,
} from "vue-router";
import LoadingScreen from "./components/LoadingScreen.vue";
import SettingsDialog from "./components/SettingsDialog.vue";
import LoginDialog from "./components/LoginDialog.vue";
import LogoutDialog from "./components/LogoutDialog.vue";
import VersionDialog from "./components/VersionDialog.vue";
import ReleaseHistoryDialog from "./components/ReleaseHistoryDialog.vue";
import SourcesChangedDialog from "./components/SourcesChangedDialog.vue";
import TabNav from "./components/TabNav.vue";
import PinnedRoute from "./components/PinnedRoute.vue";
import AppHeader from "./components/AppHeader.vue";
import AppFooter from "./components/AppFooter.vue";
import { PROMOTE_TABS, TABS } from "./constants";
import { navigate, recentTab, revisit, router, type TabName } from "./router";
import { installFlushOnHide } from "./services/kb-cache";
import { setDarkTheme } from "./services/native";
import { useAuthStore } from "./stores/auth";
import { useBootStore } from "./stores/boot";
import { useKBStore } from "./stores/kb";
import { useAppUpdateStore } from "./stores/appUpdate";
import { useShellStore } from "./stores/shell";
import { EDITOR_TAB, MANAGE_TABS } from "./utils/ideLayout";

const kb = useKBStore();
const boot = useBootStore();
const updates = useAppUpdateStore();
const shell = useShellStore();
const auth = useAuthStore();
const route = useRoute();

/** The IDE layout: a thin app bar over a dock of panes around the editor.
 *  Loaded on demand, so the tabbed layouts never fetch the dock. */
const ide = computed(() => shell.effectiveLayout === "ide");
const IdeDock = defineAsyncComponent(
  () => import("./components/ide/IdeDock.vue"),
);
const TabDialog = defineAsyncComponent(
  () => import("./components/TabDialog.vue"),
);

/** The chat layout: the conversation fills the page, and every tab opens as
 *  a dialog over it. */
const chat = computed(() => shell.effectiveLayout === "chat");
const ChatTab = defineAsyncComponent(() => import("./views/ChatTab.vue"));
const openChat = () => router.push({ name: "chat" });

/** The encyclopedia layout: its own pages and Browse's articles, editable in
 *  place, under one search bar that also asks and tells; every other tab
 *  opens as a sheet over the page last shown. */
const pedia = computed(() => shell.effectiveLayout === "pedia");
const PediaSearch = defineAsyncComponent(
  () => import("./components/pedia/PediaSearch.vue"),
);
const PEDIA_PAGES: readonly string[] = ["pedia", "browse"];
const PEDIA_TOOLS = TABS.filter((t) => !PEDIA_PAGES.includes(t));
const pediaPage = ref<RouteLocationNormalizedLoaded>(
  router.resolve({ name: "pedia" }) as RouteLocationNormalizedLoaded,
);
watch(
  () => router.currentRoute.value,
  (now) => {
    if (PEDIA_PAGES.includes(String(now.name))) pediaPage.value = now;
  },
  { immediate: true },
);
const frontPage = computed(
  () =>
    pediaPage.value.name === "pedia" &&
    !Object.keys(pediaPage.value.query).length,
);

/** The pages only one layout has, which stand in for its home page. */
const LAYOUT_HOMES: Partial<Record<string, string>> = {
  chat: "chat",
  pedia: "pedia",
};

// Entering the chat or encyclopedia layout on the home page shows its own
// page; leaving it on that page shows Browse.
function routeForLayout() {
  const home = LAYOUT_HOMES[shell.effectiveLayout];
  const name = String(route.name);
  if (home && name === "browse" && !Object.keys(route.query).length)
    void router.replace({ name: home });
  else if (Object.values(LAYOUT_HOMES).includes(name) && name !== home)
    void router.replace({ name: "browse" });
}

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
    if (ide.value || chat.value || pedia.value) return;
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
  if (chat.value) return;
  const t = e.target;
  const typing =
    t instanceof HTMLInputElement ||
    t instanceof HTMLTextAreaElement ||
    t instanceof HTMLSelectElement ||
    (t instanceof HTMLElement && t.isContentEditable);
  if (e.key === "/" && !e.ctrlKey && !e.metaKey && !e.altKey && !typing) {
    e.preventDefault();
    if (!pedia.value) navigate("browse");
    shell.requestSearchFocus();
  }
}

let removeFlush: (() => void) | null = null;

onMounted(() => {
  shell.init();
  watch(() => shell.isDark, setDarkTheme, { immediate: true });
  void router
    .isReady()
    .then(() =>
      watch(() => shell.effectiveLayout, routeForLayout, { immediate: true }),
    );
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
    <main :class="{ ide, chat }">
      <AppHeader />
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
      <div
        v-if="updates.notice"
        class="recover-banner source-banner"
        role="status"
      >
        <span>
          SigmaKEE {{ updates.found?.version }}
          {{
            updates.notice === "ready"
              ? "is downloaded; it is installed when you quit."
              : "is available."
          }}
          <span v-if="updates.installing">Installing…</span>
          <a v-else href="#" @click.prevent="updates.install()">{{
            updates.notice === "ready" ? "Restart now" : "Install and restart"
          }}</a>
          <span v-if="updates.error" class="bad"> {{ updates.error }}</span>
        </span>
        <button
          type="button"
          class="dismiss"
          aria-label="Dismiss"
          title="Not now"
          @click="updates.dismiss()"
        >
          ×
        </button>
      </div>

      <template v-if="ide">
        <IdeDock />
        <TabDialog
          title="Manage"
          :tabs="MANAGE_TABS"
          @close="revisit(recentTab(MANAGE_TABS, EDITOR_TAB))"
        />
      </template>
      <template v-else-if="chat">
        <ChatTab />
        <TabDialog sheet :tabs="TABS" @close="openChat" />
      </template>
      <template v-else-if="pedia">
        <PinnedRoute :route="pediaPage">
          <PediaSearch v-if="!frontPage" />
          <router-view v-slot="{ Component }" :route="pediaPage">
            <keep-alive>
              <component :is="Component" />
            </keep-alive>
          </router-view>
        </PinnedRoute>
        <TabDialog sheet :tabs="PEDIA_TOOLS" @close="router.push(pediaPage)" />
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

    <footer v-if="!ide && !chat">
      <AppFooter />
    </footer>

    <div class="toast" :class="{ chat }" v-show="kb.promoting" role="status">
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
/* IDE and chat layouts: a thin app bar over the dock or the conversation,
   which takes the rest of the viewport. */
main.ide,
main.chat {
  display: flex;
  flex-direction: column;
  height: 100vh;
  height: 100dvh;
  max-width: none;
  padding: 0 env(safe-area-inset-right) env(safe-area-inset-bottom)
    env(safe-area-inset-left);
  overflow: hidden;
}
main.ide .recover-banner,
main.chat .recover-banner {
  flex: 0 0 auto;
  margin: 0;
  border-radius: 0;
  padding: 4px 12px;
}

.toast {
  position: fixed;
  right: calc(16px + env(safe-area-inset-right));
  bottom: calc(16px + env(safe-area-inset-bottom));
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
/* Clear of the chat's message box. */
.toast.chat {
  bottom: calc(140px + env(safe-area-inset-bottom));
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
