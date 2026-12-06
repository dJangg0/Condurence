import { describe, expect, it } from "vitest";
import { EARLIER_STORAGE_KEY, STORAGE_KEY, parsePreferences, storedPreferences } from "./preferences";

const store = (entries: Record<string, string>) => (key: string) => entries[key] ?? null;

describe("storedPreferences", () => {
  it("reads the current key", () => {
    const read = store({ [STORAGE_KEY]: JSON.stringify({ theme: "light", displayName: "Ada" }) });
    expect(storedPreferences(read)).toEqual({ theme: "light", displayName: "Ada", sounds: { task: "pop", attention: "chime", done: "bell" } });
  });

  it("carries over what was saved under the app's earlier name", () => {
    const read = store({ [EARLIER_STORAGE_KEY]: JSON.stringify({ theme: "system", displayName: "Ada" }) });
    expect(storedPreferences(read)).toEqual({ theme: "system", displayName: "Ada", sounds: { task: "pop", attention: "chime", done: "bell" } });
  });

  it("prefers the current key when both exist", () => {
    const read = store({
      [STORAGE_KEY]: JSON.stringify({ theme: "light", displayName: "New" }),
      [EARLIER_STORAGE_KEY]: JSON.stringify({ theme: "dark", displayName: "Old" }),
    });
    expect(storedPreferences(read).displayName).toBe("New");
  });

  it("uses the defaults when nothing is stored", () => {
    expect(storedPreferences(store({}))).toEqual({ theme: "dark", displayName: "", sounds: { task: "pop", attention: "chime", done: "bell" } });
  });

  it("uses the defaults for damaged text and keeps only valid fields", () => {
    expect(parsePreferences("{not json")).toEqual({ theme: "dark", displayName: "", sounds: { task: "pop", attention: "chime", done: "bell" } });
    expect(parsePreferences(JSON.stringify({ theme: "neon", displayName: 7 }))).toEqual({ theme: "dark", displayName: "", sounds: { task: "pop", attention: "chime", done: "bell" } });
  });

  it("keeps a chosen sound for each moment and falls back per moment for anything else", () => {
    const parsed = parsePreferences(JSON.stringify({ sounds: { task: "none", attention: "siren", done: "pulse" } }));
    expect(parsed.sounds).toEqual({ task: "none", attention: "chime", done: "pulse" });
    expect(parsePreferences(JSON.stringify({ sounds: "loud" })).sounds).toEqual({ task: "pop", attention: "chime", done: "bell" });
  });
});
