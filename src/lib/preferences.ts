import { useCallback, useEffect, useState } from "react";
import { DEFAULT_SOUNDS, SOUND_EVENTS, SOUND_PRESETS, type SoundChoices, type SoundPreset } from "./sounds";

export type ThemeChoice = "system" | "light" | "dark";

export type Preferences = {
  theme: ThemeChoice;
  displayName: string;
  sounds: SoundChoices;
  /** The Claude model and reasoning effort each action runs with. */
  actions: ActionAgents;
};

/** The actions whose Claude session can be given a model and effort. */
export const ACTIONS = [
  {
    id: "createPr",
    label: "Create PR & resolve conflicts",
    description: "Commits, pushes and opens the PR, and resolves merge conflicts with the base branch, with one model.",
  },
  { id: "review", label: "Review", description: "Reviews the branch against its base. A Codex review keeps Codex's defaults." },
] as const;

export type ActionId = (typeof ACTIONS)[number]["id"];

/** Reasoning effort levels Claude Code accepts. Mirrors `CLAUDE_EFFORT_LEVELS` in `src-tauri/src/pulls/mod.rs`. */
export const ACTION_EFFORT_LEVELS = ["low", "medium", "high", "xhigh", "max"] as const;

/** A model and effort for one action. An empty value leaves that choice to Claude Code. */
export type ActionAgent = { model: string; effort: string };
export type ActionAgents = Record<ActionId, ActionAgent>;

const NO_CHOICE: ActionAgent = { model: "", effort: "" };
export const DEFAULT_ACTIONS: ActionAgents = { createPr: NO_CHOICE, review: NO_CHOICE };

/** Each action's stored model and effort. Anything unreadable falls back to Claude Code's default. */
function parseActions(value: unknown): ActionAgents {
  const stored = typeof value === "object" && value !== null ? (value as Partial<Record<string, unknown>>) : {};
  const actions = { ...DEFAULT_ACTIONS };
  for (const { id } of ACTIONS) {
    const entry = stored[id];
    if (typeof entry !== "object" || entry === null) continue;
    const { model, effort } = entry as Partial<Record<string, unknown>>;
    actions[id] = {
      model: typeof model === "string" ? model.trim() : "",
      effort: (ACTION_EFFORT_LEVELS as readonly unknown[]).includes(effort) ? (effort as string) : "",
    };
  }
  return actions;
}

/** The model and effort an action runs with right now, as the backend takes them (null for the default). */
export function actionAgent(id: ActionId): { model: string | null; effort: string | null } {
  const { model, effort } = readPreferences().actions[id];
  return { model: model || null, effort: effort || null };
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
