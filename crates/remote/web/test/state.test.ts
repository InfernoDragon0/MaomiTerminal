import { describe, expect, it } from "vitest";
import { createUiClient, pageTheme, type HostToUi, type UiEndpoint } from "@maomi/core";
import { buildHostInfo, buildSnapshot } from "../src/remote/snapshot.js";
import { createMaomiState } from "../src/ui/state.js";

function endpoint(): { ep: UiEndpoint; push: (m: HostToUi) => void } {
  const handlers = new Set<(m: HostToUi) => void>();
  return {
    ep: { post: () => {}, subscribe: (h) => (handlers.add(h), () => handlers.delete(h)) },
    push: (m) => handlers.forEach((h) => h(m)),
  };
}

const PANEL = { id: "p1", chatId: "c-aaaaaaaaaaaa", cwd: "F:\\x", status: "idle" as const };
const INIT: HostToUi = {
  type: "init",
  protocolVersion: 1,
  host: { kind: "remote", version: "0.5.4", capabilities: [] },
  theme: { skin: "mochi", mode: "dark" },
  remote: { device: { id: "d1", name: "Phone" }, panels: [PANEL] },
};

describe("snapshot from init.remote", () => {
  it("builds the minimal snapshot and host info", () => {
    expect(buildSnapshot(INIT.type === "init" ? INIT.remote : (undefined as never))).toEqual({
      limits: { claude: null },
      settings: { chatIdleCloseMin: 0 },
    });
    expect(buildHostInfo({ kind: "remote", version: "1", capabilities: ["a"] })).toEqual({
      kind: "remote",
      version: "1",
      capabilities: ["a"],
      platform: "remote",
    });
  });

  it("fills the state from init and keeps it live", () => {
    const { ep, push } = endpoint();
    const { state } = createMaomiState(createUiClient(ep), { applyThemeToDocument: false });
    expect(state.initialised).toBe(false);
    push(INIT);
    expect(state.initialised).toBe(true);
    expect(state.snapshot?.settings.chatIdleCloseMin).toBe(0);
    expect(state.device).toEqual({ id: "d1", name: "Phone" });
    expect(state.panels).toEqual([PANEL]);
    expect(state.theme).toEqual({ skin: "mochi", mode: "dark" });
    expect(state.online).toBe(true);
    expect(state.epoch).toBe(1);

    push({ type: "remotePanels", panels: [{ ...PANEL, status: "waiting" }] });
    expect(state.panels[0]?.status).toBe("waiting");
    push({ type: "theme", theme: { skin: "luxcat", mode: "dark" } });
    expect(state.theme.skin).toBe("luxcat");
  });

  it("goes offline on link loss and counts each new init as a new epoch", () => {
    const { ep, push } = endpoint();
    const { state } = createMaomiState(createUiClient(ep), { applyThemeToDocument: false });
    push(INIT);
    push({ type: "link", state: "closed" });
    expect(state.online).toBe(false);
    push({ type: "link", state: "open" });
    expect(state.online).toBe(false); // true only with init
    push(INIT);
    expect(state.online).toBe(true);
    expect(state.epoch).toBe(2);
  });

  it("maps a skin the page has no CSS for to aurora", () => {
    expect(pageTheme({ skin: "vscode", mode: "light" })).toEqual({ skin: "aurora", mode: "light" });
    expect(pageTheme({ skin: "neon", mode: "weird" })).toEqual({ skin: "aurora", mode: "dark" });
    expect(pageTheme(null)).toEqual({ skin: "aurora", mode: "dark" });
    expect(pageTheme({ skin: "luxcat", mode: "dark" }).skin).toBe("luxcat");
    const { ep, push } = endpoint();
    const { state } = createMaomiState(createUiClient(ep), { applyThemeToDocument: false });
    push({ ...(INIT as object), theme: { skin: "vscode", mode: "dark" } } as unknown as HostToUi);
    expect(state.theme.skin).toBe("aurora");
  });
});
