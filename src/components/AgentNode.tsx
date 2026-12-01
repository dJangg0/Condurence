import { useEffect } from "react";
import { Handle, Position, useNodeConnections, useUpdateNodeInternals, type NodeProps } from "@xyflow/react";
import { PROVIDER_LABELS, type NodeStatus } from "../types/orchestration";
import type { AgentFlowNode } from "../lib/graph";
import { portLeft, portsToDraw } from "../lib/ports";
import { ProviderIcon } from "./ProviderIcon";
import { PROVIDER_ACCENT } from "./providerLogos";

const STATUS: Record<NodeStatus, { dot: string; label: string }> = {
  idle: { dot: "bg-zinc-500", label: "Idle" },
  running: { dot: "bg-blue-400 animate-pulse", label: "Running" },
  waiting_approval: { dot: "bg-amber-400 animate-pulse", label: "Waiting for approval" },
  error: { dot: "bg-red-500", label: "Error" },
};

const HANDLE_STYLE = { background: "#a1a1aa", width: 8, height: 8, border: "2px solid #18181b" };

/** Railway-style service card: provider accent rail, role, live status and routing mode. */
export function AgentNode({ id, data, selected }: NodeProps<AgentFlowNode>) {
  const status = STATUS[data.status];
  // One port per route on each side, plus a spare, so the card grows with its routes.
  const routesOut = useNodeConnections({ handleType: "source" });
  const routesIn = useNodeConnections({ handleType: "target" });
  const outPorts = portsToDraw(routesOut.map((route) => route.sourceHandle), "out");
  const inPorts = portsToDraw(routesIn.map((route) => route.targetHandle), "in");
  // React Flow measures a node's ports when it appears or resizes. A port drawn later (the spare after a
  // new route) is otherwise unmeasured, so a drag from it connects to nothing. Re-measure when the ports change.
  const updateNodeInternals = useUpdateNodeInternals();
  const portKey = `${inPorts.join(",")}|${outPorts.join(",")}`;
  useEffect(() => {
    updateNodeInternals(id);
  }, [id, portKey, updateNodeInternals]);
  return (
    <div
      className={`w-60 rounded-lg border bg-zinc-900 shadow-lg shadow-black/40 transition-colors ${
        selected
          ? "border-indigo-400 ring-2 ring-indigo-500/30"
          : data.status === "running"
            ? "animate-pulse border-blue-400 ring-2 ring-blue-500/40"
            : data.status === "waiting_approval"
              ? "animate-pulse border-amber-400 ring-2 ring-amber-500/40"
              : data.status === "error"
                ? "border-red-500/70"
                : "border-zinc-700 hover:border-zinc-500"
      }`}
    >
      {inPorts.map((port, index) => (
        <Handle
          key={port}
          id={port}
          type="target"
          position={Position.Top}
          style={{ ...HANDLE_STYLE, left: portLeft(index, inPorts.length) }}
        />
      ))}
      <div className="flex">
        <div className={`w-1.5 shrink-0 rounded-l-lg ${PROVIDER_ACCENT[data.provider]}`} aria-hidden />
        <div className="min-w-0 flex-1 p-3">
          <div className="flex items-center justify-between gap-2">
            <span className="truncate text-sm font-semibold text-zinc-100">{data.name}</span>
            <span className={`h-2.5 w-2.5 shrink-0 rounded-full ${status.dot}`} title={status.label} aria-label={status.label} />
          </div>
          <div className="mt-0.5 truncate text-xs text-zinc-400">{data.role || "No role mandate"}</div>
          <div className="mt-2.5 flex flex-wrap items-center gap-1.5 text-[10px] font-medium uppercase tracking-wide">
            <span
              className="inline-flex items-center gap-1.5 rounded bg-zinc-800 px-1.5 py-0.5 text-zinc-300"
              title={PROVIDER_LABELS[data.provider]}
            >
              <ProviderIcon provider={data.provider} size="sm" />
              {data.provider}
              {data.model ? ` · ${data.model}` : ""}{data.effort ? ` · ${data.effort}` : ""}
            </span>
            <span
              className={`rounded px-1.5 py-0.5 ${
                data.worktreeMode === "isolated" ? "bg-indigo-500/15 text-indigo-300" : "bg-zinc-800 text-zinc-400"
              }`}
            >
              {data.worktreeMode}
            </span>
          </div>
        </div>
      </div>
      {outPorts.map((port, index) => (
        <Handle
          key={port}
          id={port}
          type="source"
          position={Position.Bottom}
          style={{ ...HANDLE_STYLE, left: portLeft(index, outPorts.length) }}
        />
      ))}
    </div>
  );
}
