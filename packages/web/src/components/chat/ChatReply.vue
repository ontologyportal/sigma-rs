<script setup lang="ts">
/** One reply in a chat: a note (with a link to the tab it opened, or an
 *  offer to define what it could not read), a term's card, a told formula,
 *  a question, or a term being defined -- its draft, its AI dialogue and
 *  the statements read into it. */
import { inject, ref } from "vue";
import DefineTranscript from "../pedia/DefineTranscript.vue";
import { navigate } from "../../router";
import type { ChatMessage } from "../../stores/chat";
import { useWantedStore } from "../../stores/wanted";
import { DEFINE_TERM, useChatDefine } from "../../composables/useChatDefine";
import { termName } from "../../utils/termArticle";
import ChatAsk from "./ChatAsk.vue";
import ChatDefine from "./ChatDefine.vue";
import ChatDefineEntry from "./ChatDefineEntry.vue";
import ChatDrafted from "./ChatDrafted.vue";
import ChatTerm from "./ChatTerm.vue";
import ChatTold from "./ChatTold.vue";

defineProps<{
  message: Exclude<ChatMessage, { kind: "user" }>;
}>();

const defineTerm = inject(DEFINE_TERM, null);
const wanted = useWantedStore();
/** The offer's sentence was set aside for later. */
const setAside = ref(false);
const chatDefine = useChatDefine();
/** The linked AI transcript is open. */
const auditing = ref(false);

function later(words: string, sentence?: string) {
  if (!sentence) return;
  wanted.setAside({
    kif: "",
    english: sentence,
    missing: [termName(words)],
    for: "",
  });
  setAside.value = true;
}
</script>

<template>
  <div
    v-if="message.kind === 'note' && message.rule"
    class="rule"
    :role="message.transcript ? undefined : 'separator'"
  >
    <span
      >{{ message.text
      }}<template v-if="message.transcript">
        ·
        <button type="button" class="link" @click="auditing = true">
          Transcript
        </button></template
      ></span
    >
    <DefineTranscript
      v-if="message.transcript && auditing"
      v-model="auditing"
      :items="chatDefine.transcriptOf(message.transcript)"
    />
  </div>
  <div
    v-else-if="message.kind === 'note'"
    class="note"
    :class="{ error: message.error, offer: message.offer }"
  >
    <p>
      {{ message.text }}
      <a
        v-if="message.open"
        href="#"
        @click.prevent="navigate(message.open.tab, message.open.query)"
        >{{ message.open.label }}</a
      >
    </p>
    <div v-if="message.offer && defineTerm" class="offer-actions">
      <template v-if="!setAside">
        <button
          type="button"
          class="btn small"
          @click="defineTerm(message.offer.words, message.offer.sentence)"
        >
          Define {{ termName(message.offer.words) }} now
        </button>
        <button
          v-if="message.offer.sentence"
          type="button"
          class="btn ghost small"
          @click="later(message.offer.words, message.offer.sentence)"
        >
          Later
        </button>
      </template>
      <span v-else class="hint"
        >Set aside under Wanted terms in the Changes panel.</span
      >
    </div>
  </div>
  <ChatTerm v-else-if="message.kind === 'term'" :symbol="message.symbol" />
  <ChatTold v-else-if="message.kind === 'told'" :message="message" />
  <ChatDefine v-else-if="message.kind === 'define'" :message="message" />
  <ChatDefineEntry
    v-else-if="message.kind === 'defineAi'"
    :define="message.define"
    :entry="message.entry"
  />
  <ChatDrafted v-else-if="message.kind === 'drafted'" :message="message" />
  <ChatAsk v-else :message="message" />
</template>

<style scoped>
.note {
  margin: 0 0 12px;
  font-size: 14px;
  color: var(--muted);
  white-space: pre-line;
}
.note p {
  margin: 0;
}
.note.error {
  color: var(--bad);
}
.note.offer {
  padding: 10px 12px;
  border: 1px solid var(--line);
  border-radius: 12px;
  color: var(--fg);
}
.offer-actions {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 6px;
  margin-top: 8px;
}
.rule {
  display: flex;
  align-items: center;
  gap: 10px;
  margin: 4px 0 12px;
  color: var(--muted);
  font-size: 12px;
  text-align: center;
}
.rule .link {
  padding: 0;
  border: none;
  background: none;
  color: var(--accent);
  font: inherit;
  cursor: pointer;
}
.rule::before,
.rule::after {
  content: "";
  flex: 1;
  border-top: 1px solid var(--line);
}
</style>
