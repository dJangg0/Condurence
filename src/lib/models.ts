import { PROVIDER_LABELS, type AgentProvider, type ModelOption } from "../types/orchestration";

/**
 * A warning for a model name the provider's own list does not contain, or null when there is nothing to say.
 * Claude's list is curated and cannot say which names Claude Code accepts, so Claude gets no warning. A list
 * that is empty cannot say anything either.
 */
export function unlistedModelNote(provider: AgentProvider, value: string, models: ModelOption[] | null): string | null {
  if (!value || !models || models.length === 0 || provider === "claude") return null;
  if (models.some((model) => model.id === value)) return null;
  return `Not in the models ${PROVIDER_LABELS[provider]} lists. If its CLI does not accept this name, the run fails when it starts.`;
}
