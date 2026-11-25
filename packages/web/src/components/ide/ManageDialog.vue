<script setup lang="ts">
/** The IDE layout's Manage tab group (Knowledge base, Inference Tests) as a
 *  dialog rather than panes. It is open exactly while the route is one of
 *  its tabs, so every existing link to them opens it; closing it returns
 *  to the most recently focused pane. */
import { computed } from "vue";
import { useRoute } from "vue-router";
import type { TabName } from "../../constants";
import { recentTab, revisit } from "../../router";
import { EDITOR_TAB, MANAGE_TABS, viewLabel } from "../../utils/ideLayout";
import BaseDialog from "../BaseDialog.vue";
import SubTabs from "../SubTabs.vue";
import PaneView from "./PaneView.vue";

const route = useRoute();
const tab = computed(() => route.name as TabName);
const open = computed(() => MANAGE_TABS.includes(tab.value));
const options = MANAGE_TABS.map((t) => ({ value: t, label: viewLabel(t) }));

function close() {
  void revisit(recentTab(MANAGE_TABS, EDITOR_TAB));
}

// The dialog also closes when a link inside it navigates elsewhere; only a
// close the user asked for (Escape, the close button) navigates back.
function onModel(value: boolean) {
  if (!value && open.value) close();
}
</script>

<template>
  <BaseDialog
    :model-value="open"
    width="min(1200px, 96vw)"
    class="manage-dialog"
    @update:model-value="onModel"
  >
    <template #heading>
      <div class="manage-head">
        <h3>Manage</h3>
        <SubTabs
          :options="options"
          :model-value="tab"
          @update:model-value="(t) => revisit(t)"
        />
        <button
          type="button"
          class="close"
          title="Close"
          aria-label="Close"
          @click="close"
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
.manage-dialog {
  height: min(860px, 90vh);
}
.manage-dialog :deep(.pane-view) {
  padding: 0;
  overflow: visible;
  height: auto;
}
.manage-head {
  display: flex;
  align-items: center;
  gap: 16px;
  margin-bottom: 12px;
}
.manage-head h3 {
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
