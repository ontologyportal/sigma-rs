<script setup lang="ts">
/** A term being defined in the chat: its article's draft as the
 *  encyclopedia's new-article form, shown in part with a fade until asked
 *  for in full. Stopped, it can be resumed; created, the term's own card
 *  follows it in the chat. */
import { computed, onBeforeUnmount, ref, watch } from "vue";
import PediaNewTerm from "../pedia/PediaNewTerm.vue";
import {
  useChatDefine,
  type DefineMessage,
} from "../../composables/useChatDefine";
import { wordsOf } from "../../utils/termArticle";

const props = defineProps<{ message: DefineMessage }>();
const define = useChatDefine();

const form = ref<InstanceType<typeof PediaNewTerm> | null>(null);
const expanded = ref(false);
const aiRunning = computed(() => !!define.agentFor(props.message.id));

let unregister: (() => void) | null = null;
watch(
  () => props.message.status,
  (status) => {
    unregister?.();
    unregister =
      status === "open"
        ? define.registerCreate(props.message.id, async () => {
            expanded.value = true;
            await form.value?.save();
          })
        : null;
  },
  { immediate: true },
);
onBeforeUnmount(() => unregister?.());
</script>

<template>
  <div
    v-if="message.status === 'open'"
    class="define-card"
    :data-define="message.id"
    :class="{ collapsed: !expanded }"
  >
    <div class="body">
      <PediaNewTerm
        ref="form"
        :words="message.draft.label || wordsOf(message.draft.name)"
        :draft="message.draft"
        in-chat
        :ai-running="aiRunning"
        :ai-paused="!!message.ai"
        :define-now="(term) => define.defineNow(message.id, term)"
        @saved="(name) => define.created(message.id, name)"
        @ai="
          message.ai
            ? define.continueAi(message.id)
            : define.startAi(message.id)
        "
      />
    </div>
    <button
      type="button"
      class="toggle"
      :aria-expanded="expanded"
      @click="expanded = !expanded"
    >
      {{ expanded ? "Show less" : "Show all" }}
      <svg width="14" height="14" viewBox="0 0 24 24" aria-hidden="true">
        <path :d="expanded ? 'M6 15l6-6 6 6' : 'M6 9l6 6 6-6'" />
      </svg>
    </button>
  </div>
  <p v-else-if="message.status === 'stopped'" class="stopped">
    Draft of <strong>{{ message.draft.name }}</strong
    >, not created.
    <button
      type="button"
      class="btn ghost small"
      @click="define.resume(message.id)"
    >
      Resume
    </button>
  </p>
</template>

<style scoped>
.define-card {
  margin: 0 0 12px;
  scroll-margin-top: 12px;
  border: 1px solid color-mix(in srgb, var(--accent) 35%, var(--line));
  border-radius: 14px;
  background: color-mix(in srgb, var(--accent) 4%, var(--bg));
  overflow: hidden;
}
.define-card .body :deep(.new-term) {
  border: none;
  background: transparent;
}
.define-card.collapsed .body {
  max-height: 260px;
  overflow: hidden;
  -webkit-mask-image: linear-gradient(to bottom, #000 55%, transparent);
  mask-image: linear-gradient(to bottom, #000 55%, transparent);
}
.toggle {
  display: flex;
  align-items: center;
  gap: 4px;
  margin: 0 auto 6px;
  padding: 6px 12px;
  border: none;
  background: none;
  color: var(--accent);
  font: inherit;
  font-size: 13px;
  font-weight: 600;
  cursor: pointer;
}
.toggle svg {
  fill: none;
  stroke: currentColor;
  stroke-width: 2.2;
}
.stopped {
  margin: 0 0 12px;
  color: var(--muted);
  font-size: 14px;
}
</style>
