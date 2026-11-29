<script setup lang="ts">
/** The encyclopedia layout's recent searches, for the app bar's side sheet:
 *  New search and New article rows, then the questions and statements asked and told in the
 *  session (the active chat), newest first, each reopening its results. A
 *  few show until the rest are asked for. */
import { computed, ref } from "vue";
import { useRoute } from "vue-router";
import { router } from "../../router";
import { useChatStore } from "../../stores/chat";

const emit = defineEmits<{
  /** A search was opened or a new one started. */
  pick: [];
}>();

const SHOWN = 8;

const chat = useChatStore();
const route = useRoute();
const all = ref(false);

const searches = computed(() =>
  chat.active.messages.filter((m) => m.kind === "user").reverse(),
);
const shown = computed(() =>
  all.value ? searches.value : searches.value.slice(0, SHOWN),
);

function go(query: Record<string, string>) {
  void router.push({ name: "pedia", query });
  emit("pick");
}
</script>

<template>
  <section class="pedia-history" aria-label="Recent searches">
    <button type="button" class="row" @click="go({})">
      <svg viewBox="0 0 24 24" aria-hidden="true">
        <circle cx="11" cy="11" r="7" />
        <path d="M20 20l-4.3-4.3" />
      </svg>
      New search
    </button>
    <button type="button" class="row" @click="go({ view: 'new' })">
      <svg viewBox="0 0 24 24" aria-hidden="true">
        <path d="M4 20h4L19 9l-4-4L4 16z" />
        <path d="M13.5 6.5l4 4" />
      </svg>
      New article
    </button>
    <template v-if="searches.length">
      <h2>Recent</h2>
      <ul>
        <li v-for="m in shown" :key="m.id">
          <button
            type="button"
            class="row"
            :aria-current="route.query.at === m.id ? 'page' : undefined"
            @click="go({ at: m.id })"
          >
            <span class="title">{{ m.kind === "user" ? m.text : "" }}</span>
          </button>
        </li>
      </ul>
      <button
        v-if="searches.length > SHOWN"
        type="button"
        class="more"
        @click="all = !all"
      >
        {{ all ? "Show fewer" : `Show all ${searches.length}` }}
      </button>
    </template>
  </section>
</template>

<style scoped>
.pedia-history {
  display: flex;
  flex-direction: column;
  gap: 2px;
}
h2 {
  margin: 10px 14px 2px;
  font-size: 11px;
  font-weight: 600;
  text-transform: uppercase;
  letter-spacing: 0.08em;
  color: var(--muted);
}
ul {
  list-style: none;
  margin: 0;
  padding: 0;
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.row {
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
.row:hover {
  background: color-mix(in srgb, var(--fg) 5%, transparent);
}
.row[aria-current="page"] {
  background: color-mix(in srgb, var(--accent) 12%, transparent);
  color: var(--accent);
  font-weight: 600;
}
.title {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
svg {
  flex: 0 0 auto;
  width: 20px;
  height: 20px;
  fill: none;
  stroke: var(--muted);
  stroke-width: 1.75;
  stroke-linecap: round;
}
.more {
  align-self: flex-start;
  margin: 2px 14px 0;
  padding: 6px 0;
  border: none;
  background: none;
  color: var(--accent);
  font: inherit;
  font-size: 13px;
  cursor: pointer;
}
</style>
