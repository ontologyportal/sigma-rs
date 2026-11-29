<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from "vue";
import { useRoute } from "vue-router";
import BaseDialog from "./BaseDialog.vue";
import ProviderIcon from "./ProviderIcon.vue";
import TabNav from "./TabNav.vue";
import ChatList from "./chat/ChatList.vue";
import PediaHistory from "./pedia/PediaHistory.vue";
import { TAB_GROUPS } from "../constants";
import { revisit } from "../router";
import { useAuthStore } from "../stores/auth";
import { useShellStore } from "../stores/shell";
import { IDE_KEYS } from "../utils/ideLayout";

/** The page header. Wide: the brand with its tagline, the account, bug
 *  report and settings buttons (the IDE layout's thin app bar adds its pane
 *  actions). Phone-sized, and in the chat layout: an app bar -- a menu
 *  button opening a side sheet with the sections, bug report and settings;
 *  the logo and the section's name; and the account as an avatar, or a Sign
 *  in button. In the chat layout the sheet lists the chats instead, and in the
 *  encyclopedia layout the recent searches, with the sections folded under
 *  Tools; those two layouts, which have no tab strip, open it at every width. */

const shell = useShellStore();
const auth = useAuthStore();
const ide = computed(() => shell.effectiveLayout === "ide");
const chat = computed(() => shell.effectiveLayout === "chat");
/** The encyclopedia layout, which keeps its tabs in the side sheet. */
const pedia = computed(() => shell.effectiveLayout === "pedia");
/** The IDE and chat layouts' thin app bar, without the tagline. */
const bar = computed(() => ide.value || chat.value);
const logoSrc = computed(
  () =>
    `${import.meta.env.BASE_URL}${shell.isDark ? "logo-darkmode.png" : "logo.png"}`,
);

const route = useRoute();
/** The app bar's title away from Browse, where the brand names the page.
 *  The encyclopedia's tools open in a sheet that names them itself. */
const section = computed(() =>
  route.name === "browse" || pedia.value
    ? null
    : (TAB_GROUPS.flatMap((g) => g.tabs).find(
        ([name]) => name === route.name,
      )?.[1] ?? null),
);

const navOpen = ref(false);

/** A tap on the sheet's backdrop: the dialog itself, not its contents. */
function onSheetClick(e: MouseEvent) {
  if (e.target === e.currentTarget) navOpen.value = false;
}

/** Close the sheet, then do what its row asks. */
function fromSheet(action: () => void) {
  navOpen.value = false;
  action();
}

// The sheet belongs to the app bar: a viewport widened past it closes it.
const PHONE = "(max-width: 760px)";
let phone: MediaQueryList | null = null;
const onPhone = (e: MediaQueryListEvent) => {
  if (!e.matches) navOpen.value = false;
};

/** Whether the page is scrolled: the phone app bar sits flat on the page
 *  at the top and turns frosted, with an edge, once content passes under. */
const scrolled = ref(false);
const onScroll = () => (scrolled.value = window.scrollY > 0);

const onVisible = () => {
  if (!document.hidden) auth.retryAvatar();
};

onMounted(() => {
  phone = window.matchMedia(PHONE);
  phone.addEventListener("change", onPhone);
  window.addEventListener("scroll", onScroll, { passive: true });
  document.addEventListener("visibilitychange", onVisible);
  onScroll();
});
onBeforeUnmount(() => {
  phone?.removeEventListener("change", onPhone);
  window.removeEventListener("scroll", onScroll);
  document.removeEventListener("visibilitychange", onVisible);
});
</script>

