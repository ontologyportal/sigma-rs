<script setup lang="ts">
/** Tabs shown over a layout rather than in it: the IDE layout's Manage
 *  group (Knowledge base, Inference Tests) as a dialog, and the tools over
 *  the chat and encyclopedia layouts as a bottom sheet (`sheet`), dragged
 *  down by its top to close. It is open exactly while the route is one of
 *  `tabs`, so every existing link to them opens it; closing it emits `close`
 *  for the layout to route back to itself. */
import { computed, onBeforeUnmount, ref, watch } from "vue";
import { useRoute } from "vue-router";
import type { TabName } from "../constants";
import { revisit } from "../router";
import { viewLabel } from "../utils/ideLayout";
import BaseDialog from "./BaseDialog.vue";
import SubTabs from "./SubTabs.vue";
import PaneView from "./ide/PaneView.vue";

const props = defineProps<{
  tabs: readonly TabName[];
  /** The group's name, heading a switch between its tabs; without it the
   *  heading is the open tab's own name. */
  title?: string;
  /** A bottom sheet rather than a centred dialog. */
  sheet?: boolean;
}>();

const emit = defineEmits<{ close: [] }>();

const route = useRoute();
const tab = computed(() => route.name as TabName);
const open = computed(() => props.tabs.includes(tab.value));
const options = computed(() =>
  props.tabs.map((t) => ({ value: t, label: viewLabel(t) })),
);

// The dialog also closes when a link inside it navigates elsewhere; only a
// close the user asked for (Escape, the close button) navigates back.
function onModel(value: boolean) {
  if (!value && open.value) emit("close");
}

/** How far the sheet is dragged down by its top, while it is. */
const drag = ref<{ from: number; by: number } | null>(null);
/** Dragged this far, or flicked, the sheet closes. */
const CLOSE_AT = 96;
let last = { y: 0, t: 0, v: 0 };

function grab(e: PointerEvent) {
  if (!props.sheet || (e.target as Element).closest("button, a, input")) return;
  drag.value = { from: e.clientY, by: 0 };
  last = { y: e.clientY, t: e.timeStamp, v: 0 };
  (e.currentTarget as Element).setPointerCapture(e.pointerId);
}
function pull(e: PointerEvent) {
  if (!drag.value) return;
  drag.value.by = Math.max(0, e.clientY - drag.value.from);
  const dt = e.timeStamp - last.t;
  if (dt > 0)
    last = { y: e.clientY, t: e.timeStamp, v: (e.clientY - last.y) / dt };
}
function release() {
  const d = drag.value;
  drag.value = null;
  if (d && (d.by > CLOSE_AT || (d.by > 16 && last.v > 0.5))) emit("close");
}

/** The sheet's title bar, pinned at its top: what the tool pins (a man
 *  page's head) stops under it, not under the app bar it covers. */
const head = ref<HTMLElement | null>(null);
const headHeight = ref(0);
const sizes = new ResizeObserver(([e]) => {
  headHeight.value = e.borderBoxSize[0].blockSize;
});
watch(head, (el, was) => {
  if (was) sizes.unobserve(was);
  if (el && props.sheet) sizes.observe(el);
});
onBeforeUnmount(() => sizes.disconnect());

const sheetStyle = computed(() => ({
  ...(props.sheet && { "--sticky-top": `${headHeight.value}px` }),
  ...(drag.value && {
    transform: `translateY(${drag.value.by}px)`,
    transition: "none",
  }),
}));
</script>

<template>
  <BaseDialog
    :model-value="open"
    :width="sheet ? '100vw' : 'min(1200px, 96vw)'"
    class="tab-dialog"
    :class="{ sheet }"
    :style="sheetStyle"
    @update:model-value="onModel"
  >
    <template #heading>
      <div
        ref="head"
        class="tab-head"
        @pointerdown="grab"
        @pointermove="pull"
        @pointerup="release"
        @pointercancel="release"
      >
        <span v-if="sheet" class="grip" aria-hidden="true"></span>
        <h3>{{ title ?? viewLabel(tab) }}</h3>
        <SubTabs
          v-if="title"
          :options="options"
          :model-value="tab"
          @update:model-value="(t) => revisit(t)"
        />
        <button
          type="button"
          class="close"
          title="Close"
          aria-label="Close"
          @click="emit('close')"
        >
          &times;
        </button>
      </div>
    </template>
    <KeepAlive>
      <PaneView v-if="open" :key="tab" :tab="tab" />
    </KeepAlive>
  </BaseDialog>
