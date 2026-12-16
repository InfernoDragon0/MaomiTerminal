import { describe, expect, it } from "vitest";
import { keyboardOpen } from "../src/remote/viewport.js";

describe("keyboardOpen", () => {
  it("is true when the visible part is much shorter than the layout", () => {
    expect(keyboardOpen(800, 420, 1)).toBe(true);
  });
  it("ignores browser bars moving", () => {
    expect(keyboardOpen(800, 720, 1)).toBe(false);
  });
  it("ignores a pinch zoom", () => {
    expect(keyboardOpen(800, 400, 2)).toBe(false);
  });
});
