<script setup lang="ts">
/**
 * The chat layout's conversation: each message is read as a command (see
 * utils/chat.ts) and answered with cards built from the tabs' own components.
 * While a term is being defined (useChatDefine), messages go to its draft.
 */
import { computed, nextTick, provide, ref, watch } from "vue";
import { aiSession, explainAvailable } from "../api/explain";
import { ownModel } from "../api/ownModel";
import AiStatus from "../components/AiStatus.vue";
import ChatContext from "../components/chat/ChatContext.vue";
import ChatReply from "../components/chat/ChatReply.vue";
import WantedTerms from "../components/pedia/WantedTerms.vue";
import ContributePanel from "../components/edit/ContributePanel.vue";
import DiffDialog from "../components/edit/DiffDialog.vue";
import SubTabs from "../components/SubTabs.vue";
import { DEFINE_TERM, useChatDefine } from "../composables/useChatDefine";
import { useChatReplies } from "../composables/useChatReplies";
import { useChangesStore, type ChangeRow } from "../stores/changes";
import { useAuthStore } from "../stores/auth";
import { useChatStore } from "../stores/chat";
import { useShellStore } from "../stores/shell";
import { useKBStore } from "../stores/kb";
import { CHAT_COMMANDS } from "../utils/chat";
import { draftKif, statementsOf } from "../utils/termArticle";

const chat = useChatStore();
const shell = useShellStore();
const auth = useAuthStore();

/** Whether an AI model answers here (Explain with AI, /define's helper):
 *  the user's own, or the site's for a signed-in user. */
const siteAi = ref(false);
void explainAvailable().then((on) => (siteAi.value = on));
const aiConnected = computed(
  () => !!ownModel.value || (siteAi.value && auth.githubSignedIn),
);
const changes = useChangesStore();

const EXAMPLES = [
  "DomesticDog",
  "(instance Rex DomesticDog)",
  "/ask (instance Rex Animal)",
  "/wordnet toy dog",
];

const input = ref("");
const inputEl = ref<HTMLTextAreaElement | null>(null);
const busy = ref(false);
const log = ref<HTMLElement | null>(null);

type Panel = "context" | "changes";
const panel = ref<Panel | null>(null);
const panelOptions = computed(() => [
  {
    value: "context" as Panel,
    label: "Context",
    count: chat.active.context.length,
  },
  {
    value: "changes" as Panel,
    label: "Changes",
    count: changes.actionableCount,
  },
]);
/** On a phone, Changes is an icon with its count, as a wiki's header shows
 *  notifications, leaving the bar to the chat's title. */
const iconOnly = (p: Panel) => p === "changes" && shell.isCompact;
const togglePanel = (p: Panel) => {
  panel.value = panel.value === p ? null : p;
};

const diffOpen = ref(false);
const diffRow = ref<ChangeRow | null>(null);
function openDiff(row: ChangeRow) {
  diffRow.value = row;
  diffOpen.value = true;
}

const kb = useKBStore();
const define = useChatDefine({ reread: (text) => send(text) });

/** The helper's AI model has been asked and has not answered yet. */
const waitingForAi = computed(() => !!define.activeAgent.value?.busy.value);

watch(
  () => [chat.activeId, chat.active.messages.length, waitingForAi.value],
  async () => {
    await nextTick();
    log.value?.scrollTo({ top: log.value.scrollHeight });
  },
  { immediate: true },
);

/** Scroll back up to definition `id`'s card, to look it over. */
function review(id: string) {
  document
    .querySelector(`[data-define="${id}"]`)
    ?.scrollIntoView({ behavior: "smooth", block: "start" });
}
provide(DEFINE_TERM, (words, sentence) => {
  define.start(words, { sentence });
});

const { say } = useChatReplies({
  onPropose: () => (panel.value = "changes"),
  onDefine: (words) => {
    define.start(words);
    return true;
  },
  drafting: () => {
    const d = define.active.value;
    return d
      ? {
          id: d.id,
          draft: d.draft,
          article: define.articleOf(d),
          all: draftKif(d.draft, kb.uiLanguage),
        }
      : null;
  },
});

/** The definition being written, and its AI helper's state. */
const defining = define.active;
const helper = define.activeAgent;
const statementCount = computed(() =>
  defining.value ? statementsOf(defining.value.draft.more).length : 0,
);
/** The answers the helper's question offers, over the input. */
const offered = computed(() => helper.value?.offered.value ?? []);
const placeholder = computed(() => {
  if (!defining.value) return "Look up a term, tell or ask in KIF or English…";
  if (!helper.value) return `Say something about ${defining.value.draft.name}…`;
  return helper.value.awaiting.value
    ? "Say what to change"
    : "Answer, or say what you mean";
});

async function send(text = input.value) {
  const said = text.trim();
  if (!said || busy.value) return;
  input.value = "";
  // While the helper runs, everything but a command is for it.
  const agent = helper.value;
  if (agent && !said.startsWith("/")) {
    define.ownWords.value = false;
    await agent.send(said);
    return;
  }
  busy.value = true;
  try {
    await say(said);
  } finally {
    busy.value = false;
  }
}

