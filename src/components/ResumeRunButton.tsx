import type { RunRecord } from "../types/orchestration";

/**
 * Continues the run that was cut short. It shows nothing when there is no such run. The tooltip names
 * the goal and says what carries over, since a resume is a new run and not a replay of the old one.
 */
export function ResumeRunButton({ run, busy, onResume }: { run: RunRecord | null; busy: boolean; onResume: () => void }) {
  if (!run) return null;
  return (
    <button
      type="button"
      onClick={onResume}
      disabled={busy}
      className="rounded-md border border-amber-500/50 px-3 py-1.5 text-xs font-medium text-amber-200 hover:bg-amber-500/10 disabled:opacity-50"
      title={`Continue "${run.goal}". The plan and each task's attempts are restored, and tasks that were accepted stay accepted.`}
    >
      Resume last run
    </button>
  );
}
