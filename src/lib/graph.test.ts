import { describe, expect, it } from "vitest";
import {
  defaultAgentData,
  edgePresentation,
  fromFlow,
  hasDuplicateEdge,
  isReadOnlyChecker,
  nodeWarnings,
  reconnectRoute,
  rootCandidates,
  toFlow,
  uniqueNodeId,
  validateGraph,
  type AgentFlowNode,
} from "./graph";
import type { OrchestrationGraph } from "../types/orchestration";

const sample: OrchestrationGraph = {
  version: 1,
  defaultWorktreeStrategy: "isolated",
  nodes: [
    {
      id: "ceo",
      type: "agentNode",
      position: { x: 260, y: 40 },
      data: {
        name: "CEO / Architect",
        role: "Primary Orchestrator",
        provider: "claude",
        model: "opus",
        effort: "low",
        skills: ["spec-planner"],
        contextPaths: ["AGENTS.md"],
        systemPrompt: "Decompose.",
        worktreeMode: "shared",
        access: "read-write",
        status: "idle",
      },
    },
    {
      id: "senior-dev",
      type: "agentNode",
      position: { x: 80, y: 260 },
      data: {
        name: "Senior Developer",
        role: "Implementation",
        provider: "claude",
        model: "sonnet",
        effort: "",
        skills: [],
        contextPaths: [],
        systemPrompt: "",
        worktreeMode: "isolated",
        access: "read-write",
        status: "idle",
      },
    },
  ],
  edges: [
    {
      id: "e-ceo-senior-dev",
      source: "ceo",
      target: "senior-dev",
      data: { relationType: "delegates_to", maxRetries: 3, requiresApproval: false },
    },
  ],
};

describe("graph conversion", () => {
  it("round-trips the persisted shape through React Flow state", () => {
    const { nodes, edges } = toFlow(sample);
    const back = fromFlow(nodes, edges, "isolated");
    expect(back).toEqual(sample);
  });

  it("drops runtime status when persisting", () => {
    const { nodes, edges } = toFlow(sample);
    const running: AgentFlowNode[] = nodes.map((node) => ({ ...node, data: { ...node.data, status: "running" } }));
    const saved = fromFlow(running, edges, "shared");
    expect(saved.nodes.every((node) => node.data.status === "idle")).toBe(true);
    expect(saved.defaultWorktreeStrategy).toBe("shared");
  });

  it("rounds dragged positions to whole pixels", () => {
    const { nodes, edges } = toFlow(sample);
    const moved = nodes.map((node) => ({ ...node, position: { x: 10.7, y: 3.2 } }));
    expect(fromFlow(moved, edges, "isolated").nodes[0].position).toEqual({ x: 11, y: 3 });
  });

  it("styles verification edges dashed and approval edges amber", () => {
    const dashed = edgePresentation({ relationType: "verifies", maxRetries: 2, requiresApproval: false });
    expect(dashed.style?.strokeDasharray).toBe("6 4");
    const gated = edgePresentation({ relationType: "escalates_to", maxRetries: 1, requiresApproval: true });
    expect(gated.style?.stroke).toBe("#f59e0b");
    expect(String(gated.label)).toContain("approval");
  });
});

describe("reasoning effort", () => {
  it("survives the canvas round trip and is validated", () => {
    const flow = toFlow(sample);
    expect(flow.nodes[0].data.effort).toBe("low");
    expect(fromFlow(flow.nodes, flow.edges, "isolated").nodes[0].data.effort).toBe("low");

    const broken = structuredClone(sample);
    broken.nodes[0].data.effort = "turbo";
    expect(validateGraph(broken)).toContain('Node "ceo" has unknown effort "turbo".');
  });
});

describe("silence limit", () => {
  it("survives the canvas round trip, and is left out of the saved file while unset", () => {
    const limited = structuredClone(sample);
    limited.edges[0].data.silenceTimeoutSec = 300;
    const flow = toFlow(limited);
    expect(fromFlow(flow.nodes, flow.edges, "isolated")).toEqual(limited);

    // An edge that never set one keeps the saved shape it always had.
    const plain = toFlow(sample);
    expect(Object.keys(fromFlow(plain.nodes, plain.edges, "isolated").edges[0].data)).not.toContain("silenceTimeoutSec");

    // Typing 0 into the inspector goes back to "unset", not to a limit of zero.
    const cleared = toFlow(limited);
    cleared.edges[0].data = { ...cleared.edges[0].data!, silenceTimeoutSec: 0 };
    expect(fromFlow(cleared.nodes, cleared.edges, "isolated")).toEqual(sample);
  });

  it("is validated like the backend does", () => {
    const edgeWith = (silenceTimeoutSec: number): OrchestrationGraph => ({
      ...sample,
      edges: [{ ...sample.edges[0], data: { ...sample.edges[0].data, silenceTimeoutSec } }],
    });
    expect(validateGraph(edgeWith(0))).toEqual([]);
    expect(validateGraph(edgeWith(24 * 60 * 60))).toEqual([]);
    expect(validateGraph(edgeWith(24 * 60 * 60 + 1)).some((p) => p.includes("silenceTimeoutSec"))).toBe(true);
    expect(validateGraph(edgeWith(-5)).some((p) => p.includes("silenceTimeoutSec"))).toBe(true);
    expect(validateGraph(edgeWith(1.5)).some((p) => p.includes("silenceTimeoutSec"))).toBe(true);
  });
});

