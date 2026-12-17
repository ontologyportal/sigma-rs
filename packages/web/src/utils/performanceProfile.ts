import type { TestEntry } from "../stores/tests";
import type { Backend } from "./proverOptions";

/** A cactus plot orders successful runs by duration, independently per prover. */
export function performanceSeries(
  tests: Pick<TestEntry, "results">[],
  backend: Backend,
) {
  const times: number[] = [];
  let attempted = 0;
  for (const { results } of tests) {
    const result = results[backend];
    if (!result) continue;
    attempted++;
    if (result.cls === "ok") times.push(result.elapsedMs);
  }
  times.sort((a, b) => a - b);
  let total = 0;
  const points = [{ ms: 0, passed: 0 }];
  for (const ms of times) {
    total += ms;
    points.push({ ms: total, passed: points.length });
  }
  return { backend, attempted, passed: times.length, total, points };
}
