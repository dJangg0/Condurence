import { describe, expect, it } from "vitest";
import { archiveResult, isInside, workspaceFolder } from "./archive";

describe("workspaceFolder", () => {
  it("is the last part of the path", () => {
    expect(workspaceFolder("/repo/.worktrees/ahri")).toBe("ahri");
    expect(workspaceFolder("C:\\repo\\.worktrees\\ahri\\")).toBe("ahri");
  });
});

describe("isInside", () => {
  it("is true for the folder itself and for anything under it", () => {
    expect(isInside("/repo/.worktrees/ahri", "/repo/.worktrees/ahri")).toBe(true);
    expect(isInside("/repo/.worktrees/ahri/src/app", "/repo/.worktrees/ahri")).toBe(true);
    expect(isInside("/repo/.worktrees/ahri/src", "/repo/.worktrees/ahri/")).toBe(true);
    expect(isInside("C:\\repo\\.worktrees\\ahri\\src", "C:\\repo\\.worktrees\\ahri")).toBe(true);
  });

  it("is false for a sibling that only shares the start of the name", () => {
    expect(isInside("/repo/.worktrees/ahri-2", "/repo/.worktrees/ahri")).toBe(false);
    expect(isInside("/repo", "/repo/.worktrees/ahri")).toBe(false);
  });
});

describe("archiveResult", () => {
  it("reports what happened to the branch", () => {
    expect(archiveResult({ branchDeleted: true, branchNote: null }, "ahri")).toBe("Archived. The branch ahri was deleted.");
    expect(archiveResult({ branchDeleted: false, branchNote: null }, "ahri")).toBe("Archived. The branch ahri was kept.");
    expect(archiveResult({ branchDeleted: false, branchNote: "it has commits that are not merged into another branch" }, "ahri")).toBe(
      "Archived. The branch ahri was kept: it has commits that are not merged into another branch.",
    );
    expect(archiveResult({ branchDeleted: false, branchNote: null }, null)).toBe("Archived.");
  });
});
