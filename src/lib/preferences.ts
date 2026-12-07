import { useCallback, useEffect, useState } from "react";
import type { AgentProvider } from "../types/orchestration";
import { DEFAULT_SOUNDS, SOUND_EVENTS, SOUND_PRESETS, type SoundChoices, type SoundPreset } from "./sounds";

export type ThemeChoice = "system" | "light" | "dark";

export type Preferences = {
  theme: ThemeChoice;
  displayName: string;
  sounds: SoundChoices;
  /** The agent, model and reasoning effort each action runs with, in every repository. */
  actions: ActionAgents;
};

/**
 * The actions that open an agent in a workspace. Each runs with one global agent, model and effort,
 * set in Settings → Actions and used in every repository, whichever agent a canvas node uses.
 */
export const ACTIONS = [
  {
    id: "createPr",
    label: "Create PR & resolve conflicts",
    description: "Commits, pushes and opens the PR, and resolves merge conflicts with the base branch.",
  },
  { id: "review", label: "Review", description: "Reviews the branch against its base." },
] as const;

export type ActionId = (typeof ACTIONS)[number]["id"];

/** The agents an action can run with, in the order Settings lists them. */
export const ACTION_PROVIDERS: readonly AgentProvider[] = ["claude", "codex", "gemini", "opencode"];

/**
 * Reasoning effort levels each agent's CLI accepts for an action. Mirrors `action_effort_levels` in
 * `src-tauri/src/pulls/mod.rs`. OpenCode takes the level as a model variant, so it needs a model.
 */
export const ACTION_EFFORTS: Record<AgentProvider, readonly string[]> = {
  claude: ["low", "medium", "high", "xhigh", "max"],
  codex: ["minimal", "low", "medium", "high", "xhigh"],
  gemini: ["low", "medium", "high", "xhigh", "max"],
  opencode: ["low", "medium", "high", "max"],
};

/** Each agent's name in Settings and in the action labels. */
export const ACTION_PROVIDER_LABELS: Record<AgentProvider, string> = {
  claude: "Claude Code",
  codex: "Codex",
  gemini: "Gemini",
  opencode: "OpenCode",
};

/** One line naming an action's agent, model and effort, such as `Codex · gpt-6 · high effort`. */
export function describeActionAgent({ agent, model, effort }: ActionAgent): string {
  return [ACTION_PROVIDER_LABELS[agent], model || "default model", effort ? `${effort} effort` : "default effort"].join(" · ");
}

/** The agent, model and effort for one action. An empty model or effort leaves that choice to the CLI. */
export type ActionAgent = { agent: AgentProvider; model: string; effort: string };
export type ActionAgents = Record<ActionId, ActionAgent>;

const NO_CHOICE: ActionAgent = { agent: "claude", model: "", effort: "" };
export const DEFAULT_ACTIONS: ActionAgents = { createPr: NO_CHOICE, review: NO_CHOICE };

/**
 * Each action's stored agent, model and effort. A choice saved before the agent could be picked was
 * Claude's, so a missing agent is Claude. Anything unreadable falls back to the CLI's default.
 */
function parseActions(value: unknown): ActionAgents {
  const stored = typeof value === "object" && value !== null ? (value as Partial<Record<string, unknown>>) : {};
  const actions = { ...DEFAULT_ACTIONS };
  for (const { id } of ACTIONS) {
    const entry = stored[id];
    if (typeof entry !== "object" || entry === null) continue;
    const { agent, model, effort } = entry as Partial<Record<string, unknown>>;
    const provider = (ACTION_PROVIDERS as readonly unknown[]).includes(agent) ? (agent as AgentProvider) : "claude";
    actions[id] = {
      agent: provider,
      model: typeof model === "string" ? model.trim() : "",
      effort: ACTION_EFFORTS[provider].includes(effort as string) ? (effort as string) : "",
    };
  }
  return actions;
}

/** The agent, model and effort an action runs with right now, as the backend takes them (null for the default). */
export function actionAgent(id: ActionId): { agent: AgentProvider; model: string | null; effort: string | null } {
  const { agent, model, effort } = readPreferences().actions[id];
  return { agent, model: model || null, effort: effort || null };
}

export const STORAGE_KEY = "condurence.preferences";
/** The key the app used before its rename. It is read when there is no current one, then removed. */
export const EARLIER_STORAGE_KEY = "openconductor.preferences";
const DEFAULT_PREFERENCES: Preferences = { theme: "dark", displayName: "", sounds: DEFAULT_SOUNDS, actions: DEFAULT_ACTIONS };

/** Each moment's sound. A stored choice that is no longer a preset falls back to that moment's default. */
function parseSounds(value: unknown): SoundChoices {
  const stored = typeof value === "object" && value !== null ? (value as Partial<Record<string, unknown>>) : {};
  const choices = { ...DEFAULT_SOUNDS };
  for (const { id } of SOUND_EVENTS) {
    const preset = stored[id];
    if (SOUND_PRESETS.some((option) => option.id === preset)) choices[id] = preset as SoundPreset;
  }
  return choices;
}

/** Preferences from stored text. Anything unreadable falls back to the defaults. */
export function parsePreferences(raw: string | null): Preferences {
  if (!raw) return DEFAULT_PREFERENCES;
  try {
    const parsed = JSON.parse(raw) as Partial<Preferences>;
    const theme = parsed.theme === "light" || parsed.theme === "dark" || parsed.theme === "system" ? parsed.theme : DEFAULT_PREFERENCES.theme;
    return {
      theme,
      displayName: typeof parsed.displayName === "string" ? parsed.displayName : DEFAULT_PREFERENCES.displayName,
      sounds: parseSounds(parsed.sounds),
      actions: parseActions(parsed.actions),
    };
  } catch {
    return DEFAULT_PREFERENCES;
  }
}

/** The stored preferences: under the current key, else carried over from the earlier one. */
export function storedPreferences(read: (key: string) => string | null): Preferences {
  return parsePreferences(read(STORAGE_KEY) ?? read(EARLIER_STORAGE_KEY));
}

/** The saved preferences as they are now, for code outside the React tree. */
export function readPreferences(): Preferences {
  try {
    return storedPreferences((key) => window.localStorage.getItem(key));
  } catch {
    return DEFAULT_PREFERENCES;
  }
}

function resolveTheme(choice: ThemeChoice): "light" | "dark" {
  if (choice !== "system") return choice;
  return window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
}

/**
 * Locally persisted preferences. The resolved theme is written to `<html data-theme>`, which index.css uses to
 * swap the palette. Storage failures fall back to in-memory state for the session.
 */
export function usePreferences() {
  const [preferences, setPreferences] = useState<Preferences>(readPreferences);

  useEffect(() => {
    try {
      window.localStorage.setItem(STORAGE_KEY, JSON.stringify(preferences));
      window.localStorage.removeItem(EARLIER_STORAGE_KEY);
    } catch {
      // Storage unavailable: keep the preference for this session only.
    }
  }, [preferences]);

  useEffect(() => {
    const media = window.matchMedia("(prefers-color-scheme: dark)");
    const apply = () => {
      document.documentElement.dataset.theme = resolveTheme(preferences.theme);
    };
    apply();
    if (preferences.theme !== "system") return;
    // Follow the OS while the "System" choice is selected.
    media.addEventListener("change", apply);
    return () => media.removeEventListener("change", apply);
  }, [preferences.theme]);

  const update = useCallback((patch: Partial<Preferences>) => {
    setPreferences((current) => ({ ...current, ...patch }));
  }, []);

  return { preferences, update };
}
