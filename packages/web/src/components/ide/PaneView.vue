<script setup lang="ts">
/** One tab's view rendered outside the `<router-view>`: a dock panel or the
 *  Manage dialog's body. The view is kept alive across its panel being
 *  hidden behind another tab, so it sees the same activate/deactivate
 *  lifecycle as a tab in the tabbed layouts. A promote-gated view waits out
 *  post-processing behind a notice, as the tabbed layouts grey its tab. */
import { computed, onBeforeUnmount, ref } from "vue";
import type { DockviewPanelApi } from "dockview-vue";
import { PROMOTE_TABS, type TabName } from "../../constants";
import { viewComponent } from "../../router";
import { useKBStore } from "../../stores/kb";
import { viewLabel } from "../../utils/ideLayout";

const props = defineProps<{
  tab: TabName;
  /** The hosting dock panel; absent, the view is always visible. */
  api?: DockviewPanelApi;
}>();

const kb = useKBStore();
const view = viewComponent(props.tab);
const visible = ref(props.api?.isVisible ?? true);
const sub = props.api?.onDidVisibilityChange((e) => {
  visible.value = e.isVisible;
});
onBeforeUnmount(() => sub?.dispose());

const gated = computed(() => kb.promoting && PROMOTE_TABS.includes(props.tab));
</script>

<template>
  <div class="pane-view" :class="`pane-${tab}`">
    <p v-if="gated" class="hint gated">
      {{ viewLabel(tab) }} is available once post-processing finishes.
    </p>
    <KeepAlive>
      <component :is="view" v-if="visible && !gated" />
    </KeepAlive>
  </div>
</template>

<style scoped>
.pane-view {
  height: 100%;
  overflow: auto;
  padding: 12px 14px;
  background: var(--bg);
  color: var(--fg);
}
/* The centered editor has no pane chrome: its cards sit on the dock's
   ground, which already pads them. */
.pane-edit {
  padding: 0;
  background: transparent;
}
.gated {
  padding: 24px 0;
  text-align: center;
}
</style>
