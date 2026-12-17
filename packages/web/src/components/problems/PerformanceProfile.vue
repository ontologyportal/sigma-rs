<script setup lang="ts">
import { computed, ref } from "vue";
import { backendNames, testBackends, useTestsStore } from "../../stores/tests";
import { performanceSeries } from "../../utils/performanceProfile";
import type { Backend } from "../../utils/proverOptions";

const tests = useTestsStore();
const colors = {
  native: "var(--warn)",
  vampire: "var(--accent)",
  e: "var(--op)",
};
const hidden = ref(new Set<Backend>());
function toggle(backend: Backend) {
  if (hidden.value.has(backend)) hidden.value.delete(backend);
  else hidden.value.add(backend);
}
const series = computed(() =>
  testBackends.map((b) => performanceSeries(tests.tests, b)),
);
const visible = computed(() =>
  series.value.filter((s) => !hidden.value.has(s.backend) && s.passed),
);
const maxMs = computed(() => Math.max(1, ...visible.value.map((s) => s.total)));
const maxCount = computed(() =>
  Math.max(1, ...visible.value.map((s) => s.passed)),
);
const countTicks = computed(() => {
  const count = Math.min(4, maxCount.value);
  return Array.from({ length: count + 1 }, (_, i) =>
    Math.round((i * maxCount.value) / count),
  );
});
const curves = computed(() =>
  visible.value.map((s) => ({
    ...s,
    path: s.points
      .map(
        (p) =>
          `${(100 * p.passed) / maxCount.value},${100 - (100 * p.ms) / maxMs.value}`,
      )
      .join(" "),
  })),
);
function duration(ms: number) {
  return maxMs.value < 1000
    ? Number(ms.toFixed(2)) + " ms"
    : Number((ms / 1000).toFixed(2)) + " s";
}
</script>

<template>
  <details open class="profile">
    <summary>Performance profile</summary>
    <div class="legend">
      <button
        v-for="s in series"
        :key="s.backend"
        type="button"
        :aria-pressed="!hidden.has(s.backend)"
        :title="`${backendNames[s.backend]} · ${s.passed} passed out of ${s.attempted} runs · ${duration(s.total)} on passes`"
        @click="toggle(s.backend)"
      >
        <i :style="{ background: colors[s.backend] }" />{{
          backendNames[s.backend]
        }}
        <span>{{ s.passed }} / {{ s.attempted }}</span>
      </button>
    </div>
    <div class="chart">
      <strong class="y-title">Cumulative elapsed time</strong>
      <div class="plot">
        <div
          v-for="i in curves.length ? [0, 1, 2, 3, 4] : []"
          :key="i"
          class="gridline"
          :style="{ bottom: i * 25 + '%' }"
        >
          <span>{{ duration((maxMs * i) / 4) }}</span>
        </div>
        <svg
          viewBox="0 0 100 100"
          preserveAspectRatio="none"
          role="img"
          aria-label="Cumulative elapsed time by number of tests passed"
        >
          <polyline
            v-for="s in curves"
            :key="s.backend"
            :points="s.path"
            :stroke="colors[s.backend]"
            fill="none"
            stroke-width="2.5"
            stroke-linejoin="round"
            vector-effect="non-scaling-stroke"
          >
            <title>
              {{ backendNames[s.backend] }} · {{ s.passed }} passed in
              {{ duration(s.total) }}
            </title>
          </polyline>
        </svg>
        <div v-if="!curves.length" class="empty">
          {{
            hidden.size === testBackends.length
              ? "Select a prover above to show its results."
              : "Passing tests will appear here."
          }}
        </div>
        <div v-if="curves.length" class="scale">
          <span
            v-for="n in countTicks"
            :key="n"
            :style="{ left: (100 * n) / maxCount + '%' }"
            >{{ n }}</span
          >
        </div>
      </div>
      <strong class="x-title">Tests passed</strong>
    </div>
    <p class="hint">
      The legend shows passes / attempts. Each curve adds up the time for
      passing tests, fastest first.
    </p>
  </details>
</template>

<style scoped>
.profile {
  margin-top: 12px;
  padding: 12px 16px;
  background: var(--bg);
  border: 1px solid var(--line);
  border-radius: 10px;
  font-variant-numeric: tabular-nums;
}
summary {
  font-size: 15px;
  font-weight: 600;
  cursor: pointer;
}
.legend {
  display: flex;
  flex-wrap: wrap;
  gap: 6px 18px;
  margin: 10px 0 20px;
}
.legend button {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  background: none;
  border: 0;
  padding: 3px 0;
  color: var(--fg);
  font: inherit;
  font-size: 13px;
  cursor: pointer;
}
.legend button[aria-pressed="false"] {
  opacity: 0.55;
  text-decoration: line-through;
}
.legend i {
  width: 10px;
  height: 10px;
  border-radius: 50%;
}
.legend span,
.plot {
  color: var(--muted);
}
.chart {
  display: grid;
  grid-template-columns: 22px 1fr;
  align-items: center;
  font-size: 12px;
}
.y-title {
  writing-mode: vertical-rl;
  white-space: nowrap;
  transform: rotate(180deg);
  justify-self: center;
}
.x-title {
  grid-column: 2;
  text-align: center;
  margin-top: 32px;
}
.plot {
  position: relative;
  height: clamp(145px, 20vh, 230px);
  margin: 0 10px 0 12ch;
}
svg,
.empty {
  position: absolute;
  inset: 0;
  width: 100%;
  height: 100%;
  overflow: visible;
}
.empty {
  display: grid;
  place-content: center;
  text-align: center;
  background: var(--bg);
}
.gridline {
  position: absolute;
  width: 100%;
  border-top: 1px solid var(--line);
}
.gridline span {
  position: absolute;
  right: calc(100% + 9px);
  white-space: nowrap;
  transform: translateY(-50%);
}
.scale {
  position: absolute;
  top: calc(100% + 6px);
  width: 100%;
  white-space: nowrap;
}
.scale span {
  position: absolute;
  transform: translateX(-50%);
}
.scale span:first-child {
  transform: none;
}
.scale span:last-child {
  transform: translateX(-100%);
}
.hint {
  margin: 10px 0 0;
}
@media (max-width: 540px) {
  .profile {
    padding: 10px;
  }
}
</style>
