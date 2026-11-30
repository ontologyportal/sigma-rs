<script setup lang="ts">
/** A statement read into a definition's draft from what the user said,
 *  with the meaning each ambiguous word was read in. A meaning chip opens
 *  the word's other readings; picking one reads the sentence again with it,
 *  and the choice joins the chat's context, so later sentences read the
 *  word the same way. */
import { computed, ref } from "vue";
import type { CeltChoice } from "sigmakee/sdk";
import {
  useChatDefine,
  type DraftedMessage,
} from "../../composables/useChatDefine";
import { highlightKif } from "../../utils/highlight-kif";

const props = defineProps<{ message: DraftedMessage }>();
const define = useChatDefine();

/** The words read in one meaning of several. */
const chips = computed(() =>
  props.message.choices.filter((c) => c.alternatives.length),
);
const open = ref<number | null>(null);
const busy = ref(false);
const error = ref("");

async function pick(choice: CeltChoice, term: string) {
  busy.value = true;
  error.value = "";
  try {
    if (await define.rechoose(props.message, choice, term)) open.value = null;
    else error.value = `“${props.message.text}” cannot be read with ${term}.`;
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <div class="drafted">
    <p class="added">
      <svg width="14" height="14" viewBox="0 0 24 24" aria-hidden="true">
        <path d="M5 12l5 5 9-10" />
      </svg>
      <span>Added to the draft as</span>
      <code v-html="highlightKif(message.kif).replace(/\n$/, '')"></code>
    </p>
    <div v-if="chips.length" class="chips">
      <template v-for="(c, i) in chips" :key="`${i}:${c.word}`">
        <button
          type="button"
          class="chip"
          :aria-expanded="open === i"
          :aria-label="`“${c.word}” read as ${c.term}; other meanings`"
          @click="open = open === i ? null : i"
        >
          <span class="word">{{ c.word }}</span>
          <span class="term">{{ c.term }}</span>
          <svg width="12" height="12" viewBox="0 0 24 24" aria-hidden="true">
            <path d="M6 9l6 6 6-6" />
          </svg>
        </button>
      </template>
    </div>
    <div v-if="open !== null && chips[open]" class="alternatives">
      <span class="hint">“{{ chips[open].word }}” can also mean</span>
      <button
        v-for="t in chips[open].alternatives"
        :key="t"
        type="button"
        class="btn ghost small"
        :disabled="busy"
        @click="pick(chips[open], t)"
      >
        {{ t }}
      </button>
    </div>
    <p v-if="error" class="error">{{ error }}</p>
  </div>
</template>

<style scoped>
.drafted {
  margin: 0 0 12px;
  font-size: 13px;
  color: var(--muted);
}
.added {
  display: flex;
  flex-wrap: wrap;
  align-items: baseline;
  gap: 6px;
  margin: 0;
}
.added svg {
  flex: none;
  align-self: center;
  fill: none;
  stroke: var(--good, #2e7d32);
  stroke-width: 2.4;
}
.added code {
  font-family: var(--mono);
  font-size: 12px;
  overflow-wrap: anywhere;
}
.chips,
.alternatives {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 6px;
  margin-top: 6px;
}
.chip {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  min-height: 32px;
  padding: 0 10px;
  border: 1px solid var(--line);
  border-radius: 999px;
  background: var(--bg);
  color: var(--fg);
  font: inherit;
  font-size: 13px;
  cursor: pointer;
}
.chip[aria-expanded="true"] {
  border-color: var(--accent);
}
.chip .term {
  font-family: var(--mono);
  font-size: 12px;
  color: var(--accent);
}
.chip svg {
  fill: none;
  stroke: currentColor;
  stroke-width: 2.2;
}
.error {
  margin: 6px 0 0;
  color: var(--bad);
}
</style>
