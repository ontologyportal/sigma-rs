<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { useRoute } from "vue-router";
import { PROMOTE_TABS, TAB_GROUPS } from "../constants";
import { revisit, type TabName } from "../router";
import { useKBStore } from "../stores/kb";
import { fmtCount, fmtNum } from "../utils/format";
import DropMenu from "./DropMenu.vue";

/** The tab navigation. Above the page, in two tiers: a grouped tab strip
 *  when it fits, one button per group (opening a menu of its tabs) when it
 *  does not -- no horizontal scrolling at any width -- and nothing on narrow
 *  screens, where the app bar's side sheet holds the `sheet` variant: every
 *  tab in a list, under its group's name. Either way it returns to the query
 *  each tab was last on, greys promote-gated tabs while the KB is
 *  post-processing, and badges Diagnostics with its count. The sheet lists
 *  its default slot's buttons last, styled as its own rows; a `sections`
 *  slot takes the tab list's place. */

const props = withDefaults(defineProps<{ variant?: "bar" | "sheet" }>(), {
  variant: "bar",
});
const emit = defineEmits<{
  /** A tab was chosen (the current one included). */
  navigate: [];
}>();

const kb = useKBStore();
const route = useRoute();

type TabGroup = (typeof TAB_GROUPS)[number];

const errorCount = computed(
  () => kb.diagnostics.filter((d) => d.severity === "error").length,
);

/** The exact diagnostics count, for the abbreviated badge's tooltip. */
const badgeTitle = computed(
  () => `${fmtNum(kb.diagnostics.length)} diagnostics`,
);

const currentTab = computed(() => (route.name as TabName) ?? "browse");

function gated(name: TabName): boolean {
  return kb.promoting && PROMOTE_TABS.includes(name);
}

/** Each tab's line icon in the sheet (24-unit grid, stroked; Lucide). */
const ICONS: Record<TabName, string> = {
  browse: "M11 4a7 7 0 1 0 0 14 7 7 0 0 0 0-14z M20 20l-4.3-4.3",
  visualize:
    "M12 8a2 2 0 1 0 0-4 2 2 0 0 0 0 4z M5 20a2 2 0 1 0 0-4 2 2 0 0 0 0 4z M19 20a2 2 0 1 0 0-4 2 2 0 0 0 0 4z M11 7.7 6 16.3 M13 7.7l5 8.6 M7 18h10",
  translate: "m5 8 6 6 M4 14l6-6 2-3 M2 5h12 M7 2h1 M22 22l-5-10-5 10 M14 18h6",
  prover:
    "M7.9 20A9 9 0 1 0 4 16.1L2 22z M9.1 9a3 3 0 0 1 5.8 1c0 2-3 3-3 3 M12 17h.01",
  audit:
    "M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z M9 12l2 2 4-4",
  edit: "M21.17 6.81a1 1 0 0 0-3.99-3.99L3.84 16.17a2 2 0 0 0-.5.83l-1.32 4.35a.5.5 0 0 0 .62.62l4.35-1.32a2 2 0 0 0 .83-.5z M15 5l4 4",
  wordnet:
    "M12 7v14 M3 18a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1h5a4 4 0 0 1 4 4 4 4 0 0 1 4-4h5a1 1 0 0 1 1 1v13a1 1 0 0 1-1 1h-6a3 3 0 0 0-3 3 3 3 0 0 0-3-3z",
  diagnostics:
    "m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3 M12 9v4 M12 17h.01",
  kb: "M12 8c4.97 0 9-1.34 9-3s-4.03-3-9-3-9 1.34-9 3 4.03 3 9 3z M3 5v14c0 1.66 4.03 3 9 3s9-1.34 9-3V5 M3 12c0 1.66 4.03 3 9 3s9-1.34 9-3",
  problems:
    "M14 2v6a2 2 0 0 0 .25.96l5.5 10.08A2 2 0 0 1 18 22H6a2 2 0 0 1-1.75-2.96l5.5-10.08A2 2 0 0 0 10 8V2 M6.45 15h11.1 M8.5 2h7",
};

/** A menu item's text: the label plus the diagnostics count. */
function optionLabel(name: TabName, label: string): string {
  return name === "diagnostics" && kb.diagnostics.length
    ? `${label} (${kb.diagnostics.length})`
    : label;
}

