import { describe, expect, it } from "vitest";
import { defaultAgentData, fromFlow, toFlow } from "./graph";
import { applyRole, draftProblems, draftToRole, EMPTY_DRAFT, followsRole, roleIdFromName, type Role } from "./roles";

const debuggerRole: Role = {
  id: "debugger-qa",
  name: "Debugger & QA",
  summary: "Verification",
  access: "verify",
  worktreeMode: "shared",
  skills: ["checks"],
  contextPaths: ["tests/"],
  mandate: "Run the checks.",
};

describe("applyRole", () => {
  it("sets what the role says and leaves who runs the agent alone", () => {
    const data = { ...defaultAgentData("Backend Dev"), provider: "gemini" as const, model: "pro", effort: "high" };
    const patch = applyRole(data, debuggerRole);
    expect(patch).toMatchObject({
      roleId: "debugger-qa",
      role: "Verification",
      systemPrompt: "Run the checks.",
      skills: ["checks"],
      contextPaths: ["tests/"],
      access: "verify",
      worktreeMode: "shared",
    });
    for (const key of ["provider", "model", "effort"]) expect(patch).not.toHaveProperty(key);
  });

  it("keeps a name the person chose, and takes the role's name when there is none to keep", () => {
    expect(applyRole(defaultAgentData("Backend Dev"), debuggerRole)).not.toHaveProperty("name");
    expect(applyRole(defaultAgentData(""), debuggerRole).name).toBe("Debugger & QA");
    // Still the previous role's name: switching roles renames it.
    const developer = { name: "Senior Developer" };
    expect(applyRole(defaultAgentData("Senior Developer"), debuggerRole, developer).name).toBe("Debugger & QA");
  });

  it("does not share its lists with the role, so editing the agent later cannot change the role", () => {
    const patch = applyRole(defaultAgentData("x"), debuggerRole);
    expect(patch.skills).not.toBe(debuggerRole.skills);
    expect(patch.contextPaths).not.toBe(debuggerRole.contextPaths);
  });
});

describe("followsRole", () => {
  it("is true only while a role is set", () => {
    expect(followsRole({})).toBe(false);
    expect(followsRole({ roleId: "" })).toBe(false);
    expect(followsRole({ roleId: "ceo" })).toBe(true);
  });
});

describe("role ids and drafts", () => {
  it("makes an id from a name", () => {
    expect(roleIdFromName("Debugger & QA")).toBe("debugger-and-qa");
    expect(roleIdFromName("  Release   Manager! ")).toBe("release-manager");
    expect(roleIdFromName("日本語")).toBe("");
    expect(roleIdFromName("a".repeat(80))).toHaveLength(48);
  });

  it("turns a draft into a role with split lists", () => {
    const role = draftToRole({ ...EMPTY_DRAFT, name: " Release Manager ", mandate: " Ship it. ", skills: "a, b,", contextPaths: "docs/ , " });
    expect(role).toMatchObject({ id: "release-manager", name: "Release Manager", mandate: "Ship it.", skills: ["a", "b"], contextPaths: ["docs/"] });
  });

  it("says what is wrong with a draft", () => {
    expect(draftProblems(EMPTY_DRAFT, [])).toEqual(["Give the role a name.", "Write the mandate: what this agent is for."]);
    const good = { ...EMPTY_DRAFT, name: "Release Manager", mandate: "Ship it." };
    expect(draftProblems(good, [])).toEqual([]);
    expect(draftProblems(good, ["release-manager"])[0]).toContain("already a role");
    expect(draftProblems({ ...good, name: "日本語" }, [])[0]).toContain("letter or digit");
    expect(draftProblems({ ...good, skills: "bad skill" }, [])[0]).toContain('Skill "bad skill"');
    expect(draftProblems({ ...good, contextPaths: "../secrets, /etc" }, [])).toHaveLength(2);
  });
});

describe("saving a topology", () => {
  it("keeps the role an agent follows, and leaves the field out when there is none", () => {
    const graph = (roleId?: string) => ({
      version: 1,
      defaultWorktreeStrategy: "isolated" as const,
      nodes: [{ id: "qa", type: "agentNode" as const, position: { x: 0, y: 0 }, data: { ...defaultAgentData("QA"), ...(roleId ? { roleId } : {}) } }],
      edges: [],
    });
    const { nodes, edges } = toFlow(graph("debugger-qa"));
    expect(fromFlow(nodes, edges, "isolated").nodes[0].data.roleId).toBe("debugger-qa");
    const plain = toFlow(graph());
    expect(fromFlow(plain.nodes, plain.edges, "isolated").nodes[0].data).not.toHaveProperty("roleId");
    // Choosing Custom leaves an empty role behind, and it is not written out.
    plain.nodes[0].data.roleId = "";
    expect(fromFlow(plain.nodes, plain.edges, "isolated").nodes[0].data).not.toHaveProperty("roleId");
  });
});
