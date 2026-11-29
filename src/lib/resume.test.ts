import { describe, expect, it } from "vitest";
import { resumableRun } from "./resume";
import type { RunRecord, RunStatus } from "../types/orchestration";

let counter = 0;
function run(status: RunStatus, resumedFrom: string | null = null, id = `run-${(counter += 1)}`): RunRecord {
  return { id, repoPath: "/repo", rootNodeId: "ceo", goal: "ship it", status, startedMs: counter, endedMs: null, resumedFrom };
}

describe("resumableRun", () => {
  it("offers the latest run when it was interrupted or stopped", () => {
    expect(resumableRun([run("interrupted", null, "a")])?.id).toBe("a");
    expect(resumableRun([run("stopped", null, "b")])?.id).toBe("b");
  });

  it("offers nothing for a run that is live or finished on its own, or when there is no history", () => {
    expect(resumableRun([])).toBeNull();
    expect(resumableRun([run("running")])).toBeNull();
    expect(resumableRun([run("finished")])).toBeNull();
  });

  it("only looks at the latest run, so an old interrupted run is not offered after a newer one ended", () => {
    expect(resumableRun([run("finished"), run("interrupted")])).toBeNull();
  });

  it("does not offer a run that was already continued", () => {
    const earlier = run("interrupted", null, "earlier");
    const continuation = run("running", "earlier");
    expect(resumableRun([continuation, earlier])).toBeNull();
    // Even if the history is read in another order, the continuation still counts.
    expect(resumableRun([earlier, continuation])).toBeNull();
  });

  it("offers the run again when its continuation failed to start", () => {
    const earlier = run("stopped", null, "earlier");
    const failed = run("failed", "earlier");
    expect(resumableRun([failed, earlier])?.id).toBe("earlier");
  });

  it("does not offer a run that failed to start at all", () => {
    expect(resumableRun([run("failed")])).toBeNull();
  });
});
