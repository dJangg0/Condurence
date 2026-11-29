import { describe, expect, it } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import { EdgeInspector } from "./Inspector";
import type { RoutingFlowEdge } from "../lib/graph";

const edge = (silenceTimeoutSec?: number): RoutingFlowEdge => ({
  id: "e1",
  source: "ceo",
  target: "senior-dev",
  data: { relationType: "delegates_to", maxRetries: 3, requiresApproval: false, silenceTimeoutSec },
});

const render = (value: RoutingFlowEdge) =>
  renderToStaticMarkup(
    <EdgeInspector
      edge={value}
      sourceName="CEO"
      targetName="Senior Developer"
      targetWorktreeMode="isolated"
      onChange={() => undefined}
      onDelete={() => undefined}
    />,
  );

describe("EdgeInspector silence limit", () => {
  it("shows the limit that is set, in seconds", () => {
    const markup = render(edge(300));
    expect(markup).toContain("Silence limit (seconds)");
    expect(markup).toContain('value="300"');
  });

  it("shows 0 for an edge that uses the default, and says what the default is", () => {
    const markup = render(edge());
    expect(markup).toContain('value="0"');
    expect(markup).toContain("0 uses the default, 20 minutes.");
  });
});