// Collapsed groups still have to say where you are, so the group button
// carries the name of its active tab and any badge its tabs would show.
function activeIn(group: TabGroup): string | null {
  return group.tabs.find(([name]) => name === currentTab.value)?.[1] ?? null;
}

function groupGated(group: TabGroup): boolean {
  return group.tabs.every(([name]) => gated(name));
}

function groupBadged(group: TabGroup): boolean {
  return (
    kb.diagnostics.length > 0 &&
    group.tabs.some(([name]) => name === "diagnostics")
  );
}

const groupBtns = ref<Record<string, HTMLElement | null>>({});
const openGroup = ref<string | null>(null);

function setGroupBtn(label: string, el: unknown) {
  groupBtns.value[label] = (el as HTMLElement | null) ?? null;
}

function toggleGroup(group: TabGroup) {
  if (groupGated(group)) return;
  openGroup.value = openGroup.value === group.label ? null : group.label;
}

function go(name: TabName) {
  openGroup.value = null;
  if (gated(name)) return;
  emit("navigate");
  if (name !== currentTab.value) revisit(name);
}

// Which tier to show is a fit question, not a viewport question: the strip's
// width depends on the tab set and on the system font, so it is measured
// rather than guessed at a breakpoint. The measurement runs on a detached
// clone laid out at an unconstrained width, so it reports what the strip
// wants rather than what it was squeezed into -- and, being out of flow, it
// cannot feed back into the size it is measuring against.
const shell = ref<HTMLElement | null>(null);
const strip = ref<HTMLElement | null>(null);
const avail = ref(0);
const natural = ref(0);
const narrow = ref(false);

const tier = computed(() =>
  natural.value > 0 && avail.value < natural.value ? "rail" : "strip",
);

function measure() {
  const el = strip.value;
  if (!el) return;
  const probe = el.cloneNode(true) as HTMLElement;
  probe.style.cssText =
    "position:fixed;top:-9999px;left:0;width:3000px;display:flex;" +
    "flex-wrap:nowrap;visibility:hidden;pointer-events:none";
  document.body.appendChild(probe);
  const groups = [...probe.children] as HTMLElement[];
  groups.forEach((g) => (g.style.flex = "0 0 auto"));
  const left = probe.getBoundingClientRect().left;
  const right = groups.at(-1)?.getBoundingClientRect().right ?? left;
  probe.remove();
  natural.value = Math.ceil(right - left);
}

const NARROW = "(max-width: 760px)";
let mql: MediaQueryList | null = null;
let ro: ResizeObserver | null = null;
const onNarrow = (e: MediaQueryListEvent | MediaQueryList) =>
  (narrow.value = e.matches);

onMounted(() => {
  if (props.variant === "sheet") return;
  mql = window.matchMedia(NARROW);
  onNarrow(mql);
  mql.addEventListener("change", onNarrow);
  ro = new ResizeObserver((entries) => {
    avail.value = entries[0].contentRect.width;
    measure();
  });
  if (shell.value) ro.observe(shell.value);
  measure();
  // A fallback face measures differently from the real one.
  void document.fonts?.ready.then(measure);
});

// The bar leaves the DOM on narrow screens and comes back when they widen.
watch(shell, (now, before) => {
  if (before) ro?.unobserve(before);
  if (now) ro?.observe(now);
});

onBeforeUnmount(() => {
  mql?.removeEventListener("change", onNarrow);
  ro?.disconnect();
});

// The Diagnostics badge appearing or changing digits changes the strip's
// width, which is exactly what the tier decision turns on. Post-flush: the
// badge has to be in the DOM to be measured.
watch(() => kb.diagnostics.length, measure, { flush: "post" });
</script>

