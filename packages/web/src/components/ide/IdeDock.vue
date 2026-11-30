<script setup lang="ts">
/** The IDE layout's workspace: the Edit tab fixed as the centered editor,
 *  with the other tabs' views in dockable, resizable panes around it.
 *
 *  The router stays the source of truth: navigating to a tab reveals its
 *  pane (opening the view in the active pane when no pane holds it), and
 *  focusing a pane navigates to its tab at the query it was last left on,
 *  so the URL always describes the focused view. Each view is open in at
 *  most one pane. The arrangement persists in localStorage. */
import {
  computed,
  nextTick,
  onBeforeUnmount,
  onMounted,
  ref,
  watch,
} from "vue";
import { useRoute } from "vue-router";
import {
  DockviewVue,
  themeDark,
  themeLight,
  type DockviewApi,
  type DockviewGroupPanel,
  type DockviewReadyEvent,
  type SerializedDockview,
} from "dockview-vue";
import "dockview-vue/dist/styles/dockview.css";
import { IDE_LAYOUT_KEY, PROMOTE_TABS, type TabName } from "../../constants";
import { revisit, router } from "../../router";
import { useKBStore } from "../../stores/kb";
import { useShellStore } from "../../stores/shell";
import {
  EDITOR_TAB,
  closedViews,
  ideCommand,
  paneRole,
  parseSavedLayout,
  pickTargetGroup,
  readingOrder,
  stepRegion,
  viewLabel,
} from "../../utils/ideLayout";
import EmptyPane from "./EmptyPane.vue";
import PaneActions from "./PaneActions.vue";
import PaneView from "./PaneView.vue";

/** The default pane's share of the dock's width. */
const DEFAULT_PANE_SHARE = 0.35;
const SAVE_DELAY_MS = 300;

const route = useRoute();
const kb = useKBStore();
const shell = useShellStore();
/** Space between panes, in px; the dock's padding matches it. */
const PANE_GAP = 8;
const theme = computed(() => ({
  ...(shell.isDark ? themeDark : themeLight),
  gap: PANE_GAP,
}));

let api: DockviewApi | null = null;
/** Set while the layout is being rebuilt, so the panel activations that
 *  rebuilding fires are neither saved nor turned into navigations. */
let rebuilding = false;
const openIds = ref<string[]>([]);
const closed = computed(() => closedViews(openIds.value));
/** The pane expanded over the whole workspace, if any. */
const maximizedId = ref<string | null>(null);

const gated = (tab: TabName) => kb.promoting && PROMOTE_TABS.includes(tab);

function editorGroup(): DockviewGroupPanel | undefined {
  return api?.getPanel(EDITOR_TAB)?.group;
}

/** The editor's group takes no tabs and shows no tab strip, so nothing can
 *  be dropped into it or the editor dragged out; panes still dock against
 *  its edges. */
function lockEditor() {
  const group = editorGroup();
  if (!group) return;
  group.locked = true;
  group.header.hidden = true;
  group.element.classList.add("editor-group");
}

/** A new empty pane beside `reference`, or beside the editor (and sized
 *  to the default share) when `reference` is absent or is the editor. */
function addPane(dock: DockviewApi, reference?: DockviewGroupPanel) {
  const editor = editorGroup();
  const beside = reference && reference !== editor ? reference : editor;
  const group = dock.addGroup(
    beside
      ? { referenceGroup: beside, direction: "right" }
      : { direction: "right" },
  );
  if (beside === editor)
    group.api.setSize({ width: Math.round(dock.width * DEFAULT_PANE_SHARE) });
  return group;
}

function buildDefault(dock: DockviewApi) {
  dock.clear();
  dock.addPanel({
    id: EDITOR_TAB,
    component: "view",
    title: viewLabel(EDITOR_TAB),
    params: { tab: EDITOR_TAB },
  });
  lockEditor();
  addPane(dock);
}

function toggleMaximized(group: DockviewGroupPanel) {
  if (group.api.isMaximized()) group.api.exitMaximized();
  else group.api.maximize();
}

/** Restore an expanded pane unless it is `keep`, so showing another view
 *  never lands behind it. */
