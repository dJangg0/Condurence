import { describe, expect, it } from "vitest";
import { defaultAgentData, defaultEdgeData, toFlow } from "./graph";
import { portId, portLeft, portsToDraw } from "./ports";
import type { OrchestrationGraph } from "../types/orchestration";

describe("portsToDraw", () => {
  it("shows one spare port on a node with no routes", () => {
    expect(portsToDraw([], "out")).toEqual(["out-0"]);
    expect(portsToDraw([], "in")).toEqual(["in-0"]);
  });

  it("shows each port in use, then one spare after the highest", () => {
    expect(portsToDraw(["out-0", "out-1"], "out")).toEqual(["out-0", "out-1", "out-2"]);
  });

  it("ignores ids from the other side and missing ids", () => {
    expect(portsToDraw(["in-0", null, undefined], "out")).toEqual(["out-0"]);
  });

  it("keeps a port after a gap left by a deleted route, and spares after the highest", () => {
    expect(portsToDraw(["out-0", "out-3"], "out")).toEqual(["out-0", "out-3", "out-4"]);
  });

  it("does not repeat a port used by two routes", () => {
    expect(portsToDraw(["out-1", "out-1"], "out")).toEqual(["out-1", "out-2"]);
  });
});

describe("portLeft", () => {
  it("spaces ports evenly along the side, leaving room at both ends", () => {
    expect(portLeft(0, 1)).toBe("50%");
    expect(portLeft(0, 3)).toBe("25%");
    expect(portLeft(1, 3)).toBe("50%");
    expect(portLeft(2, 3)).toBe("75%");
  });
});

describe("toFlow port ids", () => {
  const node = (id: string) => ({ id, type: "agentNode" as const, position: { x: 0, y: 0 }, data: defaultAgentData(id) });
  const graph: OrchestrationGraph = {
    version: 1,
    defaultWorktreeStrategy: "isolated",
    nodes: ["ceo", "designer", "senior-dev", "qa"].map(node),
    edges: [
      { id: "e1", source: "ceo", target: "designer", data: defaultEdgeData() },
      { id: "e2", source: "ceo", target: "senior-dev", data: defaultEdgeData() },
      { id: "e3", source: "senior-dev", target: "qa", data: { ...defaultEdgeData(), relationType: "verifies" } },
      { id: "e4", source: "qa", target: "senior-dev", data: { ...defaultEdgeData(), relationType: "verifies" } },
    ],
  };

  it("gives each route on a node its own port, numbered in file order", () => {
    const { edges } = toFlow(graph);
    const byId = Object.fromEntries(edges.map((edge) => [edge.id, edge]));
    expect(byId.e1.sourceHandle).toBe("out-0");
    expect(byId.e2.sourceHandle).toBe("out-1");
    expect(byId.e3.sourceHandle).toBe("out-0");
    expect(byId.e3.targetHandle).toBe("in-0");
    expect(byId.e4.targetHandle).toBe(portId("in", 1));
  });
});
