<script setup lang="ts">
/** The desktop app's updates: how they happen, this version, and the
 *  newer one found. */
import { computed, onMounted } from "vue";
import { appUpdateStatus } from "../../services/update";
import { useAppUpdateStore } from "../../stores/appUpdate";
import type { UpdatePref } from "../../stores/kb";

const updates = useAppUpdateStore();

const PREFS: { value: UpdatePref; label: string; title: string }[] = [
  {
    value: "auto-update",
    label: "Install automatically",
    title:
      "Download new versions in the background and install them when the app quits",
  },
  {
    value: "auto-check",
    label: "Ask first",
    title: "Look for new versions at start; install one when you say",
  },
  {
    value: "no-check",
    label: "Don't check",
    title: "Look for new versions only when you click Check now",
  },
];

onMounted(async () => {
  if (!updates.status)
    updates.status = await appUpdateStatus().catch(() => null);
});

const busy = computed(
  () => updates.checking || updates.installing || !!updates.status?.downloading,
);

/** Where updates stand, in a sentence. */
const state = computed(() => {
  const s = updates.status;
  if (!s) return "";
  if (s.unavailable) return s.unavailable;
  const found = s.update;
  if (updates.checking) return "Looking for a new version…";
  if (found && s.downloading) {
    const pct = updates.progress;
    return `Downloading version ${found.version}${pct === null ? "…" : ` (${Math.round(pct * 100)}%)`}`;
  }
  if (found && s.ready)
    return `Version ${found.version} is downloaded; it is installed when you quit.`;
  if (found) return `Version ${found.version} is available.`;
  return updates.checked
    ? `Version ${s.version} is the newest.`
    : `This is version ${s.version}.`;
});
</script>

<template>
  <section class="updates" aria-label="App updates">
    <div class="row">
      <label for="appUpdates">App updates</label>
      <select
        id="appUpdates"
        :value="updates.pref"
        :disabled="!!updates.status?.unavailable"
        @change="
          updates.setPref(
            ($event.target as HTMLSelectElement).value as UpdatePref,
          )
        "
      >
        <option
          v-for="p in PREFS"
          :key="p.value"
          :value="p.value"
          :title="p.title"
        >
          {{ p.label }}
        </option>
      </select>
    </div>
    <p class="hint" role="status">{{ state }}</p>
    <p v-if="updates.error" class="hint bad" role="alert">
      {{ updates.error }}
    </p>
    <div v-if="!updates.status?.unavailable" class="actions">
      <button
        class="btn ghost"
        type="button"
        :disabled="busy"
        @click="updates.check()"
      >
        Check now
      </button>
      <button
        v-if="updates.found"
        class="btn"
        type="button"
        :disabled="updates.installing"
        @click="updates.install()"
      >
        {{
          updates.installing
            ? "Installing…"
            : updates.status?.ready
              ? "Restart now"
              : "Install and restart"
        }}
      </button>
    </div>
  </section>
</template>

<style scoped>
.updates {
  margin-bottom: 18px;
}
.row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
}
.row label {
  margin: 0;
  flex: 0 0 auto;
}
.row select {
  flex: 1 1 auto;
  min-width: 0;
  max-width: 100%;
}
.hint {
  margin: 6px 0 0;
  font-size: 12px;
  overflow-wrap: anywhere;
}
.actions {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
  margin-top: 8px;
}
</style>
