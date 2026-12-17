<script setup lang="ts">
/** The Inference Tests tab's file table: every test in the library (with its
 *  per-prover results and language metadata for visible rows), including
 *  errors for files that could not be loaded. Ticked rows
 *  are a selection for "Run selected", which proves them in order.
 *  Emits `log` for the messages the parent shows in its status line. */
import { computed, ref, type ObjectDirective } from "vue";
import { originId, sourceLabel, type Origin } from "../../models/Origin";
import { navigate } from "../../router";
import { useLibraryStore } from "../../stores/library";
import { useProverStore } from "../../stores/prover";
import { backendNames, testBackends, useTestsStore } from "../../stores/tests";
import { errMsg } from "../../utils/format";
import BusyButton from "../BusyButton.vue";
import FileTable, { type FileRow } from "../FileTable.vue";

const emit = defineEmits<{ log: [text: string, error?: boolean] }>();

const tests = useTestsStore();
const prover = useProverStore();
const headers = ["minLang", ...Object.values(backendNames)];
const loaded = computed(
  () => new Map(tests.tests.map((t) => [rowKey(t.origin, t.name), t])),
);
function cells(key: string) {
  const test = loaded.value.get(key);
  return testBackends.map((backend) => ({
    backend,
    result: test?.results[backend],
  }));
}
const hasResults = computed(() =>
  tests.tests.some((t) => Object.keys(t.results).length),
);

// Only fetch metadata for rows near the viewport. Keep collapsed catalogs lazy.
const observers = new WeakMap<Element, IntersectionObserver>();
const vMetadata: ObjectDirective<HTMLElement, FileRow> = {
  mounted(el, { value: row }) {
    if (
      row.locked ||
      loaded.value.has(row.key) ||
      tests.dialect(row.name) !== "kif"
    )
      return;
    const observer = new IntersectionObserver((entries) => {
      if (!entries.some((entry) => entry.isIntersecting)) return;
      observer.disconnect();
      void tests.ensure(row.name, row.origin).catch(() => {
        /* shown in the row */
      });
    });
    observers.set(el, observer);
    observer.observe(el);
  },
  unmounted(el) {
    observers.get(el)?.disconnect();
  },
};
const library = useLibraryStore();

const rowKey = (origin: Origin, name: string) => `${originId(origin)}:${name}`;
const badge = (name: string) =>
  tests.dialect(name) === "kif" ? "KIF" : "TPTP";

const failedError = computed(
  () => new Map(tests.failed.map((f) => [rowKey(f.origin, f.name), f.error])),
);

const rows = computed<FileRow[]>(() => [
  ...tests.tests.map((t): FileRow => ({
    key: rowKey(t.origin, t.name),
    name: t.name,
    origin: t.origin,
    source: sourceLabel(t.origin),
    size: t.text.length,
    loaded: true,
    deletable: t.origin.kind === "file" || t.origin.kind === "url",
    badge: badge(t.name),
    status: "",
    statusKind: "in",
  })),
  // Not fetched yet: runnable all the same (running loads it), unless an
  // earlier attempt found it can't be loaded.
  ...tests.available.map((t): FileRow => {
    const key = rowKey(t.origin, t.name);
    const error = failedError.value.get(key);
    return {
      key,
      name: t.name,
      origin: t.origin,
      source: sourceLabel(t.origin),
      size: t.size,
      loaded: !error,
      locked: !!error,
      deletable: t.origin.kind === "file" || t.origin.kind === "url",
      badge: badge(t.name),
      status: "",
      statusKind: error ? "out" : "in",
    };
  }),
]);

const selected = ref(new Set<string>());

async function deleteRow(row: FileRow) {
  if (!window.confirm(`Delete ${row.name} from the library?`)) return;
  try {
    await library.deleteEntry(row.name, row.origin.kind);
    await tests.remove(row.name, originId(row.origin));
    emit("log", `Deleted ${row.name} from the library.`);
  } catch (e) {
    emit("log", errMsg(e), true);
  }
}

/** The runnable tests among `rows`, in table order. */
function testsOf(rows: FileRow[]) {
  return rows.filter((r) => !r.locked);
}

