import type { ArchiveOutcome } from "../types/orchestration";

/** The folder name of a workspace: the last part of its path. */
export function workspaceFolder(path: string): string {
  return path.split(/[\\/]/).filter(Boolean).pop() ?? path;
}

/** Whether `path` is `folder` itself or something inside it. */
export function isInside(path: string, folder: string): boolean {
  if (path === folder) return true;
  const base = folder.replace(/[\\/]+$/, "");
  return path.startsWith(`${base}/`) || path.startsWith(`${base}\\`);
}

/** The line shown once the workspace is archived. */
export function archiveResult(outcome: ArchiveOutcome, branch: string | null): string {
  if (!branch) return "Archived.";
  if (outcome.branchDeleted) return `Archived. The branch ${branch} was deleted.`;
  if (outcome.branchNote) return `Archived. The branch ${branch} was kept: ${outcome.branchNote}.`;
  return `Archived. The branch ${branch} was kept.`;
}
