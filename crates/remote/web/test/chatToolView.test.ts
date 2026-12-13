import { describe, expect, it } from "vitest";
import { toolInputView } from "../src/ui/chatToolView.js";

const j = (v: unknown) => JSON.stringify(v);

describe("toolInputView", () => {
  it("shows a shell call's command", () => {
    expect(toolInputView("Bash", j({ command: "npm test", description: "Run tests" }))).toEqual({
      kind: "code",
      text: "npm test",
    });
  });

  it("shows an edit as removed and added lines", () => {
    expect(toolInputView("Edit", j({ file_path: "a.ts", old_string: "x\ny", new_string: "z" }))).toEqual({
      kind: "diff",
      path: "a.ts",
      hunks: [
        [
          { sign: "-", text: "x" },
          { sign: "-", text: "y" },
          { sign: "+", text: "z" },
        ],
      ],
    });
  });

  it("shows a write as added lines and a multi-edit as one hunk per edit", () => {
    expect(toolInputView("Write", j({ file_path: "b.ts", content: "a\nb" }))).toMatchObject({
      kind: "diff",
      hunks: [[{ sign: "+", text: "a" }, { sign: "+", text: "b" }]],
    });
    const multi = toolInputView("MultiEdit", j({ file_path: "c.ts", edits: [{ old_string: "1", new_string: "2" }, {}] }));
    expect(multi.kind === "diff" && multi.hunks.length).toBe(2);
  });

  it("lists a read's fields and keeps unknown tools and bad input as JSON", () => {
    expect(toolInputView("Read", j({ file_path: "d.ts", offset: 10 }))).toEqual({
      kind: "fields",
      rows: [
        { label: "file path", value: "d.ts" },
        { label: "offset", value: "10" },
      ],
    });
    expect(toolInputView("mcp__x__y", j({ a: 1 }))).toEqual({ kind: "json", text: '{\n  "a": 1\n}' });
    expect(toolInputView("Bash", "{not json")).toEqual({ kind: "json", text: "{not json" });
  });
});