watch(define.ownWords, async (on) => {
  if (!on) return;
  await nextTick();
  inputEl.value?.focus();
});

function onKeydown(e: KeyboardEvent) {
  if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
    e.preventDefault();
    void send();
  }
}

/** Start the input with a slash command. */
function useCommand(name: string) {
  input.value = `/${name} `;
  inputEl.value?.focus();
}
</script>

<template>
  <div class="chat" :class="{ 'panel-open': panel }">
    <div class="chat-main">
      <div class="chat-bar">
        <h2 class="chat-title">{{ chat.active.title }}</h2>
        <button
          class="btn ghost small"
          type="button"
          title="Start a new chat"
          aria-label="Start a new chat"
          @click="chat.newChat()"
        >
          <svg width="14" height="14" viewBox="0 0 24 24" aria-hidden="true">
            <path d="M12 5v14M5 12h14" />
          </svg>
        </button>
        <button
          v-for="o in panelOptions"
          :key="o.value"
          class="btn ghost small"
          :class="{ 'icon-only': iconOnly(o.value) }"
          type="button"
          :aria-pressed="panel === o.value"
          :aria-label="o.count ? `${o.label}, ${o.count}` : o.label"
          :title="o.label"
          @click="togglePanel(o.value)"
        >
          <svg
            v-if="iconOnly(o.value)"
            class="changes-icon"
            width="18"
            height="18"
            viewBox="0 0 24 24"
            aria-hidden="true"
          >
            <path d="M14 3H6v18h12V7zM14 3v4h4M9 12h6M9 16h4" />
          </svg>
          <template v-else>{{ o.label }}</template>
          <span v-if="o.count" class="count-badge">{{ o.count }}</span>
        </button>
      </div>

      <div ref="log" class="log">
        <div class="log-inner">
          <AiStatus v-if="aiConnected" notice />
          <div v-if="!chat.active.messages.length" class="empty">
            <p>
              Look terms up, tell this chat things, and ask what follows from
              them. Try:
            </p>
            <div class="examples">
              <button
                v-for="e in EXAMPLES"
                :key="e"
                class="btn ghost small"
                type="button"
                @click="send(e)"
              >
                {{ e }}
              </button>
            </div>
            <p class="hint">Type /help for every command.</p>
          </div>
          <template v-for="m in chat.active.messages" :key="m.id">
            <div v-if="m.kind === 'user'" class="bubble">{{ m.text }}</div>
            <ChatReply v-else :message="m" />
          </template>
          <div v-if="waitingForAi" class="thinking" role="status">
            <span class="spin" aria-hidden="true"></span>
            <span>Waiting for the AI…</span>
          </div>
        </div>
      </div>

      <div v-if="defining" class="defining-bar">
        <span class="what">
          Defining
          <template v-for="(d, i) in define.stack.value" :key="d.id"
            ><span v-if="i" class="sep"> › </span
            ><button
              type="button"
              class="card-link"
              :title="`Back to the ${d.name} card`"
              @click="review(d.id)"
            >
              {{ d.name }}
            </button></template
          >
          · {{ statementCount }}
          {{ statementCount === 1 ? "statement" : "statements" }}
        </span>
        <button type="button" class="btn small" @click="define.create()">
          Create
        </button>
        <button
          type="button"
          class="btn ghost small"
          @click="define.stop(defining.id)"
        >
          Stop
        </button>
      </div>
      <form class="composer" @submit.prevent="send()">
        <div v-if="offered.length" class="commands answers">
          <button
            v-for="c in offered"
            :key="c"
            class="command answer"
            type="button"
            @click="send(c)"
          >
            {{ c }}
          </button>
          <button
            v-if="!define.ownWords.value"
            class="command answer other"
            type="button"
            @click="define.ownWords.value = true"
          >
            Something else…
          </button>
        </div>
        <div v-else class="commands">
          <button
            v-for="[name] in CHAT_COMMANDS.slice(0, 6)"
            :key="name"
            class="command"
            type="button"
            @click="useCommand(name)"
          >
            /{{ name }}
          </button>
        </div>
        <div class="input-row">
          <textarea
            ref="inputEl"
            v-model="input"
            rows="1"
            aria-label="Message"
            :placeholder="placeholder"
            @keydown="onKeydown"
          />
          <button
            class="btn send"
            type="submit"
            aria-label="Send"
            :disabled="busy || !input.trim()"
          >
            <svg width="18" height="18" viewBox="0 0 24 24" aria-hidden="true">
              <path d="M12 19V5M6 11l6-6 6 6" />
            </svg>
          </button>
        </div>
        <AiStatus v-if="aiConnected" :tokens="aiSession.tokens" />
      </form>
    </div>

    <aside v-if="panel" class="chat-panel">
      <div class="panel-head">
        <SubTabs v-model="panel" :options="panelOptions" />
        <button
          type="button"
          class="close"
          title="Close"
          aria-label="Close"
          @click="panel = null"
        >
          &times;
        </button>
      </div>
      <ChatContext v-if="panel === 'context'" />
      <template v-else>
        <ContributePanel
          :open="panel === 'changes'"
          :current="null"
          :dirty="false"
          @diff="openDiff"
        />
        <WantedTerms @define="(words) => define.start(words)" />
      </template>
    </aside>
    <DiffDialog
      v-model="diffOpen"
      :row="diffRow"
      @keep="(row) => changes.acknowledgeUpstream(row.name, row.origin)"
    />
  </div>
