import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import {
  Background,
  BackgroundVariant,
  Controls,
  ReactFlow,
  useEdgesState,
  useNodesState,
  type Connection,
} from "@xyflow/react";
import "@xyflow/react/dist/style.css";
import { AgentNode } from "./AgentNode";
import { EdgeFlowContext, FlowEdge } from "./FlowEdge";
import { EdgeInspector, NodeInspector } from "./Inspector";
import { ApprovalQueue, RunLogPane, type LogLine } from "./RunPanel";
import { ResumeRunButton } from "./ResumeRunButton";
import { RunTabs, type AgentTab } from "./RunTabs";
import { ShellTabs } from "./ShellTabs";
import type { Role, RoleInfo } from "../lib/roles";
import type { Session } from "./WorkspaceView";
import { nextShellLabel } from "../lib/terminals";
import { TaskLedger } from "./TaskLedger";
import { applyLedgerEvent, EMPTY_LEDGER, ledgerFromEvents, type Ledger } from "../lib/ledger";
import { TerminalPane } from "./TerminalPane";
import { PaneHandle } from "./PaneHandle";
import { UsageMeter } from "./UsageMeter";
import { ChangesButton } from "./ChangesButton";
import { ChangesPanel, type ReviewSlot } from "./ChangesPanel";
import { useRunChangeCount } from "../lib/useRunChangeCount";
import { transcriptItems } from "../lib/history";
import { goalSubmit } from "../lib/goalInput";
import { events, ipc, newSessionId } from "../lib/ipc";
import { describeHandoff } from "../lib/handoff";
import { describeResume, describeWatchdog } from "../lib/journal";
import { resumableRun } from "../lib/resume";
import { readPreferences } from "../lib/preferences";
import { announce } from "../lib/sounds";
import {
  applyStatus as applyEdgeStatus,
  applyToolCall,
  applyToolResult,
  clearEdges,
  returningEdgeIds,
  type EdgeFlowState,
} from "../lib/flow";
import {
  defaultAgentData,
  defaultEdgeData,
  edgePresentation,
  fromFlow,
  hasDuplicateEdge,
  reconnectRoute,
  rootCandidates,
  toFlow,
  uniqueNodeId,
  validateGraph,
  type AgentFlowNode,
  type RoutingFlowEdge,
} from "../lib/graph";
import {
  RELATION_LABELS,
  type AgentNodeData,
  type ApprovalRequestEvent,
  type ProviderUsage,
  type RunRecord,
  type RoutingEdgeData,
  type RunEvent,
  type WorktreeMode,
} from "../types/orchestration";

const NODE_TYPES = { agentNode: AgentNode };
const EDGE_TYPES = { flow: FlowEdge };
/** How often the usage meter re-reads provider logs while a run is live. */
const USAGE_POLL_MS = 4000;
/** Starting sizes of the terminal and run-log pane, and the smallest each may be dragged to. */
const DEFAULT_BOTTOM_HEIGHT = 288;
const DEFAULT_LOG_WIDTH = 384;
const MIN_BOTTOM_HEIGHT = 120;
const MIN_CANVAS_HEIGHT = 200;
const MIN_LOG_WIDTH = 220;
const MIN_TERMINAL_WIDTH = 280;

type Notice = { tone: "info" | "error"; text: string };
type Selection = { kind: "node" | "edge"; id: string } | null;
type ActiveRun = { runId: string; rootId: string };

function describeJournalEntry(kind: string, payload: Record<string, unknown>, nodeId: string | null): string {
  switch (kind) {
    case "status":
      return `status → ${String(payload.status)}`;
    case "mcp_call":
      return `tool call ${String(payload.tool)}`;
    case "approval":
      return payload.approved ? "approval granted" : "approval rejected";
    case "handoff":
      return describeHandoff(payload, nodeId);
    case "watchdog":
      return describeWatchdog(payload, nodeId);
    case "resume":
      return describeResume(payload);
    case "gate": {
      const verdict = payload.passed ? "passed" : payload.timedOut ? "timed out" : `failed (exit ${String(payload.exitCode)})`;
      return `gate ${String(payload.gate)} ${verdict}`;
    }
    default:
      return kind;
  }
}

/**
 * Topology editor plus run controls. Nodes are railway-style cards; edges are routing rules.
 *
 * The canvas stays mounted while the user is in another view, so a run's progress is not lost.
 * `active` is false then: the run keeps listening, but the timers that only matter to someone
 * looking, and the save shortcut, stand down.
 */
