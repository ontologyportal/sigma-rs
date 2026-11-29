<script setup lang="ts">
/**
 * The encyclopedia layout's own page. Bare, its front page: the large search
 * bar. `?at=<message id>` shows what one search asked and told, as the chat's
 * cards, beside the session they were proved from (the active chat's
 * context). `?view=changes` is the Edit tab's Contribute panel, for the
 * statements edited in articles; `?view=new&name=<words>` a new article.
 */
import { computed, provide, ref } from "vue";
import { useRoute, useRouter } from "vue-router";
import Card from "../components/Card.vue";
import ChatContext from "../components/chat/ChatContext.vue";
import ChatReply from "../components/chat/ChatReply.vue";
import ContributePanel from "../components/edit/ContributePanel.vue";
import DiffDialog from "../components/edit/DiffDialog.vue";
import PediaNewTerm from "../components/pedia/PediaNewTerm.vue";
import PediaSearch from "../components/pedia/PediaSearch.vue";
import WantedTerms from "../components/pedia/WantedTerms.vue";
import { DEFINE_TERM } from "../composables/useChatDefine";
import { str } from "../composables/useTabQuery";
import { useChangesStore, type ChangeRow } from "../stores/changes";
import { useChatStore, type ChatMessage } from "../stores/chat";
import { useShellStore } from "../stores/shell";
import { useWantedStore } from "../stores/wanted";

const route = useRoute();
const router = useRouter();
provide(DEFINE_TERM, (name) => {
  void router.push({ name: "pedia", query: { view: "new", name } });
});
const shell = useShellStore();
const chat = useChatStore();
const changes = useChangesStore();
const wanted = useWantedStore();

const at = computed(() => str(route.query.at));
const view = computed(() => str(route.query.view));

const logoSrc = computed(
  () =>
    `${import.meta.env.BASE_URL}${shell.isDark ? "logo-darkmode.png" : "logo.png"}`,
);

const EXAMPLES = {
  english: ["domestic dog", "Every puppy is a dog.", "Is a puppy an animal?"],
  kif: [
    "DomesticDog",
    "(subclass Puppy DomesticDog)",
    "(subclass Puppy Animal)?",
  ],
};
const search = ref<InstanceType<typeof PediaSearch> | null>(null);

/** The search `at` names and the replies to it, up to the next search. */
const exchange = computed(() => {
  for (const c of chat.chats) {
    const i = c.messages.findIndex((m) => m.id === at.value);
    if (i < 0) continue;
    const said = c.messages[i];
    const end = c.messages.findIndex((m, j) => j > i && m.kind === "user");
    return {
      said: said.kind === "user" ? said.text : "",
      replies: c.messages.slice(i + 1, end < 0 ? undefined : end) as Exclude<
        ChatMessage,
        { kind: "user" }
      >[],
    };
  }
  return null;
});

const diffOpen = ref(false);
const diffRow = ref<ChangeRow | null>(null);
function openDiff(row: ChangeRow) {
  diffRow.value = row;
  diffOpen.value = true;
}
</script>

<template>
  <Card v-if="view === 'changes'" title="Your changes">
    <p class="hint">
      Statements you edited or added, by file. Propose them upstream from here.
    </p>
    <ContributePanel
      :open="true"
      :current="null"
      :dirty="false"
      @diff="openDiff"
    />
    <DiffDialog
      v-model="diffOpen"
      :row="diffRow"
      @keep="(row) => changes.acknowledgeUpstream(row.name, row.origin)"
    />
    <WantedTerms
      @define="
        (name) => router.push({ name: 'pedia', query: { view: 'new', name } })
      "
    />
  </Card>

  <PediaNewTerm
    v-else-if="view === 'new'"
    :key="str(route.query.name)"
    :words="str(route.query.name)"
  />

  <div v-else-if="at" class="results">
    <div class="replies">
      <p class="said">“{{ exchange?.said ?? "" }}”</p>
      <template v-if="exchange">
        <ChatReply v-for="m in exchange.replies" :key="m.id" :message="m" />
      </template>
      <p v-else class="hint">This search is no longer in your history.</p>
    </div>
    <aside class="session">
      <Card title="Your session">
        <ChatContext />
      </Card>
    </aside>
  </div>

  <div v-else class="front">
    <img :src="logoSrc" alt="" />
    <h1>SUMO-pedia</h1>
    <p class="tagline">
      An encyclopedia of the Suggested Upper Merged Ontology, written in logic
    </p>
    <PediaSearch ref="search" big />
    <p class="hint">
      A term opens its article. A question is proved. A statement is told to
      your session.
    </p>
    <div class="examples">
      <button
        v-for="e in EXAMPLES[shell.pediaLanguage]"
        :key="e"
        type="button"
        class="btn ghost small"
        :class="{ kif: shell.pediaLanguage === 'kif' }"
        @click="search?.run(e)"
      >
        {{ e }}
      </button>
    </div>
    <router-link
      v-if="changes.actionableCount"
      :to="{ name: 'pedia', query: { view: 'changes' } }"
      >Your changes ({{ changes.actionableCount }})</router-link
    >
    <router-link
      v-if="wanted.terms.length"
      :to="{ name: 'pedia', query: { view: 'changes' } }"
      >Wanted terms ({{ wanted.terms.length }})</router-link
    >
  </div>
</template>

<style scoped>
.front {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 14px;
  padding: 8vh 0 12vh;
  text-align: center;
}
.front img {
  width: 96px;
}
.front h1 {
  margin: 0;
  font-family: Georgia, "Times New Roman", serif;
  font-size: 46px;
  font-weight: 600;
  letter-spacing: -0.02em;
  line-height: 1.1;
}
.tagline {
  margin: 0 0 10px;
  color: var(--muted);
}
.front > :deep(.pedia-search) {
  width: 100%;
  max-width: 680px;
}
.front .hint {
  margin: 4px 0 0;
}
.examples {
  display: flex;
  flex-wrap: wrap;
  justify-content: center;
  gap: 8px;
}
.examples .kif {
  font-family: var(--mono);
}
.results {
  display: flex;
  flex-wrap: wrap;
  align-items: flex-start;
  gap: 16px 24px;
}
.replies {
  flex: 999 1 520px;
  min-width: 0;
}
.said {
  margin: 0 0 12px;
  font-size: 18px;
}
.session {
  flex: 1 1 260px;
  max-width: 380px;
}
/* Phones: the session wraps under the results, at their full width. */
@media (max-width: 760px) {
  .session {
    max-width: none;
  }
}
</style>
