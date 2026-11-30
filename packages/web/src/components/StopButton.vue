<script setup lang="ts">
/** The Stop beside a running job's busy button: a stop icon with "Stop"
 *  (just the icon on phones), "Stopping…" once clicked. `title`, `@click`
 *  and other attributes fall through to the button. */
defineProps<{ stopping?: boolean }>();
</script>

<template>
  <button
    class="btn ghost stop-btn"
    type="button"
    :disabled="stopping"
    :aria-label="stopping ? 'Stopping' : 'Stop'"
  >
    <svg width="14" height="14" viewBox="0 0 14 14" aria-hidden="true">
      <rect x="2" y="2" width="10" height="10" rx="2" />
    </svg>
    <span class="stop-text">{{ stopping ? "Stopping…" : "Stop" }}</span>
  </button>
</template>

<style scoped>
.stop-btn {
  display: inline-flex;
  align-items: center;
  gap: 6px;
}
svg {
  fill: currentColor;
}
@media (max-width: 760px) {
  .stop-btn {
    justify-content: center;
    min-width: 44px;
    padding: 0;
  }
  .stop-text {
    display: none;
  }
}
</style>
