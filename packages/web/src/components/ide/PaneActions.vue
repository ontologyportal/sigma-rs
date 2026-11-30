<script setup lang="ts">
/** A pane's header buttons: add a view (one not open in any pane) as a new
 *  tab of this pane, expand the pane over the whole workspace and back, and
 *  close the pane with everything in it. */
import { ref } from "vue";
import type { TabName } from "../../constants";
import { IDE_KEYS } from "../../utils/ideLayout";
import DropMenu from "../DropMenu.vue";
import FullscreenIcon from "../FullscreenIcon.vue";

defineProps<{ closed: (readonly [TabName, string])[]; maximized: boolean }>();
const emit = defineEmits<{ add: [tab: TabName]; maximize: []; close: [] }>();

const menuOpen = ref(false);
const addBtn = ref<HTMLElement | null>(null);

function add(tab: TabName) {
  menuOpen.value = false;
  emit("add", tab);
}
</script>

<template>
  <div class="pane-actions">
    <button
      ref="addBtn"
      type="button"
      title="Add a view to this pane"
      aria-label="Add a view to this pane"
      aria-haspopup="menu"
      :aria-expanded="menuOpen"
      :disabled="!closed.length"
      @click="menuOpen = !menuOpen"
    >
      +
    </button>
    <button
      type="button"
      :title="
        maximized
          ? `Restore pane (${IDE_KEYS.restore})`
          : `Expand pane (${IDE_KEYS.toggleExpand})`
      "
      aria-label="Toggle expanded pane"
      :aria-pressed="maximized"
      @click="emit('maximize')"
    >
      <FullscreenIcon :exit="maximized" />
    </button>
    <button
      type="button"
      title="Close this pane"
      aria-label="Close this pane"
      @click="emit('close')"
    >
      &times;
    </button>
    <DropMenu v-model="menuOpen" :anchor="addBtn">
      <button
        v-for="[tab, label] in closed"
        :key="tab"
        type="button"
        role="menuitem"
        @click="add(tab)"
      >
        {{ label }}
      </button>
    </DropMenu>
  </div>
</template>

<style scoped>
.pane-actions {
  display: flex;
  align-items: center;
  height: 100%;
  padding: 0 4px;
  gap: 2px;
}
.pane-actions > button {
  font: inherit;
  font-size: 16px;
  line-height: 1;
  width: 24px;
  height: 24px;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  padding: 0;
  border: 0;
  border-radius: 4px;
  background: none;
  color: var(--muted);
  cursor: pointer;
}
.pane-actions > button svg {
  width: 13px;
  height: 13px;
}
.pane-actions > button:hover:not(:disabled) {
  color: var(--fg);
  background: var(--line);
}
.pane-actions > button:disabled {
  opacity: 0.4;
  cursor: default;
}
</style>
