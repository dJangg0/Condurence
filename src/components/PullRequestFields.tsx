import { pullRequestTitleError, type PullRequestFieldValues } from "../lib/pullRequest";

const FIELD =
  "w-full rounded-md border border-zinc-700 bg-zinc-950 px-2.5 py-1.5 text-xs text-zinc-100 outline-none placeholder:text-zinc-600 focus:border-indigo-500 disabled:opacity-60";

/**
 * The title, description and additional context of a PR, as the Create PR form edits them. The title and
 * description are what GitHub shows. The context is added to the end of the description when the PR opens.
 */
export function PullRequestFields({
  values,
  onChange,
  disabled = false,
}: {
  values: PullRequestFieldValues;
  onChange: (next: PullRequestFieldValues) => void;
  disabled?: boolean;
}) {
  const titleError = pullRequestTitleError(values.title);
  return (
    <div className="space-y-2">
      <label className="block text-[11px] text-zinc-400">
        Title
        <input
          aria-label="PR title"
          value={values.title}
          onChange={(event) => onChange({ ...values, title: event.target.value })}
          disabled={disabled}
          aria-invalid={titleError !== null}
          spellCheck={false}
          className={`${FIELD} mt-0.5 ${titleError ? "border-red-500/60" : ""}`}
        />
        {titleError ? <span className="mt-0.5 block text-[10px] text-red-300">{titleError}</span> : null}
      </label>
      <label className="block text-[11px] text-zinc-400">
        Description
        <textarea
          aria-label="PR description"
          value={values.description}
          onChange={(event) => onChange({ ...values, description: event.target.value })}
          disabled={disabled}
          rows={4}
          className={`${FIELD} mt-0.5 resize-y font-mono`}
        />
      </label>
      <label className="block text-[11px] text-zinc-400">
        Additional context <span className="text-zinc-600">(optional, added to the end of the description)</span>
        <textarea
          aria-label="Additional context"
          value={values.context}
          onChange={(event) => onChange({ ...values, context: event.target.value })}
          disabled={disabled}
          rows={2}
          placeholder="Anything reviewers should know about this change"
          className={`${FIELD} mt-0.5 resize-y`}
        />
      </label>
    </div>
  );
}