describe("validateGraph", () => {
  it("accepts the sample topology", () => {
    expect(validateGraph(sample)).toEqual([]);
  });

  it("flags bad ids, dangling edges, self-loops and retry limits", () => {
    const broken: OrchestrationGraph = {
      ...sample,
      nodes: [{ ...sample.nodes[0], id: "has space" }, sample.nodes[1]],
      edges: [
        { ...sample.edges[0], target: "ghost" },
        { id: "loop", source: "senior-dev", target: "senior-dev", data: { relationType: "verifies", maxRetries: 99, requiresApproval: false } },
      ],
    };
    const problems = validateGraph(broken);
    expect(problems.some((p) => p.includes("has space"))).toBe(true);
    expect(problems.some((p) => p.includes("missing node"))).toBe(true);
    expect(problems.some((p) => p.includes("itself"))).toBe(true);
    expect(problems.some((p) => p.includes("maxRetries"))).toBe(true);
  });
});

describe("authoring helpers", () => {
  it("generates unique, valid node ids", () => {
    expect(uniqueNodeId("Senior Developer", [])).toBe("senior-developer");
    expect(uniqueNodeId("Senior Developer", ["senior-developer"])).toBe("senior-developer-2");
    expect(uniqueNodeId("!!!", [])).toBe("agent");
    expect(uniqueNodeId("x".repeat(80), []).length).toBeLessThanOrEqual(28);
  });

  it("prefers nodes nothing delegates to as roots", () => {
    const { nodes, edges } = toFlow(sample);
    expect(rootCandidates(nodes, edges)).toEqual(["ceo"]);
  });

  it("detects duplicate relations between the same pair", () => {
    const { edges } = toFlow(sample);
    expect(hasDuplicateEdge(edges, "ceo", "senior-dev", "delegates_to")).toBe(true);
    expect(hasDuplicateEdge(edges, "ceo", "senior-dev", "verifies")).toBe(false);
  });
});

describe("reconnectRoute", () => {
  const agent = (id: string) => ({ id, type: "agentNode" as const, position: { x: 0, y: 0 }, data: defaultAgentData(id) });
  const route = (id: string, source: string, target: string) => ({
    id,
    source,
    target,
    data: { relationType: "delegates_to" as const, maxRetries: 3, requiresApproval: false },
  });
  const flow = (edges: ReturnType<typeof route>[]) =>
    toFlow({ version: 1, defaultWorktreeStrategy: "isolated", nodes: ["ceo", "dev", "qa"].map(agent), edges }).edges;
  const drop = (source: string, target: string, sourceHandle: string | null, targetHandle: string | null) =>
    ({ source, target, sourceHandle, targetHandle }) as Parameters<typeof reconnectRoute>[2];

  it("moves one end of a route to the port it was dropped on and keeps its identity", () => {
    const edges = flow([route("e1", "ceo", "dev")]);
    const moved = reconnectRoute(edges, "e1", drop("ceo", "qa", "out-0", "in-0"));
    expect(moved[0]).toMatchObject({ id: "e1", source: "ceo", target: "qa", sourceHandle: "out-0", targetHandle: "in-0" });
    expect(moved[0].data).toEqual(edges[0].data);
  });

  it("refuses a self-loop and leaves the topology as it was", () => {
    const edges = flow([route("e1", "ceo", "dev")]);
    expect(reconnectRoute(edges, "e1", drop("ceo", "ceo", "out-0", "in-0"))).toBe(edges);
  });

  it("refuses a move that would duplicate another route with the same relation", () => {
    const edges = flow([route("e1", "ceo", "dev"), route("e2", "ceo", "qa")]);
    expect(reconnectRoute(edges, "e1", drop("ceo", "qa", "out-0", "in-0"))).toBe(edges);
  });

  it("refuses a drop that did not land on a port, or an unknown route", () => {
    const edges = flow([route("e1", "ceo", "dev")]);
    expect(reconnectRoute(edges, "e1", drop("ceo", "qa", null, "in-0"))).toBe(edges);
    expect(reconnectRoute(edges, "missing", drop("ceo", "qa", "out-0", "in-0"))).toBe(edges);
  });
});

describe("nodeWarnings", () => {
  it("warns about a costly effort and about a checker that cannot run commands", () => {
    const base = defaultAgentData("Debugger & QA");
    expect(nodeWarnings({ ...base, effort: "", access: "verify" })).toEqual([]);
    expect(nodeWarnings({ ...base, effort: "max", access: "verify" })[0]).toContain('Effort "max"');
    expect(nodeWarnings({ ...base, effort: "high", access: "read-only" })[0]).toContain("cannot run a shell command");
    expect(isReadOnlyChecker({ ...base, access: "read-only" })).toBe(true);
    expect(isReadOnlyChecker({ ...base, access: "verify" })).toBe(false);
    expect(nodeWarnings({ ...defaultAgentData("Senior Developer"), access: "read-only", effort: "high" })).toEqual([]);
  });
});
