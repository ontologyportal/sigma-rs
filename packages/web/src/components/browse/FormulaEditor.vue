<script setup lang="ts">
/** A statement edited in place: given `line`, the formula starting there in
 *  `file`, rewritten or deleted; else a new statement added to a file, after
 *  `after` by default. Written in SUO-KIF, or in English put through the
 *  translator; checked before it is saved, as an ordinary saved change the
 *  Contribute panel can propose. */
import { computed, ref } from "vue";
import BusyButton from "../BusyButton.vue";
import { readEnglish } from "../../composables/useChatReplies";
import { call } from "../../services/sigma";
import { useKBStore } from "../../stores/kb";
import { useShellStore, type PediaLanguage } from "../../stores/shell";
import { formulaSpan, insertLine, replaceSpan } from "../../utils/chat";
import { errMsg } from "../../utils/format";

const props = defineProps<{
  /** The constituent's engine file name (`Constituent.file`). */
  file: string;
  /** The 1-based line the edited formula starts on; absent to add one. */
  line?: number | null;
  /** Adding: the line to write after in `file`; absent for its end. */
  after?: number | null;
}>();
const emit = defineEmits<{ done: []; cancel: [] }>();

const kb = useKBStore();
const shell = useShellStore();

const editing = props.line != null;
const target = ref(props.file);
const original = (() => {
  const text = kb.byFile(props.file)?.text ?? "";
  const span = editing ? formulaSpan(text, props.line!) : null;
  return span ? text.slice(span.start, span.end) : "";
})();

const LANGUAGES: { value: PediaLanguage; label: string }[] = [
  { value: "english", label: "English" },
  { value: "kif", label: "SUO-KIF" },
];
const language = ref<PediaLanguage>(editing ? "kif" : shell.pediaLanguage);
const english = ref("");
const kif = ref(original);
const busy = ref(false);
const error = ref("");
const deleting = ref(false);

const lost = computed(() => editing && !original);

async function translate() {
  error.value = "";
  busy.value = true;
  try {
    const t = await readEnglish(english.value);
    if (!t.available)
      throw new Error(t.error || "The translator is not loaded.");
    const refused = t.sentences.find((s) => !s.kif);
    if (refused)
      throw new Error(`Could not read “${refused.text}”: ${refused.reason}`);
    kif.value = t.sentences.map((s) => s.kif).join("\n");
  } catch (e) {
    error.value = errMsg(e);
  } finally {
    busy.value = false;
  }
}

/** Write `text` in place of the edited formula, or as the new statement. */
async function save(text: string) {
  error.value = "";
  busy.value = true;
  try {
    if (text) {
      const { assertions } = await call("validateScratch", {
        assertions: text,
      });
      const errors = assertions.filter((d) => d.severity === "error");
      if (errors.length)
        throw new Error(errors.map((d) => d.message).join("; "));
    }
    const c = kb.byFile(target.value);
    if (!c) throw new Error(`${target.value} is no longer loaded.`);
    let next: string;
    if (editing) {
      const span = formulaSpan(c.text, props.line!);
      if (!span || c.text.slice(span.start, span.end) !== original)
        throw new Error("The file changed since; reopen the page to edit it.");
      next = replaceSpan(c.text, span, text);
    } else {
      const after =
        target.value === props.file && props.after != null
          ? props.after
          : c.text.split("\n").length;
      next = insertLine(c.text, after, text);
    }
    await kb.updateConstituentText(c.name, next, c.origin);
    emit("done");
  } catch (e) {
    error.value = errMsg(e);
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <div class="formula-editor">
    <div class="head">
      <strong>{{ editing ? "Edit statement" : "Add a statement" }}</strong>
      <div class="seg" role="radiogroup" aria-label="Write in">
        <button
          v-for="l in LANGUAGES"
          :key="l.value"
          type="button"
          role="radio"
          :aria-checked="language === l.value"
          @click="language = l.value"
        >
          {{ l.label }}
        </button>
      </div>
    </div>
    <p v-if="lost" class="hint">
      This statement could not be found in its file. Open the file in the editor
      to change it.
    </p>
    <template v-else>
      <div v-if="language === 'english'" class="row">
        <input
          v-model="english"
          type="text"
          aria-label="Statement in English"
          placeholder="e.g. Every domestic dog has a tail."
          @keydown.enter.prevent="translate"
        />
        <button
          class="btn ghost small"
          type="button"
          :disabled="busy || !english.trim()"
          @click="translate"
        >
          Translate
        </button>
      </div>
      <textarea
        v-model="kif"
        class="kif"
        rows="2"
        aria-label="Statement in SUO-KIF"
        :placeholder="
          language === 'english'
            ? 'The translation appears here, to check or adjust'
            : '(subclass ToyDog DomesticDog)'
        "
      />
      <div class="row">
        <template v-if="editing">
          <span class="hint"
            >{{ kb.byFile(file)?.name ?? file }}, line {{ line }}</span
          >
        </template>
        <template v-else>
          <label :for="`add-file-${file}`" class="hint">Add to</label>
          <select :id="`add-file-${file}`" v-model="target">
            <option v-for="c in kb.constituents" :key="c.file" :value="c.file">
              {{ c.name
              }}{{
                c.file === file && after != null
                  ? `, after line ${after}`
                  : ", at the end"
              }}
            </option>
          </select>
        </template>
        <span class="spacer"></span>
        <button
          v-if="editing"
          class="btn ghost small danger"
          type="button"
          :disabled="busy"
          @click="deleting ? save('') : (deleting = true)"
        >
          {{ deleting ? "Really delete" : "Delete" }}
        </button>
        <button
          class="btn ghost small"
          type="button"
          :disabled="busy"
          @click="emit('cancel')"
        >
          Cancel
        </button>
        <BusyButton
          :busy="busy"
          :label="editing ? 'Save' : 'Add'"
          busy-label="Saving…"
          :disabled="!kif.trim() || kif.trim() === original"
          @click="save(kif.trim())"
        />
      </div>
    </template>
    <p v-if="error" class="error-text">{{ error }}</p>
  </div>
</template>

<style scoped>
.formula-editor {
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding: 10px 12px;
  border: 1px solid var(--accent);
  border-radius: 10px;
  background: var(--bg);
}
.head {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  font-size: 13px;
}
.seg button {
  padding: 3px 10px;
  font-size: 12px;
}
.row {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px;
  font-size: 13px;
}
.row input {
  flex: 1 1 240px;
  min-width: 0;
}
.row select {
  flex: 0 1 320px;
  min-width: 0;
}
.kif {
  box-sizing: border-box;
  width: 100%;
  min-height: 60px;
  field-sizing: content;
  font-family: var(--mono);
  font-size: 13px;
  resize: vertical;
}
.spacer {
  flex: 1 1 auto;
}
.danger {
  color: var(--bad);
}
.error-text {
  margin: 0;
  color: var(--bad);
  font-size: 13px;
}
</style>
