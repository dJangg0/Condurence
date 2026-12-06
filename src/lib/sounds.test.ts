import { describe, expect, it } from "vitest";
import { DEFAULT_SOUNDS, announce, playSound } from "./sounds";

describe("sounds", () => {
  it("plays nothing for Off, and never throws when there is no audio", () => {
    expect(() => playSound("none")).not.toThrow();
    expect(() => playSound("chime")).not.toThrow();
    expect(() => announce("done", { ...DEFAULT_SOUNDS, done: "none" })).not.toThrow();
  });

  it("starts with a different sound for each moment", () => {
    expect(new Set(Object.values(DEFAULT_SOUNDS)).size).toBe(3);
  });
});
