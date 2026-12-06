import { describe, expect, it } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import { NodeInspector } from "./Inspector";
import { defaultAgentData, type AgentFlowNode } from "../lib/graph";
import type { RoleInfo } from "../lib/roles";

const role = (over: Partial<RoleInfo>): RoleInfo => ({
  id: "debugger-qa",
  name: "Debugger & QA",
  summary: "Verification",
  access: "verify",
  worktreeMode: "shared",
  skills: [],
  contextPaths: ["tests/"],
  mandate: "Run the checks.",
  source: "builtin",
  problems: [],
  warnings: [],
  ...over,
});

const node = (data: Partial<AgentFlowNode["data"]>): AgentFlowNode => ({
  id: "qa",
  type: "agentNode",
  position: { x: 0, y: 0 },
  data: { ...defaultAgentData("QA"), ...data },
});

const disabledCount = (markup: string) => (markup.match(/disabled=""/g) ?? []).length;

const render = (n: AgentFlowNode, extra: Partial<Parameters<typeof NodeInspector>[0]> = {}) =>
  renderToStaticMarkup(<NodeInspector node={n} onChange={() => undefined} onDelete={() => undefined} {...extra} />);

describe("NodeInspector roles", () => {
  it("offers each role by name next to Custom, and says a role never sets the provider", () => {
    const markup = render(node({}), { roles: [role({}), role({ id: "ceo", name: "CEO / Architect", summary: "Primary Orchestrator" })] });
    expect(markup).toContain("Custom (set the fields yourself)");
    expect(markup).toContain("Debugger &amp; QA · Verification");
    expect(markup).toContain("CEO / Architect · Primary Orchestrator");
    expect(markup).toContain("It never sets the provider or model");
  });

  it("locks what the role sets while the agent follows it, and not the provider", () => {
    const markup = render(node({ roleId: "debugger-qa", access: "verify" }), { roles: [role({})] });
    const free = render(node({}), { roles: [role({})] });
    // Worktree, access, skills, context and mandate are locked. Provider, model and effort are not.
    expect(disabledCount(markup) - disabledCount(free)).toBe(5);
    expect(markup).toContain("Set by the role. Choose Custom to change it.");
    expect(markup).not.toContain("Role label");
  });

  it("leaves every setting editable for an agent with no role", () => {
    const markup = render(node({}), { roles: [role({})] });
    expect(markup).not.toContain("Set by the role");
    expect(markup).toContain("Role label");
  });

  it("offers the run-checks access level", () => {
    expect(render(node({}))).toContain("Run checks, no edits (debugger, QA)");
  });

  it("shows what is wrong with the chosen role", () => {
    const markup = render(node({ roleId: "debugger-qa" }), {
      roles: [role({ problems: ["skill 'x' has no file at .orchestrator/skills/x.md"], warnings: ["context path 'tests/' does not exist in this repository"] })],
    });
    expect(markup).toContain("skill &#x27;x&#x27; has no file");
    expect(markup).toContain("does not exist in this repository");
  });

  it("offers Set up role files only next to a missing context path", () => {
    const warned = role({ warnings: ["context path 'tests/' does not exist in this repository"] });
    const withButton = render(node({ roleId: "debugger-qa" }), { roles: [warned], onSetupRoleFiles: async () => undefined });
    expect(withButton).toContain("Set up role files");
    expect(render(node({ roleId: "debugger-qa" }), { roles: [role({})], onSetupRoleFiles: async () => undefined })).not.toContain("Set up role files");
    expect(render(node({ roleId: "debugger-qa" }), { roles: [warned] })).not.toContain("Set up role files");
  });

  it("flags a role that is gone, and a role file that could not be read", () => {
    const markup = render(node({ roleId: "ghost" }), { roles: [role({})], brokenRoles: ["oops.md: role 'oops' must start with a '---' header"] });
    expect(markup).toContain("ghost (missing)");
    expect(markup).toContain("a run would refuse to start");
    expect(markup).toContain("Role file not used.");
  });

  it("offers a new role only when it can be saved", () => {
    expect(render(node({}))).not.toContain("+ New role");
    expect(render(node({}), { onCreateRole: async (r) => role(r) })).toContain("+ New role…");
  });
});

describe("NodeInspector access note", () => {
  it("says what the chosen provider can enforce, and nothing for an agent that may write", () => {
    expect(render(node({ provider: "gemini", access: "verify" }))).toContain("cannot block edits in advance");
    expect(render(node({ provider: "claude", access: "verify" }))).toContain("blocks edits itself");
    expect(render(node({ provider: "gemini", access: "read-write" }))).not.toContain("edits in advance");
  });
});
