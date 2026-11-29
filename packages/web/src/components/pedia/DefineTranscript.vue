<script setup lang="ts">
/** The AI helper's transcript, for auditing a definition's dialogue: the
 *  system prompt and tools it ran with, then everything sent to the model
 *  and back -- what went as the user (with the draft summary each message
 *  carries), the model's replies and the tools they called with their
 *  arguments, each tool's result as the model read it, and failures. Copied
 *  whole as JSON. */
import { computed } from "vue";
import {
  DEFINE_PROMPT_VERSION,
  DEFINE_SYSTEM,
  DEFINE_TOOLS,
} from "../../../functions/_utils/define";
import type { TranscriptItem } from "../../composables/useDefineAgent";
import BaseDialog from "../BaseDialog.vue";
import CopyButton from "../CopyButton.vue";
import Disclosure from "../Disclosure.vue";

const props = defineProps<{ items: TranscriptItem[] }>();
const open = defineModel<boolean>({ required: true });

const time = (at: number) =>
  new Date(at).toLocaleTimeString([], {
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  });

/** A tool call's arguments, laid out when they are JSON. */
function args(text: string) {
  try {
    return JSON.stringify(JSON.parse(text || "{}"), null, 2);
  } catch {
    return text;
  }
}

const LABEL = {
  user: "Sent as you",
  assistant: "Model",
  tool: "Tool result",
  error: "Failed",
  note: "",
} as const;

const turns = computed(
  () => props.items.filter((i) => i.role === "assistant").length,
);

const json = () =>
  JSON.stringify(
    {
      promptVersion: DEFINE_PROMPT_VERSION,
      system: DEFINE_SYSTEM,
      tools: DEFINE_TOOLS.map((t) => t.name),
      transcript: props.items,
    },
    null,
    2,
  );
</script>

<template>
  <BaseDialog
    v-model="open"
    class="transcript-dialog"
    width="min(900px, 96vw)"
    aria-label="AI transcript"
  >
    <template #heading>
      <div class="head">
        <h3>AI transcript</h3>
        <span class="hint"
          >{{ turns }} model turn{{ turns === 1 ? "" : "s" }}</span
        >
        <CopyButton :text="json" label="Copy JSON" title="Copy as JSON" />
        <button
          type="button"
          class="close"
          aria-label="Close the transcript"
          @click="open = false"
        >
          &times;
        </button>
      </div>
    </template>
    <Disclosure
      :summary="`System prompt (version ${DEFINE_PROMPT_VERSION}) and ${DEFINE_TOOLS.length} tools`"
    >
      <pre>{{ DEFINE_SYSTEM }}</pre>
      <pre>{{
        DEFINE_TOOLS.map((t) => `${t.name}: ${t.description}`).join("\n\n")
      }}</pre>
    </Disclosure>
    <p v-if="!items.length" class="hint">Nothing was sent yet.</p>
    <ol class="items">
      <li v-for="(item, i) in items" :key="i" :class="item.role">
        <p v-if="item.role === 'note'" class="marker">
          {{ item.content }} · {{ time(item.at) }}
        </p>
        <template v-else>
          <p class="meta">
            <strong>{{ LABEL[item.role] }}</strong>
            <template v-if="item.role === 'tool'">
              · <code>{{ item.name }}</code></template
            >
            <template v-if="item.role === 'assistant'">
              · {{ item.model
              }}<template v-if="item.tokens">
                · {{ item.tokens }} tokens</template
              ></template
            >
            · {{ time(item.at) }}
          </p>
          <pre v-if="item.content">{{ item.content }}</pre>
          <template v-if="item.role === 'assistant'">
            <div v-for="c in item.tool_calls ?? []" :key="c.id" class="call">
              <p class="meta">
                Called <code>{{ c.name }}</code>
              </p>
              <pre>{{ args(c.arguments) }}</pre>
            </div>
          </template>
        </template>
      </li>
    </ol>
  </BaseDialog>
</template>

<style scoped>
/* Not the look of whatever opened it, such as a rule across the chat. */
.transcript-dialog {
  font-size: 14px;
  text-align: left;
}
.head {
  display: flex;
  align-items: center;
  gap: 10px;
  margin-bottom: 8px;
}
.head h3 {
  margin: 0;
  font-size: 15px;
}
.close {
  margin-left: auto;
  width: 36px;
  height: 36px;
  border: none;
  border-radius: 50%;
  background: none;
  color: var(--muted);
  font-size: 24px;
  line-height: 1;
  cursor: pointer;
}
.items {
  margin: 12px 0 0;
  padding: 0;
  list-style: none;
  display: grid;
  gap: 10px;
}
.items li {
  padding: 8px 10px;
  border: 1px solid var(--line);
  border-left-width: 3px;
  border-radius: 8px;
  background: var(--bg);
}
.items li.user {
  border-left-color: var(--accent);
}
.items li.assistant {
  border-left-color: var(--op);
}
.items li.error {
  border-left-color: var(--bad);
}
.items li.note {
  padding: 0;
  border: none;
  background: none;
}
.meta,
.marker {
  margin: 0 0 4px;
  color: var(--muted);
  font-size: 12px;
}
.marker {
  text-align: center;
}
.meta strong {
  color: var(--fg);
}
pre {
  margin: 0;
  font-family: var(--mono);
  font-size: 12px;
  white-space: pre-wrap;
  overflow-wrap: anywhere;
}
.call {
  margin-top: 6px;
  padding-top: 6px;
  border-top: 1px dashed var(--line);
}
</style>
