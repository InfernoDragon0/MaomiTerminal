import type { ChatEvent, ChatEventMessage, ChatPrompt } from "@maomi/core";
import { describe, expect, it } from "vitest";
import {
  applyChatEvent,
  emptyChatState,
  settlePrompts,
  toolPhrase,
  unshownReplies,
  type ChatSessionState,
} from "../src/ui/chatSession.js";

function chat(): ChatSessionState {
  const s = emptyChatState();
  s.chatId = "c-test0001";
  return s;
}
let seq = 0;
function push(s: ChatSessionState, event: ChatEvent, chatId = "c-test0001", at = 1000): void {
  const msg: ChatEventMessage = { type: "chatEvent", chatId, seq: ++seq, event };
  applyChatEvent(s, msg, at);
}

describe("applyChatEvent", () => {
  it("streams a reply, tracks running tools for the progress line, and clears on the full message", () => {
    const s = chat();
    push(s, { kind: "state", state: "working" });
    expect(s.activity).toBe("Thinking…");
    push(s, { kind: "textDelta", messageId: "m1", index: 0, text: "Hel" });
    push(s, { kind: "textDelta", messageId: "m1", index: 0, text: "lo" });
    expect(s.streaming).toEqual({ messageId: "m1", text: "Hello" });
    expect(s.activity).toBe("Writing…");
    push(s, {
      kind: "assistant",
      messageId: "m1",
      model: "claude-opus-5-5",
      blocks: [
        { type: "text", text: "Hello" },
        {
          type: "toolUse",
          id: "t1",
          name: "Read",
          input: '{"file_path":"F:/x/extension/src/usage.ts"}',
          truncated: false,
        },
      ],
    });
    expect(s.streaming).toBeNull();
    expect(s.activity).toBe("Reading usage.ts…");
    push(s, {
      kind: "toolResult",
      toolUseId: "t1",
      isError: false,
      text: "",
      truncated: false,
      images: [{ mediaType: "image/png", data: "QUJD" }],
    });
    expect(s.running).toEqual({});
    expect(s.images.t1).toHaveLength(1);
    expect(s.activity).toBe("Thinking…");
  });

  it("ignores subagent text for the main stream and pushes of other chats or old seq", () => {
    const s = chat();
    push(s, { kind: "state", state: "working" });
    push(s, { kind: "textDelta", messageId: "x", index: 0, text: "sub", parentToolUseId: "a1" });
    expect(s.streaming).toBeNull();
    push(s, { kind: "state", state: "error", message: "nope" }, "c-other0001");
    expect(s.state).toBe("working");
    const stale: ChatEventMessage = {
      type: "chatEvent",
      chatId: "c-test0001",
      seq: 1,
      event: { kind: "state", state: "closed" },
    };
    applyChatEvent(s, stale, 0);
    expect(s.state).toBe("working");
  });

  it("records the turn end with tokens, cost and the cache lifetime, and keeps the TTL when a turn wrote none", () => {
    const s = chat();
    const end = (cacheTtlMs?: number): ChatEvent => ({
      kind: "turnEnd",
      ok: true,
      subtype: "success",
      durationMs: 4000,
      costUsd: 0.5,
      models: [
        {
          model: "m",
          inputTokens: 1,
          outputTokens: 2,
          cacheReadTokens: 3,
          cacheWriteTokens: 4,
          costUsd: 0.5,
        },
      ],
      errors: [],
      ...(cacheTtlMs ? { cacheTtlMs } : {}),
    });
    push(s, end(3_600_000), "c-test0001", 5000);
    expect(s.lastTurn).toMatchObject({ at: 5000, tokens: 10, durationMs: 4000 });
    expect(s.cacheTtlMs).toBe(3_600_000);
    push(s, end(), "c-test0001", 9000);
    expect(s.cacheTtlMs).toBe(3_600_000);
    expect(s.lastTurn?.at).toBe(9000);
  });

  it("ends work on a stop state and keeps the reason", () => {
    const s = chat();
    push(s, { kind: "state", state: "working" });
    push(s, {
      kind: "assistant",
      messageId: "m",
      model: "",
      blocks: [{ type: "toolUse", id: "t", name: "Bash", input: "{}", truncated: false }],
    });
    push(s, { kind: "state", state: "logged-out", message: "Run /login" });
    expect(s.running).toEqual({});
    expect(s.activity).toBe("");
    expect(s.message).toBe("Run /login");
  });
});

describe("chat prompts", () => {
  it("lists prompts once, drops answered ones, shows 'Waiting for you' and clears them when work stops", () => {
    const s = chat();
    push(s, { kind: "state", state: "working" });
    const prompt = {
      id: "p-abcdef",
      kind: "tool" as const,
      toolName: "Edit",
      input: "{}",
      canAllowSession: false,
    };
    push(s, { kind: "prompt", prompt });
    push(s, { kind: "prompt", prompt });
    expect(s.prompts).toHaveLength(1);
    expect(s.activity).toBe("Waiting for you…");
    push(s, { kind: "promptDone", id: "p-abcdef", outcome: "allowed" });
    expect(s.prompts).toHaveLength(0);
    push(s, { kind: "prompt", prompt: { ...prompt, id: "p-second" } });
    push(s, { kind: "state", state: "idle" });
    expect(s.prompts).toHaveLength(0);
  });
});

describe("replies until the transcript has them", () => {
  it("keeps finished main-thread text and drops what the transcript shows", () => {
    const s = chat();
    push(s, {
      kind: "assistant",
      messageId: "m1",
      model: "",
      blocks: [{ type: "text", text: "First  answer" }],
    });
    push(s, {
      kind: "assistant",
      messageId: "m2",
      model: "",
      blocks: [{ type: "text", text: "Second" }],
      parentToolUseId: "a",
    });
    push(s, {
      kind: "assistant",
      messageId: "m3",
      model: "",
      blocks: [{ type: "text", text: "Third answer" }],
    });
    expect(s.replies.map((r) => r.messageId)).toEqual(["m1", "m3"]);
    expect(unshownReplies(s.replies, ["First answer"]).map((r) => r.messageId)).toEqual(["m3"]);
    // A cut transcript preview still counts.
    expect(unshownReplies([{ messageId: "x", text: "A long reply that goes on" }], ["A long reply"])).toEqual(
      [],
    );
  });
});

describe("toolPhrase", () => {
  it("names what a tool does", () => {
    expect(toolPhrase("Edit", '{"file_path":"a/b/c.vue"}')).toBe("Editing c.vue…");
    expect(toolPhrase("Bash", '{"command":"npm test","description":"Run the tests"}')).toBe("Run the tests…");
    expect(toolPhrase("Bash", '{"command":"npm test"}')).toBe("Running npm test…");
    expect(toolPhrase("Grep", "{}")).toBe("Searching the code…");
    expect(toolPhrase("mcp__maomi-board__board", "{")).toBe("Using maomi-board board…");
    expect(toolPhrase("Read", "not json")).toBe("Reading…");
  });
});

