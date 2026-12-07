import { useState } from "react";
import { PlayIcon, RefreshIcon, TerminalIcon } from "./icons";
import { ModelPicker, forgetModels } from "./ModelPicker";
import { SignInDialog, startProviderSignIn } from "./SignInDialog";
import { ipc } from "../lib/ipc";
import type { Connections } from "../lib/connections";
import {
  ACTIONS,
  ACTION_EFFORTS,
  ACTION_PROVIDERS,
  ACTION_PROVIDER_LABELS,
  type ActionAgent,
  type ActionId,
  type Preferences,
} from "../lib/preferences";
import { agyModelHasLevel } from "../lib/models";
import type { AgentProvider } from "../types/orchestration";
import type { ProviderAuth } from "../types/providers";

type AgentTab = {
  id: AgentProvider;
  label: string;
  /** What the Connect button runs, shown on the button. */
  loginCommand: string;
  /** The executable's name on PATH. */
  binary: string;
  /** Environment variable that pins a different executable. */
  pathVariable: string;
};

const AGENTS: AgentTab[] = [
  { id: "claude", label: "Claude Code", loginCommand: "claude auth login", binary: "claude", pathVariable: "CONDURENCE_CLAUDE_BIN" },
  { id: "codex", label: "Codex", loginCommand: "codex login", binary: "codex", pathVariable: "CONDURENCE_CODEX_BIN" },
  { id: "gemini", label: "Gemini", loginCommand: "agy", binary: "agy", pathVariable: "CONDURENCE_AGY_BIN" },
  { id: "opencode", label: "OpenCode", loginCommand: "opencode auth login", binary: "opencode", pathVariable: "CONDURENCE_OPENCODE_BIN" },
];

/** The settings page's two sections. Actions are global, so they are not under any agent's tab. */
const SECTIONS = [
  { id: "agents", label: "Agents", hint: "Sign-in and executables" },
  { id: "actions", label: "Actions", hint: "Create PR, review" },
] as const;
type SectionId = (typeof SECTIONS)[number]["id"];

const BUTTON_QUIET =
  "flex items-center gap-2 rounded-md border border-zinc-700 px-3 py-1.5 text-xs text-zinc-200 hover:bg-zinc-800 disabled:cursor-not-allowed disabled:opacity-50";

const FIELD =
  "rounded-md border border-zinc-700 bg-zinc-950 px-2.5 py-1.5 text-sm text-zinc-100 outline-none focus:border-indigo-500 disabled:opacity-50";

/**
 * Settings page. Agents: sign-in state and the executable for each agent CLI. Actions: the one
 * agent, model and effort each action runs with, in every repository.
 */
export function SettingsView({
  connections,
  preferences,
  onPreferencesChange,
}: {
  connections: Connections;
  preferences: Preferences;
  onPreferencesChange: (patch: Partial<Preferences>) => void;
}) {
  const [section, setSection] = useState<SectionId>("agents");

  return (
    <div className="flex h-full">
      <nav aria-label="Settings sections" className="w-48 shrink-0 border-r border-zinc-800 px-3 py-8">
        <div className="px-2 pb-3 text-xs font-medium uppercase tracking-wide text-zinc-500">Settings</div>
        {SECTIONS.map((item) => (
          <button
            key={item.id}
            type="button"
            aria-current={section === item.id ? "page" : undefined}
            onClick={() => setSection(item.id)}
            className={`block w-full rounded-md px-2 py-1.5 text-left ${
              section === item.id ? "bg-zinc-800 text-zinc-100" : "text-zinc-400 hover:bg-zinc-900 hover:text-zinc-200"
            }`}
          >
            <span className="block text-sm">{item.label}</span>
            <span className="block text-[11px] text-zinc-500">{item.hint}</span>
          </button>
        ))}
      </nav>
      <div className="min-w-0 flex-1 overflow-y-auto">
        <div className="mx-auto max-w-3xl px-8 py-8">
          {section === "agents" ? (
            <AgentsSettings connections={connections} />
          ) : (
            <ActionModels preferences={preferences} onChange={onPreferencesChange} providers={connections.providers} />
          )}
        </div>
      </div>
    </div>
  );
}

