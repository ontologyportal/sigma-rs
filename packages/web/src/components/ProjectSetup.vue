<script setup lang="ts">
/** The desktop app's first run: which config.xml the KB comes from, and
 *  the folder its files are in. Starts from the config.xml the `sumo`
 *  command finds; the user may pick another, move its KB folder (written
 *  into config.xml on Continue) or, with no config.xml, pick the KB folder
 *  to make one -- or use SUMO from GitHub with no project. Emits `done`
 *  once the choice is made. */
import { computed, onMounted, ref } from "vue";
import { SUMO } from "../constants";
import {
  chooseNoProject,
  chooseProject,
  inspectProject,
  pickPath,
  type ProjectCandidate,
} from "../services/project";
import { errMsg } from "../utils/format";

const emit = defineEmits<{ done: [] }>();

/** How many missing files are named before "and N more". */
const MISSING_SHOWN = 5;

const candidate = ref<ProjectCandidate | null>(null);
/** The config.xml the user picked; until then, the one `sumo` finds. */
const config = ref<string | null>(null);
/** The KB folder the user picked; until then, config.xml's. */
const kbDir = ref<string | null>(null);
const busy = ref(false);
const error = ref("");

async function run(step: () => Promise<void>) {
  busy.value = true;
  error.value = "";
  try {
    await step();
  } catch (e) {
    error.value = errMsg(e);
  } finally {
    busy.value = false;
  }
}

const inspect = () =>
  run(async () => {
    candidate.value = await inspectProject({
      config: config.value ?? undefined,
      kbDir: kbDir.value ?? undefined,
    });
  });

const browseConfig = () =>
  run(async () => {
    const picked = await pickPath("config", candidate.value?.config);
    if (!picked) return;
    config.value = picked;
    kbDir.value = null;
    candidate.value = await inspectProject({ config: picked });
  });

const browseKbDir = () =>
  run(async () => {
    const c = candidate.value;
    const picked = await pickPath("folder", c?.kbDir ?? c?.config);
    if (!picked) return;
    kbDir.value = picked;
    candidate.value = await inspectProject({
      config: c?.config,
      kbDir: picked,
    });
  });

const useProject = () =>
  run(async () => {
    await chooseProject({
      config: candidate.value?.config,
      kbDir: kbDir.value ?? undefined,
    });
    emit("done");
  });

const useSumo = () =>
  run(async () => {
    await chooseNoProject();
    emit("done");
  });

const found = computed(() => {
  const c = candidate.value;
  return c ? c.files.length - c.missing.length : 0;
});

const canContinue = computed(() => !busy.value && found.value > 0);

/** What the chosen config.xml is, or what Continue will do about it. */
const configNote = computed(() => {
  const c = candidate.value;
  if (!c) return "";
  if (c.exists)
    return c.kb
      ? config.value
        ? ""
        : "Found where the sumo command looks."
      : "It names no KB (its sumokbname matches none of its <kb> entries).";
  if (config.value) return "This file does not exist.";
  return kbDir.value
    ? "None yet: Continue makes it here, listing the KB folder's .kif files."
    : "None found where the sumo command looks ($SIGMA_HOME/KBs, then ~/.sigmakee/KBs). Choose one, or choose your KB's folder to make one.";
});

/** How many of the KB's files the folder holds. */
const folderNote = computed(() => {
  const c = candidate.value;
  if (!c?.kbDir) return "";
  if (!c.kbDirExists) return "This folder does not exist.";
  if (!c.files.length)
    return c.exists
      ? `The KB ${c.kb} lists no files.`
      : "There are no .kif files in this folder.";
  const kb = c.kb ? `The KB ${c.kb}` : "The KB";
  if (!c.missing.length) return `${kb}: all ${c.files.length} files are here.`;
  const named = c.missing.slice(0, MISSING_SHOWN).join(", ");
  const more =
    c.missing.length > MISSING_SHOWN
      ? `, and ${c.missing.length - MISSING_SHOWN} more`
      : "";
  return `${kb}: ${found.value} of ${c.files.length} files are here. Missing: ${named}${more}.`;
});

const folderBad = computed(() => {
  const c = candidate.value;
  return !!c?.kbDir && (!c.kbDirExists || found.value < c.files.length);
});

onMounted(inspect);
</script>

<template>
  <section class="setup" aria-labelledby="setupTitle">
    <h2 id="setupTitle">Choose your knowledge base</h2>
    <p class="hint">
      The app loads the KB a <code>config.xml</code> names, as the
      <code>sumo</code> command does, and edits its files where they are.
    </p>
    <template v-if="candidate">
      <div class="field">
        <span class="label">config.xml</span>
        <div class="path">
          <code>{{ candidate.config }}</code>
          <button
            class="btn ghost small"
            type="button"
            :disabled="busy"
            @click="browseConfig"
          >
            Choose…
          </button>
        </div>
        <p
          v-if="configNote"
          class="hint"
          :class="{ bad: candidate.exists && !candidate.kb }"
        >
          {{ configNote }}
        </p>
      </div>
      <div class="field">
        <span class="label">KB folder (kbDir)</span>
        <div class="path">
          <code v-if="candidate.kbDir">{{ candidate.kbDir }}</code>
          <span v-else class="hint none">none</span>
          <button
            class="btn ghost small"
            type="button"
            :disabled="busy"
            title="The folder the KB's files are in"
            @click="browseKbDir"
          >
            Choose…
          </button>
        </div>
        <p v-if="folderNote" class="hint" :class="{ bad: folderBad }">
          {{ folderNote }}
        </p>
        <p v-if="kbDir && candidate.exists" class="hint">
          Continue saves this folder as the kbDir in config.xml.
        </p>
      </div>
    </template>
    <p v-if="error" class="hint bad">{{ error }}</p>
    <div class="actions">
      <button
        class="btn"
        type="button"
        :disabled="!canContinue"
        @click="useProject"
      >
        Continue
      </button>
      <button
        class="btn ghost"
        type="button"
        :disabled="busy"
        :title="`Load SUMO from github.com/${SUMO.owner}/${SUMO.repo} into the app's own storage, with no config.xml`"
        @click="useSumo"
      >
        Use SUMO from GitHub instead
      </button>
    </div>
  </section>
</template>

<style scoped>
.setup {
  width: min(600px, 100%);
  display: flex;
  flex-direction: column;
  gap: 14px;
  text-align: left;
}
h2 {
  margin: 0;
  font-size: 18px;
}
p {
  margin: 0;
}
.field {
  display: flex;
  flex-direction: column;
  gap: 6px;
}
.label {
  font-size: 12px;
  color: var(--muted);
}
.path {
  display: flex;
  align-items: center;
  gap: 8px;
}
.path code,
.path .none {
  flex: 1;
  min-width: 0;
  overflow-wrap: anywhere;
  font-size: 13px;
  padding: 8px 11px;
  background: var(--card);
  border: 1px solid var(--line);
  border-radius: 7px;
}
.actions {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
}
</style>
