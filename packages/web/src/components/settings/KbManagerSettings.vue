<script setup lang="ts">
/** config.xml's preferences that no other setting shows: the SDK's option
 *  table (`KBManager::options`), which the `sumo` command shares. A change
 *  is written to config.xml at once; the external provers' paths apply
 *  from the next proof. */
import { computed, onMounted, reactive, ref } from "vue";
import {
  pickPath,
  projectOptions,
  setProjectOptions,
  type ProjectOption,
  type ProjectOptions,
} from "../../services/project";
import { useProjectStore } from "../../stores/project";
import { errMsg } from "../../utils/format";

const project = useProjectStore();

const shown = ref<ProjectOptions | null>(null);
const loadError = ref("");
/** Each option's last failed change, by field. */
const errors = reactive<Record<string, string>>({});
const busy = reactive<Record<string, boolean>>({});

onMounted(async () => {
  try {
    shown.value = await projectOptions();
  } catch (e) {
    loadError.value = errMsg(e);
  }
});

async function set(option: ProjectOption, value: unknown) {
  busy[option.field] = true;
  delete errors[option.field];
  try {
    shown.value = await setProjectOptions({ [option.field]: value });
  } catch (e) {
    errors[option.field] = errMsg(e);
  } finally {
    busy[option.field] = false;
  }
}

const sections = computed(() => {
  const options = (shown.value?.options ?? []).filter((o) => o.kind !== "json");
  return [
    {
      title: "Used by this app",
      note: "Ask/Tell runs Vampire and E from these paths, from the next proof on.",
      options: options.filter((o) => o.app),
    },
    {
      title: "Used by the sumo command",
      note: "The app does not read these. The command's flags and environment variables override them.",
      options: options.filter((o) => !o.app),
    },
  ];
});

/** A preference moved the KB's folder: the KB loads from there on restart. */
const kbMoved = computed(
  () =>
    !!shown.value &&
    !!project.info &&
    shown.value.info.kbDir !== project.info.kbDir,
);

const restart = () => location.reload();

const WORDS: Record<string, string> = {
  kb: "KB",
  kif: "KIF",
  tptp: "TPTP",
  leo: "LEO",
  eprover: "E prover",
};

function label(o: ProjectOption): string {
  const text = o.name
    .split("-")
    .map((w) => WORDS[w] ?? w)
    .join(" ");
  return text[0].toUpperCase() + text.slice(1);
}

/** Where else the `sumo` command takes the option from. */
function origin(o: ProjectOption): string {
  const from = [
    o.flag ? `sumo --${o.name}` : "config.xml only",
    o.env && `$${o.env}`,
  ];
  return from.filter(Boolean).join(", ");
}

const id = (o: ProjectOption) => `kbm-${o.field}`;

function text(o: ProjectOption): string {
  if (Array.isArray(o.value)) return o.value.join(" ");
  return o.value == null ? "" : String(o.value);
}

function onText(o: ProjectOption, e: Event) {
  const raw = (e.target as HTMLInputElement).value;
  if (o.kind === "list") return set(o, raw.split(/[\s,]+/).filter(Boolean));
  if (o.kind !== "int" && o.kind !== "float") return set(o, raw);
  const n = raw.trim() ? Number(raw) : NaN;
  if (Number.isFinite(n)) return set(o, n);
  errors[o.field] = "Enter a number.";
}

function onChoice(o: ProjectOption, e: Event) {
  const v = (e.target as HTMLSelectElement).value;
  set(o, v === "" ? null : v === "true");
}

async function choose(o: ProjectOption) {
  if (!o.pick) return;
  try {
    const picked = await pickPath(o.pick, o.found ?? (text(o) || null));
    if (picked) await set(o, picked);
  } catch (e) {
    errors[o.field] = errMsg(e);
  }
}
</script>

