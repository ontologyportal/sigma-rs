<script setup lang="ts">
/** The wanted terms: terms statements were set aside for, each with those
 *  statements, to be defined (their statements then start the article) or
 *  let go. */
import { useWantedStore } from "../../stores/wanted";
import { wantedKey, wordsOf } from "../../utils/termArticle";

const emit = defineEmits<{ define: [words: string] }>();
const wanted = useWantedStore();
</script>

<template>
  <section v-if="wanted.terms.length" class="wanted">
    <h3>Wanted terms</h3>
    <p class="hint">
      Statements you set aside until these terms have articles. Kept on this
      device.
    </p>
    <ul>
      <li v-for="t in wanted.terms" :key="t.name">
        <div class="head">
          <strong class="red">{{ t.name }}</strong>
          <span class="spacer"></span>
          <button
            type="button"
            class="btn small"
            @click="emit('define', wordsOf(t.name))"
          >
            Define
          </button>
          <button
            type="button"
            class="btn ghost small"
            :aria-label="`Forget ${t.name}`"
            @click="wanted.forget(t.name)"
          >
            Forget
          </button>
        </div>
        <p v-for="s in t.statements" :key="wantedKey(s)" class="statement">
          <code v-if="s.kif">{{ s.kif }}</code>
          <span v-else>“{{ s.english }}”</span>
          <span v-if="s.for" class="hint"> · for {{ s.for }}</span>
        </p>
      </li>
    </ul>
  </section>
</template>

<style scoped>
.wanted h3 {
  margin: 16px 0 4px;
  font-size: 13px;
}
.wanted ul {
  display: flex;
  flex-direction: column;
  gap: 8px;
  margin: 8px 0 0;
  padding: 0;
  list-style: none;
}
.wanted li {
  padding: 8px 10px;
  border: 1px solid var(--line);
  border-radius: 8px;
}
.head {
  display: flex;
  align-items: center;
  gap: 6px;
}
.spacer {
  flex: 1 1 auto;
}
.red {
  color: var(--bad);
  font-family: var(--mono);
}
.statement {
  margin: 6px 0 0;
  font-size: 12px;
  overflow-wrap: anywhere;
}
.statement code {
  font-family: var(--mono);
}
</style>
