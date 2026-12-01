import { describe, expect, it } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import { ShellTabs } from "./ShellTabs";

const noop = () => undefined;
const shells = [
  { id: "a", cwd: "/w", label: "Shell" },
  { id: "b", cwd: "/w", label: "Shell 2" },
];

describe("ShellTabs", () => {
  it("always offers a new shell, even with none open", () => {
    const markup = renderToStaticMarkup(<ShellTabs shells={[]} selectedId={null} onSelect={noop} onOpen={noop} onEnd={noop} />);
    expect(markup).toContain("+ New shell");
    expect(markup).not.toContain('role="tab"');
  });

  it("lists each shell with a way to end it, and marks the one shown", () => {
    const markup = renderToStaticMarkup(<ShellTabs shells={shells} selectedId="b" onSelect={noop} onOpen={noop} onEnd={noop} />);
    expect(markup).toContain(">Shell</button>");
    expect(markup).toContain(">Shell 2</button>");
    expect(markup).toContain('aria-label="End Shell 2"');
    expect(markup.match(/aria-selected="true"/g)).toHaveLength(1);
  });

  it("marks none as shown while an agent's terminal is", () => {
    const markup = renderToStaticMarkup(<ShellTabs shells={shells} selectedId={null} onSelect={noop} onOpen={noop} onEnd={noop} />);
    expect(markup).not.toContain('aria-selected="true"');
  });
});
