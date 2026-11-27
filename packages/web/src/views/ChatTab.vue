<script setup lang="ts">
/**
 * The chat layout's conversation. A message is read as a command (see
 * utils/chat.ts): a term is looked up, a formula or English statement is told
 * to the chat, a question is proved against what it was told. Each reply is a
 * card built from the tabs' own components; the editor, WordNet, Audit and
 * every other tab open over the chat (App.vue's TabDialog), and the Changes
 * panel is the Edit tab's Contribute panel.
 */
import { computed, nextTick, ref, watch } from "vue";
import type { CeltOptions } from "sigmakee/sdk";
import ChatAsk from "../components/chat/ChatAsk.vue";
import ChatTerm from "../components/chat/ChatTerm.vue";
import ChatTold from "../components/chat/ChatTold.vue";
import ContributePanel from "../components/edit/ContributePanel.vue";
import DiffDialog from "../components/edit/DiffDialog.vue";
import SubTabs from "../components/SubTabs.vue";
import { CELT_OPTIONS_KEY } from "../constants";
import { navigate } from "../router";
import { call } from "../services/sigma";
import { useChangesStore, type ChangeRow } from "../stores/changes";
import { useChatStore, type NewMessage } from "../stores/chat";
import { useKBStore } from "../stores/kb";
import {
  CHAT_COMMANDS,
  definitionSite,
  parseChatInput,
  type ChatCommand,
} from "../utils/chat";
import { errMsg } from "../utils/format";

const chat = useChatStore();
const changes = useChangesStore();
const kb = useKBStore();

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
const togglePanel = (p: Panel) => {
  panel.value = panel.value === p ? null : p;
};

const diffOpen = ref(false);
const diffRow = ref<ChangeRow | null>(null);
function openDiff(row: ChangeRow) {
  diffRow.value = row;
  diffOpen.value = true;
}

watch(
  () => [chat.activeId, chat.active.messages.length],
  async () => {
    await nextTick();
    log.value?.scrollTo({ top: log.value.scrollHeight });
  },
  { immediate: true },
);

const note = (text: string, extra: Partial<NewMessage> = {}) =>
  chat.post({ kind: "note", text, ...extra } as NewMessage);

async function send(text = input.value) {
  const said = text.trim();
  if (!said || busy.value) return;
  input.value = "";
  chat.post({ kind: "user", text: said });
  busy.value = true;
  try {
    await answer(parseChatInput(said));
  } catch (e) {
    note(errMsg(e), { error: true });
  } finally {
    busy.value = false;
  }
}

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

async function answer(c: ChatCommand) {
  if ("arg" in c && !c.arg && c.cmd !== "unknown") {
    const takes = CHAT_COMMANDS.find(([name]) => name === c.cmd)?.[1];
    note(`Type /${c.cmd} followed by a ${takes}.`);
    return;
  }
  switch (c.cmd) {
    case "term":
      chat.post({ kind: "term", symbol: c.arg });
      return;
    case "tell":
      await tell(c.arg);
      return;
    case "ask":
      chat.post({ kind: "ask", query: c.arg });
      return;
    case "english":
      await english(c.arg);
      return;
    case "edit":
      await edit(c.arg);
      return;
    case "wordnet":
      void navigate("wordnet", { q: c.arg });
      note(`Opened WordNet for “${c.arg}”.`, {
        open: { tab: "wordnet", query: { q: c.arg }, label: "Open again" },
      });
      return;
    case "audit":
      void navigate("audit");
      note("Opened Audit.", { open: { tab: "audit", label: "Open again" } });
      return;
    case "propose":
      panel.value = "changes";
      note("Your saved changes are in the Changes panel.");
      return;
    case "help":
      note(
        CHAT_COMMANDS.map(
          ([name, takes, does]) =>
            `/${name}${takes ? ` ${takes}` : ""}: ${does}`,
        ).join("\n") +
          "\nWithout a command, a formula is told, a single word is looked up, and anything else is read as English.",
      );
      return;
    case "unknown":
      note(`There is no /${c.arg} command. Type /help for the list.`, {
        error: true,
      });
  }
}

/** Tell `kif` to the chat, unless it does not parse. */
async function tell(kif: string, english?: string) {
  const { assertions } = await call("validateScratch", { assertions: kif });
  const errors = assertions.filter((d) => d.severity === "error");
  if (errors.length) {
    note(`Not told: ${errors.map((d) => d.message).join("; ")}`, {
      error: true,
    });
    return;
  }
  chat.tell(kif);
  chat.post({ kind: "told", kif, english });
}

/** Read English with the Translate tab's translator and options: statements
 *  are told, questions asked, and the readings' side assertions join the
 *  context. */