<template>
  <nav v-if="variant === 'sheet'" class="sheet-nav" aria-label="Sections">
    <slot name="sections">
      <section v-for="group in TAB_GROUPS" :key="group.label">
        <h2>{{ group.label }}</h2>
        <button
          v-for="[name, label] in group.tabs"
          :key="name"
          type="button"
          :disabled="gated(name)"
          :aria-current="currentTab === name ? 'page' : undefined"
          @click="go(name)"
        >
          <svg class="sheet-icon" viewBox="0 0 24 24" aria-hidden="true">
            <path :d="ICONS[name]" />
          </svg>
          <span>{{ label }}</span>
          <span
            v-if="name === 'diagnostics' && kb.diagnostics.length"
            class="tab-badge"
            :class="{ err: errorCount > 0 }"
            :title="badgeTitle"
            >{{ fmtCount(kb.diagnostics.length) }}</span
          >
        </button>
      </section>
    </slot>
    <section v-if="$slots.default" class="sheet-extra">
      <slot />
    </section>
  </nav>
  <div v-else-if="!narrow" ref="shell" class="tabnav">
    <nav v-show="tier === 'strip'" ref="strip" class="tabs" role="tablist">
      <div
        v-for="group in TAB_GROUPS"
        :key="group.label"
        class="tab-group"
        :data-label="group.label"
      >
        <button
          v-for="[name, label] in group.tabs"
          :key="name"
          role="tab"
          type="button"
          :aria-selected="currentTab === name"
          :class="{ disabled: gated(name) }"
          :aria-disabled="gated(name)"
          @click="go(name)"
        >
          {{ label }}
          <span
            v-if="name === 'diagnostics' && kb.diagnostics.length"
            class="tab-badge"
            :class="{ err: errorCount > 0 }"
            :title="badgeTitle"
            >{{ fmtCount(kb.diagnostics.length) }}</span
          >
        </button>
      </div>
    </nav>

    <nav v-show="tier === 'rail'" class="tab-rail">
      <template v-for="group in TAB_GROUPS" :key="group.label">
        <button
          v-if="group.tabs.length === 1"
          type="button"
          :class="{ active: !!activeIn(group), disabled: groupGated(group) }"
          :aria-current="activeIn(group) ? 'page' : undefined"
          :aria-disabled="groupGated(group)"
          @click="go(group.tabs[0][0])"
        >
          {{ group.tabs[0][1] }}
        </button>
        <button
          v-else
          :ref="(el) => setGroupBtn(group.label, el)"
          type="button"
          aria-haspopup="menu"
          :aria-expanded="openGroup === group.label"
          :class="{ active: !!activeIn(group), disabled: groupGated(group) }"
          :aria-disabled="groupGated(group)"
          @click="toggleGroup(group)"
        >
          <span class="rail-group">{{ group.label }}</span>
          <span v-if="activeIn(group)" class="rail-current">{{
            activeIn(group)
          }}</span>
          <span
            v-if="groupBadged(group)"
            class="tab-badge"
            :class="{ err: errorCount > 0 }"
            :title="badgeTitle"
            >{{ fmtCount(kb.diagnostics.length) }}</span
          >
          <span class="rail-caret" aria-hidden="true">&#9662;</span>
        </button>
        <DropMenu
          v-if="group.tabs.length > 1"
          :model-value="openGroup === group.label"
          :anchor="groupBtns[group.label] ?? null"
          @update:model-value="
            (open) => (openGroup = open ? group.label : null)
          "
        >
          <button
            v-for="[name, label] in group.tabs"
            :key="name"
            type="button"
            role="menuitem"
            :disabled="gated(name)"
            :aria-current="currentTab === name ? 'page' : undefined"
            :class="{ current: currentTab === name }"
            @click="go(name)"
          >
            {{ optionLabel(name, label) }}
          </button>
        </DropMenu>
      </template>
    </nav>
  </div>
</template>

<style scoped>
/* Widest tier: the tab strip, grouped by activity. Shown only while it
   fits (see `tier`); flex-wrap is the fallback if it is ever displayed
   before its first measurement. */
