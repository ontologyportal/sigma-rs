<script setup lang="ts">
/** The active chat's context: the told formulas every question is proved
 *  from, each one takeable back. */
import { useChatStore } from "../../stores/chat";

const chat = useChatStore();
</script>

<template>
  <div>
    <p class="hint">
      What you told. Every question is proved from these and the knowledge base.
    </p>
    <ul v-if="chat.active.context.length" class="context">
      <li v-for="(kif, i) in chat.active.context" :key="i">
        <code>{{ kif }}</code>
        <button
          type="button"
          class="close"
          :aria-label="`Take back ${kif}`"
          title="Take it back"
          @click="chat.untell(kif)"
        >
          &times;
        </button>
      </li>
    </ul>
    <button
      v-if="chat.active.context.length"
      class="btn ghost small"
      type="button"
      @click="chat.clearContext()"
    >
      Clear
    </button>
  </div>
</template>

<style scoped>
.context {
  list-style: none;
  margin: 0 0 12px;
  padding: 0;
  display: flex;
  flex-direction: column;
  gap: 6px;
}
.context li {
  display: flex;
  align-items: flex-start;
  gap: 8px;
  padding: 6px 8px 6px 10px;
  border: 1px solid var(--line);
  border-radius: 8px;
  background: var(--card);
}
.context code {
  flex: 1 1 auto;
  min-width: 0;
  white-space: pre-wrap;
  overflow-wrap: anywhere;
  font-size: 12px;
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
