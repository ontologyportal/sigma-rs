<script setup lang="ts">
/** The chat layout's chats, for the app bar's side sheet: a New chat row,
 *  then every chat, newest first, the open one marked, renamable and
 *  deletable. */
import { nextTick, ref } from "vue";
import { useChatStore } from "../../stores/chat";

const emit = defineEmits<{
  /** A chat was opened or started. */
  pick: [];
}>();

const chat = useChatStore();

const renaming = ref(false);
const draft = ref("");
/** The rename field (a ref in a v-for: at most one element). */
const field = ref<HTMLInputElement[]>([]);

async function startRename() {
  draft.value = chat.active.title;
  renaming.value = true;
  await nextTick();
  field.value[0]?.select();
}

function endRename(save: boolean) {
  if (!renaming.value) return;
  renaming.value = false;
  if (save) chat.rename(draft.value);
}

function open(id: string) {
  chat.activeId = id;
  emit("pick");
}

function start() {
  chat.newChat();
  emit("pick");
}
</script>

<template>
  <section class="chat-list" aria-label="Chats">
    <button type="button" class="row" @click="start">
      <svg viewBox="0 0 24 24" aria-hidden="true">
        <path d="M12 20h9M16.5 3.5a2.12 2.12 0 0 1 3 3L7 19l-4 1 1-4z" />
      </svg>
      New chat
    </button>
    <h2>Chats</h2>
    <ul>
      <li v-for="c in chat.chats" :key="c.id">
        <input
          v-if="renaming && c.id === chat.activeId"
          ref="field"
          v-model="draft"
          class="row rename"
          aria-label="Chat name"
          maxlength="60"
          @keydown.enter.prevent="endRename(true)"
          @keydown.esc.prevent="endRename(false)"
          @blur="endRename(true)"
        />
        <template v-else>
          <button
            type="button"
            class="row"
            :aria-current="c.id === chat.activeId ? 'page' : undefined"
            @click="open(c.id)"
          >
            <span class="title">{{ c.title }}</span>
          </button>
          <span v-if="c.id === chat.activeId" class="actions">
            <button
              type="button"
              title="Rename this chat"
              :aria-label="`Rename ${c.title}`"
              @click="startRename"
            >
              <svg viewBox="0 0 24 24" aria-hidden="true">
                <path
                  d="M21.17 6.81a1 1 0 0 0-3.99-3.99L3.84 16.17a2 2 0 0 0-.5.83l-1.32 4.35a.5.5 0 0 0 .62.62l4.35-1.32a2 2 0 0 0 .83-.5z"
                />
              </svg>
            </button>
            <button
              type="button"
              class="delete"
              title="Delete this chat"
              :aria-label="`Delete ${c.title}`"
              @click="chat.removeActive()"
            >
              <svg viewBox="0 0 24 24" aria-hidden="true">
                <path d="M4 7h16M10 11v6M14 11v6M6 7l1 13h10l1-13M9 7V4h6v3" />
              </svg>
            </button>
          </span>
        </template>
      </li>
    </ul>
  </section>
</template>

<style scoped>
.chat-list {
  display: flex;
  flex-direction: column;
  gap: 2px;
}
h2 {
  margin: 10px 14px 2px;
  font-size: 11px;
  font-weight: 600;
  text-transform: uppercase;
  letter-spacing: 0.08em;
  color: var(--muted);
}
ul {
  list-style: none;
  margin: 0;
  padding: 0;
  display: flex;
  flex-direction: column;
  gap: 2px;
}
li {
  position: relative;
}
.row {
  font: inherit;
  font-size: 15px;
  font-weight: 500;
  display: flex;
  align-items: center;
  gap: 14px;
  width: 100%;
  min-height: 42px;
  padding: 0 14px;
  border: none;
  border-radius: 12px;
  background: none;
  color: var(--fg);
  text-align: left;
  cursor: pointer;
  transition: background-color 0.15s;
}
.row:hover {
  background: color-mix(in srgb, var(--fg) 5%, transparent);
}
.row[aria-current="page"] {
  padding-right: 84px;
  background: color-mix(in srgb, var(--accent) 12%, transparent);
  color: var(--accent);
  font-weight: 600;
}
.title {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
svg {
  flex: 0 0 auto;
  width: 20px;
  height: 20px;
  fill: none;
  stroke: currentColor;
  stroke-width: 1.75;
  stroke-linecap: round;
  stroke-linejoin: round;
}
.row svg {
  color: var(--muted);
}
.rename {
  box-sizing: border-box;
  border: 1px solid var(--accent);
  background: var(--bg);
  cursor: text;
}
.actions {
  position: absolute;
  top: 50%;
  right: 4px;
  transform: translateY(-50%);
  display: flex;
}
.actions button {
  display: grid;
  place-items: center;
  width: 36px;
  height: 36px;
  padding: 0;
  border: none;
  border-radius: 10px;
  background: none;
  color: var(--muted);
  cursor: pointer;
}
.actions button:hover {
  color: var(--fg);
  background: color-mix(in srgb, var(--fg) 6%, transparent);
}
.actions .delete:hover {
  color: var(--bad);
}
.actions svg {
  width: 18px;
  height: 18px;
}
</style>