</template>

<style scoped>
.tab-dialog {
  height: min(860px, 90vh);
}
.tab-dialog :deep(.pane-view) {
  padding: 0;
  overflow: visible;
  height: auto;
}
.tab-head {
  display: flex;
  align-items: center;
  gap: 16px;
  margin-bottom: 12px;
}
.tab-head h3 {
  margin: 0;
  font-size: 14px;
}
.close {
  margin-left: auto;
  font: inherit;
  font-size: 20px;
  line-height: 1;
  background: none;
  border: none;
  color: var(--muted);
  cursor: pointer;
}
.close:hover {
  color: var(--fg);
}

/* The bottom sheet: rising from the bottom edge to just under the status
   bar, its title bar staying put while the tool scrolls under it. */
dialog.tab-dialog.sheet:modal {
  inset: auto 0 0;
  width: 100vw;
  max-width: min(1200px, 100vw);
  height: calc(100dvh - env(safe-area-inset-top) - 16px);
  max-height: none;
  margin: 0 auto;
  padding: 0 var(--page-pad, 16px) calc(env(safe-area-inset-bottom) + 16px);
  border: none;
  border-radius: 20px 20px 0 0;
  background: var(--bg);
  box-shadow: 0 -8px 40px rgb(0 0 0 / 18%);
  overflow-y: auto;
  overscroll-behavior: contain;
}
.sheet .tab-head {
  position: sticky;
  top: 0;
  z-index: 2;
  flex-wrap: wrap;
  margin: 0 calc(-1 * var(--page-pad, 16px)) 12px;
  padding: 22px var(--page-pad, 16px) 10px;
  background: var(--bg);
  border-bottom: 1px solid var(--line);
  touch-action: none;
  cursor: grab;
}
.sheet .tab-head h3 {
  font-size: 17px;
}
.sheet .close {
  width: 40px;
  height: 40px;
  margin: -8px -8px -8px auto;
  border-radius: 50%;
  font-size: 26px;
}
.grip {
  position: absolute;
  top: 8px;
  left: 50%;
  width: 36px;
  height: 4px;
  margin-left: -18px;
  border-radius: 2px;
  background: var(--line);
}
dialog.tab-dialog.sheet::backdrop {
  background: rgb(10 12 16 / 38%);
}
/* Rises on open and sinks on close, as the side sheet slides. */
dialog.tab-dialog.sheet {
  transform: translateY(100%);
  transition:
    transform 200ms cubic-bezier(0.4, 0, 1, 1),
    display 200ms allow-discrete,
    overlay 200ms allow-discrete;
}
dialog.tab-dialog.sheet[open] {
  transform: none;
  transition-duration: 300ms;
  transition-timing-function: cubic-bezier(0.2, 0.8, 0.2, 1);
}
dialog.tab-dialog.sheet::backdrop {
  opacity: 0;
  transition:
    opacity 200ms ease-in,
    display 200ms allow-discrete,
    overlay 200ms allow-discrete;
}
dialog.tab-dialog.sheet[open]::backdrop {
  opacity: 1;
  transition-duration: 300ms;
}
@starting-style {
  dialog.tab-dialog.sheet[open] {
    transform: translateY(100%);
  }
  dialog.tab-dialog.sheet[open]::backdrop {
    opacity: 0;
  }
}
@media (prefers-reduced-motion: reduce) {
  dialog.tab-dialog.sheet,
  dialog.tab-dialog.sheet::backdrop {
    transition: none;
  }
}
:global(html:has(dialog.tab-dialog.sheet[open])) {
  overflow: hidden;
}
</style>