function restoreUnless(keep?: DockviewGroupPanel) {
  if (api?.hasMaximizedGroup() && maximizedId.value !== keep?.id)
    api.exitMaximizedGroup();
}

/** Show `tab`: its pane's tab if a pane holds it, else a new tab in
 *  `group`, the active pane, or a new pane. */
function openView(tab: TabName, group?: DockviewGroupPanel) {
  if (!api) return;
  const existing = api.getPanel(tab);
  if (existing) {
    restoreUnless(existing.group);
    existing.api.setActive();
    return;
  }
  const targetId =
    group?.id ??
    pickTargetGroup(
      api.activeGroup?.id,
      editorGroup()?.id,
      api.groups.map((g) => g.id),
    );
  const target = api.groups.find((g) => g.id === targetId);
  restoreUnless(target);
  api.addPanel({
    id: tab,
    component: "view",
    title: viewLabel(tab),
    params: { tab },
    position: { referenceGroup: target ?? addPane(api) },
  });
}

function reveal(tab: TabName) {
  const role = paneRole(tab);
  if (role === "editor") {
    restoreUnless();
    api?.getPanel(EDITOR_TAB)?.api.setActive();
  } else if (role === "pane") openView(tab);
}

let saveTimer: ReturnType<typeof setTimeout> | undefined;
function save() {
  if (!api) return;
  try {
    localStorage.setItem(IDE_LAYOUT_KEY, JSON.stringify(api.toJSON()));
  } catch {
    /* private mode */
  }
}
function scheduleSave() {
  if (rebuilding) return;
  clearTimeout(saveTimer);
  saveTimer = setTimeout(save, SAVE_DELAY_MS);
}

function restore(dock: DockviewApi) {
  let raw: string | null = null;
  try {
    raw = localStorage.getItem(IDE_LAYOUT_KEY);
  } catch {
    /* private mode */
  }
  const saved = parseSavedLayout<SerializedDockview>(raw);
  if (saved) {
    try {
      dock.fromJSON(saved);
      lockEditor();
      return;
    } catch {
      /* fall through to the default arrangement */
    }
  }
  buildDefault(dock);
}

/** Rebuild the panes (`build`), then bring the URL and the panes back in
 *  line: the site root opens no pane of its own, so it shows the focused
 *  pane instead; any other URL reveals its tab. */
function rebuild(dock: DockviewApi, build: (dock: DockviewApi) => void) {
  rebuilding = true;
  try {
    build(dock);
  } finally {
    rebuilding = false;
  }
  if (!dock.hasMaximizedGroup()) maximizedId.value = null;
  syncOpen();
  labelGroups();
  save();
  const tab = route.name as TabName;
  const home = tab === "browse" && !Object.keys(route.query).length;
  if (home && !dock.getPanel(tab)) {
    const active = dock.activePanel?.id as TabName | undefined;
    const next = active && !gated(active) ? active : EDITOR_TAB;
    void router.replace({ name: next });
  } else reveal(tab);
}

function syncOpen() {
  openIds.value = api ? api.panels.map((p) => p.id) : [];
}

/** Name every group as a landmark region, so screen readers can jump
 *  straight to the editor or a pane. */
function labelGroups() {
  const editor = editorGroup();
  for (const group of api?.groups ?? []) {
    group.element.setAttribute("role", "region");
    group.element.setAttribute(
      "aria-label",
      group === editor
        ? "Editor"
        : `${group.activePanel?.title ?? "Empty"} pane`,
    );
  }
}

// -- Keyboard ------------------------------------------------------------
//
// F6 cycles focus through the regions (the app bar, then the editor and the
// panes in reading order), as VS Code cycles its parts; each region is
// re-entered where focus last left it.

const FOCUSABLE =
  "button:not(:disabled), a[href], input:not(:disabled), select:not(:disabled), " +
  "textarea:not(:disabled), summary, [tabindex]:not([tabindex='-1'])";
const shown = (el: Element) => el.isConnected && el.getClientRects().length > 0;

const lastFocus = new WeakMap<HTMLElement, HTMLElement>();
let lastPane: HTMLElement | null = null;

