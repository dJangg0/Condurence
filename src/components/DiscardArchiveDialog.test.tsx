import { describe, expect, it } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import { DiscardArchiveDialog } from "./DiscardArchiveDialog";

const render = (files: string[], unpushed = 0) =>
  renderToStaticMarkup(
    <DiscardArchiveDialog
      label="ahri"
      files={files}
      unpushed={unpushed}
      remote="origin"
      onConfirm={async () => undefined}
      onClose={() => undefined}
    />,
  );

describe("DiscardArchiveDialog", () => {
  it("names every uncommitted file and says the discard is the user's choice", () => {
    const markup = render(["src/a.ts", "src/b.ts"]);
    expect(markup).toContain('role="alertdialog"');
    expect(markup).toContain("src/a.ts");
    expect(markup).toContain("src/b.ts");
    expect(markup).toContain("2 uncommitted files will be discarded");
    expect(markup).toContain("Discard 2 files and archive");
  });

  it("uses the singular for one file, and counts files beyond the list", () => {
    expect(render(["a.ts"])).toContain("Discard 1 file and archive");
    const many = Array.from({ length: 10 }, (_, index) => `f${index}.ts`);
    expect(render(many)).toContain("and 2 more");
  });

  it("warns about commits that are not on the remote, and that they stay on the branch", () => {
    expect(render(["a.ts"], 1)).toContain("1 commit is not on origin. It stays on the branch.");
    expect(render(["a.ts"], 0)).not.toContain("not on origin");
  });
});