function AgentsSettings({ connections }: { connections: Connections }) {
  const [tab, setTab] = useState<AgentProvider>(AGENTS[0].id);
  const [signIn, setSignIn] = useState<{ sessionId: string; title: string } | null>(null);
  const [error, setError] = useState<string | null>(null);

  const agent = AGENTS.find((item) => item.id === tab) ?? AGENTS[0];
  const status = connections.providers?.find((item) => item.provider === agent.id) ?? null;

  const runLogin = async () => {
    setError(null);
    try {
      const sessionId = await startProviderSignIn(agent.id);
      setSignIn({ sessionId, title: `Sign in to ${agent.label}` });
    } catch (e) {
      setError(String(e));
    }
  };

  const finishSignIn = () => {
    setSignIn(null);
    forgetModels(agent.id);
    connections.refresh();
  };

  return (
    <>
      <h1 className="text-2xl font-semibold tracking-tight text-zinc-100">Agents</h1>
      <p className="mt-1 text-xs text-zinc-500">How Condurence reaches each agent CLI. The model an action uses is set under Actions.</p>

      <div role="tablist" aria-label="Agents" className="mt-6 flex gap-1 border-b border-zinc-800">
        {AGENTS.map((item) => (
          <button
            key={item.id}
            type="button"
            role="tab"
            aria-selected={tab === item.id}
            onClick={() => {
              setTab(item.id);
              setError(null);
            }}
            className={`-mb-px border-b-2 px-3 py-2 text-sm ${
              tab === item.id ? "border-zinc-300 text-zinc-100" : "border-transparent text-zinc-500 hover:text-zinc-300"
            }`}
          >
            {item.label}
          </button>
        ))}
      </div>

      <section className="mt-6 space-y-6">
        <div>
          <h2 className="text-sm font-medium text-zinc-100">Authentication</h2>
          <p className="mt-1 text-xs text-zinc-500">
            {agent.id === "gemini"
              ? "Gemini runs through Google's Antigravity CLI (agy). Sign in with your Google account through the CLI, or save a Gemini API key."
              : `${agent.label} signs in through its own CLI. Condurence only reads the result and never stores your tokens.`}
          </p>
        </div>

        <div className="flex items-center gap-2">
          <StatusBadge status={status} loading={connections.providers === null} />
          <button
            type="button"
            onClick={connections.refresh}
            className="ml-auto flex items-center gap-1.5 rounded-md px-2 py-1 text-xs text-zinc-400 hover:bg-zinc-800 hover:text-zinc-200"
          >
            <RefreshIcon />
            Refresh
          </button>
        </div>

        {status?.loggedIn && status.fields.length > 0 ? (
          <dl className="overflow-hidden rounded-lg border border-zinc-800">
            {status.fields.map((row, index) => (
              <div key={row.label} className={`flex text-sm ${index > 0 ? "border-t border-zinc-800" : ""}`}>
                <dt className="w-40 shrink-0 bg-zinc-900/60 px-4 py-2.5 text-zinc-500">{row.label}</dt>
                <dd className="min-w-0 flex-1 truncate px-4 py-2.5 text-zinc-100">{row.value}</dd>
              </div>
            ))}
          </dl>
        ) : null}

        {agent.id === "gemini" ? (
          <GeminiSignIn status={status} onCliSignIn={() => void runLogin()} onChanged={connections.refresh} />
        ) : status?.installed ? (
          <button type="button" onClick={() => void runLogin()} className={BUTTON_QUIET}>
            <PlayIcon />
            Run {agent.loginCommand}
          </button>
        ) : null}

        {error ? (
          <div className="rounded-md border border-red-500/30 bg-red-500/10 px-3 py-2 text-xs text-red-200">{error}</div>
        ) : null}

        <div className="border-t border-zinc-800 pt-6">
          <h2 className="text-sm font-medium text-zinc-100">{agent.label} executable</h2>
          <ExecutableInfo status={status} variable={agent.pathVariable} installHint={agent.binary} />
        </div>
      </section>

      {signIn ? <SignInDialog title={signIn.title} sessionId={signIn.sessionId} onDone={finishSignIn} /> : null}
    </>
  );
}

/**
 * Gemini's two ways in: the Google account the CLI signs in with, or a Gemini API key. A saved key
 * is kept in the OS credential store and takes over every Gemini run until it is removed.
 */
