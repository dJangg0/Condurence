import { describe, expect, it } from "vitest";
import { prefilledDescription, pullButton, pullRequestBody, pullRequestTitleError } from "./pullRequest";
import type { PullRequestStatus } from "../types/pulls";

const open: PullRequestStatus = {
  number: 7,
  url: "https://github.com/o/r/pull/7",
  state: "OPEN",
  isDraft: false,
  mergeable: "MERGEABLE",
  mergeStateStatus: "CLEAN",
  reviewDecision: null,
  checks: "passing",
};

describe("pullButton", () => {
  it("offers Create PR when the branch has no PR, and waits while the first read is pending", () => {
    expect(pullButton(null)).toMatchObject({ label: "Create PR", action: "create" });
    expect(pullButton(undefined)).toMatchObject({ label: "Loading…", action: null });
  });

  it("turns into Merge only once the PR is mergeable and every check passes", () => {
    expect(pullButton(open)).toMatchObject({ label: "Merge", action: "merge", tone: "success" });
  });

  it("shows Checks running while checks are pending, without an action", () => {
    expect(pullButton({ ...open, checks: "pending" })).toMatchObject({ label: "Checks running", action: null });
  });

  it("shows Checks failing and blocks the merge when a check fails", () => {
    expect(pullButton({ ...open, checks: "failing" })).toMatchObject({ label: "Checks failing", action: null });
  });

  it("changes the button to Resolve when the PR conflicts, even while checks are failing", () => {
    const conflicting = { ...open, mergeable: "CONFLICTING", mergeStateStatus: "DIRTY", checks: "failing" as const };
    expect(pullButton(conflicting)).toMatchObject({ label: "Resolve", action: "resolve" });
    expect(pullButton({ ...open, mergeable: "CONFLICTING", mergeStateStatus: "UNKNOWN" })).toMatchObject({
      label: "Resolve",
      action: "resolve",
    });
  });

  it("waits for GitHub to finish computing mergeability before deciding", () => {
    expect(pullButton({ ...open, mergeable: "UNKNOWN", mergeStateStatus: "UNKNOWN" })).toMatchObject({
      label: "Checking…",
      action: null,
    });
  });

  it("treats drafts, branch-protection blocks and merged PRs as state, not actions", () => {
    expect(pullButton({ ...open, isDraft: true })).toMatchObject({ label: "Draft", action: null });
    expect(pullButton({ ...open, mergeStateStatus: "BLOCKED" })).toMatchObject({ label: "Blocked", action: null });
    expect(pullButton({ ...open, state: "MERGED" })).toMatchObject({ label: "Merged", action: null });
  });

  it("offers a new PR after the previous one was closed", () => {
    expect(pullButton({ ...open, state: "CLOSED" })).toMatchObject({ label: "Create PR", action: "create" });
  });
});

describe("the Create PR form", () => {
  it("refuses a blank title, and a title that spans lines or is too long", () => {
    expect(pullRequestTitleError("  ")).toBe("The PR needs a title.");
    expect(pullRequestTitleError("two\nlines")).toMatch(/one line/);
    expect(pullRequestTitleError("x".repeat(257))).toMatch(/one line/);
    expect(pullRequestTitleError("Fix login")).toBeNull();
  });

  it("starts the description with the repository's PR preferences, then the commit draft", () => {
    expect(prefilledDescription("## Summary\n\n## Test plan", "- Fix login")).toBe("## Summary\n\n## Test plan\n\n- Fix login");
    expect(prefilledDescription("", "- Fix login")).toBe("- Fix login");
    expect(prefilledDescription("  Template  ", "")).toBe("Template");
  });

  it("adds the additional context to the end of the description only when there is some", () => {
    expect(pullRequestBody("Summary", "Reviewers: see the migration")).toBe("Summary\n\nReviewers: see the migration");
    expect(pullRequestBody("Summary", "   ")).toBe("Summary");
    expect(pullRequestBody("", "Only context")).toBe("Only context");
  });
});
