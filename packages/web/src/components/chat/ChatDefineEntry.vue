<script setup lang="ts">
/** One entry of a definition's AI dialogue, in the chat. Its buttons act
 *  while that definition's helper is running; the answers a question offers
 *  are shown over the chat's input instead of under it. */
import { computed } from "vue";
import DefineEntryView from "../pedia/DefineEntryView.vue";
import type { DefineEntry } from "../../composables/useDefineAgent";
import { useChatDefine } from "../../composables/useChatDefine";

const props = defineProps<{ define: string; entry: DefineEntry }>();
const chatDefine = useChatDefine();

type Proposal = Extract<DefineEntry, { kind: "proposal" }>;
const agent = computed(() => chatDefine.agentFor(props.define));

async function defineMissing(term: string) {
  const saved = await chatDefine.defineNow(props.define, term);
  if (saved) agent.value?.defined(props.entry as Proposal, term, saved);
}
</script>

<template>
  <DefineEntryView
    class="chat-entry"
    :entry="entry"
    :live="!!agent"
    :busy="agent?.busy.value"
    :own-words="chatDefine.ownWords.value"
    can-define
    @decide="(v) => agent?.decide(entry as Proposal, v)"
    @define="defineMissing"
    @own-words="chatDefine.ownWords.value = true"
  />
</template>

<style scoped>
.chat-entry {
  margin: 0 0 12px;
  font-size: 15px;
}
/* What the user said, as the chat's own bubbles show it. */
.chat-entry.user {
  max-width: 80%;
  padding: 8px 14px;
  border-radius: 18px 18px 4px 18px;
  background: var(--accent);
  color: var(--bg);
}
</style>