export function OrchestrationCanvas({
  repoPath,
  active = true,
  shells = [],
  onShellStart = () => undefined,
  onShellEnd = () => undefined,
}: {
  repoPath: string;
  active?: boolean;
  /** The terminal sessions open in this workspace, owned by the app so they outlive the view. */
  shells?: Session[];
  onShellStart?: (session: Session) => void;
  onShellEnd?: (id: string) => void;
}) {
  const [nodes, setNodes, onNodesChange] = useNodesState<AgentFlowNode>([]);
  const [edges, setEdges, onEdgesChange] = useEdgesState<RoutingFlowEdge>([]);
  const [worktreeDefault, setWorktreeDefault] = useState<WorktreeMode>("isolated");
  // Dirty is derived: the persisted-shape snapshot differs from what was last loaded or saved.
  const [savedSnapshot, setSavedSnapshot] = useState("");
  const snapshot = useMemo(
    () => JSON.stringify(fromFlow(nodes, edges, worktreeDefault)),
    [nodes, edges, worktreeDefault],
  );
  const dirty = snapshot !== savedSnapshot;
  const logSequence = useRef(0);
  const [selection, setSelection] = useState<Selection>(null);
  const [notice, setNotice] = useState<Notice | null>(null);
  const [rootId, setRootId] = useState("");
  const [goal, setGoal] = useState("");
  // The roles to pick from: built in, and the ones in this workspace's `.orchestrator/roles/`.
  const [roles, setRoles] = useState<RoleInfo[]>([]);
  const [brokenRoles, setBrokenRoles] = useState<string[]>([]);
  const loadRoles = useCallback(async () => {
    try {
      const listed = await ipc.listRoles(repoPath);
      setRoles(listed.roles);
      setBrokenRoles(listed.broken);
    } catch {
      // The dropdown then offers Custom only. A run still checks the roles it uses.
    }
  }, [repoPath]);
  useEffect(() => {
    void loadRoles();
  }, [loadRoles]);
  const createRole = useCallback(
    async (role: Role) => {
      const saved = await ipc.saveRole(repoPath, role);
      await loadRoles();
      return saved;
    },
    [repoPath, loadRoles],
  );
  const setupRoleFiles = useCallback(async () => {
    await ipc.scaffoldRoleContext(repoPath);
    await loadRoles();
  }, [repoPath, loadRoles]);
  // On by default: the team runs commands without prompts, and the CEO asks its questions first, so the
  // user is asked once, up front, and then the work goes straight through. Untick it to be asked as it goes.
  const [unattended, setUnattended] = useState(true);
  // Off by default: the CEO sizes the goal and does a small one itself. Tick it to review a plan first.
  const [planFirst, setPlanFirst] = useState(false);
  const goalRef = useRef<HTMLTextAreaElement>(null);
  // The goal field grows with its text, up to the height cap in its class.
  useLayoutEffect(() => {
    const field = goalRef.current;
    if (!field) return;
    field.style.height = "auto";
    field.style.height = `${field.scrollHeight}px`;
  }, [goal]);
  const [run, setRun] = useState<ActiveRun | null>(null);
  const [busy, setBusy] = useState(false);
  const [sessions, setSessions] = useState<Record<string, string>>({});
  const [focusNodeId, setFocusNodeId] = useState<string | null>(null);
  // The shell shown in the terminal area. While one is, Follow still moves the agent focus underneath
  // but does not pull the terminal away from what the user is typing.
  const [shellFocusId, setShellFocusId] = useState<string | null>(null);
  const shownShell = shells.find((shell) => shell.id === shellFocusId) ?? null;
  const [log, setLog] = useState<LogLine[]>([]);
  // The task ledger, folded from the same journal events as the log, and which of the two the right panel shows.
  const [ledger, setLedger] = useState<Ledger>(EMPTY_LEDGER);
  const [rightPanel, setRightPanel] = useState<"log" | "tasks">("log");
  // Sizes of the bottom pane, changed by dragging its handles. Measured bounds are read from these refs.
  const [bottomHeight, setBottomHeight] = useState(DEFAULT_BOTTOM_HEIGHT);
  const [logWidth, setLogWidth] = useState(DEFAULT_LOG_WIDTH);
  const rootRef = useRef<HTMLDivElement>(null);
  const paneRowRef = useRef<HTMLDivElement>(null);
  const [approvals, setApprovals] = useState<ApprovalRequestEvent[]>([]);
  // Usage for the latest run, live while it runs and kept after it stops.
  const [usageRunId, setUsageRunId] = useState<string | null>(null);
  const [usage, setUsage] = useState<ProviderUsage[]>([]);
  // Past runs of this repository. They are not listed on screen. The Changes button and the review
  // pane read the latest of them.
  const [runs, setRuns] = useState<RunRecord[]>([]);
  // The full-width review pane: the run it belongs to, and the workspace it opened on (none: the first).
  const [changesFor, setChangesFor] = useState<{ runId: string; path: string | null } | null>(null);
  // The review terminals by workspace path. They live here, not in the panel, so a review outlives the panel.
  const [reviews, setReviews] = useState<Record<string, ReviewSlot>>({});
  // The journal of the run under review, whose handoffs a review can be given.
  const [reviewEvents, setReviewEvents] = useState<RunEvent[]>([]);
  // Run progress: which edges are carrying a message, when each agent started, and its last result.
  const [edgeFlow, setEdgeFlow] = useState<EdgeFlowState>({});
  const [startedAt, setStartedAt] = useState<Record<string, number>>({});
  const [summaries, setSummaries] = useState<Record<string, string>>({});
  const [follow, setFollow] = useState(true);
  const [now, setNow] = useState(() => Date.now());
  const nodesRef = useRef(nodes);
  const edgesRef = useRef(edges);
  const followRef = useRef(follow);
  const focusRef = useRef(focusNodeId);
  // Set once the orchestrator has left. Delegates stopped with it then end quietly, without a sound each.
  const runEndedRef = useRef(false);

  useEffect(() => {
    nodesRef.current = nodes;
  }, [nodes]);
  useEffect(() => {
    edgesRef.current = edges;
  }, [edges]);
  useEffect(() => {
    followRef.current = follow;
  }, [follow]);
  useEffect(() => {
    focusRef.current = focusNodeId;
  }, [focusNodeId]);

  // A result that has returned to its caller stops animating after a moment.
  useEffect(() => {
    const returning = returningEdgeIds(edgeFlow);
    if (returning.length === 0) return;
    const timer = setTimeout(() => setEdgeFlow((current) => clearEdges(current, returning)), 2500);
    return () => clearTimeout(timer);
  }, [edgeFlow]);

  // Tick once a second while a run is active and in view, so elapsed times keep counting.
  useEffect(() => {
    if (!run || !active) return;
    setNow(Date.now());
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, [run, active]);

  // Load the topology from disk whenever the repository changes.
  useEffect(() => {
    let cancelled = false;
    ipc
      .loadGraph(repoPath)
      .then((graph) => {
        if (cancelled) return;
        const flow = toFlow(graph);
        setNodes(flow.nodes);
        setEdges(flow.edges);
        setWorktreeDefault(graph.defaultWorktreeStrategy);
        setRootId(rootCandidates(flow.nodes, flow.edges)[0] ?? "");
        setSavedSnapshot(JSON.stringify(fromFlow(flow.nodes, flow.edges, graph.defaultWorktreeStrategy)));
        setSelection(null);
        setNotice({ tone: "info", text: "Topology loaded from .orchestrator/graph.json" });
      })
      .catch((error: unknown) => {
        if (!cancelled) setNotice({ tone: "error", text: String(error) });
      });
    return () => {
      cancelled = true;
    };
  }, [repoPath, setNodes, setEdges]);

  // While a run is active, mirror node statuses and collect run events.
  useEffect(() => {
    if (!run) return;
    let disposed = false;
    runEndedRef.current = false;
    const unlisteners: Array<() => void> = [];
    const track = (unlisten: () => void) => {
      if (disposed) unlisten();
      else unlisteners.push(unlisten);
    };
    const { runId } = run;

    const applyStatus = (nodeId: string, status: AgentNodeData["status"], sessionId?: string | null) => {
      setNodes((current) =>
        current.map((node) => (node.id === nodeId ? { ...node, data: { ...node.data, status } } : node)),
      );
      if (sessionId) setSessions((current) => ({ ...current, [nodeId]: sessionId }));
    };

    const flowEdges = () =>
      edgesRef.current.map((edge) => ({
        id: edge.id,
        source: edge.source,
        target: edge.target,
        relationType: edge.data?.relationType ?? ("delegates_to" as const),
      }));

    for (const node of nodesRef.current) {
      void events
        .nodeStatus(node.id, (payload) => {
          if (payload.runId !== runId) return;
          applyStatus(node.id, payload.status, payload.sessionId);
          setEdgeFlow((current) => applyEdgeStatus(current, flowEdges(), node.id, payload.status));
          if (node.id === run.rootId && (payload.status === "idle" || payload.status === "error")) {
            // The orchestrator only leaves when the run ends, and ending it stops every delegate, so
            // no message is still in flight and no agent is still running. Clear what is left on screen.
            runEndedRef.current = true;
            announce("done", readPreferences().sounds);
            setEdgeFlow({});
            setNodes((current) =>
              current.map((other) =>
                other.data.status === "running" || other.data.status === "waiting_approval"
                  ? { ...other, data: { ...other.data, status: "idle" } }
                  : other,
              ),
            );
          }
          if (node.id !== run.rootId && (payload.status === "idle" || payload.status === "error") && !runEndedRef.current) {
            announce("task", readPreferences().sounds);
          }
          if (payload.status === "running") setStartedAt((current) => ({ ...current, [node.id]: Date.now() }));
          const headline = payload.summary;
          if (headline && (payload.status === "idle" || payload.status === "error")) {
            setSummaries((current) => ({ ...current, [node.id]: headline }));
          }
          // Follow the work: show the agent that just started, and return to the orchestrator after.
          if (!followRef.current) return;
          if (payload.status === "running" && payload.sessionId && node.id !== run.rootId) {
            setFocusNodeId(node.id);
          } else if ((payload.status === "idle" || payload.status === "error") && node.id !== run.rootId) {
            setTimeout(() => {
              if (followRef.current && focusRef.current === node.id) setFocusNodeId(run.rootId);
            }, 1500);
          }
        })
        .then(track);
    }
    void events
      .runLog(runId, (entry) => {
        if (entry.kind === "mcp_call" && entry.nodeId && typeof entry.payload.tool === "string") {
          const caller = entry.nodeId;
          const tool = entry.payload.tool;
          setEdgeFlow((current) => applyToolCall(current, flowEdges(), caller, tool));
        }
        if (entry.kind === "mcp_result" && entry.nodeId && typeof entry.payload.tool === "string") {
          const caller = entry.nodeId;
          const tool = entry.payload.tool;
          setEdgeFlow((current) => applyToolResult(current, flowEdges(), caller, tool));
          return;
        }
        setLedger((current) => applyLedgerEvent(current, entry.kind, entry.payload, entry.nodeId));
        setLog((current) => [
          ...current.slice(-399),
          {
            id: (logSequence.current += 1),
            ts: entry.ts,
            nodeId: entry.nodeId,
            kind: entry.kind,
            message: describeJournalEntry(entry.kind, entry.payload, entry.nodeId),
          },
        ]);
      })
      .then(track);
    void events
      .approvalRequest(runId, (request) => {
        announce("attention", readPreferences().sounds);
        setApprovals((current) => [...current, request]);
      })
      .then(track);

    // Events may fire before we subscribed (the root starts during the start call), so
    // recover the latest status and terminal session per node from the journal.
    void ipc.listRunEvents(runId, 1000).then((journal: RunEvent[]) => {
      if (disposed) return;
      setLedger(ledgerFromEvents(journal));
      let replayedFlow: EdgeFlowState = {};
      const replayedStarts: Record<string, number> = {};
      for (const event of journal) {
        if (event.kind === "status" && event.nodeId) {
          const status = event.payload.status as AgentNodeData["status"];
          const sessionId = typeof event.payload.sessionId === "string" ? event.payload.sessionId : null;
          applyStatus(event.nodeId, status, sessionId);
          replayedFlow = applyEdgeStatus(replayedFlow, flowEdges(), event.nodeId, status);
          if (event.nodeId === run.rootId && (status === "idle" || status === "error")) replayedFlow = {};
          if (status === "running") replayedStarts[event.nodeId] = event.createdMs;
        } else if (event.kind === "mcp_call" && event.nodeId && typeof event.payload.tool === "string") {
          replayedFlow = applyToolCall(replayedFlow, flowEdges(), event.nodeId, event.payload.tool);
        } else if (event.kind === "mcp_result" && event.nodeId && typeof event.payload.tool === "string") {
          replayedFlow = applyToolResult(replayedFlow, flowEdges(), event.nodeId, event.payload.tool);
        }
      }
      // Anything already returning is stale by now. Live events that arrived first win.
      replayedFlow = clearEdges(replayedFlow, returningEdgeIds(replayedFlow));
      setEdgeFlow((current) => ({ ...replayedFlow, ...current }));
      setStartedAt((current) => ({ ...replayedStarts, ...current }));
    });

    return () => {
      disposed = true;
      unlisteners.forEach((unlisten) => unlisten());
    };
  }, [run, setNodes]);

  // Usage for the shown run: read now, re-read every few seconds while it is live, and once more
  // after it stops so the final numbers land. A failed read keeps the last values on screen. Out
  // of view it does not poll, and it reads again the moment the canvas is shown.
  useEffect(() => {
    if (!usageRunId || !active) return;
    let cancelled = false;
    const refresh = () => {
      ipc
        .runUsage(usageRunId)
        .then((rows) => {
          // Keep the same array when nothing changed, so the canvas does not re-render every poll.
          if (!cancelled) setUsage((current) => (JSON.stringify(current) === JSON.stringify(rows) ? current : rows));
        })
        .catch((error: unknown) => console.warn("[usage] run usage read failed; keeping last values", error));
    };
    refresh();
    if (run?.runId !== usageRunId) {
      return () => {
        cancelled = true;
      };
    }
    const timer = setInterval(refresh, USAGE_POLL_MS);
    return () => {
      cancelled = true;
      clearInterval(timer);
    };
  }, [usageRunId, run, active]);

  // The newest log line id moves whenever a run journals something, so it drives live refreshes.
  const lastLogId = log[log.length - 1]?.id ?? 0;

  // The run list refreshes when the repository changes, when a run starts or stops, and as a live
  // run journals events.
  useEffect(() => {
    let cancelled = false;
    ipc
      .listRuns(repoPath)
      .then((list) => {
        if (!cancelled) setRuns(list);
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, [repoPath, run?.runId, lastLogId]);

  // The journal of the run under review. A live run reloads as its events arrive.
  const eventsRunId = changesFor?.runId ?? null;
  useEffect(() => {
    if (!eventsRunId) {
      setReviewEvents([]);
      return;
    }
    let cancelled = false;
    ipc
      .listRunEvents(eventsRunId, 1000)
      .then((events) => {
        if (!cancelled) setReviewEvents(events);
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, [eventsRunId, lastLogId]);

  const persist = useCallback(async (): Promise<boolean> => {
    const graph = fromFlow(nodes, edges, worktreeDefault);
    const problems = validateGraph(graph);
    if (problems.length > 0) {
      setNotice({ tone: "error", text: problems[0] });
      return false;
    }
    await ipc.saveGraph(repoPath, graph);
    setSavedSnapshot(JSON.stringify(graph));
    setNotice({ tone: "info", text: "Topology saved to .orchestrator/graph.json" });
    return true;
  }, [nodes, edges, worktreeDefault, repoPath]);

  const saveFromShortcut = useCallback(() => {
    persist().catch((error: unknown) => setNotice({ tone: "error", text: String(error) }));
  }, [persist]);

  // Only the canvas in view takes ⌘S, so a hidden one never saves behind the user's back.
  useEffect(() => {
    if (!active) return;
    const onKey = (event: KeyboardEvent) => {
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "s") {
        event.preventDefault();
        saveFromShortcut();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [saveFromShortcut, active]);

  const onConnect = useCallback(
    (connection: Connection) => {
      const { source, target, sourceHandle, targetHandle } = connection;
      if (!source || !target || source === target) return;
      const data = defaultEdgeData();
      setEdges((current) => {
        if (hasDuplicateEdge(current, source, target, data.relationType)) return current;
        const id = `e-${source}-${target}-${Math.random().toString(36).slice(2, 7)}`;
        // The route keeps the port it was dragged from or onto, so the card shows it on that port.
        return [...current, { id, source, target, sourceHandle, targetHandle, data, ...edgePresentation(data) }];
      });
    },
    [setEdges],
  );

  // Dragging an end of a selected route onto another port moves that end. Refused moves leave it in place.
  const onReconnect = useCallback(
    (oldEdge: RoutingFlowEdge, connection: Connection) => {
      setEdges((current) => reconnectRoute(current, oldEdge.id, connection));
    },
    [setEdges],
  );

  const openShell = async () => {
    const id = newSessionId();
    const label = nextShellLabel(shells.map((shell) => shell.label));
    try {
      await ipc.spawnAgentPty(id, repoPath, "shell", 120, 30);
      onShellStart({ id, cwd: repoPath, label });
      setShellFocusId(id);
    } catch (error) {
      setNotice({ tone: "error", text: String(error) });
    }
  };

  const addAgent = () => {
    const id = uniqueNodeId("agent", nodes.map((node) => node.id));
    const offset = nodes.length;
    setNodes((current) => [
      ...current,
      {
        id,
        type: "agentNode",
        position: { x: 120 + (offset % 4) * 260, y: 60 + Math.floor(offset / 4) * 200 },
        data: defaultAgentData("New agent"),
      },
    ]);
    setSelection({ kind: "node", id });
  };

  const updateNode = (id: string, patch: Partial<AgentNodeData>) => {
    setNodes((current) => current.map((node) => (node.id === id ? { ...node, data: { ...node.data, ...patch } } : node)));
  };

  const deleteNode = (id: string) => {
    setNodes((current) => current.filter((node) => node.id !== id));
    setEdges((current) => current.filter((edge) => edge.source !== id && edge.target !== id));
    setSelection(null);
  };

  const updateEdge = (id: string, patch: Partial<RoutingEdgeData>) => {
    setEdges((current) =>
      current.map((edge) => {
        if (edge.id !== id) return edge;
        const data = { ...(edge.data ?? defaultEdgeData()), ...patch };
        return { ...edge, data, ...edgePresentation(data) };
      }),
    );
  };

  const deleteEdge = (id: string) => {
    setEdges((current) => current.filter((edge) => edge.id !== id));
    setSelection(null);
  };

  const reload = async () => {
    try {
      const graph = await ipc.loadGraph(repoPath);
      const flow = toFlow(graph);
      setNodes(flow.nodes);
      setEdges(flow.edges);
      setWorktreeDefault(graph.defaultWorktreeStrategy);
      setRootId((current) => (flow.nodes.some((n) => n.id === current) ? current : rootCandidates(flow.nodes, flow.edges)[0] ?? ""));
      setSavedSnapshot(JSON.stringify(fromFlow(flow.nodes, flow.edges, graph.defaultWorktreeStrategy)));
      setSelection(null);
      setNotice({ tone: "info", text: "Reloaded from disk" });
    } catch (error) {
      setNotice({ tone: "error", text: String(error) });
    }
  };

  const startRun = async () => {
    const trimmedGoal = goal.trim();
    if (!rootId) return setNotice({ tone: "error", text: "Add an agent before running the topology." });
    if (!trimmedGoal) return setNotice({ tone: "error", text: "Describe the goal for the root orchestrator." });
    setBusy(true);
    try {
      // The backend reads the topology from disk, so a dirty canvas must be saved first.
      if (dirty && !(await persist())) return;
      const runId = await ipc.startOrchestrationRun(repoPath, rootId, trimmedGoal, unattended, planFirst);
      showRun(
        runId,
        rootId,
        `Run started. "${rootId}" is interactive: converse with it in the terminal below. If Claude asks whether you trust the folder, choose "Yes, I trust this folder" (press ↓ then Enter).`,
      );
    } catch (error) {
      setNotice({ tone: "error", text: String(error) });
    } finally {
      setBusy(false);
    }
  };

  /** Switches the view to a run that has just started, live or resumed, with nothing left from the last one. */
  const showRun = (runId: string, root: string, notice: string) => {
    setUsageRunId(runId);
    setUsage([]);
    setSessions({});
    setLog([]);
    setLedger(EMPTY_LEDGER);
    setApprovals([]);
    setEdgeFlow({});
    setStartedAt({});
    setSummaries({});
    setFollow(true);
    setFocusNodeId(root);
    setNodes((current) => current.map((node) => ({ ...node, data: { ...node.data, status: "idle" } })));
    setRun({ runId, rootId: root });
    // The goal now lives in the run. Clearing the field keeps Enter from sending it again.
    setGoal("");
    setNotice({ tone: "info", text: notice });
  };

  /** Continues the latest run that was interrupted or stopped. The backend rebuilds its plan and task budgets. */
  const resumeRun = async () => {
    if (!resumable) return;
    setBusy(true);
    try {
      // The backend reads the topology from disk, so a dirty canvas must be saved first.
      if (dirty && !(await persist())) return;
      const runId = await ipc.resumeOrchestrationRun(resumable.id, unattended);
      setRootId(resumable.rootNodeId);
      showRun(
        runId,
        resumable.rootNodeId,
        `Run resumed. Its plan and task budgets were restored from the earlier run, and "${resumable.rootNodeId}" was told what was already done. Accepted tasks stay accepted. Check the Tasks tab for where each one stands.`,
      );
    } catch (error) {
      setNotice({ tone: "error", text: String(error) });
    } finally {
      setBusy(false);
    }
  };

  /** Types a message into the CEO's terminal, as if it had been typed there and submitted. */
  const sendToOrchestrator = async (message: string) => {
    if (!run) return;
    const sessionId = sessions[run.rootId];
    if (!sessionId) {
      setNotice({ tone: "error", text: "The orchestrator's terminal is not ready yet. Try again in a moment." });
      return;
    }
    try {
      await ipc.writeAgentPty(sessionId, `${message}\r`);
      setGoal("");
    } catch (error) {
      setNotice({ tone: "error", text: String(error) });
    }
  };

  /** Enter in the goal field: start a run, or send the text to the CEO while one is live. */
  const submitGoal = () => {
    const action = goalSubmit({ text: goal, runActive: run !== null, busy, hasAgents: nodes.length > 0 });
    if (action.kind === "start") void startRun();
    else if (action.kind === "send") void sendToOrchestrator(action.message);
  };

  const stopRun = async () => {
    if (!run) return;
    setBusy(true);
    try {
      await ipc.stopOrchestrationRun(run.runId);
      setRun(null);
      setApprovals([]);
      setEdgeFlow({});
      setNotice({ tone: "info", text: "Run stopped. Agent sessions were terminated." });
    } catch (error) {
      setNotice({ tone: "error", text: String(error) });
    } finally {
      setBusy(false);
    }
  };

  const decide = async (request: ApprovalRequestEvent, approved: boolean) => {
    if (!run) return;
    try {
      await ipc.resolveApprovalGate(run.runId, request.edgeId, approved);
      setApprovals((current) => current.filter((item) => item.edgeId !== request.edgeId));
    } catch (error) {
      setNotice({ tone: "error", text: String(error) });
    }
  };

  const nameOf = (nodeId: string) => nodes.find((node) => node.id === nodeId)?.data.name ?? nodeId;
  // The run whose changes a toolbar press opens: the live one, else the latest.
  const changesRunId = run?.runId ?? runs[0]?.id ?? null;
  // The run the Resume button would continue: the latest one, when it was cut short.
  const resumable = run ? null : resumableRun(runs);
  const changesRun = changesFor ? (runs.find((item) => item.id === changesFor.runId) ?? null) : null;
  // The files the run has changed, for the toolbar button. It follows the agents' edits, the run's
  // journal and the review pane closing, which is where a PR may have been made.
  const changeCount = useRunChangeCount(repoPath, changesRunId, `${lastLogId}|${changesFor ? "open" : "closed"}`);
  const selectedNode = selection?.kind === "node" ? nodes.find((node) => node.id === selection.id) : undefined;
  const selectedEdge = selection?.kind === "edge" ? edges.find((edge) => edge.id === selection.id) : undefined;
  const problems = validateGraph(fromFlow(nodes, edges, worktreeDefault));
  const focusSession = focusNodeId ? sessions[focusNodeId] : undefined;
  const tabs: AgentTab[] = Object.keys(sessions)
    .map((nodeId): AgentTab => {
      const node = nodes.find((item) => item.id === nodeId);
      return {
        nodeId,
        name: node?.data.name ?? nodeId,
        status: node?.data.status ?? "idle",
        isRoot: run?.rootId === nodeId,
        startedAt: startedAt[nodeId],
        summary: summaries[nodeId],
      };
    })
    .sort((a, b) => Number(b.isRoot) - Number(a.isRoot) || (a.startedAt ?? 0) - (b.startedAt ?? 0));

  return (
    <div ref={rootRef} className="relative flex h-full min-h-0 flex-col">
      <div className="flex flex-wrap items-center gap-2 border-b border-zinc-800 bg-zinc-900/70 px-3 py-2">
        <button type="button" onClick={addAgent} className="rounded-md bg-zinc-800 px-2.5 py-1.5 text-xs font-medium text-zinc-100 hover:bg-zinc-700">
          + Agent
        </button>
        <button
          type="button"
          onClick={saveFromShortcut}
          disabled={!dirty}
          className="rounded-md bg-indigo-600 px-2.5 py-1.5 text-xs font-medium text-white hover:bg-indigo-500 disabled:cursor-not-allowed disabled:bg-zinc-800 disabled:text-zinc-500"
          title="Save topology (⌘S)"
        >
          {dirty ? "Save •" : "Saved"}
        </button>
        <button
          type="button"
          onClick={() => void reload()}
          disabled={dirty}
          className="rounded-md border border-zinc-700 px-2.5 py-1.5 text-xs text-zinc-300 hover:bg-zinc-800 disabled:opacity-40"
          title={dirty ? "Save or discard changes before reloading" : "Reload from disk"}
        >
          Reload
        </button>

        <div className="mx-1 h-5 w-px bg-zinc-700" />

        <label className="flex items-center gap-1.5 text-xs text-zinc-400">
          Root
          <select
            value={rootId}
            onChange={(e) => setRootId(e.target.value)}
            disabled={run !== null}
            className="rounded-md border border-zinc-700 bg-zinc-950 px-2 py-1 text-xs text-zinc-100"
          >
            {nodes.length === 0 ? <option value="">(no agents)</option> : null}
            {nodes.map((node) => (
              <option key={node.id} value={node.id}>
                {node.data.name}
              </option>
            ))}
          </select>
        </label>
        {/* A textarea, not an input: a single-line field collapses pasted line breaks. Enter sends, Shift+Enter adds a line. */}
        <textarea
          ref={goalRef}
          rows={1}
          value={goal}
          onChange={(e) => setGoal(e.target.value)}
          onKeyDown={(event) => {
            // Enter confirms an IME composition without submitting, so leave that Enter alone.
            if (event.key !== "Enter" || event.shiftKey || event.nativeEvent.isComposing) return;
            event.preventDefault();
            submitGoal();
          }}
          placeholder={
            run ? "Message the CEO, then press Enter" : "Goal for the orchestrator, e.g. add dark mode to settings"
          }
          disabled={busy}
          className="max-h-40 min-w-48 flex-1 resize-none rounded-md border border-zinc-700 bg-zinc-950 px-2.5 py-1.5 text-xs text-zinc-100 outline-none placeholder:text-zinc-600 focus:border-indigo-500 disabled:opacity-50"
        />
        <label
          className="flex items-center gap-1.5 text-xs text-zinc-400"
          title="After you approve the plan, the team installs, tests and runs commands without asking, and anything it needs from you comes through the CEO, which asks before it delegates. Untick it to be prompted as agents work. Applies to the next run."
        >
          <input
            type="checkbox"
            checked={unattended}
            onChange={(e) => setUnattended(e.target.checked)}
            disabled={run !== null}
            className="accent-amber-500"
          />
          Unattended
        </label>
        <label
          className="flex items-center gap-1.5 text-xs text-zinc-400"
          title="The CEO proposes a plan and waits for your approval before it acts, even for a small goal. Off: the CEO does a trivial goal itself, delegates a single task once, and proposes a plan only for larger or unclear work. Applies to the next run."
        >
          <input
            type="checkbox"
            checked={planFirst}
            onChange={(e) => setPlanFirst(e.target.checked)}
            disabled={run !== null}
            className="accent-indigo-500"
          />
          Plan first
        </label>
        {run ? (
          <button type="button" onClick={() => void stopRun()} disabled={busy} className="rounded-md bg-red-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-red-500 disabled:opacity-50">
            Stop run
          </button>
        ) : (
          <>
            <ResumeRunButton run={resumable} busy={busy} onResume={() => void resumeRun()} />
            <button
              type="button"
              onClick={() => void startRun()}
              disabled={busy || nodes.length === 0}
              className="rounded-md bg-emerald-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-emerald-500 disabled:opacity-50"
            >
              Run topology
            </button>
          </>
        )}
        <ChangesButton
          count={changeCount}
          hasRun={changesRunId !== null}
          onClick={() => changesRunId && setChangesFor({ runId: changesRunId, path: null })}
        />
      </div>

      {notice ? (
        <div
          className={`border-b px-3 py-1.5 text-xs ${
            notice.tone === "error" ? "border-red-500/30 bg-red-500/10 text-red-200" : "border-zinc-800 bg-zinc-900 text-zinc-400"
          }`}
        >
          {notice.text}
        </div>
      ) : null}

      <div className="flex min-h-0 flex-1">
        <div className="relative min-w-0 flex-1">
          <EdgeFlowContext.Provider value={edgeFlow}>
          <ReactFlow
            edgeTypes={EDGE_TYPES}
            nodes={nodes}
            edges={edges}
            nodeTypes={NODE_TYPES}
            onNodesChange={onNodesChange}
            onEdgesChange={onEdgesChange}
            onConnect={onConnect}
            // Dropping anywhere near a card, not only on its small port, connects to the nearest port.
            connectionRadius={60}
            edgesReconnectable
            onReconnect={onReconnect}
            onNodeClick={(_, node) => {
              setSelection({ kind: "node", id: node.id });
              if (sessions[node.id]) {
                setFocusNodeId(node.id);
                setFollow(false);
              }
            }}
            onEdgeClick={(_, edge) => setSelection({ kind: "edge", id: edge.id })}
            onPaneClick={() => setSelection(null)}
            fitView
            fitViewOptions={{ padding: 0.25 }}
            proOptions={{ hideAttribution: true }}
            deleteKeyCode={["Backspace", "Delete"]}
            defaultEdgeOptions={{ type: "smoothstep" }}
          >
            <Background variant={BackgroundVariant.Dots} gap={18} size={1.2} color="#3f3f46" />
            <Controls showInteractive={false} />
          </ReactFlow>
          </EdgeFlowContext.Provider>
          {nodes.length === 0 ? (
            <div className="pointer-events-none absolute inset-0 flex items-center justify-center text-sm text-zinc-500">
              Add an agent, then drag from one node's handle to another to wire a routing rule.
            </div>
          ) : null}
          {usageRunId && usage.length > 0 ? (
            // Floats over the topology's top-left. Pointer events pass through to the canvas.
            <div className="pointer-events-none absolute left-3 top-3 z-10">
              <UsageMeter rows={usage} live={run?.runId === usageRunId} />
            </div>
          ) : null}
        </div>

        <aside className="flex w-80 shrink-0 flex-col overflow-y-auto border-l border-zinc-800 bg-zinc-900/60 p-4">
          {selectedNode ? (
            <NodeInspector
              node={selectedNode}
              onChange={(patch) => updateNode(selectedNode.id, patch)}
              onDelete={() => deleteNode(selectedNode.id)}
              roles={roles}
              brokenRoles={brokenRoles}
              onCreateRole={createRole}
              onSetupRoleFiles={setupRoleFiles}
            />
          ) : selectedEdge ? (
            <EdgeInspector
              edge={selectedEdge}
              sourceName={nameOf(selectedEdge.source)}
              targetName={nameOf(selectedEdge.target)}
              targetWorktreeMode={nodes.find((node) => node.id === selectedEdge.target)?.data.worktreeMode ?? "isolated"}
              onChange={(patch) => updateEdge(selectedEdge.id, patch)}
              onDelete={() => deleteEdge(selectedEdge.id)}
            />
          ) : (
            <div className="space-y-4">
              <div>
                <div className="text-[11px] uppercase tracking-wider text-zinc-500">Topology</div>
                <div className="mt-1 text-sm text-zinc-300">
                  {nodes.length} agents · {edges.length} routes
                </div>
              </div>
              <label className="block space-y-1">
                <span className="text-xs font-medium text-zinc-400">Default worktree strategy</span>
                <select
                  value={worktreeDefault}
                  onChange={(e) => {
                    setWorktreeDefault(e.target.value as WorktreeMode);
                  }}
                  className="w-full rounded-md border border-zinc-700 bg-zinc-950 px-2.5 py-1.5 text-sm text-zinc-100"
                >
                  <option value="isolated">Isolated</option>
                  <option value="shared">Shared</option>
                </select>
              </label>
              <div className="space-y-1.5 text-xs text-zinc-500">
                <div className="font-medium text-zinc-400">Relations</div>
                {Object.entries(RELATION_LABELS).map(([key, label]) => (
                  <div key={key}>{label}</div>
                ))}
              </div>
              {problems.length > 0 ? (
                <div className="rounded-md border border-red-500/30 bg-red-500/5 p-2.5 text-xs text-red-300">
                  {problems.map((problem) => (
                    <div key={problem}>{problem}</div>
                  ))}
                </div>
              ) : (
                <div className="text-xs text-emerald-400/80">Topology is valid.</div>
              )}
              <div className="text-xs text-zinc-500">Select a node or edge to edit it.</div>
            </div>
          )}
        </aside>
      </div>

      <PaneHandle
        axis="y"
        label="Resize terminal and run log"
        size={bottomHeight}
        onResize={setBottomHeight}
        bounds={() => ({ min: MIN_BOTTOM_HEIGHT, max: (rootRef.current?.clientHeight ?? 0) - MIN_CANVAS_HEIGHT })}
      />
      <div
        ref={paneRowRef}
        className="flex min-h-0 shrink-0 max-h-[calc(100%-12rem)]"
        style={{ height: bottomHeight }}
      >
        <div className="flex min-w-0 flex-1 flex-col">
          <RunTabs
            tabs={tabs}
            focusNodeId={shownShell ? null : focusNodeId}
            onFocus={(nodeId) => {
              setShellFocusId(null);
              setFocusNodeId(nodeId);
              setFollow(false);
            }}
            follow={follow}
            onFollowChange={(next) => {
              setFollow(next);
              // Turning Follow back on jumps to whoever is working now.
              const working = tabs.find((tab) => tab.status === "running" && !tab.isRoot);
              if (next && working) setFocusNodeId(working.nodeId);
            }}
            now={now}
          />
          <ShellTabs
            shells={shells}
            selectedId={shownShell?.id ?? null}
            onSelect={setShellFocusId}
            onOpen={() => void openShell()}
            onEnd={(id) => {
              if (id === shellFocusId) setShellFocusId(null);
              onShellEnd(id);
            }}
          />
          <div className="min-h-0 flex-1">
            {/* Every agent's terminal stays mounted and only the focused one is shown. Follow moves the focus
                between agents, and remounting the orchestrator's terminal replayed a byte tail that dropped its
                earlier progress each time focus came back. */}
            {Object.entries(sessions).map(([nodeId, sessionId]) => (
              <div key={sessionId} className={nodeId === focusNodeId && !shownShell ? "h-full" : "hidden"}>
                <TerminalPane sessionId={sessionId} interactive={run !== null && nodeId === run.rootId} />
              </div>
            ))}
            {/* Shells stay mounted like the agents' terminals, so switching tabs keeps their output. */}
            {shells.map((shell) => (
              <div key={shell.id} className={shell.id === shownShell?.id ? "h-full" : "hidden"}>
                <TerminalPane sessionId={shell.id} interactive />
              </div>
            ))}
            {focusSession || shownShell ? null : (
              <div className="p-4 text-xs text-zinc-500">
                {run ? "Waiting for agents to start…" : "Run the topology to open live agent terminals. Click a node to inspect its stream."}
              </div>
            )}
          </div>
        </div>
        <PaneHandle
          axis="x"
          label="Resize run log width"
          size={logWidth}
          onResize={setLogWidth}
          bounds={() => ({ min: MIN_LOG_WIDTH, max: (paneRowRef.current?.clientWidth ?? 0) - MIN_TERMINAL_WIDTH })}
        />
        <div className="flex shrink-0 flex-col" style={{ width: logWidth }}>
          <div className="flex items-center gap-1 border-b border-zinc-800 px-2 py-1 text-xs">
            {(["log", "tasks"] as const).map((panel) => (
              <button
                key={panel}
                type="button"
                onClick={() => setRightPanel(panel)}
                className={`rounded px-2 py-0.5 ${rightPanel === panel ? "bg-zinc-800 font-medium text-zinc-100" : "text-zinc-500 hover:text-zinc-300"}`}
              >
                {panel === "log" ? "Run log" : "Tasks"}
              </button>
            ))}
          </div>
          <div className="min-h-0 flex-1 overflow-y-auto">
            {rightPanel === "log" ? <RunLogPane lines={log} /> : <TaskLedger ledger={ledger} nameOf={nameOf} />}
          </div>
          <ApprovalQueue requests={approvals} nameOf={nameOf} onDecide={(request, approved) => void decide(request, approved)} />
        </div>
      </div>

      {changesFor && changesRun ? (
        <ChangesPanel
          key={changesRun.id}
          run={changesRun}
          initialPath={changesFor.path}
          transcript={transcriptItems(reviewEvents)}
          nameOf={nameOf}
          onClose={() => setChangesFor(null)}
          reviews={reviews}
          setReviews={setReviews}
        />
      ) : null}
    </div>
  );
}
