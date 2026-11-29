<script setup lang="ts">
/** The encyclopedia layout's search bar, which also asks and tells. A term
 *  or words open the term's article, or the search results; a formula is
 *  told (asked with a `?` after it); in English, a sentence ending in `.`,
 *  `?` or `!` is read by the translator and its statements told and
 *  questions asked, as in the chat. Its English / SUO-KIF switch also picks
 *  how articles show statements. */
import { nextTick, onMounted, ref, watch } from "vue";
import { useChatReplies } from "../../composables/useChatReplies";
import { navigate, router } from "../../router";
import { call } from "../../services/sigma";
import { useChangesStore } from "../../stores/changes";
import { useShellStore, type PediaLanguage } from "../../stores/shell";
import { parseChatInput } from "../../utils/chat";

const props = defineProps<{
  /** The front page's large bar, without the Changes link. */
  big?: boolean;
}>();

const shell = useShellStore();
const changes = useChangesStore();
const { say } = useChatReplies({
  onPropose: () =>
    void router.push({ name: "pedia", query: { view: "changes" } }),
  onDefine: (name) =>
    router.push({ name: "pedia", query: { view: "new", name } }),
});

const LANGUAGES: { value: PediaLanguage; label: string }[] = [
  { value: "english", label: "English" },
  { value: "kif", label: "SUO-KIF" },
];

const text = ref("");
const busy = ref(false);
const inputEl = ref<HTMLInputElement | null>(null);

/** Open `term`'s article when it names a term, else search for it. */
async function open(term: string) {
  if (/^[A-Za-z][\w-]*$/.test(term)) {
    const { page } = await call("manpage", { symbol: term });
    if (page) return navigate("browse", { sym: page.name });
  }
  return navigate("browse", { q: term });
}

async function run(said = text.value) {
  const t = said.trim();
  if (!t || busy.value) return;
  text.value = t;
  const command = parseChatInput(t);
  const sentence =
    command.cmd === "english" &&
    shell.pediaLanguage === "english" &&
    /[.?!]$/.test(t);
  busy.value = true;
  try {
    if (command.cmd === "term") await open(command.arg);
    else if (command.cmd === "english" && !sentence) await open(t);
    else {
      const from = router.currentRoute.value.fullPath;
      const id = await say(t, command);
      // A command that opened its own page (/wordnet, /edit, /define) stays
      // there.
      if (router.currentRoute.value.fullPath === from)
        await router.push({ name: "pedia", query: { at: id } });
    }
  } finally {
    busy.value = false;
  }
}

defineExpose({ run });

let handledFocus = shell.searchFocusRequest;
async function focus() {
  handledFocus = shell.searchFocusRequest;
  await nextTick();
  inputEl.value?.focus();
  inputEl.value?.select();
}
watch(() => shell.searchFocusRequest, focus);
onMounted(() => {
  if (props.big || shell.searchFocusRequest > handledFocus) void focus();
});
</script>

<template>
  <div class="pedia-search" :class="{ big }">
    <form class="bar" role="search" @submit.prevent="run()">
      <svg class="glass" viewBox="0 0 24 24" aria-hidden="true">
        <circle cx="11" cy="11" r="7" />
        <path d="M20 20l-4.3-4.3" />
      </svg>
      <input
        ref="inputEl"
        v-model="text"
        type="search"
        autocomplete="off"
        aria-label="Search, ask or tell"
        :class="{ kif: shell.pediaLanguage === 'kif' }"
        :placeholder="
          shell.pediaLanguage === 'kif'
            ? 'A term, or a formula to tell (add ? to ask)'
            : 'Look up a term, ask a question, or tell a fact'
        "
        :disabled="busy"
      />
      <div class="seg" role="radiogroup" aria-label="Language">
        <button
          v-for="l in LANGUAGES"
          :key="l.value"
          type="button"
          role="radio"
          :aria-checked="shell.pediaLanguage === l.value"
          @click="shell.setPediaLanguage(l.value)"
        >
          {{ l.label }}
        </button>
      </div>
    </form>
    <router-link
      v-if="!big && changes.actionableCount"
      class="changes"
      :class="{ 'icon-only': shell.isCompact }"
      :to="{ name: 'pedia', query: { view: 'changes' } }"
      :aria-label="`Changes, ${changes.actionableCount}`"
      title="Changes"
    >
      <svg
        v-if="shell.isCompact"
        width="20"
        height="20"
        viewBox="0 0 24 24"
        aria-hidden="true"
      >
        <path d="M14 3H6v18h12V7zM14 3v4h4M9 12h6M9 16h4" />
      </svg>
      <template v-else>Changes</template>
      <span class="count-badge">{{ changes.actionableCount }}</span>
    </router-link>
  </div>
</template>

<style scoped>
.pedia-search {
  display: flex;
  align-items: center;
  gap: 8px 16px;
  margin: 12px 0 16px;
}
.bar {
  flex: 1 1 auto;
  min-width: 0;
  max-width: 720px;
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 3px 3px 3px 14px;
  background: var(--bg);
  border: 1px solid var(--line);
  border-radius: 22px;
}
.bar:focus-within {
  border-color: var(--accent);
  box-shadow: 0 0 0 1px var(--accent);
}
.glass {
  flex: 0 0 auto;
  width: 18px;
  height: 18px;
  fill: none;
  stroke: var(--muted);
  stroke-width: 2;
  stroke-linecap: round;
}
.bar input {
  flex: 1 1 auto;
  min-width: 0;
  padding: 6px 2px;
  border: none;
  outline: none;
  background: none;
  font-size: 15px;
}
.bar input.kif {
  font-family: var(--mono);
  font-size: 13px;
}
.seg {
  flex: none;
  display: flex;
  border-radius: 18px;
}
.seg button {
  border-radius: 16px;
  padding: 5px 12px;
}
.changes {
  flex: none;
  font-size: 14px;
}
.changes.icon-only {
  position: relative;
  display: grid;
  place-items: center;
  padding: 6px;
  color: var(--fg);
}
.changes.icon-only svg {
  fill: none;
  stroke: currentColor;
  stroke-width: 2;
  stroke-linecap: round;
  stroke-linejoin: round;
}
.changes.icon-only .count-badge {
  position: absolute;
  top: -4px;
  right: -6px;
  color: #fff;
  background: var(--accent);
}
.big {
  justify-content: center;
  margin: 0;
}
.big .bar {
  padding: 6px 6px 6px 20px;
  border-radius: 28px;
  box-shadow: 0 2px 10px rgb(0 0 0 / 10%);
}
.big .bar input {
  font-size: 17px;
}
.big .bar input.kif {
  font-size: 15px;
}
/* Phones: the switch sits under the input. */
@media (max-width: 620px) {
  .bar {
    flex-wrap: wrap;
    border-radius: 16px;
    padding: 6px;
  }
  .bar input {
    flex-basis: calc(100% - 40px);
  }
  .seg {
    flex: 1 1 100%;
  }
  .seg button {
    flex: 1;
    justify-content: center;
  }
  .big .bar {
    border-radius: 20px;
    padding: 8px;
  }
}
</style>