</template>

<style scoped>
.chat {
  position: relative;
  flex: 1 1 auto;
  min-height: 0;
  display: flex;
}
.chat-main {
  flex: 1 1 auto;
  min-width: 0;
  display: flex;
  flex-direction: column;
}
.chat-bar {
  flex: 0 0 auto;
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 8px 12px;
  border-bottom: 1px solid var(--line);
}
.chat-title {
  flex: 1 1 auto;
  min-width: 0;
  margin: 0;
  font-size: 15px;
  font-weight: 600;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.icon-only {
  position: relative;
  padding-inline: 8px;
}
.icon-only .count-badge {
  position: absolute;
  top: -6px;
  right: -6px;
  color: #fff;
  background: var(--accent);
}
.chat-bar svg,
.send svg {
  display: block;
  fill: none;
  stroke: currentColor;
  stroke-width: 2;
  stroke-linecap: round;
  stroke-linejoin: round;
}
.log {
  flex: 1 1 auto;
  min-height: 0;
  overflow-y: auto;
  padding: 16px 12px;
}
.log-inner,
.composer > * {
  max-width: 760px;
  margin: 0 auto;
}
.log-inner {
  display: flex;
  flex-direction: column;
}
.bubble {
  align-self: flex-end;
  max-width: 80%;
  margin-bottom: 12px;
  padding: 8px 14px;
  border-radius: 18px 18px 4px 18px;
  background: var(--accent);
  color: var(--bg);
  white-space: pre-wrap;
  overflow-wrap: anywhere;
}
.thinking {
  display: flex;
  align-items: center;
  gap: 8px;
  margin-bottom: 12px;
  color: var(--muted);
  font-size: 14px;
}
.thinking .spin {
  flex: 0 0 auto;
  width: 15px;
  height: 15px;
  border: 2px solid var(--line);
  border-top-color: var(--accent);
  border-radius: 50%;
  animation: chat-spin 0.8s linear infinite;
}
@keyframes chat-spin {
  to {
    transform: rotate(360deg);
  }
}
.empty {
  margin: auto 0;
  padding: 24px 0;
  text-align: center;
  color: var(--muted);
}
.examples {
  display: flex;
  flex-wrap: wrap;
  justify-content: center;
  gap: 8px;
}
.composer {
  flex: 0 0 auto;
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding: 8px 12px 12px;
  border-top: 1px solid var(--line);
}
.composer > * {
  width: 100%;
}
.defining-bar {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 8px 16px;
  background: color-mix(in srgb, var(--accent) 12%, var(--bg));
  font-size: 14px;
}
.defining-bar .what {
  flex: 1;
  min-width: 0;
  overflow-wrap: anywhere;
}
.card-link {
  padding: 0;
  border: none;
  background: none;
  color: var(--accent);
  font: inherit;
  font-weight: 700;
  text-decoration: underline;
  text-underline-offset: 3px;
  cursor: pointer;
}
.defining-bar .sep {
  color: var(--muted);
}
.answers .answer {
  font-family: inherit;
  font-size: 14px;
  height: 34px;
  padding: 0 14px;
  border-radius: 17px;
}
.answers .other {
  border-style: dashed;
}
.commands {
  display: flex;
  gap: 6px;
  overflow-x: auto;
  scrollbar-width: none;
}
.command {
  flex: 0 0 auto;
  height: 30px;
  padding: 0 10px;
  border: 1px solid var(--line);
  border-radius: 15px;
  background: var(--card);
  color: var(--fg);
  font-family: var(--mono);
  font-size: 12px;
  cursor: pointer;
}
.input-row {
  display: flex;
  align-items: flex-end;
  gap: 8px;
}
.input-row textarea {
  flex: 1 1 auto;
  min-width: 0;
  min-height: 44px;
  max-height: 160px;
  field-sizing: content;
  resize: none;
  padding: 10px 14px;
  border-radius: 22px;
}
.send {
  flex: 0 0 auto;
  width: 44px;
  height: 44px;
  padding: 0;
  border-radius: 22px;
  display: grid;
  place-items: center;
}
.chat-panel {
  flex: 0 0 360px;
  min-height: 0;
  overflow-y: auto;
  padding: 12px;
  border-left: 1px solid var(--line);
  background: var(--bg);
}
.panel-head {
  display: flex;
  align-items: flex-start;
  gap: 8px;
}
.close {
  margin-left: auto;
  font: inherit;
  font-size: 20px;
  line-height: 1;
  background: none;
  border: none;
  color: var(--muted);
  cursor: pointer;
}
.close:hover {
  color: var(--fg);
}
/* Phones: the panel covers the conversation instead of sitting beside it. */
@media (max-width: 760px) {
  .chat-panel {
    position: absolute;
    inset: 0;
    z-index: 5;
    border-left: none;
  }
}
</style>
