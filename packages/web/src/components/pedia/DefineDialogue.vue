<script setup lang="ts">
/** The AI helper beside a new article: a dialogue in which the model asks
 *  what the term is and how it differs from its siblings, fills in the
 *  article's fields and proposes statements for the user to accept. A
 *  proposal naming a term with no article offers to write that article now
 *  or set the statement aside for later. */
import { computed, nextTick, onMounted, ref, watch } from "vue";
import AiStatus from "../AiStatus.vue";
import Card from "../Card.vue";
import DefineEntryView from "./DefineEntryView.vue";
import DefineTranscript from "./DefineTranscript.vue";
import {
  useDefineAgent,
  type DefineEntry,
} from "../../composables/useDefineAgent";
import type { TermDraft } from "../../utils/termArticle";

const props = defineProps<{
  /** The article being written, which the helper fills in. */
  draft: TermDraft;
  /** Write the article on a term now; resolves to the name it was saved
   *  under, or null. */
  defineNow?: (term: string) => Promise<string | null>;
}>();
const emit = defineEmits<{ close: [] }>();

const {
  entries,
  busy,
  tokens,
  model,
  transcript,
  lastQuestion,
  offered,
  awaiting,
  send,
  decide,
  defined,
  cancel,
} = useDefineAgent(props.draft);

type Proposal = Extract<DefineEntry, { kind: "proposal" }>;

async function defineFor(e: Proposal, term: string) {
  const saved = await props.defineNow?.(term);
  if (saved) defined(e, term, saved);
}

const text = ref("");
const input = ref<HTMLInputElement | null>(null);
const log = ref<HTMLElement | null>(null);

function say(t = text.value) {
  if (!t.trim() || busy.value) return;
  text.value = "";
  ownWords.value = false;
  void send(t);
}

watch(
  () => entries.value.length,
  async () => {
    await nextTick();
    log.value?.scrollTo({ top: log.value.scrollHeight, behavior: "smooth" });
  },
);

onMounted(() =>
  say(
    props.draft.name
      ? `Help me define ${props.draft.name}.`
      : "Help me define a new term.",
  ),
);

/** The user chose to answer in their own words instead. */
const ownWords = ref(false);
/** The transcript is open. */
const auditing = ref(false);
watch(lastQuestion, () => (ownWords.value = false));
const typing = computed(
  () => (!offered.value.length && !awaiting.value) || ownWords.value,
);

async function answerOwnWords() {
  ownWords.value = true;
  await nextTick();
  input.value?.focus();
}
</script>

<template>
  <Card class="define">
    <div class="head">
      <strong>Define with AI</strong>
      <button
        type="button"
        class="btn ghost small transcript"
        :disabled="!transcript.length"
        @click="auditing = true"
      >
        Transcript
      </button>
      <button
        type="button"
        class="btn ghost small"
        aria-label="Close the AI helper"
        @click="
          cancel();
          emit('close');
        "
      >
        Close
      </button>
    </div>
    <DefineTranscript v-if="auditing" v-model="auditing" :items="transcript" />
    <ol ref="log" class="log" aria-live="polite">
      <li class="notice"><AiStatus notice :model="model" /></li>
      <li v-for="(e, i) in entries" :key="i">
        <DefineEntryView
          :entry="e"
          live
          choices
          :busy="busy"
          :latest="i === lastQuestion && offered.length > 0"
          :own-words="ownWords"
          :can-define="!!defineNow"
          @say="say"
          @own-words="answerOwnWords"
          @decide="(v) => decide(e as Proposal, v)"
          @define="(t) => defineFor(e as Proposal, t)"
        />
      </li>
      <li v-if="busy" class="step thinking">Thinking…</li>
    </ol>
    <form v-if="typing" class="say" @submit.prevent="say()">
      <input
        ref="input"
        v-model="text"
        type="text"
        aria-label="Your answer"
        maxlength="500"
        :placeholder="
          awaiting ? 'Say what to change' : 'Answer, or say what you mean'
        "
        :disabled="busy"
      />
      <button class="btn small" type="submit" :disabled="busy || !text.trim()">
        Send
      </button>
    </form>
    <AiStatus :tokens="tokens" />
  </Card>
</template>

<style scoped>
.define {
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 6px;
}
.head .transcript {
  margin-left: auto;
}
.log {
  list-style: none;
  margin: 0;
  padding: 0;
  display: flex;
  flex-direction: column;
  gap: 8px;
  max-height: min(60vh, 560px);
  overflow-y: auto;
  font-size: 14px;
}
.log li.thinking {
  color: var(--muted);
  font-size: 12px;
}
.say {
  display: flex;
  gap: 8px;
}
.say input {
  flex: 1 1 auto;
  min-width: 0;
}
.small {
  margin: 0;
  font-size: 12px;
}
</style>
