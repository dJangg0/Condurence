import type { AccessLevel, AgentNodeData, WorktreeMode } from "../types/orchestration";

/**
 * Roles: what a kind of agent is for, apart from which provider runs it. Choosing a role sets the agent's
 * mandate, skills, context, access and isolation. It never touches the agent's provider, model or effort,
 * so any provider can be the CEO, a developer or the debugger. Mirrors `src-tauri/src/roles/mod.rs`.
 */
export type Role = {
  id: string;
  name: string;
  /** One line for the agent card, such as "Verification". */
  summary: string;
  access: AccessLevel;
  worktreeMode: WorktreeMode;
  skills: string[];
  contextPaths: string[];
  mandate: string;
};

export type RoleInfo = Role & {
  /** Where it comes from: shipped with the app, saved in the app (every project), or pinned by this project. */
  source: "builtin" | "app" | "repo";
  /** Would stop a run that uses the role, such as a skill with no file. */
  problems: string[];
  /** Would not, such as a context path that is not in this repository. */
  warnings: string[];
};

export type RoleList = { roles: RoleInfo[]; broken: string[] };

/** The dropdown value for an agent with its own settings and no role. */
export const NO_ROLE = "";

export const MAX_ROLE_ID_LEN = 48;
const ROLE_ID_PATTERN = /^[A-Za-z0-9_-]+$/;

/** A role id from the name it was given: lowercase words joined by `-`, within the id limit. */
export function roleIdFromName(name: string): string {
  return name
    .toLowerCase()
    .replace(/&/g, " and ")
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, MAX_ROLE_ID_LEN)
    .replace(/-+$/g, "");
}

/** Whether the agent follows a role, which locks the settings the role sets. */
export function followsRole(data: Pick<AgentNodeData, "roleId">): boolean {
  return Boolean(data.roleId);
}

/**
 * The change that sets an agent up from a role. The agent's own name is kept unless it is empty or still
 * the previous role's name, so renaming an agent "Backend Dev" survives a change of role.
 */
export function applyRole(
  data: Pick<AgentNodeData, "name" | "roleId">,
  role: Role,
  previous?: Pick<Role, "name"> | null,
): Partial<AgentNodeData> {
  const keepsName = data.name.trim() !== "" && data.name !== previous?.name;
  return {
    roleId: role.id,
    role: role.summary,
    systemPrompt: role.mandate,
    skills: [...role.skills],
    contextPaths: [...role.contextPaths],
    access: role.access,
    worktreeMode: role.worktreeMode,
    ...(keepsName ? {} : { name: role.name }),
  };
}

/** What the person typed in the new-role form. Lists are comma-separated text, as in the inspector. */
export type RoleDraft = {
  name: string;
  summary: string;
  mandate: string;
  skills: string;
  contextPaths: string;
  access: AccessLevel;
  worktreeMode: WorktreeMode;
};

export const EMPTY_DRAFT: RoleDraft = {
  name: "",
  summary: "",
  mandate: "",
  skills: "",
  contextPaths: "",
  access: "read-write",
  worktreeMode: "isolated",
};

function splitList(text: string): string[] {
  return text
    .split(",")
    .map((item) => item.trim())
    .filter(Boolean);
}

export function draftToRole(draft: RoleDraft): Role {
  return {
    id: roleIdFromName(draft.name),
    name: draft.name.trim(),
    summary: draft.summary.trim(),
    access: draft.access,
    worktreeMode: draft.worktreeMode,
    skills: splitList(draft.skills),
    contextPaths: splitList(draft.contextPaths),
    mandate: draft.mandate.trim(),
  };
}

/** What is wrong with a draft, before it is sent. The backend checks the same things and has the last word. */
export function draftProblems(draft: RoleDraft, existingIds: readonly string[]): string[] {
  const problems: string[] = [];
  const role = draftToRole(draft);
  if (!role.name) problems.push("Give the role a name.");
  else if (!role.id || !ROLE_ID_PATTERN.test(role.id)) problems.push("The name needs at least one letter or digit.");
  else if (existingIds.includes(role.id)) problems.push(`There is already a role "${role.id}". Choose another name.`);
  if (role.name.length > 80) problems.push("The name is up to 80 characters.");
  if (role.summary.length > 120) problems.push("The summary is up to 120 characters.");
  if (!role.mandate) problems.push("Write the mandate: what this agent is for.");
  for (const skill of role.skills) {
    if (!ROLE_ID_PATTERN.test(skill)) problems.push(`Skill "${skill}" must be letters, digits, "-" or "_".`);
  }
  for (const path of role.contextPaths) {
    if (path.startsWith("/") || path.split("/").includes("..")) problems.push(`Context path "${path}" must stay inside the repository.`);
  }
  return problems;
}
