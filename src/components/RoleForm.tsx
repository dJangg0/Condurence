import { useState } from "react";
import type { AccessLevel, WorktreeMode } from "../types/orchestration";
import { draftProblems, draftToRole, EMPTY_DRAFT, type Role, type RoleDraft } from "../lib/roles";

const FIELD =
  "w-full rounded-md border border-zinc-700 bg-zinc-950 px-2 py-1 text-xs text-zinc-100 outline-none focus:border-indigo-500";

/**
 * The form for a new role. It is saved in the app, so it is there in every project and workspace without
 * anything being committed. What it names is checked before it is sent, and again by the backend.
 */
export function RoleForm({
  existingIds,
  onCreate,
  onCancel,
}: {
  existingIds: readonly string[];
  /** Saves the role. Rejects with the reason when it cannot. */
  onCreate: (role: Role) => Promise<void>;
  onCancel: () => void;
}) {
  const [draft, setDraft] = useState<RoleDraft>(EMPTY_DRAFT);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [touched, setTouched] = useState(false);
  const set = (patch: Partial<RoleDraft>) => setDraft((current) => ({ ...current, ...patch }));
  const problems = draftProblems(draft, existingIds);

  const save = async () => {
    setTouched(true);
    if (problems.length > 0) return;
    setSaving(true);
    setError(null);
    try {
      await onCreate(draftToRole(draft));
    } catch (failure) {
      setError(String(failure));
      setSaving(false);
    }
  };

  return (
    <div className="space-y-2 rounded-md border border-zinc-700 bg-zinc-950/60 p-3" aria-label="New role">
      <div className="text-xs font-medium text-zinc-300">New role</div>
      <label className="block space-y-1">
        <span className="text-[11px] text-zinc-400">Name</span>
        <input className={FIELD} value={draft.name} placeholder="e.g. Release Manager" onChange={(e) => set({ name: e.target.value })} />
        <span className="block text-[10px] text-zinc-500">Saved in the app, so every project and workspace has it.</span>
      </label>
      <label className="block space-y-1">
        <span className="text-[11px] text-zinc-400">Summary</span>
        <input className={FIELD} value={draft.summary} placeholder="One line, shown on the card" onChange={(e) => set({ summary: e.target.value })} />
      </label>
      <label className="block space-y-1">
        <span className="text-[11px] text-zinc-400">Mandate</span>
        <textarea
          className={`${FIELD} min-h-20 font-mono`}
          value={draft.mandate}
          placeholder="What this agent is for, and what it must not do"
          onChange={(e) => set({ mandate: e.target.value })}
        />
      </label>
      <div className="grid grid-cols-2 gap-2">
        <label className="block space-y-1">
          <span className="text-[11px] text-zinc-400">Access</span>
          <select className={FIELD} value={draft.access} onChange={(e) => set({ access: e.target.value as AccessLevel })}>
            <option value="read-write">Read and write</option>
            <option value="verify">Run checks, no edits</option>
            <option value="read-only">Read only</option>
          </select>
        </label>
        <label className="block space-y-1">
          <span className="text-[11px] text-zinc-400">Worktree</span>
          <select className={FIELD} value={draft.worktreeMode} onChange={(e) => set({ worktreeMode: e.target.value as WorktreeMode })}>
            <option value="shared">Shared</option>
            <option value="isolated">Isolated</option>
          </select>
        </label>
      </div>
      <label className="block space-y-1">
        <span className="text-[11px] text-zinc-400">Skills</span>
        <input className={FIELD} value={draft.skills} placeholder="Comma-separated, from .orchestrator/skills/" onChange={(e) => set({ skills: e.target.value })} />
      </label>
      <label className="block space-y-1">
        <span className="text-[11px] text-zinc-400">Context paths</span>
        <input className={FIELD} value={draft.contextPaths} placeholder="Comma-separated, e.g. docs/, tests/" onChange={(e) => set({ contextPaths: e.target.value })} />
      </label>
      {touched && problems.length > 0 ? (
        <ul role="alert" className="list-disc space-y-0.5 pl-4 text-[11px] text-red-300">
          {problems.map((problem) => (
            <li key={problem}>{problem}</li>
          ))}
        </ul>
      ) : null}
      {error ? (
        <div role="alert" className="text-[11px] text-red-300">
          {error}
        </div>
      ) : null}
      <div className="flex justify-end gap-2">
        <button type="button" onClick={onCancel} disabled={saving} className="rounded-md px-2 py-1 text-xs text-zinc-400 hover:text-zinc-200 disabled:opacity-50">
          Cancel
        </button>
        <button
          type="button"
          onClick={() => void save()}
          disabled={saving}
          className="rounded-md bg-indigo-600 px-2.5 py-1 text-xs font-medium text-white hover:bg-indigo-500 disabled:opacity-50"
        >
          {saving ? "Saving…" : "Save role"}
        </button>
      </div>
    </div>
  );
}