<template>
  <svg class="icon-defs" aria-hidden="true">
    <symbol id="icon-bug" viewBox="0 0 24 24">
      <rect x="7" y="7" width="10" height="12" rx="5" />
      <path d="M9 7V6a3 3 0 0 1 6 0v1" />
      <path d="M12 10v9" />
      <path d="M7 11H3" />
      <path d="M7 15H4" />
      <path d="M17 11h4" />
      <path d="M17 15h3" />
      <path d="m8.5 4 1.5 2" />
      <path d="m15.5 4-1.5 2" />
    </symbol>
    <symbol id="icon-settings" viewBox="0 0 24 24">
      <path
        d="M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z"
      />
      <circle cx="12" cy="12" r="3" />
    </symbol>
  </svg>
  <header :class="{ 'app-bar': bar, sheet: chat || pedia, scrolled }">
    <button
      v-if="!ide"
      class="nav-toggle"
      type="button"
      aria-label="Open navigation"
      aria-haspopup="dialog"
      :aria-expanded="navOpen"
      data-nav-toggle
      @click="navOpen = true"
    >
      <svg width="24" height="24" viewBox="0 0 24 24" aria-hidden="true">
        <path
          d="M4 9h16M4 15h16"
          stroke="currentColor"
          stroke-width="2"
          stroke-linecap="round"
        />
      </svg>
    </button>
    <router-link
      :to="{ name: chat ? 'chat' : pedia ? 'pedia' : 'browse' }"
      class="brand"
      aria-label="Go to home page"
    >
      <img :src="logoSrc" alt="SigmaKEE logo" />
      <div class="brand-text">
        <h1 :class="{ 'has-section': section && !bar }">SigmaKEE</h1>
        <p v-if="!bar" class="sub">
          Explore the Suggested Upper Merged Ontology (SUMO)
        </p>
      </div>
    </router-link>
    <span v-if="section && !bar" class="section-title">{{ section }}</span>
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
    <div class="head-controls">
      <button
        class="head-btn account-btn"
        :class="{ 'signed-in': auth.githubSignedIn }"
        type="button"
        :title="auth.githubSignedIn ? 'Manage your GitHub account' : 'Sign in'"
        :aria-label="
          auth.githubSignedIn
            ? `Manage GitHub account for ${auth.accountName}`
            : 'Sign in'
        "
        aria-haspopup="dialog"
        @click="auth.openLoginDialog()"
      >
        <img
          v-if="auth.avatarSrc"
          :src="auth.avatarSrc"
          alt=""
          width="20"
          height="20"
          class="user-avatar"
          @error="auth.avatarFailed(auth.avatarSrc)"
        />
        <span
          v-else-if="auth.githubSignedIn"
          class="user-initial"
          aria-hidden="true"
          >{{ auth.accountName.charAt(0).toUpperCase() }}</span
        >
        <ProviderIcon v-else class="signin-mark" provider="github" :size="16" />
        <span class="user-name">{{
          auth.githubSignedIn ? auth.accountName : "Sign in"
        }}</span>
      </button>
      <button
        class="head-btn wide-only"
        type="button"
        title="Report a bug"
        aria-label="Report a bug"
        @click="shell.openBugReport()"
      >
        <svg class="icon" width="16" height="16" aria-hidden="true">
          <use href="#icon-bug" />
        </svg>
      </button>
      <button
        class="head-btn settings-btn wide-only"
        type="button"
        title="Settings"
        aria-label="Settings"
        aria-haspopup="dialog"
        @click="shell.settingsOpen = true"
      >
        ⚙
      </button>
    </div>
  </header>

  <BaseDialog
    v-if="!ide"
    v-model="navOpen"
    class="nav-sheet"
    width="min(312px, 86vw)"
    aria-label="Navigation"
    @click="onSheetClick"
  >
    <template #heading>
      <div class="sheet-head">
        <img :src="logoSrc" alt="" />
        <div class="sheet-brand">
          <strong>SigmaKEE</strong>
          <span>SUMO ontology explorer</span>
        </div>
        <button
          class="sheet-close"
          type="button"
          aria-label="Close navigation"
          @click="navOpen = false"
        >
          <svg viewBox="0 0 24 24" aria-hidden="true">
            <path d="M6 6l12 12M18 6 6 18" />
          </svg>
        </button>
      </div>
      <button
        class="sheet-account"
        type="button"
        aria-haspopup="dialog"
        @click="fromSheet(() => auth.openLoginDialog())"
      >
        <img
          v-if="auth.avatarSrc"
          :src="auth.avatarSrc"
          alt=""
          class="sheet-avatar"
          @error="auth.avatarFailed(auth.avatarSrc)"
        />
        <span v-else class="sheet-avatar"
          ><ProviderIcon provider="github" :size="20"
        /></span>
        <span class="sheet-account-text">
          <strong>{{
            auth.githubSignedIn ? auth.accountName : "Sign in with GitHub"
          }}</strong>
          <small>{{
            auth.githubSignedIn
              ? `@${auth.user?.login} on GitHub`
              : "Save changes to GitHub"
          }}</small>
        </span>
        <svg class="sheet-chevron" viewBox="0 0 24 24" aria-hidden="true">
          <path d="m9 6 6 6-6 6" />
        </svg>
      </button>
    </template>
    <TabNav variant="sheet" @navigate="navOpen = false">
      <template v-if="chat || pedia" #sections>
        <ChatList v-if="chat" @pick="navOpen = false" />
        <PediaHistory v-else @pick="navOpen = false" />
        <details class="sheet-tools">
          <summary>Tools</summary>
          <TabNav variant="sheet" @navigate="navOpen = false" />
        </details>
      </template>
      <button type="button" @click="fromSheet(() => shell.openBugReport())">
        <svg class="icon" width="20" height="20" aria-hidden="true">
          <use href="#icon-bug" />
        </svg>
        Report a bug
      </button>
      <button
        type="button"
        aria-haspopup="dialog"
        @click="fromSheet(() => (shell.settingsOpen = true))"
      >
        <svg width="20" height="20" aria-hidden="true">
          <use href="#icon-settings" />
        </svg>
        Settings
      </button>
    </TabNav>
    <p v-if="shell.version" class="sheet-version">
      Version {{ shell.version.version }}
    </p>
  </BaseDialog>
