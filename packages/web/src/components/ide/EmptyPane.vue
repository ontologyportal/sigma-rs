<script setup lang="ts">
/** The body of a pane with no views: pick one to open here, or close it. */
import type { TabName } from "../../constants";

defineProps<{ closed: (readonly [TabName, string])[] }>();
const emit = defineEmits<{ add: [tab: TabName]; close: [] }>();
</script>

<template>
  <div class="empty-pane">
    <template v-if="closed.length">
      <p class="hint">Add a view to this pane</p>
      <div class="views">
        <button
          v-for="[tab, label] in closed"
          :key="tab"
          type="button"
          class="btn ghost"
          @click="emit('add', tab)"
        >
          {{ label }}
        </button>
      </div>
    </template>
    <p v-else class="hint">Every view is already open in another pane.</p>
    <button type="button" class="btn ghost close" @click="emit('close')">
      Close pane
    </button>
  </div>
</template>

<style scoped>
.empty-pane {
  height: 100%;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 12px;
  padding: 16px;
  background: var(--bg);
  color: var(--fg);
}
.views {
  display: flex;
  flex-wrap: wrap;
  justify-content: center;
  gap: 6px;
  max-width: 360px;
}
.close {
  margin-top: 8px;
}
</style>