nav.tabs {
  display: flex;
  flex-wrap: wrap;
  gap: 0;
  margin: 18px 0 16px;
  border-bottom: 1px solid var(--line);
}
/* A quiet label above each cluster. */
.tab-group {
  display: flex;
  gap: 2px;
  position: relative;
  padding-top: 14px;
  flex: 0 0 auto;
}
.tab-group::before {
  content: attr(data-label);
  position: absolute;
  top: 0;
  left: 9px;
  font-size: 9px;
  text-transform: uppercase;
  letter-spacing: 0.09em;
  color: var(--muted);
  opacity: 0.8;
}
.tab-group + .tab-group {
  margin-left: 8px;
  padding-left: 8px;
  border-left: 1px solid var(--line);
}
nav.tabs button,
nav.tab-rail button {
  font: inherit;
  background: none;
  border: none;
  color: var(--muted);
  cursor: pointer;
  padding: 9px;
  border-bottom: 2px solid transparent;
  margin-bottom: -1px;
  flex: 0 0 auto;
  white-space: nowrap;
}
nav.tabs button[aria-selected="true"],
nav.tab-rail button.active {
  color: var(--fg);
  border-bottom-color: var(--accent);
  font-weight: 600;
}
nav.tabs button.disabled,
nav.tab-rail button.disabled {
  opacity: 0.4;
  cursor: not-allowed;
}
/* Diagnostics count on its tab button; colored by worst severity. */
.tab-badge {
  display: inline-block;
  min-width: 17px;
  margin-left: 5px;
  padding: 0 5px;
  border-radius: 999px;
  font-size: 11px;
  font-weight: 700;
  line-height: 17px;
  text-align: center;
  background: color-mix(in srgb, var(--warn) 22%, transparent);
  color: var(--warn);
}
.tab-badge.err {
  background: color-mix(in srgb, var(--muted) 22%, transparent);
  color: var(--muted);
}

/* Middle tier: one button per group, each opening a menu of its tabs.
   Click, not hover -- this band is where tablets land, and a hover-only
   menu has neither a touch nor a keyboard story. */
nav.tab-rail {
  display: flex;
  gap: 4px;
  margin: 18px 0 16px;
  border-bottom: 1px solid var(--line);
}
/* The rail's buttons share the bar's full width rather than bunching at
   the left, so each group's hit area and underline span its own column. */
nav.tab-rail button {
  flex: 1 1 auto;
  justify-content: center;
  display: flex;
  align-items: baseline;
}
.rail-group {
  font-size: 12px;
  text-transform: uppercase;
  letter-spacing: 0.09em;
  color: var(--muted);
}
.rail-current {
  margin-left: 6px;
}
.rail-caret {
  margin-left: 5px;
  font-size: 10px;
  opacity: 0.7;
}
:deep(.dl-menu button.current) {
  color: var(--accent);
  font-weight: 600;
}

/* The side sheet's list: a quiet heading per group, rows with a line
   icon, the current tab a tinted pill. */
.sheet-nav {
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.sheet-nav section {
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.sheet-nav h2 {
  margin: 0 14px 2px;
  font-size: 11px;
  font-weight: 600;
  text-transform: uppercase;
  letter-spacing: 0.08em;
  color: var(--muted);
}
.sheet-nav button,
.sheet-nav :slotted(button) {
  font: inherit;
  font-size: 15px;
  font-weight: 500;
  display: flex;
  align-items: center;
  gap: 14px;
  width: 100%;
  min-height: 42px;
  padding: 0 14px;
  border: none;
  border-radius: 12px;
  background: none;
  color: var(--fg);
  text-align: left;
  cursor: pointer;
  transition: background-color 0.15s;
}
.sheet-nav button:hover:not(:disabled),
.sheet-nav :slotted(button:hover) {
  background: color-mix(in srgb, var(--fg) 5%, transparent);
}
.sheet-icon,
.sheet-nav :slotted(svg) {
  flex: 0 0 auto;
  width: 20px;
  height: 20px;
  fill: none;
  stroke: currentColor;
  stroke-width: 1.75;
  stroke-linecap: round;
  stroke-linejoin: round;
  color: var(--muted);
}
.sheet-nav button[aria-current="page"] {
  background: color-mix(in srgb, var(--accent) 12%, transparent);
  color: var(--accent);
  font-weight: 600;
}
.sheet-nav button[aria-current="page"] .sheet-icon {
  color: var(--accent);
}
.sheet-nav .tab-badge {
  margin-left: auto;
}
.sheet-nav button:disabled {
  opacity: 0.45;
  cursor: not-allowed;
}
.sheet-extra {
  padding-top: 10px;
  border-top: 1px solid var(--line);
}
</style>
