import { PROVIDER_LABELS, type AccessLevel, type AgentProvider } from "../types/orchestration";

/**
 * Whether the provider's own CLI stops an agent from editing, or the run only notices afterwards. Every
 * provider is told the rule and the run checks the worktree after every run, so this is about whether the
 * edit is prevented as well as caught. Mirrors `edit_enforcement` in `src-tauri/src/mcp/permissions.rs`,
 * which a Rust test holds to what the launches really do.
 */
export type Enforcement = "not-applicable" | "in-cli" | "checked-afterwards";

export function editEnforcement(provider: AgentProvider, access: AccessLevel): Enforcement {
  if (access === "read-write") return "not-applicable";
  if (provider === "claude" || provider === "opencode") return "in-cli";
  if (provider === "codex") return access === "read-only" ? "in-cli" : "checked-afterwards";
  return "checked-afterwards";
}

/** One line for the Access field, or null when the agent may edit and there is nothing to say. */
export function enforcementNote(provider: AgentProvider, access: AccessLevel): string | null {
  const name = PROVIDER_LABELS[provider];
  switch (editEnforcement(provider, access)) {
    case "not-applicable":
      return null;
    case "in-cli":
      return `${name} blocks edits itself, and the run checks the worktree afterwards.`;
    case "checked-afterwards":
      return `${name} cannot block edits in advance. The agent is told not to edit, and the run fails the attempt if a tracked file changed.`;
  }
}
