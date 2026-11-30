<script setup lang="ts">
/** One entry of a define-a-term dialogue, as the AI helper's panel and the
 *  chat both show it: the user's words, the model's text, a question with
 *  the answers it offers, a step it took (with the problems the checker
 *  found, when a statement it checked or held back had some), or a proposed
 *  statement waiting to be confirmed, corrected, set aside or defined
 *  first. */
import type { DefineEntry } from "../../composables/useDefineAgent";
import { highlightKif } from "../../utils/highlight-kif";
import { renderMarkdown } from "../../utils/markdown";

defineProps<{
  entry: DefineEntry;
  /** The dialogue is still running here: its buttons act. */
  live?: boolean;
  busy?: boolean;
  /** Show a question's answers as buttons under it; the chat shows them
   *  over its own input instead. */
  choices?: boolean;
  /** This is the question waiting on the user. */
  latest?: boolean;
  /** The user is answering in their own words. */
  ownWords?: boolean;
  /** A term can be written now, over the draft. */
  canDefine?: boolean;
}>();
const emit = defineEmits<{
  say: [text: string];
  decide: [verdict: "accepted" | "rejected" | "later"];
  define: [term: string];
  ownWords: [];
}>();

/** A checker's `severity: message`, split for showing. */
function problem(line: string) {
  const m = /^(error|warning|info): ([\s\S]*)$/.exec(line);
  return m
    ? { severity: m[1], message: m[2] }
    : { severity: "", message: line };
}

const VERDICT = {
  accepted: "Added to the article",
  rejected: "Left out",
  corrected: "You asked for a change",
  later: "Set aside under Wanted terms",
} as const;
</script>

<template>
  <div class="entry" :class="entry.kind">
    <template v-if="entry.kind === 'user'">{{ entry.text }}</template>
    <div
      v-else-if="entry.kind === 'ai'"
      class="md"
      v-html="renderMarkdown(entry.text)"
    ></div>
    <template v-else-if="entry.kind === 'question'">
      <p>{{ entry.text }}</p>
      <div v-if="choices && entry.choices.length" class="choices">
        <button
          v-for="c in entry.choices"
          :key="c"
          type="button"
          class="btn ghost small"
          :disabled="!live || busy || !latest"
          @click="emit('say', c)"
        >
          {{ c }}
        </button>
        <button
          v-if="live && latest && !busy && !ownWords"
          type="button"
          class="btn ghost small other"
          @click="emit('ownWords')"
        >
          Something else…
        </button>
      </div>
    </template>
    <template v-else-if="entry.kind === 'step' && entry.problems?.length">
      <p class="checked">
        <svg width="14" height="14" viewBox="0 0 24 24" aria-hidden="true">
          <path d="M12 3 2 20h20zM12 10v4M12 17h.01" />
        </svg>
        {{ entry.text }}
      </p>
      <pre
        v-if="entry.kif"
        class="kif"
        v-html="highlightKif(entry.kif).replace(/\n$/, '')"
      ></pre>
      <ul class="problems">
        <li
          v-for="(p, i) in entry.problems.map(problem)"
          :key="i"
          :class="p.severity"
        >
          {{ p.message }}
        </li>
      </ul>
    </template>
    <template v-else-if="entry.kind === 'step'">{{ entry.text }}</template>
    <template v-else-if="entry.kind === 'proposal'">
      <p v-if="entry.why" class="why">{{ entry.why }}</p>
      <pre
        class="kif"
        v-html="highlightKif(entry.kif).replace(/\n$/, '')"
      ></pre>
      <p
        v-if="entry.missing.length && entry.status === 'pending'"
        class="missing"
      >
        <template v-for="(t, j) in entry.missing" :key="t"
          ><template v-if="j">, </template
          ><strong class="red">{{ t }}</strong></template
        >
        {{ entry.missing.length > 1 ? "have" : "has" }} no article yet.
      </p>
      <div class="decide">
        <template v-if="entry.status === 'pending' && live">
          <span class="ask">Is this right?</span>
          <button
            type="button"
            class="btn ghost small"
            :disabled="busy"
            @click="emit('decide', 'rejected')"
          >
            No
          </button>
          <button
            type="button"
            class="btn ghost small"
            :disabled="busy || ownWords"
            @click="emit('ownWords')"
          >
            Not quite…
          </button>
          <template v-if="entry.missing.length">
            <button
              type="button"
              class="btn ghost small"
              :disabled="busy"
              @click="emit('decide', 'later')"
            >
              Later
            </button>
            <button
              v-for="t in entry.missing"
              :key="t"
              type="button"
              class="btn small"
              :disabled="busy || !canDefine"
              @click="emit('define', t)"
            >
              Define {{ t }} now
            </button>
          </template>
          <button
            v-else
            type="button"
            class="btn small"
            :disabled="busy"
            @click="emit('decide', 'accepted')"
          >
            Yes, add it
          </button>
        </template>
        <span v-else-if="entry.status === 'pending'" class="hint"
          >Not answered</span
        >
        <span v-else class="hint">{{ VERDICT[entry.status] }}</span>
      </div>
    </template>
    <template v-else>{{ entry.text }}</template>
  </div>
</template>

<style scoped>
.entry.user {
  align-self: flex-end;
  width: fit-content;
  max-width: 85%;
  margin-left: auto;
  padding: 6px 10px;
  border-radius: 12px;
  background: color-mix(in srgb, var(--accent) 12%, transparent);
}
.entry.question p,
.md :deep(p) {
  margin: 0;
}
.entry.question > p {
  width: fit-content;
  max-width: 85%;
  padding: 6px 10px;
  border-radius: 12px 12px 12px 4px;
  background: var(--bg);
  border: 1px solid var(--line);
}
.choices .other {
  color: var(--muted);
}
.entry.step {
  color: var(--muted);
  font-size: 12px;
}
.entry.error {
  color: var(--bad);
}
/* A statement the checker found problems with: quiet, like a step, but
   with the statement and the problems in the open. */
.entry.step:has(.problems) {
  padding: 8px 10px;
  border: 1px dashed color-mix(in srgb, var(--bad) 45%, var(--line));
  border-radius: 10px;
  font-size: 13px;
}
.checked {
  display: flex;
  align-items: center;
  gap: 6px;
  margin: 0 0 6px;
  color: var(--fg);
  font-weight: 600;
}
.checked svg {
  flex: none;
  fill: none;
  stroke: var(--bad);
  stroke-width: 2;
  stroke-linecap: round;
  stroke-linejoin: round;
}
.problems {
  margin: 6px 0 0;
  padding-left: 18px;
  color: var(--fg);
}
.problems li.error::marker {
  color: var(--bad);
}
.problems li.warning::marker {
  color: var(--warn);
}
.entry.proposal {
  padding: 8px;
  border: 1px solid var(--line);
  border-radius: 10px;
  background: var(--bg);
}
.choices,
.decide {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
  margin-top: 6px;
}
.decide {
  justify-content: flex-end;
  align-items: center;
}
.missing {
  margin: 6px 0 0;
  font-size: 13px;
}
.red {
  color: var(--bad);
  font-family: var(--mono);
}
.decide .ask {
  flex-basis: 100%;
  color: var(--muted);
  font-size: 13px;
}
.kif {
  margin: 0;
  font-family: var(--mono);
  font-size: 12px;
  white-space: pre-wrap;
  overflow-wrap: anywhere;
}
.why {
  margin: 0 0 4px;
}
.why + .kif {
  color: var(--muted);
  font-size: 12px;
}
</style>
