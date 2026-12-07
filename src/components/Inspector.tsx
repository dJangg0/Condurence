import { useState, type ReactNode } from "react";
import {
  EFFORT_LEVELS,
  PROVIDERS,
  PROVIDER_LABELS,
  RELATION_HELP,
  RELATION_LABELS,
  RELATION_TYPES,
  type AgentProvider,
  type RelationType,
  type AccessLevel,
  type WorktreeMode,
} from "../types/orchestration";
import { ModelPicker } from "./ModelPicker";
import { RoleForm } from "./RoleForm";
import { applyRole, followsRole, NO_ROLE, type Role, type RoleInfo } from "../lib/roles";
import { enforcementNote } from "../lib/enforcement";
import { agyModelHasLevel } from "../lib/models";
import {
  DEFAULT_SILENCE_TIMEOUT_SEC,
  MAX_RETRIES_LIMIT,
  MAX_SILENCE_TIMEOUT_SEC,
  isReadOnlyChecker,
  nodeWarnings,
  type AgentFlowNode,
  type RoutingFlowEdge,
} from "../lib/graph";

const FIELD =
  "w-full rounded-md border border-zinc-700 bg-zinc-950 px-2.5 py-1.5 text-sm text-zinc-100 outline-none focus:border-indigo-500";

function Field({ label, hint, children }: { label: string; hint?: string; children: ReactNode }) {
  return (
    <label className="block space-y-1">
      <span className="text-xs font-medium text-zinc-400">{label}</span>
      {children}
      {hint ? <span className="block text-[11px] leading-snug text-zinc-500">{hint}</span> : null}
    </label>
  );
}

/** How each provider's CLI takes the reasoning effort. */
const EFFORT_HINTS: Record<AgentProvider, string> = {
  claude: "Passed as --effort. Lower is faster and cheaper. Default uses Claude Code's own setting.",
  codex: "Passed as model_reasoning_effort. Lower is faster and cheaper. Default uses Codex's own setting.",
  gemini:
    "Passed as --effort. Antigravity CLI supports low|medium|high|xhigh|max; other levels fall back to its default. Default uses the CLI's own setting.",
  opencode:
    "Passed as the model's variant (provider/model#level), so choose a model first. OpenAI models offer low|medium|high and Anthropic models high|max. Another level falls back to the median of those, and a model from any other provider must offer the level itself or OpenCode stops with \"Variant unavailable\".",
};

function listToText(values: string[]): string {
  return values.join(", ");
}

function textToList(value: string): string[] {
  return value
    .split(",")
    .map((item) => item.trim())
    .filter(Boolean);
}

