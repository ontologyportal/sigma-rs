<script setup lang="ts">
/** Who the AI features are talking to. As a `notice`, the centered line a
 *  conversation opens with -- where it is connected (the user's own provider
 *  or this site's service) and which model is answering; otherwise the
 *  footer under an AI input -- the tokens spent so far and a reminder that it
 *  can be wrong. */
import { computed } from "vue";
import { aiSession, modelLabel } from "../api/explain";
import { ownModel, ownModelProvider } from "../api/ownModel";

const props = defineProps<{
  notice?: boolean;
  /** Tokens to show in the footer; none are shown at 0. */
  tokens?: number;
  /** The model answering; else the user's own, else the last to answer. */
  model?: string;
}>();

const connection = computed(() => {
  const own = ownModel.value;
  if (!own) return "SigmaKEE's AI service";
  return own.key.trim()
    ? `${ownModelProvider(own)}, with your key`
    : ownModelProvider(own);
});

const name = computed(() => {
  const id = props.model || ownModel.value?.model || aiSession.model;
  return id ? modelLabel(id) : "SigmaKEE's assistant";
});
</script>

<template>
  <div v-if="notice" class="ai-notice" role="status">
    <span class="rule">Connected to {{ connection }}</span>
    <span
      >Now chatting with <strong>{{ name }}</strong></span
    >
  </div>
  <p v-else class="ai-footer">
    <template v-if="tokens">{{ tokens.toLocaleString() }} tokens · </template
    >Generative AI can make mistakes; it is here to guide you.
  </p>
</template>

<style scoped>
.ai-notice {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 2px;
  margin: 4px 0;
  color: var(--muted);
  font-size: 12px;
  text-align: center;
}
.ai-notice .rule {
  display: flex;
  align-items: center;
  gap: 8px;
  align-self: stretch;
}
.ai-notice .rule::before,
.ai-notice .rule::after {
  content: "";
  flex: 1;
  border-top: 1px solid var(--line);
}
.ai-notice strong {
  color: var(--fg);
  font-weight: 600;
}
.ai-footer {
  margin: 0;
  color: var(--muted);
  font-size: 11px;
  line-height: 1.4;
}
</style>
