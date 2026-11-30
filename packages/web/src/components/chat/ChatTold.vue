<script setup lang="ts">
/** A chat's told formula: in the chat's context, from where it can be taken
 *  back, or written into a KB file -- by default after the statements about
 *  the term it is about -- as an ordinary saved change, which the Changes
 *  panel can propose upstream. */
import { computed, ref } from "vue";
import BusyButton from "../BusyButton.vue";
import Card from "../Card.vue";
import { navigate } from "../../router";
import { call } from "../../services/sigma";
import { useChatStore, type ChatMessage } from "../../stores/chat";
import { useKBStore } from "../../stores/kb";
import {
  definitionSite,
  insertLine,
  removeLine,
  symbolsOf,
} from "../../utils/chat";
import { errMsg } from "../../utils/format";

const props = defineProps<{
  message: Extract<ChatMessage, { kind: "told" }>;
}>();

const chat = useChatStore();
const kb = useKBStore();

const inContext = computed(() =>
  chat.active.context.includes(props.message.kif),
);
const addedName = computed(() => {
  const added = props.message.added;
  return added ? (kb.byFile(added.file)?.name ?? added.file) : "";
});

/** The add-to-KB form: open, its file, and the line to write after (null
 *  for the end of the file). */
const adding = ref(false);
const file = ref("");
const site = ref<{ file: string; line: number } | null>(null);
const busy = ref(false);
const error = ref("");

/** Open the form on the file defining the formula's first known term. */
async function openForm() {
  adding.value = true;
  error.value = "";
  for (const symbol of symbolsOf(props.message.kif)) {
    const { page } = await call("manpage", { symbol });
    const found = page && definitionSite(page.references);
    if (found && kb.byFile(found.file)) {
      site.value = found;
      file.value = found.file;
      return;
    }
  }
}

/** Save `text` as the constituent `file`'s new content. */
async function save(fileName: string, text: (old: string) => string | null) {
  const c = kb.byFile(fileName);
  if (!c) throw new Error(`${fileName} is no longer loaded`);
  const next = text(c.text);
  if (next === null) return false;
  await kb.updateConstituentText(c.name, next, c.origin);
  return true;
}

async function add() {
  const { kif } = props.message;
  const target = file.value;
  const after =
    site.value?.file === target
      ? site.value.line
      : (kb.byFile(target)?.text.split("\n").length ?? 0);
  busy.value = true;
  error.value = "";
  try {
    await save(target, (old) => insertLine(old, after, kif));
    chat.untell(kif);
    chat.update(props.message.id, { added: { file: target, line: after + 1 } });
    adding.value = false;
  } catch (e) {
    error.value = errMsg(e);
  } finally {
    busy.value = false;
  }
}

async function takeOut() {
  const { kif, added } = props.message;
  if (!added) return;
  busy.value = true;
  error.value = "";
  try {
    if (!(await save(added.file, (old) => removeLine(old, added.line, kif))))
      error.value = `It is no longer in ${addedName.value}.`;
    chat.update(props.message.id, { added: undefined });
    chat.tell(kif);
  } catch (e) {
    error.value = errMsg(e);
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <Card title="Tell">
    <code class="kif">{{ message.kif }}</code>
    <p v-if="message.english" class="hint from">From “{{ message.english }}”</p>
    <div class="row">
      <template v-if="message.added">
        <span class="ok-text"
          >Added to {{ addedName }}, line {{ message.added.line }}.</span
        >
        <a
          href="#"
          @click.prevent="
            navigate('edit', {
              file: message.added.file,
              l: message.added.line,
            })
          "
          >Open in the editor</a
        >
        <BusyButton
          ghost
          class="small"
          :busy="busy"
          label="Take it out"
          busy-label="Saving…"
          @click="takeOut"
        />
      </template>
      <template v-else>
        <span v-if="inContext" class="ok-text">In this chat's context.</span>
        <span v-else class="hint">Taken back.</span>
        <button
          class="btn ghost small"
          type="button"
          @click="inContext ? chat.untell(message.kif) : chat.tell(message.kif)"
        >
          {{ inContext ? "Undo" : "Tell again" }}
        </button>
        <button
          v-if="!adding"
          class="btn ghost small"
          type="button"
          title="Write it into a knowledge base file, as a change you can propose"
          @click="openForm"
        >
          Add to the KB…
        </button>
      </template>
    </div>
    <div v-if="adding && !message.added" class="row">
      <label :for="`kb-file-${message.id}`">Add to</label>
      <select :id="`kb-file-${message.id}`" v-model="file">
        <option value="" disabled>Choose a file…</option>
        <option v-for="c in kb.constituents" :key="c.file" :value="c.file">
          {{ c.name
          }}{{
            site?.file === c.file ? `, after line ${site.line}` : ", at the end"
          }}
        </option>
      </select>
      <BusyButton
        :busy="busy"
        label="Add"
        busy-label="Saving…"
        :disabled="!file"
        @click="add"
      />
      <button class="btn ghost small" type="button" @click="adding = false">
        Cancel
      </button>
    </div>
    <p v-if="error" class="error-text">{{ error }}</p>
  </Card>
</template>

<style scoped>
.kif {
  display: block;
  white-space: pre-wrap;
  word-break: break-word;
}
.from {
  margin: 6px 0 0;
}
.row {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px 12px;
  margin-top: 10px;
  font-size: 13px;
}
.row select {
  flex: 1 1 200px;
  min-width: 0;
}
.ok-text {
  color: var(--ok);
}
.error-text {
  color: var(--bad);
  margin: 8px 0 0;
}
</style>