<template>
  <section class="kb-manager" aria-label="KB Manager">
    <p v-if="loadError" class="hint bad">{{ loadError }}</p>
    <template v-else-if="shown">
      <p class="hint lead">
        The preferences in <code>{{ shown.info.config }}</code
        >, which the <code>sumo</code> command reads too. Language is under
        General, the prover's options are with Ask/Tell, and the KB is under
        Project.
      </p>
      <div v-if="kbMoved" class="moved" role="status">
        <span
          >The KB's folder is now <code>{{ shown.info.kbDir }}</code
          >. Restart to load the KB from there.</span
        >
        <button class="btn ghost small" type="button" @click="restart">
          Restart
        </button>
      </div>
      <section
        v-for="s in sections"
        :key="s.title"
        class="group"
        :aria-label="s.title"
      >
        <h4>{{ s.title }}</h4>
        <p class="hint">{{ s.note }}</p>
        <div v-for="o in s.options" :key="o.field" class="option">
          <label :for="id(o)" :title="origin(o)">{{ label(o) }}</label>
          <div class="control">
            <input
              v-if="o.kind === 'bool' && !o.nullable"
              :id="id(o)"
              type="checkbox"
              :checked="o.value === true"
              :disabled="busy[o.field]"
              @change="set(o, ($event.target as HTMLInputElement).checked)"
            />
            <select
              v-else-if="o.kind === 'bool'"
              :id="id(o)"
              :value="o.value === null ? '' : String(o.value)"
              :disabled="busy[o.field]"
              @change="onChoice(o, $event)"
            >
              <option value="">Default</option>
              <option value="true">On</option>
              <option value="false">Off</option>
            </select>
            <input
              v-else
              :id="id(o)"
              :type="o.kind === 'int' || o.kind === 'float' ? 'number' : 'text'"
              :step="o.kind === 'float' ? 'any' : undefined"
              :min="o.kind === 'int' ? 0 : undefined"
              :value="text(o)"
              :placeholder="o.kind === 'list' ? 'none' : undefined"
              :disabled="busy[o.field]"
              spellcheck="false"
              autocomplete="off"
              @change="onText(o, $event)"
            />
            <button
              v-if="o.pick"
              class="btn ghost"
              type="button"
              :disabled="busy[o.field]"
              :title="o.pick === 'folder' ? 'Choose a folder' : 'Choose a file'"
              @click="choose(o)"
            >
              Choose…
            </button>
          </div>
          <p class="hint note">{{ o.help }}</p>
          <p v-if="o.found" class="hint note found">
            Found: <code>{{ o.found }}</code>
          </p>
          <p v-if="o.problem" class="hint note bad">{{ o.problem }}</p>
          <p v-if="errors[o.field]" class="hint note bad" role="alert">
            {{ errors[o.field] }}
          </p>
        </div>
      </section>
    </template>
  </section>
</template>

<style scoped>
.lead {
  margin: 0 0 14px;
  overflow-wrap: anywhere;
}
.moved {
  display: flex;
  align-items: center;
  gap: 10px;
  margin: 0 0 14px;
  padding: 8px 12px;
  border: 1px solid var(--warn);
  border-radius: 8px;
  font-size: 13px;
  overflow-wrap: anywhere;
}
.moved span {
  flex: 1;
  min-width: 0;
}
.group + .group {
  margin-top: 22px;
}
h4 {
  margin: 0 0 2px;
  font-size: 13px;
}
.group > .hint {
  margin: 0 0 12px;
  font-size: 12px;
}
.option {
  display: grid;
  grid-template-columns: minmax(110px, 28%) minmax(0, 1fr);
  column-gap: 12px;
  align-items: center;
  margin-bottom: 14px;
}
.option > label {
  margin: 0;
  font-size: 13px;
  color: var(--fg);
}
.control {
  display: flex;
  align-items: center;
  gap: 6px;
  min-width: 0;
}
.control input[type="text"],
.control input[type="number"],
.control select {
  flex: 1 1 auto;
  min-width: 0;
}
.control input[type="text"] {
  font-family: var(--mono);
  font-size: 13px;
}
.control .btn {
  flex: 0 0 auto;
}
.note {
  grid-column: 2;
  margin: 3px 0 0;
  font-size: 12px;
  overflow-wrap: anywhere;
}
.found {
  color: var(--ok);
}
@media (max-width: 560px) {
  .option {
    grid-template-columns: minmax(0, 1fr);
  }
  .option > label {
    margin-bottom: 4px;
  }
  .note {
    grid-column: 1;
  }
}
</style>
