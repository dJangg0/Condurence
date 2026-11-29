import { describe, expect, it } from "vitest";
import { describeResume, describeWatchdog, formatSeconds } from "./journal";

describe("formatSeconds", () => {
  it("reads as seconds, minutes, then hours", () => {
    expect(formatSeconds(0)).toBe("0s");
    expect(formatSeconds(45)).toBe("45s");
    expect(formatSeconds(119)).toBe("119s");
    expect(formatSeconds(120)).toBe("2m");
    expect(formatSeconds(20 * 60 + 7)).toBe("20m");
    expect(formatSeconds(2 * 3600)).toBe("2h");
    expect(formatSeconds(3600 + 5 * 60)).toBe("65m");
    expect(formatSeconds(2 * 3600 + 5 * 60)).toBe("2h 5m");
  });
});

describe("describeWatchdog", () => {
  it("names the agent, how long it was silent and its limit", () => {
    expect(describeWatchdog({ instance: "senior-dev.2", quietSecs: 1203, limitSecs: 1200, action: "stopped" }, "senior-dev")).toBe(
      "watchdog stopped senior-dev.2: printed nothing for 20m (limit 20m)",
    );
  });

  it("copes with a payload that is missing fields", () => {
    expect(describeWatchdog({}, "senior-dev")).toBe("watchdog stopped senior-dev: went quiet");
    expect(describeWatchdog({}, null)).toBe("watchdog stopped agent: went quiet");
  });
});

describe("describeResume", () => {
  it("says which run was continued and what was restored", () => {
    expect(describeResume({ from: "1234567890abcdef", restoredTasks: 3, cutOff: ["b"] })).toBe(
      "resumed 12345678 · 3 planned tasks restored, 1 cut-off attempt given back",
    );
    expect(describeResume({ from: "1234567890abcdef", restoredTasks: 1, cutOff: [] })).toBe("resumed 12345678 · 1 planned task restored");
  });

  it("copes with a payload that is missing fields", () => {
    expect(describeResume({})).toBe("resumed an earlier run · 0 planned tasks restored");
  });
});