async function english(text: string) {
  let options: CeltOptions = {};
  try {
    options = JSON.parse(localStorage.getItem(CELT_OPTIONS_KEY) || "{}");
  } catch {
    /* storage unavailable or corrupt: the defaults */
  }
  const { translation } = await call("translateCelt", { text, options });
  if (!translation.available) {
    note(
      translation.error ||
        "Reading English needs the WordNet lexicon, which is not loaded. Type a formula or a /command instead.",
      { error: true },
    );
    return;
  }
  for (const s of translation.sentences) {
    if (!s.kif) {
      note(`Could not read “${s.text}”: ${s.reason}`, { error: true });
      continue;
    }
    for (const d of s.declared)
      if (!chat.active.context.includes(d)) chat.tell(d);
    if (s.kind === "question")
      chat.post({ kind: "ask", query: s.kif, english: s.text });
    else await tell(s.kif, s.text);
  }
}

/** Open the statements defining `term` in the editor. */
async function edit(term: string) {
  const { page } = await call("manpage", { symbol: term });
  const site = page && definitionSite(page.references);
  if (!site) {
    note(`${term} is not defined in a loaded file.`, { error: true });
    return;
  }
  const query = { file: site.file, l: String(site.line) };
  void navigate("edit", query);
  note(
    `Opened ${term}'s definition: ${kb.byFile(site.file)?.name ?? site.file}, line ${site.line}.`,
    { open: { tab: "edit", query, label: "Open again" } },
  );
}
</script>

<template>
  <div class="chat" :class="{ 'panel-open': panel }">
    <div class="chat-main">
      <div class="chat-bar">
        <select v-model="chat.activeId" aria-label="Chat" class="chat-pick">
          <option v-for="c in chat.chats" :key="c.id" :value="c.id">
            {{ c.title }}
          </option>
        </select>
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
          class="btn ghost small"
          type="button"
          title="Delete this chat"
          aria-label="Delete this chat"
          @click="chat.removeActive()"
        >
          <svg width="14" height="14" viewBox="0 0 24 24" aria-hidden="true">
            <path d="M4 7h16M10 11v6M14 11v6M6 7l1 13h10l1-13M9 7V4h6v3" />
          </svg>
        </button>
        <span class="spacer"></span>
        <button
          v-for="o in panelOptions"
          :key="o.value"
          class="btn ghost small"
          type="button"
          :aria-pressed="panel === o.value"
          @click="togglePanel(o.value)"
        >
          {{ o.label }}
          <span v-if="o.count" class="count-badge">{{ o.count }}</span>
        </button>
      </div>

      <div ref="log" class="log">
        <div class="log-inner">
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
            <p
              v-else-if="m.kind === 'note'"
              class="note"
              :class="{ error: m.error }"
            >
              {{ m.text }}
              <a
                v-if="m.open"
                href="#"
                @click.prevent="navigate(m.open.tab, m.open.query)"
                >{{ m.open.label }}</a
              >
            </p>
            <ChatTerm v-else-if="m.kind === 'term'" :symbol="m.symbol" />
            <ChatTold v-else-if="m.kind === 'told'" :message="m" />
            <ChatAsk v-else :message="m" />
          </template>
        </div>
      </div>

      <form class="composer" @submit.prevent="send()">
        <div class="commands">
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
            placeholder="Look up a term, tell or ask in KIF or English…"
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
      <template v-if="panel === 'context'">
        <p class="hint">
          What this chat was told. Every question asked in it is proved from
          these and the knowledge base.
        </p>
        <ul v-if="chat.active.context.length" class="context">
          <li v-for="(kif, i) in chat.active.context" :key="i">
            <code>{{ kif }}</code>
            <button
              type="button"
              class="close"
              :aria-label="`Take back ${kif}`"
              title="Take it back"
              @click="chat.untell(kif)"
            >
              &times;
            </button>
          </li>
        </ul>
        <button
          v-if="chat.active.context.length"
          class="btn ghost small"
          type="button"
          @click="chat.clearContext()"
        >
          Clear
        </button>
      </template>
      <ContributePanel
        v-else
        :open="panel === 'changes'"
        :current="null"
        :dirty="false"
        @diff="openDiff"
      />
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
.chat-pick {
  flex: 0 1 260px;
  min-width: 0;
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
.spacer {
  flex: 1 1 auto;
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
.note {
  margin: 0 0 12px;
  font-size: 14px;
  color: var(--muted);
  white-space: pre-line;
}
.note.error {
  color: var(--bad);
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
.context {
  list-style: none;
  margin: 0 0 12px;
  padding: 0;
  display: flex;
  flex-direction: column;
  gap: 6px;
}
.context li {
  display: flex;
  align-items: flex-start;
  gap: 8px;
  padding: 6px 8px 6px 10px;
  border: 1px solid var(--line);
  border-radius: 8px;
  background: var(--card);
}
.context code {
  flex: 1 1 auto;
  min-width: 0;
  white-space: pre-wrap;
  overflow-wrap: anywhere;
  font-size: 12px;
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