</template>

<style scoped>
.icon-defs {
  display: none;
}
.icon {
  display: block;
  fill: none;
  stroke: currentColor;
  stroke-width: 2;
  stroke-linecap: round;
  stroke-linejoin: round;
}

/* Header: the brand (logo + title + tagline) is one inseparable unit; the
   controls sit to its right. */
header {
  display: flex;
  justify-content: space-between;
  align-items: flex-start;
  gap: 12px 16px;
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
.head-controls {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  margin: 6px 0 0 auto;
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
.user-avatar {
  border-radius: 50%;
  display: block;
}
.user-initial {
  display: grid;
  place-items: center;
  width: 20px;
  height: 20px;
  border-radius: 50%;
  background: var(--accent);
  color: var(--bg);
  font-size: 11px;
  font-weight: 700;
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
.nav-toggle,
.section-title {
  display: none;
}
.nav-toggle {
  place-items: center;
  flex: 0 0 auto;
  width: 42px;
  height: 42px;
  padding: 0;
  border: none;
  border-radius: 12px;
  background: none;
  color: var(--fg);
  cursor: pointer;
  transition: background-color 0.15s;
}
.nav-toggle:hover,
.nav-toggle:active {
  background: color-mix(in srgb, var(--fg) 7%, transparent);
}
header.sheet .nav-toggle {
  display: grid;
}

/* IDE and chat layouts: the header shrinks to a 50px app bar. */
header.app-bar {
  flex: 0 0 calc(50px + env(safe-area-inset-top));
  height: calc(50px + env(safe-area-inset-top));
  box-sizing: border-box;
  align-items: center;
  margin: 0;
  padding: env(safe-area-inset-top) calc(12px + env(safe-area-inset-right)) 0
    calc(12px + env(safe-area-inset-left));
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

/* Phones: an app bar pinned to the top, edge to edge (cancelling main's
   padding) and clear of the status bar where the page runs under it. Flat
   on the page at the top; frosted, with an edge, once the page scrolls. */
@media (max-width: 760px) {
  header {
    position: sticky;
    top: 0;
    z-index: 30;
    align-items: center;
    gap: 6px;
    margin: calc(-20px - env(safe-area-inset-top))
      calc(-1 * max(var(--page-pad), env(safe-area-inset-right))) 16px
      calc(-1 * max(var(--page-pad), env(safe-area-inset-left)));
    padding: env(safe-area-inset-top) calc(10px + env(safe-area-inset-right)) 0
      calc(6px + env(safe-area-inset-left));
    height: calc(56px + env(safe-area-inset-top));
    box-sizing: border-box;
    background: var(--bg);
    border-bottom: 1px solid transparent;
    transition:
      background-color 0.2s,
      border-color 0.2s,
      box-shadow 0.2s;
  }
  header.scrolled {
    background: color-mix(in srgb, var(--bg) 78%, transparent);
    -webkit-backdrop-filter: saturate(180%) blur(16px);
    backdrop-filter: saturate(180%) blur(16px);
    border-bottom-color: color-mix(in srgb, var(--line) 80%, transparent);
    box-shadow: 0 6px 20px -14px rgb(0 0 0 / 35%);
  }
  .nav-toggle {
    display: grid;
  }
  .brand {
    gap: 8px;
  }
  .brand img {
    width: 28px;
  }
  h1,
  .section-title {
    font-size: 17px;
    font-weight: 650;
    letter-spacing: -0.015em;
  }
  /* Away from Browse the bar is titled with the section; the logo still
     leads home. */
  h1.has-section {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
  .section-title {
    display: block;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .sub,
  .wide-only {
    display: none;
  }
  .head-controls {
    margin: 0 0 0 auto;
  }
  .account-btn {
    gap: 7px;
    height: 34px;
    padding: 0 14px 0 12px;
    border: none;
    border-radius: 999px;
    background: color-mix(in srgb, var(--accent) 13%, transparent);
    color: var(--accent);
    font-size: 14px;
    font-weight: 600;
    transition: background-color 0.15s;
  }
  .account-btn:hover {
    color: var(--accent);
    background: color-mix(in srgb, var(--accent) 20%, transparent);
  }
  .account-btn.signed-in {
    width: 40px;
    height: 40px;
    padding: 0;
    background: none;
  }
  .account-btn.signed-in .user-name {
    display: none;
  }
  .account-btn .user-avatar,
  .account-btn .user-initial {
    width: 32px;
    height: 32px;
    font-size: 14px;
    box-shadow:
      0 0 0 2px var(--bg),
      0 0 0 3px color-mix(in srgb, var(--fg) 14%, transparent);
  }
}
.signin-mark {
  display: none;
}
@media (max-width: 760px) {
  .signin-mark {
    display: block;
  }
}

/* The side sheet: a full-height panel against the left edge, sliding in
   over a dimmed, softened page. */
dialog.nav-sheet {
  margin: 0;
  inset: 0 auto 0 0;
  height: 100dvh;
  max-height: none;
  max-width: none;
  padding: calc(env(safe-area-inset-top) + 8px) 12px
    calc(env(safe-area-inset-bottom) + 20px)
    calc(env(safe-area-inset-left) + 12px);
  border: none;
  border-radius: 0 22px 22px 0;
  background: var(--bg);
  box-shadow: 8px 0 40px rgb(0 0 0 / 18%);
  overflow-y: auto;
  overscroll-behavior: contain;
}
dialog.nav-sheet::backdrop {
  background: rgb(10 12 16 / 38%);
  -webkit-backdrop-filter: blur(2px);
  backdrop-filter: blur(2px);
}
/* Slides in on open and back out on close: transitions rather than an
   animation so closing runs too, with `display` and `overlay` held over
   (allow-discrete) until the slide out ends. Browsers without that close
   at once. */
dialog.nav-sheet {
  transform: translateX(-100%);
  transition:
    transform 200ms cubic-bezier(0.4, 0, 1, 1),
    display 200ms allow-discrete,
    overlay 200ms allow-discrete;
}
dialog.nav-sheet[open] {
  transform: none;
  transition-duration: 280ms;
  transition-timing-function: cubic-bezier(0.2, 0.8, 0.2, 1);
}
dialog.nav-sheet::backdrop {
  opacity: 0;
  transition:
    opacity 200ms ease-in,
    display 200ms allow-discrete,
    overlay 200ms allow-discrete;
}
dialog.nav-sheet[open]::backdrop {
  opacity: 1;
  transition-duration: 280ms;
  transition-timing-function: ease-out;
}
@starting-style {
  dialog.nav-sheet[open] {
    transform: translateX(-100%);
  }
  dialog.nav-sheet[open]::backdrop {
    opacity: 0;
  }
}
@media (prefers-reduced-motion: reduce) {
  dialog.nav-sheet,
  dialog.nav-sheet::backdrop {
    transition: none;
  }
}
:global(html:has(dialog.nav-sheet[open])) {
  overflow: hidden;
}
.sheet-head {
  display: flex;
  align-items: center;
  gap: 12px;
  padding: 4px 0 12px 10px;
}
.sheet-head img {
  width: 38px;
  flex: 0 0 auto;
}
.sheet-brand {
  display: flex;
  flex-direction: column;
  min-width: 0;
  line-height: 1.25;
}
.sheet-brand strong {
  font-size: 18px;
  font-weight: 700;
  letter-spacing: -0.02em;
}
.sheet-brand span {
  font-size: 12px;
  color: var(--muted);
}
.sheet-close {
  display: grid;
  place-items: center;
  flex: 0 0 auto;
  margin-left: auto;
  width: 36px;
  height: 36px;
  padding: 0;
  border: none;
  border-radius: 50%;
  background: color-mix(in srgb, var(--fg) 6%, transparent);
  color: var(--muted);
  cursor: pointer;
}
.sheet-close:hover {
  color: var(--fg);
  background: color-mix(in srgb, var(--fg) 10%, transparent);
}
.sheet-close svg,
.sheet-chevron {
  width: 18px;
  height: 18px;
  fill: none;
  stroke: currentColor;
  stroke-width: 2;
  stroke-linecap: round;
  stroke-linejoin: round;
}
.sheet-account {
  font: inherit;
  display: flex;
  align-items: center;
  gap: 12px;
  width: 100%;
  margin-bottom: 14px;
  padding: 8px 12px;
  border: 1px solid var(--line);
  border-radius: 16px;
  background: var(--card);
  color: var(--fg);
  text-align: left;
  cursor: pointer;
  transition: border-color 0.15s;
}
.sheet-account:hover {
  border-color: color-mix(in srgb, var(--accent) 50%, var(--line));
}
.sheet-avatar {
  display: grid;
  place-items: center;
  flex: 0 0 auto;
  width: 40px;
  height: 40px;
  border-radius: 50%;
  background: var(--bg);
  color: var(--fg);
  box-shadow: 0 0 0 1px var(--line);
}
.sheet-account-text {
  display: flex;
  flex-direction: column;
  min-width: 0;
  line-height: 1.3;
}
.sheet-account-text strong {
  font-size: 15px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.sheet-account-text small {
  font-size: 12px;
  color: var(--muted);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.sheet-chevron {
  flex: 0 0 auto;
  margin-left: auto;
  color: var(--muted);
}
.sheet-tools {
  margin-top: 8px;
}
.sheet-tools summary {
  display: flex;
  align-items: center;
  justify-content: space-between;
  min-height: 36px;
  padding: 0 14px;
  border-radius: 12px;
  font-size: 11px;
  font-weight: 600;
  text-transform: uppercase;
  letter-spacing: 0.08em;
  color: var(--muted);
  list-style: none;
  cursor: pointer;
}
.sheet-tools summary::-webkit-details-marker {
  display: none;
}
.sheet-tools summary::after {
  content: "";
  width: 7px;
  height: 7px;
  border: solid currentColor;
  border-width: 0 2px 2px 0;
  transform: rotate(-45deg);
  transition: transform 0.15s;
}
.sheet-tools[open] summary::after {
  transform: rotate(45deg);
}
.sheet-tools summary:hover {
  color: var(--fg);
}
.sheet-version {
  margin: 16px 14px 0;
  font-size: 12px;
  color: var(--muted);
}
</style>
