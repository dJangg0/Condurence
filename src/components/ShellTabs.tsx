import type { Session } from "./WorkspaceView";

/**
 * The shells open in this workspace, under the agent tabs. A shell is the user's own terminal in the
 * workspace folder, for what the agents do not run for them: `pnpm typecheck`, tests, git. It works
 * with or without a run, and it is the same shell the Workspaces view shows for this folder.
 */
export function ShellTabs({
  shells,
  selectedId,
  onSelect,
  onOpen,
  onEnd,
}: {
  shells: Session[];
  /** The shell shown in the terminal area, or null while an agent's terminal is. */
  selectedId: string | null;
  onSelect: (id: string) => void;
  onOpen: () => void;
  onEnd: (id: string) => void;
}) {
  return (
    <div className="flex items-center gap-1 border-b border-zinc-800 px-2 py-1">
      <span className="mr-1 text-xs font-medium text-zinc-300">Shell</span>
      <button
        type="button"
        onClick={onOpen}
        title="Open a shell in this workspace, for pnpm, git and anything else you run by hand"
        className="rounded-md bg-zinc-800 px-2 py-0.5 text-[11px] text-zinc-200 hover:bg-zinc-700"
      >
        + New shell
      </button>
      <div role="tablist" aria-label="Shells" className="flex min-w-0 flex-1 flex-wrap gap-1">
        {shells.map((shell) => {
          const selected = shell.id === selectedId;
          return (
            <div
              key={shell.id}
              className={`flex items-center rounded-md text-[11px] ${
                selected ? "bg-zinc-700 text-zinc-100" : "bg-zinc-800/60 text-zinc-400 hover:bg-zinc-800"
              }`}
            >
              <button type="button" role="tab" aria-selected={selected} onClick={() => onSelect(shell.id)} className="px-2 py-0.5">
                {shell.label}
              </button>
              <button
                type="button"
                title="End this shell"
                aria-label={`End ${shell.label}`}
                onClick={() => onEnd(shell.id)}
                className="rounded-r-md px-1.5 py-0.5 text-zinc-500 hover:text-zinc-200"
              >
                ×
              </button>
            </div>
          );
        })}
      </div>
    </div>
  );
}
