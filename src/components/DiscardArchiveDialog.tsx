import { useState } from "react";

const BUTTON_QUIET =
  "rounded-md border border-zinc-700 px-2.5 py-1.5 text-xs text-zinc-200 hover:bg-zinc-800 disabled:cursor-not-allowed disabled:opacity-50";

/** The most files listed before the rest are counted. */
const FILES_SHOWN = 8;

/**
 * Shown only when a workspace could not be archived because it has uncommitted files. It names every
 * file that archiving would discard. Nothing is removed until the user presses the red button.
 */
export function DiscardArchiveDialog({
  label,
  files,
  unpushed,
  remote,
  onConfirm,
  onClose,
}: {
  /** The workspace's branch, or its detached head. */
  label: string;
  /** Uncommitted files that archiving discards. */
  files: string[];
  /** Commits on the branch the remote has no copy of. They stay on the branch. */
  unpushed: number;
  remote: string;
  /** Discards the files and archives the workspace. Rejects with the reason when that fails. */
  onConfirm: () => Promise<void>;
  onClose: () => void;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const count = files.length;
  const noun = `file${count === 1 ? "" : "s"}`;

  const confirm = async () => {
    setBusy(true);
    setError(null);
    try {
      await onConfirm();
    } catch (reason) {
      setError(String(reason));
      setBusy(false);
    }
  };

  return (
    <div
      className="fixed inset-0 z-40 flex items-center justify-center bg-black/60 p-8"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget && !busy) onClose();
      }}
      onKeyDown={(event) => {
        if (event.key === "Escape" && !busy) onClose();
      }}
    >
      <div
        role="alertdialog"
        aria-modal="true"
        aria-label={`Discard changes and archive ${label}`}
        className="flex max-h-[min(560px,80vh)] w-[min(480px,100%)] flex-col overflow-hidden rounded-lg border border-zinc-700 bg-zinc-900 shadow-2xl"
      >
        <header className="border-b border-zinc-800 px-4 py-3">
          <div className="text-sm font-semibold text-zinc-100">Archive {label} with uncommitted changes?</div>
          <div className="text-[11px] text-zinc-500">
            Archiving removes this workspace's folder. Its uncommitted edits are deleted with it and cannot be recovered.
          </div>
        </header>

        <div className="min-h-0 flex-1 space-y-3 overflow-y-auto p-4 text-xs text-zinc-300">
          <div className="rounded-md border border-red-500/40 bg-red-500/10 p-2.5">
            <div className="font-medium text-red-200">
              {count} uncommitted {noun} will be discarded:
            </div>
            <ul className="mt-1.5 space-y-0.5 font-mono text-[11px] text-red-100/90">
              {files.slice(0, FILES_SHOWN).map((file) => (
                <li key={file} className="truncate" title={file}>
                  {file}
                </li>
              ))}
            </ul>
            {count > FILES_SHOWN ? <div className="mt-1 text-[11px] text-red-200/80">and {count - FILES_SHOWN} more</div> : null}
          </div>

          {unpushed > 0 ? (
            <p className="rounded-md border border-amber-500/30 bg-amber-500/10 p-2.5 text-amber-100">
              {unpushed} {unpushed === 1 ? "commit is" : "commits are"} not on {remote}. {unpushed === 1 ? "It stays" : "They stay"} on
              the branch.
            </p>
          ) : null}

          {error ? <p role="alert" className="rounded-md border border-red-500/30 bg-red-500/10 p-2.5 text-red-200">{error}</p> : null}
        </div>

        <footer className="flex justify-end gap-2 border-t border-zinc-800 px-4 py-3">
          <button type="button" onClick={onClose} disabled={busy} autoFocus className={BUTTON_QUIET}>
            Cancel
          </button>
          <button
            type="button"
            onClick={() => void confirm()}
            disabled={busy}
            className="rounded-md bg-red-600 px-2.5 py-1.5 text-xs font-medium text-white hover:bg-red-500 disabled:cursor-not-allowed disabled:opacity-50"
          >
            {busy ? "Archiving…" : `Discard ${count} ${noun} and archive`}
          </button>
        </footer>
      </div>
    </div>
  );
}
