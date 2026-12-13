import { describe, expect, it } from "vitest";
import { splitLiveText, type LiveChunk } from "../src/ui/chatLiveText.js";

function chunksOf(parts: string[]): LiveChunk[] {
  let start = 0;
  return parts.map((text, i) => {
    const c = { key: i + 1, start, text };
    start += text.length;
    return c;
  });
}

describe("splitLiveText", () => {
  it("keeps a reply without a newline as fading chunks", () => {
    const r = splitLiveText("Hello there", chunksOf(["Hello", " there"]));
    expect(r.done).toBe("");
    expect(r.tail.map((c) => c.text)).toEqual(["Hello", " there"]);
  });

  it("moves finished lines to Markdown and keeps the current line's chunks", () => {
    const parts = ["**Hi**", "\nNext", " line"];
    const r = splitLiveText(parts.join(""), chunksOf(parts));
    expect(r.done).toBe("**Hi**\n");
    expect(r.tail.map((c) => c.text)).toEqual(["Next", " line"]);
  });

  it("cuts a chunk that spans the newline, keeping its key", () => {
    const parts = ["one\ntw", "o"];
    const r = splitLiveText(parts.join(""), chunksOf(parts));
    expect(r.done).toBe("one\n");
    expect(r.tail).toEqual([
      { key: 1, start: 4, text: "tw" },
      { key: 2, start: 6, text: "o" },
    ]);
  });

  it("has no tail right after a newline", () => {
    const parts = ["line\n"];
    expect(splitLiveText("line\n", chunksOf(parts))).toEqual({ done: "line\n", tail: [] });
  });
});
