<script setup lang="ts">
/** Tabs shown as a dialog over a layout rather than in it: the IDE layout's
 *  Manage group (Knowledge base, Inference Tests), and every tab over the
 *  chat layout's conversation. It is open exactly while the route is one of
 *  `tabs`, so every existing link to them opens it; closing it emits `close`
 *  for the layout to route back to itself. */
import { computed } from "vue";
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
</script>

<template>
  <BaseDialog
    :model-value="open"
    width="min(1200px, 96vw)"
    class="tab-dialog"
    @update:model-value="onModel"
  >
    <template #heading>
      <div class="tab-head">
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
</style>
