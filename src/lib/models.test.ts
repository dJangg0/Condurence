import { describe, expect, it } from "vitest";
import { agyModelHasLevel, unlistedModelNote } from "./models";
import type { ModelOption } from "../types/orchestration";

const listed: ModelOption[] = [
  { id: "gemini-4-neon", label: "Gemini 4 Neon", note: "default" },
  { id: "gemini-4-hydrogen-high", label: "Gemini 4 Hydrogen (High)", note: null },
];

describe("unlistedModelNote", () => {
  it("says nothing for the default, a listed name, or a list that cannot say", () => {
    expect(unlistedModelNote("gemini", "", listed)).toBeNull();
    expect(unlistedModelNote("gemini", "gemini-4-neon", listed)).toBeNull();
    expect(unlistedModelNote("gemini", "gemini-4-neon", null)).toBeNull();
    expect(unlistedModelNote("gemini", "anything", [])).toBeNull();
  });

  it("warns about a custom name the provider does not list", () => {
    const note = unlistedModelNote("gemini", "gemini-9-typo", listed);
    expect(note).toContain("Antigravity CLI");
    expect(note).toContain("fails when it starts");
  });

  it("never warns about Claude, whose list is curated", () => {
    expect(unlistedModelNote("claude", "claude-whatever-9", [{ id: "opus", label: "Opus", note: null }])).toBeNull();
  });
});

describe("agyModelHasLevel", () => {
  it("spots Antigravity models whose name sets the effort", () => {
    expect(agyModelHasLevel("gemini-4-hydrogen-low")).toBe(true);
    expect(agyModelHasLevel(" gemini-4-neon-xhigh ")).toBe(true);
    expect(agyModelHasLevel("gemini-4-neon")).toBe(false);
    expect(agyModelHasLevel("")).toBe(false);
  });
});