async function runSelected(picked: FileRow[], all = false) {
  const list = testsOf(picked);
  if (!list.length) return;
  try {
    const { pass, ran, stopped } = await tests.runAll(
      (t) => {
        emit("log", `Running ${backendNames[t.backend]} · ${t.name}…`);
      },
      list,
      all ? testBackends : [prover.backend],
      ({ origin, name }) => selected.value.delete(rowKey(origin, name)),
    );
    emit(
      "log",
      `${stopped ? "Stopped. " : ""}${pass}/${ran} passed.`,
      pass < ran,
    );
  } catch (e) {
    emit("log", errMsg(e), true);
  }
}
</script>

<template>
  <FileTable
    v-model:selected="selected"
    :rows="rows"
    :saving="tests.running"
    directories
    directory-root="tests"
    select-only
    :extra-headers="headers"
    :catalog-note="library.catalogNote.text"
    :catalog-error="library.catalogNote.error"
    @delete="deleteRow"
    @open="(row) => navigate('prover', { test: row.name })"
  >
    <template #tools>
      <button
        type="button"
        class="btn ghost"
        :disabled="tests.running || !hasResults"
        title="Clear all table results and keep run history"
        @click="
          tests.resetResults();
          emit('log', 'Table results cleared.');
        "
      >
        Reset results
      </button>
    </template>
    <template #cells="{ row }">
      <td v-metadata="row" class="language">
        <span v-if="row.locked" class="bad" :title="failedError.get(row.key)"
          >Can't load</span
        >
        <span v-else-if="tests.dialect(row.name) === 'tptp'">—</span>
        <span v-else-if="loaded.has(row.key)">{{
          loaded.get(row.key)?.parsed.minLang?.toUpperCase() ?? "Auto"
        }}</span>
        <span v-else class="hint">…</span>
      </td>
      <td
        v-for="{ backend, result } in cells(row.key)"
        :key="backend"
        class="verdict col-extra"
      >
        <div class="result-space">
          <span
            v-if="
              tests.active?.name === row.name &&
              tests.active.backend === backend
            "
            class="hint"
            >Running…</span
          >

          <div
            v-else-if="result"
            class="result"
            :title="result.label + ' · ' + result.status"
          >
            <strong :class="result.cls">{{
              result.cls === "ok"
                ? "Pass"
                : result.status === "Error"
                  ? "Error"
                  : result.status === "Timeout"
                    ? "Timeout"
                    : result.cls === "bad"
                      ? "Fail"
                      : result.label
            }}</strong>
            <small>{{
              result.elapsedMs < 1000
                ? Math.round(result.elapsedMs) + " ms"
                : (result.elapsedMs / 1000).toFixed(2) + " s"
            }}</small>
          </div>
          <span v-else class="hint">—</span>
        </div>
      </td>
    </template>
    <template #actions="{ rows: picked }">
      <button
        v-if="!tests.running"
        class="btn ghost"
        type="button"
        :disabled="!testsOf(picked).length"
        @click="runSelected(picked, true)"
      >
        Run all provers
      </button>
      <button
        v-else
        type="button"
        class="btn ghost stop"
        :disabled="tests.stopping"
        @click="tests.stopAfterCurrent()"
      >
        {{ tests.stopping ? "Stopping…" : "Stop after current test" }}
      </button>
      <BusyButton
        ghost
        :busy="tests.running"
        :disabled="!testsOf(picked).length"
        :label="`Run selected · ${prover.backendLabel}`"
        busy-label="Running…"
        title="Prove the ticked tests against the loaded KB"
        @click="runSelected(picked)"
      />
    </template>
  </FileTable>
</template>

<style scoped>
.language,
.verdict {
  font-size: 12px;
}
.verdict {
  font-variant-numeric: tabular-nums;
}
/* Keep the same two lines in the table layout for every proof state. */
.result-space {
  width: 6em;
  height: 2.6em;
  line-height: 1.3;
  display: flex;
  flex-direction: column;
  justify-content: center;
  overflow: hidden;
}
.result-space strong,
.result-space small {
  display: block;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.stop {
  min-width: 13em;
}
.verdict small {
  color: var(--muted);
  font-size: 12px;
}
.ok {
  color: var(--ok);
}
.bad {
  color: var(--bad);
}
.mut {
  color: var(--muted);
}
</style>