export function NodeInspector({
  node,
  onChange,
  onDelete,
  roles = [],
  brokenRoles = [],
  onCreateRole,
  onSetupRoleFiles,
}: {
  node: AgentFlowNode;
  onChange: (patch: Partial<AgentFlowNode["data"]>) => void;
  onDelete: () => void;
  /** The roles to pick from: built in, the app's own and this workspace's pinned ones. */
  roles?: RoleInfo[];
  /** Role files that could not be read, each with the reason. */
  brokenRoles?: string[];
  /** Saves a new role in the app's roles folder. Rejects with the reason when it cannot. */
  onCreateRole?: (role: Role) => Promise<RoleInfo>;
  /** Writes the role's missing context files, then refreshes the roles. Rejects with the reason when it cannot. */
  onSetupRoleFiles?: () => Promise<void>;
}) {
  const data = node.data;
  const warnings = nodeWarnings(data);
  const [creating, setCreating] = useState(false);
  const [settingUp, setSettingUp] = useState(false);
  const [setupError, setSetupError] = useState<string | null>(null);
  const roleId = data.roleId ?? NO_ROLE;
  const current = roles.find((role) => role.id === roleId);
  // A role the agent names that is no longer there, such as a deleted file. Run start refuses it.
  const missing = roleId !== NO_ROLE && !current;
  // The settings a role sets are the role's while the agent follows it. Custom unlocks them.
  const locked = followsRole(data);
  const lockHint = locked ? "Set by the role. Choose Custom to change it." : undefined;
  const choose = (id: string) => {
    if (id === NO_ROLE) {
      onChange({ roleId: "" });
      return;
    }
    const role = roles.find((candidate) => candidate.id === id);
    if (role) onChange(applyRole(data, role, current));
  };
  return (
    <div className="space-y-4">
      <div className="flex items-start justify-between gap-2">
        <div>
          <div className="text-[11px] uppercase tracking-wider text-zinc-500">Agent node</div>
          <div className="font-mono text-xs text-zinc-400">{node.id}</div>
        </div>
        <button
          type="button"
          onClick={onDelete}
          className="rounded-md border border-red-500/40 px-2 py-1 text-xs text-red-300 hover:bg-red-500/10"
        >
          Delete
        </button>
      </div>

      <Field label="Name">
        <input className={FIELD} value={data.name} onChange={(e) => onChange({ name: e.target.value })} />
      </Field>
      <Field
        label="Role"
        hint="A role sets the mandate, skills, context, access and isolation. It never sets the provider or model, so any provider can take any role."
      >
        <select className={FIELD} value={roleId} onChange={(e) => choose(e.target.value)}>
          <option value={NO_ROLE}>Custom (set the fields yourself)</option>
          {roles.map((role) => (
            <option key={role.id} value={role.id}>
              {role.name}
              {role.summary ? ` · ${role.summary}` : ""}
            </option>
          ))}
          {missing ? <option value={roleId}>{roleId} (missing)</option> : null}
        </select>
      </Field>
      {missing ? (
        <div role="alert" className="text-[11px] text-red-300">
          Role "{roleId}" does not exist, so a run would refuse to start. Add .orchestrator/roles/{roleId}.md or choose another role.
        </div>
      ) : null}
      {current && (current.problems.length > 0 || current.warnings.length > 0) ? (
        <ul className="list-disc space-y-0.5 pl-4 text-[11px]">
          {current.problems.map((problem) => (
            <li key={problem} className="text-red-300">
              {problem}
            </li>
          ))}
          {current.warnings.map((warning) => (
            <li key={warning} className="text-amber-300">
              {warning}
            </li>
          ))}
        </ul>
      ) : null}
      {current && onSetupRoleFiles && current.warnings.some((w) => w.includes("does not exist in this repository")) ? (
        <div className="space-y-1">
          <button
            type="button"
            disabled={settingUp}
            onClick={async () => {
              setSettingUp(true);
              setSetupError(null);
              try {
                await onSetupRoleFiles();
              } catch (error) {
                setSetupError(String(error));
              } finally {
                setSettingUp(false);
              }
            }}
            className="text-xs text-indigo-300 hover:text-indigo-200 disabled:opacity-50"
          >
            {settingUp ? "Setting up…" : "Set up role files"}
          </button>
          {setupError ? (
            <div role="alert" className="text-[11px] text-red-300">
              {setupError}
            </div>
          ) : null}
        </div>
      ) : null}
      {brokenRoles.length > 0 ? (
        <ul className="list-disc space-y-0.5 pl-4 text-[11px] text-amber-300">
          {brokenRoles.map((problem) => (
            <li key={problem}>Role file not used. {problem}</li>
          ))}
        </ul>
      ) : null}
      {creating && onCreateRole ? (
        <RoleForm
          existingIds={roles.map((role) => role.id)}
          onCancel={() => setCreating(false)}
          onCreate={async (role) => {
            const saved = await onCreateRole(role);
            onChange(applyRole(data, saved, current));
            setCreating(false);
          }}
        />
      ) : onCreateRole ? (
        <button type="button" onClick={() => setCreating(true)} className="text-xs text-indigo-300 hover:text-indigo-200">
          + New role…
        </button>
      ) : null}
      {locked ? null : (
        <Field label="Role label" hint="Shown on the card, such as Senior Developer.">
          <input
            className={FIELD}
            value={data.role}
            placeholder="e.g. Senior Developer"
            onChange={(e) => onChange({ role: e.target.value })}
          />
        </Field>
      )}

      <div className="grid grid-cols-2 gap-3">
        <Field label="Provider">
          <select
            className={FIELD}
            value={data.provider}
            onChange={(e) => onChange({ provider: e.target.value as AgentProvider, model: "", effort: "" })}
          >
            {PROVIDERS.map((provider) => (
              <option key={provider} value={provider}>
                {PROVIDER_LABELS[provider]}
              </option>
            ))}
          </select>
        </Field>
        <Field label="Model" hint="Models this provider offers. Custom lets you type another.">
          <ModelPicker
            provider={data.provider}
            value={data.model}
            // An OpenCode effort is a variant of the chosen model, so it goes when the model does.
            onChange={(model) => onChange(data.provider === "opencode" && !model.trim() ? { model, effort: "" } : { model })}
          />
        </Field>
      </div>

      <Field label="Reasoning effort" hint={EFFORT_HINTS[data.provider]}>
        <select
          className={FIELD}
          value={data.effort}
          disabled={data.provider === "opencode" && !data.model.trim()}
          onChange={(e) => onChange({ effort: e.target.value })}
        >
          <option value="">Default</option>
          {EFFORT_LEVELS.map((level) => {
            const supported =
              data.provider !== "gemini" || (level !== "minimal" && level !== "ultra" && !agyModelHasLevel(data.model));
            return (
              <option key={level} value={level} disabled={!supported}>
                {level}
                {supported ? "" : agyModelHasLevel(data.model) ? " (the model's name sets it)" : " (unsupported by Antigravity CLI)"}
              </option>
            );
          })}
        </select>
      </Field>

      {warnings.length > 0 ? (
        <ul className="list-disc space-y-0.5 pl-4 text-[11px]" role="status" aria-label="Agent settings warnings">
          {warnings.map((warning) => (
            <li key={warning} className="text-amber-300">
              {warning}
            </li>
          ))}
        </ul>
      ) : null}
      {isReadOnlyChecker(data) ? (
        <button
          type="button"
          onClick={() => onChange({ access: "verify" })}
          className="self-start rounded-md border border-amber-500/50 px-2 py-1 text-[11px] text-amber-200 hover:bg-amber-500/10"
        >
          Switch to "Run checks, no edits"
        </button>
      ) : null}

      <Field label="Worktree isolation" hint={lockHint ?? "Shared reuses the upstream worktree (live edits). Isolated gets a child branch."}>
        <select
          className={FIELD}
          disabled={locked}
          value={data.worktreeMode}
          onChange={(e) => onChange({ worktreeMode: e.target.value as WorktreeMode })}
        >
          <option value="shared">Shared with upstream</option>
          <option value="isolated">Isolated child worktree</option>
        </select>
      </Field>

      <Field
        label="Access"
        hint={
          lockHint ??
          "Read-only agents cannot edit or run commands. Run checks agents run commands (installs, tests, end-to-end) without a prompt but may not edit tracked files. Either way the worktree is checked after every run, and a change fails the attempt."
        }
      >
        <select
          className={FIELD}
          disabled={locked}
          value={data.access}
          onChange={(e) => onChange({ access: e.target.value as AccessLevel })}
        >
          <option value="read-write">Read and write</option>
          <option value="verify">Run checks, no edits (debugger, QA)</option>
          <option value="read-only">Read only (reviewers, planners)</option>
        </select>
        {enforcementNote(data.provider, data.access) ? (
          <span className="block text-[11px] leading-snug text-zinc-400">{enforcementNote(data.provider, data.access)}</span>
        ) : null}
      </Field>

      <Field label="Skills" hint={lockHint ?? "Comma-separated. Resolved from .orchestrator/skills/<name>.md."}>
        <input
          className={FIELD}
          disabled={locked}
          value={listToText(data.skills)}
          onChange={(e) => onChange({ skills: textToList(e.target.value) })}
        />
      </Field>
      <Field label="Context paths" hint={lockHint ?? "Comma-separated repo paths, e.g. AGENTS.md, src/"}>
        <input
          className={FIELD}
          disabled={locked}
          value={listToText(data.contextPaths)}
          onChange={(e) => onChange({ contextPaths: textToList(e.target.value) })}
        />
      </Field>
      <Field label="Mandate" hint={lockHint}>
        <textarea
          className={`${FIELD} min-h-24 font-mono text-xs`}
          disabled={locked}
          value={data.systemPrompt}
          onChange={(e) => onChange({ systemPrompt: e.target.value })}
        />
      </Field>
    </div>
  );
}

