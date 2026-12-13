import type { ChatCommand, ChatEditorContext } from "@maomi/core";
import { describe, expect, it } from "vitest";
import { repoRelative } from "../src/ui/chatLinks.js";
import {
  applySuggestion,
  contextKey,
  contextLabel,
  contextText,
  filterCommands,
  mentionOf,
  suggestTrigger,
} from "../src/ui/composerSuggest.js";

const CMDS: ChatCommand[] = ["clear", "compact", "review", "usage", "security-review"].map((name) => ({
  name,
  description: "",
  argumentHint: "",
}));

describe("suggestTrigger", () => {
  it("lists commands only for the first word and files after an @", () => {
    expect(suggestTrigger("/com", 4)).toEqual({ kind: "command", query: "com", start: 0 });
    expect(suggestTrigger("/compact now", 12)).toBeNull();
    expect(suggestTrigger("fix /com", 8)).toBeNull();
    expect(suggestTrigger("look at @src/us", 15)).toEqual({ kind: "file", query: "src/us", start: 8 });
    expect(suggestTrigger("@", 1)).toEqual({ kind: "file", query: "", start: 0 });
    expect(suggestTrigger("mail me@home", 12)).toBeNull();
    expect(suggestTrigger("look at @src/us then", 20)).toBeNull();
  });
});

describe("filterCommands / applySuggestion", () => {
  it("puts name prefixes first, then names that contain the query", () => {
    expect(filterCommands(CMDS, "re").map((c) => c.name)).toEqual(["review", "security-review"]);
    expect(filterCommands(CMDS, "").length).toBe(5);
  });

  it("replaces the typed trigger and leaves the caret after a space", () => {
    const t = suggestTrigger("see @us and more", 7)!;
    expect(applySuggestion("see @us and more", 7, t, mentionOf("extension/src/usage.ts"))).toEqual({
      text: "see @extension/src/usage.ts and more",
      caret: 28,
    });
    const c = suggestTrigger("/comp", 5)!;
    expect(applySuggestion("/comp", 5, c, "/compact")).toEqual({ text: "/compact ", caret: 9 });
    expect(mentionOf("My Docs/a.md")).toBe('@"My Docs/a.md"');
  });
});

describe("editor context", () => {
  const sel: ChatEditorContext = {
    path: "src/usage.ts",
    startLine: 12,
    endLine: 14,
    text: "a\nb",
    truncated: false,
  };
  it("labels and sends a selection, or the open file", () => {
    expect(contextLabel(sel)).toBe("selection · usage.ts L12–14");
    expect(contextText(sel)).toBe("Selected in @src/usage.ts (lines 12–14):\n```\na\nb\n```");
    const open = { ...sel, startLine: 3, endLine: 3, text: "" };
    expect(contextLabel(open)).toBe("usage.ts");
    expect(contextText(open)).toBe("(Open in the editor: @src/usage.ts)");
    expect(contextText({ ...sel, text: "x ``` y", truncated: true })).toContain(
      "````\nx ``` y\n````\n(selection cut)",
    );
    expect(contextKey(sel)).not.toBe(contextKey({ ...sel, endLine: 15 }));
    expect(contextKey(null)).toBe("");
  });
});

describe("repoRelative", () => {
  it("makes paths repo-relative and refuses ones outside the repo", () => {
    expect(repoRelative("F:\\work\\app\\src\\a.ts", "F:\\work\\app", "F:/work/app")).toBe("src/a.ts");
    expect(repoRelative("src/a.ts", "F:/work/app/pkg", "f:/work/app")).toBe("pkg/src/a.ts");
    expect(repoRelative("/etc/hosts", "/home/me/app", "/home/me/app")).toBeNull();
    expect(repoRelative("../x.ts", "/home/me/app", "/home/me/app")).toBeNull();
  });
});
