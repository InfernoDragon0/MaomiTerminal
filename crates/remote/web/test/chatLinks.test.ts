import { describe, expect, it } from "vitest";
import { codePathHref, isImagePath, linkTarget } from "../src/ui/chatLinks.js";

describe("codePathHref", () => {
  it("links paths with a folder and an extension, with an optional line", () => {
    expect(codePathHref("extension/src/usage.ts")).toBe("extension/src/usage.ts");
    expect(codePathHref("shared/ui/src/SidebarApp.vue:122")).toBe("shared/ui/src/SidebarApp.vue#L122");
    expect(codePathHref("C:\\work\\a.vue")).toBe("C:\\work\\a.vue");
    expect(codePathHref("/etc/hosts.txt")).toBe("/etc/hosts.txt");
    expect(codePathHref(".maomi/mockups/pages/x/index.html")).toBe(".maomi/mockups/pages/x/index.html");
  });

  it("leaves other code alone", () => {
    for (const code of ["npm test", "usage.ts", "LimitWindow", "a.b", "src/", "../secret/a.ts", "x/y", "rm -rf a/b.c"])
      expect(codePathHref(code)).toBeNull();
  });
});

describe("linkTarget", () => {
  it("resolves relative links with line anchors against the session folder", () => {
    expect(linkTarget("src/a.ts#L42", "F:/repo")).toEqual({
      kind: "file",
      path: "F:/repo/src/a.ts",
      line: 42,
    });
    expect(linkTarget("./src/a.ts#L42-L51", "F:\\repo\\")).toEqual({
      kind: "file",
      path: "F:\\repo/src/a.ts",
      line: 42,
    });
    expect(linkTarget("docs/my%20file.md", "F:/repo")).toEqual({
      kind: "file",
      path: "F:/repo/docs/my file.md",
    });
    expect(linkTarget("src/", "F:/repo")).toEqual({ kind: "file", path: "F:/repo/src/" });
    expect(linkTarget("src/a.ts")).toBeNull(); // no folder to resolve against
  });

  it("keeps absolute and file: paths", () => {
    expect(linkTarget("C:/Users/me/AppData/Local/Temp/claude/x/paw.png")).toEqual({
      kind: "file",
      path: "C:/Users/me/AppData/Local/Temp/claude/x/paw.png",
    });
    expect(linkTarget("file:///C:/x/a.ts#L3")).toEqual({ kind: "file", path: "C:/x/a.ts", line: 3 });
    expect(linkTarget("/home/me/a.ts")).toEqual({ kind: "file", path: "/home/me/a.ts" });
  });

  it("opens web links, and leaves other schemes and network paths inert", () => {
    expect(linkTarget("https://example.com/x")).toEqual({ kind: "web", url: "https://example.com/x" });
    for (const bad of [
      "javascript:alert(1)",
      "vscode://x/y",
      "mailto:a@b.c",
      "\\\\server\\share\\a",
      "//server/a",
      "file://server/share/a",
      "",
    ]) {
      expect(linkTarget(bad, "F:/repo")).toBeNull();
    }
  });
});

describe("isImagePath", () => {
  it("previews pictures only", () => {
    expect(isImagePath(".maomi/browse/chat-permission.png")).toBe(true);
    expect(isImagePath("shots/a.JPEG#L3")).toBe(true);
    expect(isImagePath("docs/diagram.svg")).toBe(false);
    expect(isImagePath("src/app.ts")).toBe(false);
  });
});
