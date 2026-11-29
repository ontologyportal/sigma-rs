<script setup lang="ts">
/** Settings for the AI features' model: the site's (with GitHub sign-in),
 *  or the user's own OpenAI-compatible endpoint, key and model, tested in
 *  place. */
import { computed, reactive, ref, watch } from "vue";
import { readModelOutput } from "../../functions/_utils/explain";
import {
  OWN_MODEL_PRESETS,
  ownChat,
  ownModel,
  ownModelIds,
  setOwnModel,
  type OwnModel,
} from "../api/ownModel";
import { errMsg } from "../utils/format";

const draft = reactive<OwnModel>(
  ownModel.value
    ? { ...ownModel.value }
    : {
        api: OWN_MODEL_PRESETS[0].api,
        baseUrl: OWN_MODEL_PRESETS[0].baseUrl,
        key: "",
        model: "",
      },
);
const own = ref(!!ownModel.value);

const complete = computed(() => !!(draft.baseUrl.trim() && draft.model.trim()));
// Applied as typed, once there is enough to call.
watch(
  [own, () => ({ ...draft })],
  () =>
    setOwnModel(
      own.value && complete.value
        ? {
            api: draft.api,
            baseUrl: draft.baseUrl.trim(),
            key: draft.key.trim(),
            model: draft.model.trim(),
          }
        : null,
    ),
  { deep: true },
);

/** The endpoint's models, for the model field's suggestions. */
const models = ref<string[]>([]);

/** The preset's label, or "" for another OpenAI-compatible endpoint. */
const preset = computed({
  get: () =>
    OWN_MODEL_PRESETS.find(
      (p) => p.api === draft.api && p.baseUrl === draft.baseUrl.trim(),
    )?.label ?? "",
  set: (label: string) => {
    const p = OWN_MODEL_PRESETS.find((p) => p.label === label);
    if (p && p.api !== draft.api) {
      draft.model = "";
      models.value = [];
    }
    draft.api = p?.api ?? "openai";
    if (p) draft.baseUrl = p.baseUrl;
  },
});
const host = computed(() => {
  try {
    return new URL(draft.baseUrl.trim()).host;
  } catch {
    return "";
  }
});

let listSeq = 0;
async function listModels() {
  const seq = ++listSeq;
  if (!host.value) return;
  try {
    const ids = await ownModelIds({ ...draft });
    if (seq === listSeq) models.value = ids;
  } catch {
    if (seq === listSeq) models.value = [];
  }
}

const testing = ref(false);
const result = ref<{ ok: boolean; text: string } | null>(null);
async function test() {
  if (!complete.value) return;
  testing.value = true;
  result.value = null;
  const t0 = performance.now();
  try {
    const { text } = readModelOutput(
      await ownChat(
        { ...draft },
        { messages: [{ role: "user", content: "Reply with the word OK." }] },
      ),
    );
    const secs = ((performance.now() - t0) / 1000).toFixed(1);
    result.value = text
      ? { ok: true, text: `Replied “${text.slice(0, 60)}” in ${secs} s.` }
      : { ok: false, text: "It answered, but with no text." };
  } catch (e) {
    result.value = { ok: false, text: errMsg(e) };
  } finally {
    testing.value = false;
  }
}
</script>

<template>
  <div class="own-model">
    <div class="choice" role="radiogroup" aria-label="Which model">
      <label>
        <input v-model="own" type="radio" :value="false" />
        This site's, with GitHub sign-in
      </label>
      <label>
        <input v-model="own" type="radio" :value="true" />
        My own, with my key
      </label>
    </div>
    <template v-if="own">
      <label class="field">
        <span>Provider</span>
        <select v-model="preset">
          <option
            v-for="p in OWN_MODEL_PRESETS"
            :key="p.label"
            :value="p.label"
          >
            {{ p.label }}
          </option>
          <option value="">Other (OpenAI-compatible)</option>
        </select>
      </label>
      <label class="field">
        <span>Address</span>
        <input
          v-model="draft.baseUrl"
          type="url"
          spellcheck="false"
          placeholder="https://api.example.com/v1"
          @change="listModels"
        />
      </label>
      <label class="field">
        <span>Key</span>
        <input
          v-model="draft.key"
          type="password"
          autocomplete="off"
          spellcheck="false"
          placeholder="none for a local server"
          @change="listModels"
        />
      </label>
      <label class="field">
        <span>Model</span>
        <input
          v-model="draft.model"
          type="text"
          list="own-model-ids"
          spellcheck="false"
          :placeholder="
            draft.api === 'anthropic' ? 'claude-opus-5-5' : 'gpt-5-mini'
          "
          @focus="listModels"
        />
        <datalist id="own-model-ids">
          <option v-for="m in models" :key="m" :value="m" />
        </datalist>
      </label>
      <div class="test">
        <button
          class="btn ghost"
          type="button"
          :disabled="!complete || testing"
          @click="test"
        >
          {{ testing ? "Testing…" : "Test" }}
        </button>
        <span v-if="result" class="hint" :class="{ bad: !result.ok }">{{
          result.text
        }}</span>
      </div>
      <p class="hint">
        Define with AI and Explain with AI will use this model, with no sign-in
        or daily limit; your provider bills you. Define needs a model that can
        call tools. The key is kept in this browser and sent only to
        {{ host || "that address" }}.
      </p>
    </template>
  </div>
</template>

<style scoped>
.own-model {
  display: flex;
  flex-direction: column;
  gap: 8px;
  font-size: 13px;
}
.choice {
  display: flex;
  flex-direction: column;
  gap: 4px;
}
.choice label {
  display: flex;
  align-items: center;
  gap: 6px;
}
.field {
  display: grid;
  grid-template-columns: 68px minmax(0, 1fr);
  align-items: center;
  gap: 8px;
}
.field input,
.field select {
  min-width: 0;
}
.test {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px;
}
.hint {
  margin: 0;
  font-size: 12px;
  overflow-wrap: anywhere;
}
.bad {
  color: var(--bad);
}
</style>