function regions(): HTMLElement[] {
  const groups = (api?.groups ?? []).map((g) => g.element).filter(shown);
  const bar = document.querySelector<HTMLElement>("header.app-bar");
  return [
    ...(bar ? [bar] : []),
    ...readingOrder(groups, (el) => el.getBoundingClientRect()),
  ];
}

function regionOf(node: Node | null): HTMLElement | undefined {
  return node ? regions().find((r) => r.contains(node)) : undefined;
}

/** Where focus enters `region`: where it last was (unless `fresh`), else
 *  the editor's text, a pane's active tab, or the first control. */
function entryPoint(region: HTMLElement, fresh = false): HTMLElement | null {
  const last = fresh ? undefined : lastFocus.get(region);
  if (last && region.contains(last) && shown(last)) return last;
  const preferred = region.querySelector<HTMLElement>(
    region === editorGroup()?.element
      ? ".monaco-editor .native-edit-context, .monaco-editor textarea.inputarea"
      : ".dv-tab.dv-active-tab",
  );
  if (preferred && shown(preferred)) return preferred;
  return (
    [...region.querySelectorAll<HTMLElement>(FOCUSABLE)].find(shown) ?? null
  );
}

function focusRegion(
  region: HTMLElement | null | undefined,
  fresh = false,
): boolean {
  const target = region && entryPoint(region, fresh);
  target?.focus();
  return !!target;
}

function cycleRegion(step: 1 | -1) {
  const all = regions();
  let i = all.findIndex((r) => r.contains(document.activeElement));
  for (let tries = 0; tries < all.length; tries++) {
    i = stepRegion(i, all.length, step);
    if (focusRegion(all[i])) return;
  }
}

/** From the editor to the last-used pane, and from anywhere else to the
 *  editor's text. */
function toggleEditorFocus() {
  const editor = editorGroup()?.element;
  if (!editor?.contains(document.activeElement)) {
    restoreUnless(editorGroup());
    void nextTick(() => focusRegion(editor, true));
    return;
  }
  const panes = regions().filter(
    (r) => r !== editor && r.classList.contains("dv-groupview"),
  );
  focusRegion(lastPane && panes.includes(lastPane) ? lastPane : panes[0]);
}

/** The pane holding focus, else the active one; never the editor. */
function focusedPane(): DockviewGroupPanel | undefined {
  const editor = editorGroup();
  const group =
    api?.groups.find((g) => g.element.contains(document.activeElement)) ??
    api?.activeGroup;
  return group && group !== editor ? group : undefined;
}

function onFocusIn(e: FocusEvent) {
  const target = e.target as HTMLElement;
  const region = regionOf(target);
  if (!region) return;
  lastFocus.set(region, target);
  if (
    region !== editorGroup()?.element &&
    region.classList.contains("dv-groupview")
  )
    lastPane = region;
}

function onKeydown(e: KeyboardEvent) {
  const command = ideCommand(e);
  if (!command || !api || e.defaultPrevented) return;
  if (command === "restore") {
    // Escape belongs to an open dialog or menu first.
    if (!maximizedId.value || document.querySelector("dialog[open], .dl-menu"))
      return;
    api.exitMaximizedGroup();
  } else if (command === "nextRegion") cycleRegion(1);
  else if (command === "prevRegion") cycleRegion(-1);
  else if (command === "toggleEditorFocus") toggleEditorFocus();
  else if (command === "addPane") shell.requestPane();
  else {
    const pane = focusedPane();
    if (pane) toggleMaximized(pane);
  }
  e.preventDefault();
}

onMounted(() => {
  document.addEventListener("keydown", onKeydown);
  document.addEventListener("focusin", onFocusIn);
});

function onReady({ api: dock }: DockviewReadyEvent) {
  api = dock;
  dock.onDidAddPanel(syncOpen);
  dock.onDidRemovePanel(syncOpen);
  dock.onDidLayoutChange(() => {
    labelGroups();
    scheduleSave();
  });
  dock.onDidMaximizedGroupChange(({ group, isMaximized }) => {
    maximizedId.value = isMaximized ? group.id : null;
  });
  dock.onDidActivePanelChange(({ panel }) => {
    labelGroups();
    if (rebuilding || !panel) return;
    const tab = panel.id as TabName;
    if (tab !== route.name && !gated(tab)) void revisit(tab);
  });
  rebuild(dock, restore);
}

