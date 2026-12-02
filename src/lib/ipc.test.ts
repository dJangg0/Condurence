import { beforeEach, describe, expect, it, vi } from "vitest";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({ invoke }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn() }));

import { ipc } from "./ipc";

describe("startOrchestrationRun", () => {
  beforeEach(() => invoke.mockReset().mockResolvedValue("run-1"));

  it("does not ask for a plan first unless the caller does", async () => {
    await ipc.startOrchestrationRun("/repo", "ceo", "goal");
    expect(invoke).toHaveBeenCalledWith("start_orchestration_run", {
      repoPath: "/repo",
      rootNodeId: "ceo",
      userGoal: "goal",
      unattended: false,
      planFirst: false,
    });
  });

  it("passes Plan first through to the backend", async () => {
    await ipc.startOrchestrationRun("/repo", "ceo", "goal", true, true);
    expect(invoke).toHaveBeenCalledWith(
      "start_orchestration_run",
      expect.objectContaining({ unattended: true, planFirst: true }),
    );
  });
});
