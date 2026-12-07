import { afterEach, describe, expect, it, vi } from "vitest";
import { EARLIER_STORAGE_KEY, STORAGE_KEY, actionAgent, parsePreferences, storedPreferences } from "./preferences";

const store = (entries: Record<string, string>) => (key: string) => entries[key] ?? null;

describe("storedPreferences", () => {
  it("reads the current key", () => {
    const read = store({ [STORAGE_KEY]: JSON.stringify({ theme: "light", displayName: "Ada" }) });
    expect(storedPreferences(read)).toEqual({ theme: "light", displayName: "Ada", sounds: { task: "pop", attention: "chime", done: "bell" }, actions: { createPr: { agent: "claude", model: "", effort: "" }, review: { agent: "claude", model: "", effort: "" } } });
  });

  it("carries over what was saved under the app's earlier name", () => {
    const read = store({ [EARLIER_STORAGE_KEY]: JSON.stringify({ theme: "system", displayName: "Ada" }) });
    expect(storedPreferences(read)).toEqual({ theme: "system", displayName: "Ada", sounds: { task: "pop", attention: "chime", done: "bell" }, actions: { createPr: { agent: "claude", model: "", effort: "" }, review: { agent: "claude", model: "", effort: "" } } });
  });

  it("prefers the current key when both exist", () => {
    const read = store({
      [STORAGE_KEY]: JSON.stringify({ theme: "light", displayName: "New" }),
      [EARLIER_STORAGE_KEY]: JSON.stringify({ theme: "dark", displayName: "Old" }),
    });
    expect(storedPreferences(read).displayName).toBe("New");
  });

  it("uses the defaults when nothing is stored", () => {
    expect(storedPreferences(store({}))).toEqual({ theme: "dark", displayName: "", sounds: { task: "pop", attention: "chime", done: "bell" }, actions: { createPr: { agent: "claude", model: "", effort: "" }, review: { agent: "claude", model: "", effort: "" } } });
  });

  it("uses the defaults for damaged text and keeps only valid fields", () => {
    expect(parsePreferences("{not json")).toEqual({ theme: "dark", displayName: "", sounds: { task: "pop", attention: "chime", done: "bell" }, actions: { createPr: { agent: "claude", model: "", effort: "" }, review: { agent: "claude", model: "", effort: "" } } });
    expect(parsePreferences(JSON.stringify({ theme: "neon", displayName: 7 }))).toEqual({ theme: "dark", displayName: "", sounds: { task: "pop", attention: "chime", done: "bell" }, actions: { createPr: { agent: "claude", model: "", effort: "" }, review: { agent: "claude", model: "", effort: "" } } });
  });

  it("keeps a chosen sound for each moment and falls back per moment for anything else", () => {
    const parsed = parsePreferences(JSON.stringify({ sounds: { task: "none", attention: "siren", done: "pulse" } }));
    expect(parsed.sounds).toEqual({ task: "none", attention: "chime", done: "pulse" });
    expect(parsePreferences(JSON.stringify({ sounds: "loud" })).sounds).toEqual({ task: "pop", attention: "chime", done: "bell" });
  });

  it("keeps each action's model and effort, and anything unknown falls back to the CLI's default", () => {
    const parsed = parsePreferences(
      JSON.stringify({ actions: { createPr: { model: " claude-sonnet-5-5 ", effort: "high" }, review: { model: 4, effort: "ultra" } } }),
    );
    expect(parsed.actions).toEqual({
      createPr: { agent: "claude", model: "claude-sonnet-5-5", effort: "high" },
      review: { agent: "claude", model: "", effort: "" },
    });
  });

  it("keeps a global agent per action, with only the efforts that agent accepts", () => {
    const parsed = parsePreferences(
      JSON.stringify({
        actions: {
          createPr: { agent: "gemini", model: "gemini-4-neon-high", effort: "max" },
          review: { agent: "codex", model: "gpt-6", effort: "max" },
        },
      }),
    );
    expect(parsed.actions).toEqual({
      createPr: { agent: "gemini", model: "gemini-4-neon-high", effort: "max" },
      review: { agent: "codex", model: "gpt-6", effort: "" },
    });
    expect(parsePreferences(JSON.stringify({ actions: { review: { agent: "cursor", model: "x" } } })).actions.review.agent).toBe("claude");
  });
});

describe("actionAgent", () => {
  afterEach(() => vi.unstubAllGlobals());
  const saved = (value: unknown) =>
    vi.stubGlobal("window", { localStorage: { getItem: (key: string) => (key === STORAGE_KEY ? JSON.stringify(value) : null) } });

  it("hands the backend null for an unset model or effort", () => {
    saved({});
    expect(actionAgent("review")).toEqual({ agent: "claude", model: null, effort: null });
  });

  it("hands the backend each action's own saved choice", () => {
    saved({ actions: { createPr: { model: "opus", effort: "high" }, review: { agent: "codex", model: "", effort: "low" } } });
    expect(actionAgent("createPr")).toEqual({ agent: "claude", model: "opus", effort: "high" });
    expect(actionAgent("review")).toEqual({ agent: "codex", model: null, effort: "low" });
  });
});
