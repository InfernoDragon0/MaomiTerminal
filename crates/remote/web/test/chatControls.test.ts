import type { ChatModelInfo } from "@maomi/core";
import { describe, expect, it } from "vitest";
import {
  cacheChangeWarning,
  currentModel,
  modelTone,
  modelUse,
  pickerLabel,
  sessionBar,
  whenText,
  mcpServerLine,
} from "../src/ui/chatControls.js";
import { applyChatEvent, emptyChatState } from "../src/ui/chatSession.js";
import type { UsageRow } from "../src/ui/chatUsage.js";

const NOW = new Date(2026, 10, 26, 10, 0).getTime();
const MODELS: ChatModelInfo[] = [
  {
    value: "default",
    resolvedModel: "claude-opus-5-5",
    displayName: "Default (Opus 5.5)",
    description: "",
    efforts: ["high"],
  },
  {
    value: "fable",
    resolvedModel: "claude-fable-5-2",
    displayName: "Fable 5.2",
    description: "",
    efforts: ["low", "max"],
  },
];

describe("sessionBar", () => {
  it("tints by state: working blue, needs you amber, done green, logged out red", () => {
    expect(sessionBar("working", false, null)).toEqual({ tone: "now", label: "Working" });
    expect(sessionBar("working", true, null)).toEqual({ tone: "warn", label: "Needs you" });
    expect(sessionBar("idle", false, NOW).tone).toBe("ok");
    expect(sessionBar("idle", false, NOW).label).toMatch(/^Done /);
    expect(sessionBar("none", false, null)).toEqual({ tone: "ok", label: "Ready" });
    expect(sessionBar("logged-out", true, null)).toEqual({ tone: "err", label: "Logged out" });
  });
});

describe("model picker helpers", () => {
  it("names the current model by alias or resolved id, with the effort", () => {
    expect(currentModel(MODELS, "claude-fable-5-2")?.value).toBe("fable");
    expect(pickerLabel(MODELS, "fable", "max")).toBe("Fable 5.2 · max");
    expect(pickerLabel(null, "claude-sonnet-5-5", null)).toBe("Sonnet 5.5");
    expect(modelTone(MODELS[0]!)).toBe("opus");
  });

  it("names the default model by what it resolves to, with the picked or saved effort", () => {
    const list: ChatModelInfo[] = [
      {
        value: "default",
        resolvedModel: "claude-fable-5-2",
        displayName: "Default (recommended)",
        description: "",
        efforts: ["high"],
      },
      { value: "opus", resolvedModel: "claude-opus-5-5", displayName: "Opus 5.5", description: "", efforts: [] },
      { value: "claude-fable-5-2", resolvedModel: "claude-fable-5-2", displayName: "Fable 5.2", description: "", efforts: [] },
    ];
    expect(pickerLabel(list, "default", "max", "high")).toBe("Default model (Fable 5.2) · max");
    expect(pickerLabel(list, "", null, "high")).toBe("Default model (Fable 5.2) · high");
    expect(pickerLabel(list, "default", null)).toBe("Default model (Fable 5.2)");
    expect(pickerLabel(list, "default", null, null)).toBe("Default model (Fable 5.2)");
    // The resolved id has no row of its own: its name is formatted from the id.
    expect(pickerLabel([list[0]!, list[1]!], "default", null)).toBe("Default model (Fable 5.2)");
    // Unknown: no list, or a default row that does not say what it resolves to.
    expect(pickerLabel(null, "", "high")).toBe("Default model · high");
    expect(pickerLabel(null, "", null)).toBe("Default model");
    expect(pickerLabel([{ ...list[0]!, resolvedModel: undefined }], "default", null, "low")).toBe(
      "Default model · low",
    );
    // Other models keep their labels and ignore the saved effort.
    expect(pickerLabel(list, "opus", null, "high")).toBe("Opus 5.5");
    expect(pickerLabel(list, "opus", "low", "high")).toBe("Opus 5.5 · low");
    // The name part of the label never holds the separator.
    const odd = [{ ...list[1]!, displayName: "Odd · Name" }];
    expect(pickerLabel(odd, "opus", "low").split(" · ")).toEqual(["Odd Name", "low"]);
  });

  it("finds a model's weekly window (Fable)", () => {
    const rows = [{ id: "model:Fable", short: "Fable", percent: 88, level: "err" }] as UsageRow[];
    expect(modelUse(rows, MODELS[1]!)?.percent).toBe(88);
    expect(modelUse(rows, MODELS[0]!)).toBeUndefined();
  });
});

describe("applyChatEvent config", () => {
  it("takes the mode from init and each confirmed change", () => {
    const s = emptyChatState();
    s.chatId = "c-test0001";
    let seq = 0;
    const push = (event: Parameters<typeof applyChatEvent>[1]["event"]) =>
      applyChatEvent(s, { type: "chatEvent", chatId: "c-test0001", seq: ++seq, event }, NOW);
    push({
      kind: "init",
      sessionId: "s",
      model: "claude-opus-5-5",
      cwd: "/w",
      permissionMode: "plan",
      claudeVersion: "",
      authSource: "none",
    });
    expect(s.mode).toBe("plan");
    push({ kind: "config", model: "fable", effort: "max" });
    expect([s.model, s.effort, s.mode]).toEqual(["fable", "max", "plan"]);
    push({
      kind: "init",
      sessionId: "s",
      model: "m",
      cwd: "/w",
      permissionMode: "bypassPermissions",
      claudeVersion: "",
      authSource: "none",
    });
    expect(s.mode).toBe("plan");
  });
});

describe("cacheChangeWarning", () => {
  const cached = { model: "claude-opus-5-5", effort: "medium" as const };

  it("warns with the context size and offers the way back when the model or effort changed", () => {
    const w = cacheChangeWarning(cached, { model: "fable", effort: "high" }, MODELS, 500_000, true);
    expect(w?.text).toBe(
      "500k context will be re-sent at full price: Fable 5.2 · high instead of Default (Opus 5.5) · medium.",
    );
    expect(w?.back).toEqual({ model: "claude-opus-5-5", effort: "medium" });
    expect(
      cacheChangeWarning(cached, { model: "claude-opus-5-5", effort: "max" }, MODELS, 1000, true)?.back,
    ).toEqual({
      effort: "medium",
    });
  });

  it("stays quiet when nothing changed, the alias names the same model, or there is no warm cache", () => {
    expect(cacheChangeWarning(cached, { ...cached }, MODELS, 500_000, true)).toBeNull();
    expect(
      cacheChangeWarning(cached, { model: "default", effort: "medium" }, MODELS, 500_000, true),
    ).toBeNull();
    expect(
      cacheChangeWarning(cached, { model: "fable", effort: "medium" }, MODELS, 500_000, false),
    ).toBeNull();
    expect(cacheChangeWarning(cached, { model: "fable", effort: "medium" }, MODELS, 0, true)).toBeNull();
    expect(cacheChangeWarning(null, { model: "fable", effort: null }, MODELS, 500_000, true)).toBeNull();
  });
});

describe("mcpServerLine", () => {
  it("joins status, tool count and scope", () => {
    expect(mcpServerLine({ name: "maomi-board", status: "connected", tools: 14, scope: "user" })).toBe(
      "connected · 14 tools · user",
    );
    expect(mcpServerLine({ name: "figma", status: "needs-auth" })).toBe("needs sign-in");
    expect(mcpServerLine({ name: "x", status: "disabled", scope: "plugin" })).toBe("off · plugin");
  });
});
