import { describe, expect, it } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import { ActionModels, GeminiSignIn, SettingsView, actionAgentProblem } from "./SettingsView";
import { parsePreferences } from "../lib/preferences";
import type { ProviderAuth } from "../types/providers";

const status = (patch: Partial<ProviderAuth>): ProviderAuth => ({
  provider: "gemini",
  installed: true,
  loggedIn: true,
  detail: null,
  fields: [],
  path: "/usr/local/bin/agy",
  apiKeySaved: false,
  ...patch,
});

describe("SettingsView", () => {
  it("keeps Actions in its own section, not under an agent's tab", () => {
    const markup = renderToStaticMarkup(
      <SettingsView
        connections={{ github: null, providers: [], error: null, refresh: () => undefined }}
        preferences={parsePreferences(null)}
        onPreferencesChange={() => undefined}
      />,
    );
    expect(markup).toContain('aria-label="Settings sections"');
    for (const tab of ["Claude Code", "Codex", "Gemini", "OpenCode"]) expect(markup).toContain(`>${tab}</button>`);
    // The Agents section shows first; the action pickers are not part of it.
    expect(markup).not.toContain("reasoning effort");
  });
});

describe("ActionModels", () => {
  it("lets each action pick any agent, then that agent's model and efforts", () => {
    const preferences = parsePreferences(
      JSON.stringify({ actions: { createPr: { agent: "codex", model: "gpt-6", effort: "minimal" }, review: { agent: "gemini" } } }),
    );
    const markup = renderToStaticMarkup(<ActionModels preferences={preferences} onChange={() => undefined} />);
    expect(markup).toContain("in every repository and workspace");
    expect(markup).toContain('<option value="codex" selected="">Codex</option>');
    expect(markup).toContain('<option value="gemini" selected="">Gemini</option>');
    expect(markup).toContain('<option value="minimal" selected="">minimal</option>');
  });

  it("warns when the chosen agent cannot run", () => {
    expect(actionAgentProblem("gemini", [status({ loggedIn: false })])).toContain("not signed in");
    expect(actionAgentProblem("gemini", [status({ installed: false })])).toContain("not installed");
    expect(actionAgentProblem("gemini", [status({})])).toBeNull();
    expect(actionAgentProblem("gemini", null)).toBeNull();
  });
});

describe("GeminiSignIn", () => {
  it("offers both the CLI sign-in and an API key", () => {
    const markup = renderToStaticMarkup(<GeminiSignIn status={status({ loggedIn: false })} onCliSignIn={() => undefined} onChanged={() => undefined} />);
    expect(markup).toContain("Run agy to sign in");
    expect(markup).toContain('type="password"');
    expect(markup).toContain("Save key");
  });

  it("shows a saved key as in use, with a way to remove it, and never its value", () => {
    const markup = renderToStaticMarkup(<GeminiSignIn status={status({ apiKeySaved: true })} onCliSignIn={() => undefined} onChanged={() => undefined} />);
    expect(markup).toContain("Remove API key");
    expect(markup).not.toContain('type="password"');
  });
});
