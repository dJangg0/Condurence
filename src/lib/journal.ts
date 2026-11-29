/**
 * Run-log lines for the journal entries the runtime writes when it steps in: the watchdog stopping a
 * silent agent, and a resumed run picking up where an earlier one stopped.
 */

/** "45s", "20m", "1h 5m": a length of time in seconds, short enough for a log line. */
export function formatSeconds(seconds: number): string {
  if (seconds < 120) return `${Math.max(0, Math.round(seconds))}s`;
  const minutes = Math.round(seconds / 60);
  if (minutes < 120) return `${minutes}m`;
  const rest = minutes % 60;
  return rest === 0 ? `${Math.floor(minutes / 60)}h` : `${Math.floor(minutes / 60)}h ${rest}m`;
}

const count = (value: unknown): number | null => (typeof value === "number" ? value : null);

/** The watchdog stopped an agent that printed nothing for longer than its limit. */
export function describeWatchdog(payload: Record<string, unknown>, nodeId: string | null): string {
  const who = typeof payload.instance === "string" ? payload.instance : (nodeId ?? "agent");
  const quiet = count(payload.quietSecs);
  const limit = count(payload.limitSecs);
  const silence = quiet === null ? "went quiet" : `printed nothing for ${formatSeconds(quiet)}`;
  const against = limit === null ? "" : ` (limit ${formatSeconds(limit)})`;
  return `watchdog stopped ${who}: ${silence}${against}`;
}

/** A run that continues an earlier one. */
export function describeResume(payload: Record<string, unknown>): string {
  const from = typeof payload.from === "string" ? payload.from.slice(0, 8) : "an earlier run";
  const tasks = count(payload.restoredTasks) ?? 0;
  const cutOff = Array.isArray(payload.cutOff) ? payload.cutOff.length : 0;
  const parts = [`${tasks} planned ${tasks === 1 ? "task" : "tasks"} restored`];
  if (cutOff > 0) parts.push(`${cutOff} cut-off ${cutOff === 1 ? "attempt" : "attempts"} given back`);
  return `resumed ${from} · ${parts.join(", ")}`;
}
