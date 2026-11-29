<script setup lang="ts">
/** A chat's question card: proves the query against the chat's context as
 *  Ask/Tell would (its prover settings, Stop, the proof and its AI
 *  explanation), as soon as it is asked. */
import { computed, onMounted, ref, watch } from "vue";
import BusyButton from "../BusyButton.vue";
import Card from "../Card.vue";
import ProofView from "../ProofView.vue";
import StopButton from "../StopButton.vue";
import { useElapsed } from "../../composables/useElapsed";
import { call, stopProof } from "../../services/sigma";
import { askResults, useChatStore, type ChatMessage } from "../../stores/chat";
import { useKBStore } from "../../stores/kb";
import { useProverStore } from "../../stores/prover";
import { proofSummary } from "../../utils/contradictionReport";
import { errMsg } from "../../utils/format";

const props = defineProps<{
  message: Extract<ChatMessage, { kind: "ask" }>;
}>();

const chat = useChatStore();
const kb = useKBStore();
const prover = useProverStore();

const proving = ref(false);
const stopping = ref(false);
const limitSecs = ref(0);
const error = ref("");
const stepsOpen = ref(false);
const { label, fraction, lastLabel } = useElapsed(proving);

const result = computed(() => askResults.get(props.message.id) ?? null);

async function prove() {
  const id = props.message.id;
  proving.value = true;
  stopping.value = false;
  error.value = "";
  try {
    await prover.loadDefaults();
    const config = prover.config("ask");
    limitSecs.value = config.timeLimitSecs ?? 0;
    const { result: r } = await call("prove", {
      assertions: [...chat.active.context, props.message.with ?? ""].join("\n"),
      query: props.message.query,
      config,
      session: "chat",
    });
    if (stopping.value && !r.proved) {
      chat.update(id, { status: "Stopped" });
      return;
    }
    askResults.set(id, r);
    chat.update(id, { status: r.status });
  } catch (e) {
    if (!stopping.value) error.value = errMsg(e);
    chat.update(id, { status: stopping.value ? "Stopped" : "Error" });
  } finally {
    proving.value = false;
    stopping.value = false;
  }
}

async function stop() {
  stopping.value = true;
  try {
    await stopProof();
  } catch (e) {
    error.value = errMsg(e);
  }
}

/** Prove a new question as soon as the KB is usable. */
function autoProve() {
  if (!props.message.status && !kb.promoting && !proving.value) void prove();
}
onMounted(autoProve);
watch(() => kb.promoting, autoProve);
</script>

<template>
  <Card title="Ask">
    <template #header>
      <span v-if="message.status && !proving" class="inline tight center">
        <span class="status" :class="message.status">{{ message.status }}</span>
        <span v-if="lastLabel && result" class="hint">{{ lastLabel }}</span>
      </span>
    </template>
    <code class="query">{{ message.query }}</code>
    <p v-if="message.english" class="hint from">From “{{ message.english }}”</p>
    <div v-if="proving || !result" class="run-group">
      <BusyButton
        :busy="proving"
        :label="message.status ? 'Prove again' : 'Prove'"
        :busy-label="`Proving… ${label(limitSecs)}`"
        :progress="fraction(limitSecs)"
        :disabled="kb.promoting"
        :title="
          kb.promoting
            ? 'Available once post-processing finishes'
            : 'Prove from this chat\'s context'
        "
        @click="prove"
      />
      <StopButton
        v-if="proving"
        :stopping="stopping"
        title="Stop this proof"
        @click="stop"
      />
    </div>
    <p v-if="error" class="error-text">{{ error }}</p>
    <ProofView
      v-if="result"
      :steps="result.proof || []"
      :steps-summary="proofSummary(result.proof || [])"
      :steps-open="stepsOpen"
      :prologue="result.proof_tptp_prologue"
      :prose="result.prose"
      :prose-missing="result.prose_missing"
      :graphviz="result.graphviz"
      :raw-output="result.raw_output"
      explain-kind="ask"
      :explain-query="message.query"
      @steps-toggle="stepsOpen = $event"
    />
  </Card>
</template>

<style scoped>
.query {
  display: block;
  white-space: pre-wrap;
  word-break: break-word;
}
.from {
  margin: 6px 0 0;
}
.run-group {
  margin-top: 10px;
}
.error-text {
  color: var(--bad);
  margin: 8px 0 0;
}
</style>
