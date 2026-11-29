import { describe, expect, it } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import { ResumeRunButton } from "./ResumeRunButton";
import type { RunRecord } from "../types/orchestration";

const run: RunRecord = {
  id: "run-1",
  repoPath: "/repo",
  rootNodeId: "ceo",
  goal: 'add "dark mode"',
  status: "interrupted",
  startedMs: 1,
  endedMs: 2,
  resumedFrom: null,
};

describe("ResumeRunButton", () => {
  it("offers to resume, and says which goal it continues", () => {
    const markup = renderToStaticMarkup(<ResumeRunButton run={run} busy={false} onResume={() => undefined} />);
    expect(markup).toContain(">Resume last run</button>");
    expect(markup).toContain("Continue &quot;add &quot;dark mode&quot;&quot;");
    expect(markup).not.toContain('disabled=""');
  });

  it("is disabled while something else is in progress", () => {
    const markup = renderToStaticMarkup(<ResumeRunButton run={run} busy onResume={() => undefined} />);
    expect(markup).toContain('disabled=""');
  });

  it("shows nothing when there is no run to resume", () => {
    expect(renderToStaticMarkup(<ResumeRunButton run={null} busy={false} onResume={() => undefined} />)).toBe("");
  });
});
