import type { RunRecord } from "../types/orchestration";

/**
 * The run the Resume button continues, or null when there is nothing to continue. `runs` is the
 * repository's history, newest first. It is the latest run that got going, and only when it was cut
 * short (interrupted by the app quitting, or stopped) and no other run has continued it already. A
 * continuation that failed to start does not count, so the run can be resumed again.
 */
export function resumableRun(runs: RunRecord[]): RunRecord | null {
  const latest = runs.find((run) => run.status !== "failed");
  if (!latest || (latest.status !== "interrupted" && latest.status !== "stopped")) return null;
  const continued = runs.some((run) => run.resumedFrom === latest.id && run.status !== "failed");
  return continued ? null : latest;
}