watch(
  () => route.fullPath,
  () => {
    if (api && !rebuilding) reveal(route.name as TabName);
  },
);
watch(
  () => shell.paneRequest,
  () => {
    if (!api) return;
    restoreUnless();
    const group = addPane(api, api.activeGroup);
    group.api.setActive();
    void nextTick(() => focusRegion(group.element));
  },
);
watch(
  () => shell.paneResetRequest,
  () => {
    if (api) rebuild(api, buildDefault);
  },
);

onBeforeUnmount(() => {
  document.removeEventListener("keydown", onKeydown);
  document.removeEventListener("focusin", onFocusIn);
  clearTimeout(saveTimer);
  save();
  api = null;
});
</script>

<template>
  <div class="ide-dock">
    <DockviewVue
      class="ide-dockview"
      class-name="sigma-dock"
      :theme="theme"
      :close-empty-groups="false"
      :disable-floating-groups="true"
      @ready="onReady"
    >
      <template #panel-view="{ params, api: panelApi }">
        <PaneView :tab="params.tab" :api="panelApi" />
      </template>
      <template #rightHeaderActions="{ group }">
        <PaneActions
          :closed="closed"
          :maximized="maximizedId === group.id"
          @add="(tab) => openView(tab, group)"
          @maximize="toggleMaximized(group)"
          @close="group.api.close()"
        />
      </template>
      <template #watermark="{ group }">
        <EmptyPane
          v-if="group"
          :closed="closed"
          @add="(tab) => openView(tab, group as DockviewGroupPanel)"
          @close="group.api.close()"
        />
      </template>
    </DockviewVue>
  </div>
</template>

<style scoped>
/* The panes sit as rounded cards on a grey ground, like the cards of the
   tabbed layouts; the editor's group is bare, its own cards on the ground. */
.ide-dock {
  --ide-ground: color-mix(in srgb, var(--fg) 6%, var(--bg));
  flex: 1 1 0;
  min-height: 0;
  position: relative;
  background: var(--ide-ground);
}
.ide-dock > :deep(.ide-dockview) {
  position: absolute;
  inset: 8px;
}
.ide-dock :deep(.dv-groupview) {
  border: 1px solid var(--line);
  border-radius: 10px;
  overflow: hidden;
}
.ide-dock :deep(.dv-groupview.editor-group) {
  --dv-group-view-background-color: transparent;
  border: 0;
  border-radius: 0;
}
.ide-dock :deep(.dv-dockview) {
  background-color: transparent;
}
/* Dockview rings a keyboard-focused tab in the divider color, which is the
   faint --line here; use the app's focus ring instead. */
.ide-dock :deep(.dv-tab:focus-visible::after),
.ide-dock :deep(.dv-tab:has(:focus-visible)::after) {
  outline: 2px solid var(--accent) !important;
  outline-offset: -2px;
}
/* Dockview's own chrome on the app's color tokens, over the stock light
   and dark themes' structure. */
.ide-dock :deep(.sigma-dock) {
  --dv-group-view-background-color: var(--bg);
  --dv-tabs-and-actions-container-background-color: var(--card);
  --dv-activegroup-visiblepanel-tab-background-color: var(--bg);
  --dv-inactivegroup-visiblepanel-tab-background-color: var(--bg);
  --dv-activegroup-hiddenpanel-tab-background-color: var(--card);
  --dv-inactivegroup-hiddenpanel-tab-background-color: var(--card);
  --dv-activegroup-visiblepanel-tab-color: var(--fg);
  --dv-inactivegroup-visiblepanel-tab-color: var(--muted);
  --dv-activegroup-hiddenpanel-tab-color: var(--muted);
  --dv-inactivegroup-hiddenpanel-tab-color: var(--muted);
  --dv-tab-divider-color: var(--line);
  --dv-separator-border: transparent;
  --dv-paneview-header-border-color: var(--line);
  --dv-active-sash-color: var(--accent);
  --dv-tabs-and-actions-container-font-size: 13px;
  --dv-tabs-and-actions-container-height: 32px;
}
</style>
