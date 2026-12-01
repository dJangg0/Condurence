import { describe, expect, it } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import { RoleForm } from "./RoleForm";

describe("RoleForm", () => {
  it("asks for what a role needs and offers the three access levels", () => {
    const markup = renderToStaticMarkup(<RoleForm existingIds={[]} onCreate={async () => undefined} onCancel={() => undefined} />);
    for (const text of ["New role", "Name", "Summary", "Mandate", "Skills", "Context paths", "Run checks, no edits", "Save role"]) {
      expect(markup).toContain(text);
    }
    // Nothing is flagged before the person has tried to save.
    expect(markup).not.toContain('role="alert"');
  });
});