export function GeminiSignIn({
  status,
  onCliSignIn,
  onChanged,
}: {
  status: ProviderAuth | null;
  onCliSignIn: () => void;
  onChanged: () => void;
}) {
  const [key, setKey] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const keySaved = status?.apiKeySaved ?? false;

  const change = async (save: boolean) => {
    setBusy(true);
    setError(null);
    try {
      if (save) await ipc.geminiSaveApiKey(key);
      else await ipc.geminiRemoveApiKey();
      setKey("");
      // The API key and the account offer different models.
      forgetModels("gemini");
      onChanged();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="space-y-4">
      <div className="rounded-lg border border-zinc-800 p-4">
        <div className="flex items-center gap-2">
          <h3 className="text-sm text-zinc-100">Google account</h3>
          {!keySaved && status?.loggedIn ? <span className="text-[11px] text-emerald-400">in use</span> : null}
        </div>
        <p className="mt-1 text-xs text-zinc-500">
          agy has no login command: started on its own, it opens the Google sign-in when you are signed out. Close the terminal once
          it shows you are signed in. Condurence never stores these tokens.
        </p>
        {status?.installed ? (
          <button type="button" onClick={onCliSignIn} className={`${BUTTON_QUIET} mt-3`}>
            <PlayIcon />
            Run agy to sign in
          </button>
        ) : null}
      </div>

      <div className="rounded-lg border border-zinc-800 p-4">
        <div className="flex items-center gap-2">
          <h3 className="text-sm text-zinc-100">Gemini API key</h3>
          {keySaved ? <span className="text-[11px] text-emerald-400">in use</span> : null}
        </div>
        <p className="mt-1 text-xs text-zinc-500">
          {keySaved
            ? "A key is saved in your system's credential store. Every Gemini run, terminal and model list uses the Gemini API with it instead of your Google account. Remove it to go back to the account."
            : "Runs Gemini on the Gemini API, billed to the key's project, instead of your Google account. Create a key in Google AI Studio. It is kept in your system's credential store (macOS Keychain or Windows Credential Manager), never in Condurence's files."}
        </p>
        {keySaved ? (
          <button type="button" disabled={busy} onClick={() => void change(false)} className={`${BUTTON_QUIET} mt-3`}>
            Remove API key
          </button>
        ) : (
          <form
            className="mt-3 flex gap-2"
            onSubmit={(event) => {
              event.preventDefault();
              if (key.trim()) void change(true);
            }}
          >
            <input
              type="password"
              autoComplete="off"
              spellCheck={false}
              aria-label="Gemini API key"
              placeholder="Paste a Gemini API key"
              value={key}
              onChange={(event) => setKey(event.target.value)}
              className={`${FIELD} min-w-0 flex-1 font-mono text-xs`}
            />
            <button type="submit" disabled={busy || !key.trim()} className={BUTTON_QUIET}>
              Save key
            </button>
          </form>
        )}
        {error ? <p className="mt-2 text-xs text-red-300">{error}</p> : null}
      </div>
    </div>
  );
}

function StatusBadge({ status, loading }: { status: ProviderAuth | null; loading: boolean }) {
  const [dot, text] = loading
    ? ["bg-zinc-500", "Checking…"]
    : !status || !status.installed
      ? ["bg-zinc-500", "CLI not installed"]
      : status.loggedIn
        ? ["bg-emerald-400", "Connected"]
        : ["bg-amber-400", "Not connected"];
  return (
    <span className="flex items-center gap-2 text-sm text-zinc-100">
      <span className={`h-2 w-2 rounded-full ${dot}`} />
      {text}
    </span>
  );
}

function ExecutableInfo({
  status,
  variable,
  installHint,
}: {
  status: ProviderAuth | null;
  variable: string;
  installHint: string;
}) {
  if (!status?.installed || !status.path) {
    return (
      <p className="mt-2 text-xs text-zinc-500">
        <code className="font-mono text-zinc-300">{installHint}</code> was not found on your PATH. Install it, then refresh.
      </p>
    );
  }
  return (
    <>
      <div className="mt-3 flex items-center gap-2 rounded-md border border-zinc-800 bg-zinc-950 px-3 py-2">
        <TerminalIcon className="shrink-0 text-zinc-500" />
        <span className="min-w-0 flex-1 truncate font-mono text-xs text-zinc-200" title={status.path}>
          {status.path}
        </span>
      </div>
      <p className="mt-2 text-xs text-zinc-500">
        Found on your PATH. To use a different build, set <code className="font-mono text-zinc-300">{variable}</code> before
        launching Condurence.
      </p>
    </>
  );
}

/** Why an action's agent cannot run right now, from its sign-in state, or null when it can. */
export function actionAgentProblem(agent: AgentProvider, providers: ProviderAuth[] | null): string | null {
  const status = providers?.find((item) => item.provider === agent);
  if (!status) return null;
  const name = ACTION_PROVIDER_LABELS[agent];
  if (!status.installed) return `${name} is not installed, so this action cannot start.`;
  if (!status.loggedIn) return `${name} is not signed in. Connect it under Agents.`;
  return null;
}

/**
 * The agent, model and reasoning effort each action runs with. Global: the same in every repository
 * and workspace, and separate from the agents on the orchestration canvas.
 */
export function ActionModels({
  preferences,
  onChange,
  providers = null,
}: {
  preferences: Preferences;
  onChange: (patch: Partial<Preferences>) => void;
  providers?: ProviderAuth[] | null;
}) {
  const set = (id: ActionId, next: ActionAgent) => onChange({ actions: { ...preferences.actions, [id]: next } });
  return (
    <>
      <h1 className="text-2xl font-semibold tracking-tight text-zinc-100">Actions</h1>
      <p className="mt-1 text-xs text-zinc-500">
        Each action runs with the agent, model and reasoning effort chosen here, in every repository and workspace. These are
        separate from the agents on the orchestration canvas. Default leaves the choice to the agent&apos;s CLI.
      </p>
      {ACTIONS.map((action) => {
        const choice = preferences.actions[action.id];
        const efforts = ACTION_EFFORTS[choice.agent];
        const needsModel = choice.agent === "opencode" && !choice.model.trim();
        const levelInName = choice.agent === "gemini" && agyModelHasLevel(choice.model);
        const effortLocked = needsModel || levelInName;
        const problem = actionAgentProblem(choice.agent, providers);
        return (
          <div key={action.id} className="mt-6 space-y-2 border-t border-zinc-800 pt-6 first-of-type:border-t-0">
            <h2 className="text-sm font-medium text-zinc-100">{action.label}</h2>
            <p className="text-xs text-zinc-500">{action.description}</p>
            <div role="group" aria-label={`${action.label} agent`} className="grid max-w-2xl grid-cols-[9rem_1fr_9rem] gap-3 pt-1">
              <select
                aria-label={`${action.label} agent`}
                value={choice.agent}
                // A model or effort belongs to one agent's CLI, so a new agent starts from its defaults.
                onChange={(event) => set(action.id, { agent: event.target.value as AgentProvider, model: "", effort: "" })}
                className={`${FIELD} h-fit`}
              >
                {ACTION_PROVIDERS.map((provider) => (
                  <option key={provider} value={provider}>
                    {ACTION_PROVIDER_LABELS[provider]}
                  </option>
                ))}
              </select>
              <ModelPicker
                provider={choice.agent}
                value={choice.model}
                onChange={(model) =>
                  set(action.id, { ...choice, model: model.trim(), effort: choice.agent === "opencode" && !model.trim() ? "" : choice.effort })
                }
              />
              <select
                aria-label={`${action.label} reasoning effort`}
                value={effortLocked ? "" : choice.effort}
                disabled={effortLocked}
                title={
                  needsModel
                    ? "OpenCode takes the effort as a model variant, so choose a model first."
                    : levelInName
                      ? "This model's name sets its effort level."
                      : undefined
                }
                onChange={(event) => set(action.id, { ...choice, effort: event.target.value })}
                className={`${FIELD} h-fit`}
              >
                <option value="">Default effort</option>
                {efforts.map((level) => (
                  <option key={level} value={level}>
                    {level}
                  </option>
                ))}
              </select>
            </div>
            {problem ? <p className="text-[11px] text-amber-300/90">{problem}</p> : null}
          </div>
        );
      })}
    </>
  );
}
