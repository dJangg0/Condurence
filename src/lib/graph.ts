import type { Connection, Edge, Node } from "@xyflow/react";
import {
  EFFORT_LEVELS,
  RELATION_LABELS,
  type AgentNodeData,
  type OrchestrationGraph,
  type RoutingEdgeData,
  type WorktreeMode,
} from "../types/orchestration";
import { portId, type PortSide } from "./ports";

export type AgentFlowNode = Node<AgentNodeData, "agentNode">;
export type RoutingFlowEdge = Edge<RoutingEdgeData>;

export const NODE_ID_PATTERN = /^[A-Za-z0-9_-]{1,32}$/;
export const MAX_RETRIES_LIMIT = 20;
/** Mirrors `MAX_MODEL_NAME_CHARS` in `src-tauri/src/graph/mod.rs`. */
export const MAX_MODEL_NAME_CHARS = 120;
/** Mirror `DEFAULT_SILENCE_TIMEOUT_SECS` and `MAX_SILENCE_TIMEOUT_SECS` in `src-tauri/src/graph/mod.rs`. */
export const DEFAULT_SILENCE_TIMEOUT_SEC = 20 * 60;
export const MAX_SILENCE_TIMEOUT_SEC = 24 * 60 * 60;

export function defaultAgentData(name = "New agent"): AgentNodeData {
  return {
    name,
    role: "",
    provider: "claude",
    model: "",
    effort: "",
    skills: [],
    contextPaths: [],
    systemPrompt: "",
    worktreeMode: "isolated",
    access: "read-write",
    status: "idle",
  };
}

export function defaultEdgeData(): RoutingEdgeData {
  return { relationType: "delegates_to", maxRetries: 3, requiresApproval: false };
}

/** Visual treatment per relation: solid for delegation, dashed for verification, dotted for escalation. */
export function edgePresentation(data: RoutingEdgeData): Partial<RoutingFlowEdge> {
  const color = data.requiresApproval ? "#f59e0b" : "#a1a1aa";
  const dash = data.relationType === "verifies" ? "6 4" : data.relationType === "escalates_to" ? "2 4" : undefined;
  const suffix = data.requiresApproval ? " · approval" : "";
  return {
    // Rendered by FlowEdge, which animates the line while agents are talking.
    type: "flow",
    label: `${RELATION_LABELS[data.relationType]} · ${data.maxRetries}×${suffix}`,
    style: { stroke: color, strokeWidth: 1.75, strokeDasharray: dash },
    labelStyle: { fill: "#d4d4d8", fontSize: 11 },
    labelBgStyle: { fill: "#18181b" },
    labelBgPadding: [6, 3],
    labelBgBorderRadius: 4,
    markerEnd: { type: "arrowclosed" as const, color },
  };
}

export function toFlow(graph: OrchestrationGraph): { nodes: AgentFlowNode[]; edges: RoutingFlowEdge[] } {
  // Ports are numbered per node in the order its routes appear in the file. They are not saved (see ports.ts).
  const outgoing = new Map<string, number>();
  const incoming = new Map<string, number>();
  const next = (counts: Map<string, number>, node: string, side: PortSide): string => {
    const index = counts.get(node) ?? 0;
    counts.set(node, index + 1);
    return portId(side, index);
  };
  return {
    nodes: graph.nodes.map((node) => ({
      id: node.id,
      type: "agentNode",
      position: node.position,
      data: node.data,
    })),
    edges: graph.edges.map((edge) => ({
      id: edge.id,
      source: edge.source,
      target: edge.target,
      sourceHandle: next(outgoing, edge.source, "out"),
      targetHandle: next(incoming, edge.target, "in"),
      data: edge.data,
      ...edgePresentation(edge.data),
    })),
  };
}

function withoutEmptyRole(data: AgentNodeData): AgentNodeData {
  if (data.roleId) return data;
  const { roleId: _unused, ...rest } = data;
  return rest;
}

/** Builds the persisted shape. Runtime status is dropped so saves stay deterministic. */
export function fromFlow(
  nodes: AgentFlowNode[],
  edges: RoutingFlowEdge[],
  defaultWorktreeStrategy: WorktreeMode,
): OrchestrationGraph {
  return {
    version: 1,
    defaultWorktreeStrategy,
    nodes: nodes.map((node) => ({
      id: node.id,
      type: "agentNode",
      position: { x: Math.round(node.position.x), y: Math.round(node.position.y) },
      // An empty role is left out, as the backend leaves it out, so choosing Custom does not make the file differ.
      data: withoutEmptyRole({ ...node.data, status: "idle" }),
    })),
    edges: edges.map((edge) => ({
      id: edge.id,
      source: edge.source,
      target: edge.target,
      data: {
        relationType: edge.data?.relationType ?? "delegates_to",
        maxRetries: edge.data?.maxRetries ?? 0,
        requiresApproval: edge.data?.requiresApproval ?? false,
        // Left out while unset, as the backend leaves it out, so saving does not touch a topology that never used it.
        ...(edge.data?.silenceTimeoutSec ? { silenceTimeoutSec: edge.data.silenceTimeoutSec } : {}),
      },
    })),
  };
}

