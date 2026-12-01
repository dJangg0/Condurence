import { describe, expect, it } from "vitest";
import { editEnforcement, enforcementNote } from "./enforcement";
import type { AccessLevel, AgentProvider } from "../types/orchestration";

describe("editEnforcement", () => {
  it("has nothing to enforce for an agent that may write, on any provider", () => {
    for (const provider of ["claude", "codex", "gemini", "opencode"] as AgentProvider[]) {
      expect(editEnforcement(provider, "read-write")).toBe("not-applicable");
      expect(enforcementNote(provider, "read-write")).toBeNull();
    }
  });

  // The same table as `edit_enforcement` in `src-tauri/src/mcp/permissions.rs`.
  const table: [AgentProvider, AccessLevel, string][] = [
    ["claude", "read-only", "in-cli"],
    ["claude", "verify", "in-cli"],
    ["opencode", "read-only", "in-cli"],
    ["opencode", "verify", "in-cli"],
    ["codex", "read-only", "in-cli"],
    ["codex", "verify", "checked-afterwards"],
    ["gemini", "read-only", "checked-afterwards"],
    ["gemini", "verify", "checked-afterwards"],
  ];
  it.each(table)("%s with %s access is %s", (provider, access, expected) => {
    expect(editEnforcement(provider, access)).toBe(expected);
  });

  it("says plainly when the edit cannot be blocked in advance", () => {
    expect(enforcementNote("gemini", "verify")).toContain("cannot block edits in advance");
    expect(enforcementNote("claude", "verify")).toContain("blocks edits itself");
  });
});