export function EdgeInspector({
  edge,
  sourceName,
  targetName,
  targetWorktreeMode,
  onChange,
  onDelete,
}: {
  edge: RoutingFlowEdge;
  sourceName: string;
  targetName: string;
  /** Isolation is a property of the target node (graph schema §6.1); shown here for context. */
  targetWorktreeMode: WorktreeMode;
  onChange: (patch: Partial<RoutingFlowEdge["data"] & object>) => void;
  onDelete: () => void;
}) {
  const data = edge.data ?? { relationType: "delegates_to" as RelationType, maxRetries: 3, requiresApproval: false };
  return (
    <div className="space-y-4">
      <div className="flex items-start justify-between gap-2">
        <div>
          <div className="text-[11px] uppercase tracking-wider text-zinc-500">Routing edge</div>
          <div className="text-sm text-zinc-200">
            {sourceName} <span className="text-zinc-500">→</span> {targetName}
          </div>
        </div>
        <button
          type="button"
          onClick={onDelete}
          className="rounded-md border border-red-500/40 px-2 py-1 text-xs text-red-300 hover:bg-red-500/10"
        >
          Delete
        </button>
      </div>

      <Field label="Relation" hint={RELATION_HELP[data.relationType]}>
        <select
          className={FIELD}
          value={data.relationType}
          onChange={(e) => onChange({ relationType: e.target.value as RelationType })}
        >
          {RELATION_TYPES.map((relation) => (
            <option key={relation} value={relation}>
              {RELATION_LABELS[relation]}
            </option>
          ))}
        </select>
      </Field>

      <Field
        label="Max retries"
        hint="Maximum times this edge may fire in one run, including the first attempt. Guards loops."
      >
        <input
          className={FIELD}
          type="number"
          min={0}
          max={MAX_RETRIES_LIMIT}
          value={data.maxRetries}
          onChange={(e) => onChange({ maxRetries: Number.parseInt(e.target.value, 10) || 0 })}
        />
      </Field>

      <Field
        label="Silence limit (seconds)"
        hint={`If the agent prints nothing for this long and is not waiting on another agent, the runtime stops it and counts the attempt as failed. 0 uses the default, ${DEFAULT_SILENCE_TIMEOUT_SEC / 60} minutes.`}
      >
        <input
          className={FIELD}
          type="number"
          min={0}
          max={MAX_SILENCE_TIMEOUT_SEC}
          step={60}
          value={data.silenceTimeoutSec ?? 0}
          onChange={(e) => onChange({ silenceTimeoutSec: Math.max(0, Number.parseInt(e.target.value, 10) || 0) })}
        />
      </Field>

      <div className="rounded-md border border-zinc-800 bg-zinc-950/60 p-3 text-xs leading-relaxed text-zinc-400">
        <span className="font-medium text-zinc-300">{targetName} runs in: </span>
        {targetWorktreeMode === "isolated"
          ? "an isolated child worktree, branched from the caller's last commit."
          : "the caller's shared worktree, so edits are visible live."}
        <span className="mt-1 block text-zinc-500">Change this on the target node under Worktree isolation.</span>
      </div>

      <label className="flex items-start gap-2.5 rounded-md border border-zinc-800 bg-zinc-950/60 p-3">
        <input
          type="checkbox"
          className="mt-0.5 accent-amber-400"
          checked={data.requiresApproval}
          onChange={(e) => onChange({ requiresApproval: e.target.checked })}
        />
        <span className="space-y-0.5">
          <span className="block text-sm text-zinc-200">Requires human approval</span>
          <span className="block text-[11px] text-zinc-500">The run pauses on this handoff until you approve it.</span>
        </span>
      </label>
    </div>
  );
}