/** Mirrors the backend validation so problems surface before a save round-trip. */
export function validateGraph(graph: OrchestrationGraph): string[] {
  const problems: string[] = [];
  const ids = new Set<string>();
  for (const node of graph.nodes) {
    if (!NODE_ID_PATTERN.test(node.id)) {
      problems.push(`Node id "${node.id}" must be 1-32 letters, digits, "-" or "_".`);
    }
    if (ids.has(node.id)) problems.push(`Duplicate node id "${node.id}".`);
    ids.add(node.id);
    if (!node.data.name.trim()) problems.push(`Node "${node.id}" needs a name.`);
    if (/[\s\u0000-\u001f\u007f]/.test(node.data.model) || [...node.data.model].length > MAX_MODEL_NAME_CHARS) {
      problems.push(`Node "${node.id}" has a model name that must be one word of up to ${MAX_MODEL_NAME_CHARS} characters.`);
    }
    if (node.data.effort && !(EFFORT_LEVELS as readonly string[]).includes(node.data.effort)) {
      problems.push(`Node "${node.id}" has unknown effort "${node.data.effort}".`);
    }
  }
  const edgeIds = new Set<string>();
  for (const edge of graph.edges) {
    if (edgeIds.has(edge.id)) problems.push(`Duplicate edge id "${edge.id}".`);
    edgeIds.add(edge.id);
    if (!ids.has(edge.source) || !ids.has(edge.target)) {
      problems.push(`Edge "${edge.id}" references a missing node.`);
    }
    if (edge.source === edge.target) problems.push(`Edge "${edge.id}" connects a node to itself.`);
    if (!Number.isInteger(edge.data.maxRetries) || edge.data.maxRetries < 0 || edge.data.maxRetries > MAX_RETRIES_LIMIT) {
      problems.push(`Edge "${edge.id}" maxRetries must be an integer from 0 to ${MAX_RETRIES_LIMIT}.`);
    }
    const silence = edge.data.silenceTimeoutSec ?? 0;
    if (!Number.isInteger(silence) || silence < 0 || silence > MAX_SILENCE_TIMEOUT_SEC) {
      problems.push(`Edge "${edge.id}" silenceTimeoutSec must be an integer from 0 to ${MAX_SILENCE_TIMEOUT_SEC}.`);
    }
  }
  return problems;
}

/** Lower-cases a display name into a valid, unused node id. */
export function uniqueNodeId(name: string, existing: Iterable<string>): string {
  const taken = new Set(existing);
  const base =
    name
      .toLowerCase()
      .replace(/[^a-z0-9_-]+/g, "-")
      .replace(/^-+|-+$/g, "")
      .slice(0, 28) || "agent";
  if (!taken.has(base)) return base;
  let counter = 2;
  while (taken.has(`${base}-${counter}`)) counter += 1;
  return `${base}-${counter}`;
}

/** Nodes that nothing delegates to are natural roots; falls back to all nodes. */
export function rootCandidates(nodes: AgentFlowNode[], edges: RoutingFlowEdge[]): string[] {
  const delegatedTo = new Set(
    edges.filter((edge) => edge.data?.relationType === "delegates_to").map((edge) => edge.target),
  );
  const roots = nodes.filter((node) => !delegatedTo.has(node.id)).map((node) => node.id);
  return roots.length > 0 ? roots : nodes.map((node) => node.id);
}

export function hasDuplicateEdge(edges: RoutingFlowEdge[], source: string, target: string, relation: string): boolean {
  return edges.some(
    (edge) => edge.source === source && edge.target === target && edge.data?.relationType === relation,
  );
}

/**
 * Moves one end of an existing route to the port a drag ended on. The route keeps its id, relation and
 * settings. Returns the same array when the move is refused: no port, a self-loop, or a duplicate route.
 */
export function reconnectRoute(edges: RoutingFlowEdge[], edgeId: string, connection: Connection): RoutingFlowEdge[] {
  const edge = edges.find((candidate) => candidate.id === edgeId);
  const { source, target, sourceHandle, targetHandle } = connection;
  if (!edge || !source || !target || !sourceHandle || !targetHandle || source === target) return edges;
  const relation = edge.data?.relationType ?? "delegates_to";
  if (hasDuplicateEdge(edges.filter((candidate) => candidate.id !== edgeId), source, target, relation)) return edges;
  return edges.map((candidate) =>
    candidate.id === edgeId ? { ...candidate, source, target, sourceHandle, targetHandle } : candidate,
  );
}

/** Settings that are valid but cost a lot or cannot do what the agent's name promises. Shown, never blocking. */
export function nodeWarnings(data: AgentNodeData): string[] {
  const warnings: string[] = [];
  if (data.effort === "max" || data.effort === "ultra" || data.effort === "xhigh") {
    warnings.push(
      `Effort "${data.effort}" can spend tens of thousands of output tokens thinking before the first edit. "medium" or "high" is usually enough, and it counts against your plan limit on every attempt, including ones a stop cuts off.`,
    );
  }
  if (isReadOnlyChecker(data)) {
    warnings.push(
      'This agent looks like a checker but is read-only, so it cannot run a shell command and every "run the tests" task comes back blocked. Set access to "Run checks, no edits".',
    );
  }
  return warnings;
}

/** An agent that looks like a checker (debugger, QA, tester) but is read-only, so it cannot run the checks. */
export function isReadOnlyChecker(data: AgentNodeData): boolean {
  return data.access === "read-only" && /debug|qa|test|verif/i.test(`${data.name} ${data.role}`);
}
