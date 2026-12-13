import { describe, expect, it } from "vitest";
import { parseDeletePreview } from "../src/ui/deletePreview.js";

describe("parseDeletePreview", () => {
  it("reads the header, targets and notes of a file preview", () => {
    const text = [
      "Maomi delete preview (the agent checked it): 3 targets, 3 files, 81 KB",
      "- F:\\repo\\.maomi\\pages\\a\\changes.json  (file \u00B7 198 B)  \u2190 rm F:/repo/.maomi/pages/a/changes\u2026",
      "- F:\\repo\\.maomi\\pages\\a\\versions  (folder \u00B7 1 files \u00B7 40 KB)  \u2190 rmdir F:/repo/.maomi/pages/a/versions",
      "- F:\\repo\\gone.txt  (not found: nothing to delete here)  \u2190 rm",
      "- \u2026 and 4 more",
      "\u26A0 rm: rm $p (a $ or ` expansion (decided when it runs))",
    ].join("\n");
    expect(parseDeletePreview(text)).toEqual({
      checked: true,
      summary: "3 targets, 3 files, 81 KB",
      items: [
        { path: "F:\\repo\\.maomi\\pages\\a\\changes.json", what: "file \u00B7 198 B", by: "rm" },
        { path: "F:\\repo\\.maomi\\pages\\a\\versions", what: "folder \u00B7 1 files \u00B7 40 KB", by: "rmdir" },
        { path: "F:\\repo\\gone.txt", what: "not found: nothing to delete here", by: "rm" },
      ],
      notes: ["\u2026 and 4 more", "\u26A0 rm: rm $p (a $ or ` expansion (decided when it runs))"],
    });
  });

  it("reads a board delete and ignores other reasons", () => {
    const board = parseDeletePreview("Maomi delete preview: board delete, cannot be undone\n- card m-1 on p-2: Old card");
    expect(board).toMatchObject({ checked: false, summary: "board delete, cannot be undone" });
    expect(board?.items).toEqual([{ path: "card m-1 on p-2: Old card", what: "", by: "" }]);
    expect(parseDeletePreview("Outside the allowed folders")).toBeNull();
    expect(parseDeletePreview(undefined)).toBeNull();
  });
});
