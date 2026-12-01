import { describe, expect, it } from "vitest";
import { validateHostActionCall } from "../src/protocol.js";
import {
  ChatError,
  ChatHost,
  chatEnv,
  chatPromptOf,
  chatPromptResult,
  mapMcpServers,
  type ChatSdk,
  type ChatSdkQuery,
} from "../src/chatHost.js";
import {
  CHAT_LIMITS,
  parseChatInput,
  parseChatPromptAnswer,
  parseChatStartRequest,
  type ChatEventMessage,
} from "../src/chatTypes.js";
import { mapSdkMessage, newSdkMapContext } from "../src/sdkMap.js";

const CWD = "/work/project";

/** A fake SDK query: the test pushes SDK messages; it records the user messages and options it got. */
class FakeQuery implements ChatSdkQuery {
  readonly inputs: unknown[] = [];
  interrupted = 0;
  closed = false;
  private queue: unknown[] = [];
  private waiter: ((r: IteratorResult<unknown>) => void) | undefined;
  private failure: Error | undefined;

  constructor(
    prompt: AsyncIterable<unknown>,
    readonly options: Record<string, unknown>,
  ) {
    void (async () => {
      for await (const m of prompt) this.inputs.push(m);
    })();
  }

  emit(message: unknown): void {
    if (this.waiter) {
      const w = this.waiter;
      this.waiter = undefined;
      w({ value: message, done: false });
    } else this.queue.push(message);
  }

  fail(error: Error): void {
    this.failure = error;
    this.waiter?.({ value: undefined, done: true });
  }

  end(): void {
    this.closed = true;
    const w = this.waiter;
    this.waiter = undefined;
    w?.({ value: undefined, done: true });
  }

  async interrupt(): Promise<void> {
    this.interrupted += 1;
  }

  close(): void {
    this.end();
  }

  [Symbol.asyncIterator](): AsyncIterator<unknown> {
    return {
      next: () => {
        if (this.queue.length > 0) return Promise.resolve({ value: this.queue.shift(), done: false });
        if (this.failure) return Promise.reject(this.failure);
        if (this.closed) return Promise.resolve({ value: undefined, done: true });
        return new Promise((resolve, reject) => {
          this.waiter = (r) => (this.failure ? reject(this.failure) : resolve(r));
        });
      },
    };
  }
}

function setup(overrides: { claudePath?: string | undefined; allow?: boolean; loadFails?: boolean } = {}) {
  const posts: ChatEventMessage[] = [];
  const queries: FakeQuery[] = [];
  const sdk: ChatSdk = {
    query: ({ prompt, options }) => {
      const q = new FakeQuery(prompt, options);
      queries.push(q);
      return q;
    },
  };
  let id = 0;
  const host = new ChatHost({
    loadSdk: async () => {
      if (overrides.loadFails) throw new Error("Cannot find module");
      return sdk;
    },
    claudePath: async () => ("claudePath" in overrides ? overrides.claudePath : "/bin/claude"),
    post: (m) => posts.push(m),
    allowCwd: () => overrides.allow ?? true,
    env: () => ({ PATH: "/bin", CLAUDECODE: "1", CLAUDE_CODE_SESSION_ID: "x", CLAUDE_CONFIG_DIR: "/cfg" }),
    newId: () => `c-test${String(++id).padStart(4, "0")}`,
  });
  return { host, posts, queries };
}

const tick = () => new Promise((r) => setTimeout(r, 0));
const kinds = (posts: ChatEventMessage[]) =>
  posts.map((p) => (p.event.kind === "state" ? `state:${p.event.state}` : p.event.kind));

describe("ChatHost", () => {
  it("starts with the user's claude, Claude Code's prompt and settings, and a clean env", async () => {
    const { host, queries, posts } = setup();
    const { chatId } = await host.start({ cwd: CWD, model: "opus", effort: "high", mode: "plan" });
    expect(chatId).toBe("c-test0001");
    const o = queries[0]!.options;
    expect(o.pathToClaudeCodeExecutable).toBe("/bin/claude");
    expect(o.cwd).toBe(CWD);
    expect(o.model).toBe("opus");
    expect(o.effort).toBe("high");
    expect(o.permissionMode).toBe("plan");
    expect(o.includePartialMessages).toBe(true);
    expect(o.settingSources).toEqual(["user", "project", "local"]);
    expect(o.systemPrompt).toEqual({ type: "preset", preset: "claude_code" });
    expect(o.env).toEqual({ PATH: "/bin", CLAUDE_CONFIG_DIR: "/cfg" });
    expect(kinds(posts)).toEqual(["state:idle"]);
  });

  it("refuses folders the host does not allow, a missing CLI and a missing SDK", async () => {
    await expect(setup({ allow: false }).host.start({ cwd: CWD })).rejects.toMatchObject({
      code: "not-allowed",
    });
    await expect(setup({ claudePath: undefined }).host.start({ cwd: CWD })).rejects.toMatchObject({
      code: "no-cli",
    });
    await expect(setup({ loadFails: true }).host.start({ cwd: CWD })).rejects.toBeInstanceOf(ChatError);
  });

  it("caps running chats", async () => {
    const { host } = setup();
    for (let i = 0; i < CHAT_LIMITS.maxSessions; i++) await host.start({ cwd: CWD });
    await expect(host.start({ cwd: CWD })).rejects.toMatchObject({ code: "too-many" });
  });

  it("sends text and images as one user message and streams the turn", async () => {
    const { host, queries, posts } = setup();
    const { chatId } = await host.start({ cwd: CWD });
    await host.send(chatId, { text: "hi", images: [{ mediaType: "image/png", data: "AAAA" }] });
    await tick();
    const q = queries[0]!;
    expect(q.inputs).toHaveLength(1);
    expect(q.inputs[0]).toMatchObject({
      type: "user",
      message: {
        role: "user",
        content: [
          { type: "image", source: { type: "base64", media_type: "image/png", data: "AAAA" } },
          { type: "text", text: "hi" },
        ],
      },
    });
    q.emit({
      type: "system",
      subtype: "init",
      session_id: "s1",
      model: "claude-opus-5-5",
      cwd: CWD,
      apiKeySource: "none",
    });
    q.emit({
      type: "stream_event",
      session_id: "s1",
      parent_tool_use_id: null,
      event: { type: "message_start", message: { id: "m1" } },
    });
    q.emit({
      type: "stream_event",
      session_id: "s1",
      parent_tool_use_id: null,
      event: { type: "content_block_delta", index: 0, delta: { type: "text_delta", text: "Hel" } },
    });
    q.emit({
      type: "assistant",
      session_id: "s1",
      parent_tool_use_id: null,
      message: { id: "m1", model: "claude-opus-5-5", content: [{ type: "text", text: "Hello" }] },
    });
    q.emit({
      type: "result",
      subtype: "success",
      session_id: "s1",
      duration_ms: 5,
      total_cost_usd: 0.01,
      modelUsage: {},
    });
    await tick();
    expect(kinds(posts)).toEqual([
      "state:idle",
      "state:working",
      "init",
      "textDelta",
      "assistant",
      "turnEnd",
      "state:idle",
    ]);
    const delta = posts.find((p) => p.event.kind === "textDelta")!.event;
    expect(delta).toMatchObject({ messageId: "m1", text: "Hel" });
    expect(posts.map((p) => p.seq)).toEqual([1, 2, 3, 4, 5, 6, 7]);
  });

  it("ends in logged-out on authentication_failed and ignores the error the SDK throws after it", async () => {
    const { host, queries, posts } = setup();
    const { chatId } = await host.start({ cwd: CWD });
    await host.send(chatId, { text: "hi" });
    const q = queries[0]!;
    q.emit({
      type: "assistant",
      error: "authentication_failed",
      session_id: "s1",
      message: { id: "x", content: [] },
    });
    q.fail(new Error("Claude Code returned an error result: Not logged in · Please run /login"));
    await tick();
    await tick();
    const last = posts.at(-1)!.event;
    expect(last).toMatchObject({ kind: "state", state: "logged-out" });
    expect(posts.filter((p) => p.event.kind === "state" && p.event.state === "error")).toHaveLength(0);
    expect(q.closed).toBe(true);
    await expect(host.send(chatId, { text: "again" })).rejects.toMatchObject({ code: "unknown-chat" });
  });

  it("reports an SDK crash as state error", async () => {
    const { host, queries, posts } = setup();
    await host.start({ cwd: CWD });
    queries[0]!.fail(new Error("spawn failed"));
    await tick();
    await tick();
    expect(posts.at(-1)!.event).toEqual({ kind: "state", state: "error", message: "spawn failed" });
  });

  it("interrupts only a working chat, and close ends the query once", async () => {
    const { host, queries, posts } = setup();
    const { chatId } = await host.start({ cwd: CWD });
    await host.interrupt(chatId);
    expect(queries[0]!.interrupted).toBe(0);
    await host.send(chatId, { text: "go" });
    await host.interrupt(chatId);
    expect(queries[0]!.interrupted).toBe(1);
    await host.close(chatId);
    await host.close(chatId);
    await tick();
    expect(queries[0]!.closed).toBe(true);
    expect(posts.filter((p) => p.event.kind === "state" && p.event.state === "closed")).toHaveLength(1);
  });

  it("dispose closes every chat and refuses new ones", async () => {
    const { host, queries } = setup();
    await host.start({ cwd: CWD });
    await host.start({ cwd: CWD });
    host.dispose();
    expect(queries.every((q) => q.closed)).toBe(true);
    await expect(host.start({ cwd: CWD })).rejects.toMatchObject({ code: "closed" });
  });
});

describe("ChatHost prompts (canUseTool)", () => {
  type CanUseTool = (
    n: string,
    i: Record<string, unknown>,
    o: Record<string, unknown>,
  ) => Promise<Record<string, unknown>>;

  it("shows a prompt, and 'allow for this session' applies the SDK's rules to the session only", async () => {
    const { host, queries, posts } = setup();
    const { chatId } = await host.start({ cwd: CWD });
    const canUseTool = queries[0]!.options.canUseTool as CanUseTool;
    const suggestion = {
      type: "addRules",
      rules: [{ toolName: "Edit" }],
      behavior: "allow",
      destination: "localSettings",
    };
    const result = canUseTool(
      "Edit",
      { file_path: "a.ts" },
      { signal: new AbortController().signal, suggestions: [suggestion], title: "Edit a.ts" },
    );
    const prompt = posts.find((p) => p.event.kind === "prompt")!.event as {
      prompt: { id: string; kind: string; canAllowSession: boolean; title: string };
    };
    expect(prompt.prompt).toMatchObject({ kind: "tool", canAllowSession: true, title: "Edit a.ts" });
    await host.answerPrompt(chatId, prompt.prompt.id, { decision: "allow-session" });
    expect(await result).toEqual({
      behavior: "allow",
      updatedInput: { file_path: "a.ts" },
      updatedPermissions: [{ ...suggestion, destination: "session" }],
    });
    expect(posts.at(-1)!.event).toEqual({ kind: "promptDone", id: prompt.prompt.id, outcome: "allowed" });
    // A second answer to the same prompt does nothing.
    await host.answerPrompt(chatId, prompt.prompt.id, { decision: "deny" });
    expect(posts.at(-1)!.event).toMatchObject({ kind: "promptDone", outcome: "allowed" });
  });

  it("a stop or the SDK's abort cancels a waiting prompt as a deny", async () => {
    const { host, queries, posts } = setup();
    const { chatId } = await host.start({ cwd: CWD });
    const canUseTool = queries[0]!.options.canUseTool as CanUseTool;
    await host.send(chatId, { text: "go" });
    const stopped = canUseTool("Bash", { command: "ls" }, { signal: new AbortController().signal });
    await host.interrupt(chatId);
    expect(await stopped).toMatchObject({ behavior: "deny", interrupt: true });
    const ac = new AbortController();
    const aborted = canUseTool("Bash", { command: "ls" }, { signal: ac.signal });
    ac.abort();
    expect(await aborted).toMatchObject({ behavior: "deny" });
    expect(
      posts.filter((p) => p.event.kind === "promptDone" && p.event.outcome === "cancelled"),
    ).toHaveLength(2);
  });

  it("builds plan, question and deny results", () => {
    const plan = { toolName: "ExitPlanMode", input: { plan: "x" }, suggestions: [] };
    expect(chatPromptResult(plan, { decision: "plan-auto-edits" })).toMatchObject({
      behavior: "allow",
      updatedPermissions: [{ type: "setMode", mode: "acceptEdits", destination: "session" }],
    });
    expect(chatPromptResult({ ...plan, toolName: "Bash" }, { decision: "plan-manual" })).toMatchObject({
      behavior: "deny",
    });
    const q = { toolName: "AskUserQuestion", input: { questions: [] }, suggestions: [] };
    expect(chatPromptResult(q, { decision: "answer", answers: { "Where?": "Top" } })).toEqual({
      behavior: "allow",
      updatedInput: { questions: [], answers: { "Where?": "Top" } },
    });
    expect(chatPromptResult(q, { decision: "deny", message: " not now " })).toEqual({
      behavior: "deny",
      message: "not now",
    });
    const p = chatPromptOf(
      "p-abcdef",
      "AskUserQuestion",
      {
        questions: [
          {
            question: "Q?",
            header: "H",
            multiSelect: true,
            options: [{ label: "A", description: "a" }, { label: "" }],
          },
        ],
      },
      {},
    );
    expect(p.questions).toEqual([
      { question: "Q?", header: "H", multiSelect: true, options: [{ label: "A", description: "a" }] },
    ]);
  });

  it("keeps a long reason whole, so a delete preview lists every target", () => {
    const lines = ["Maomi delete preview (the agent checked it): 3 targets, 3 files, 81 KB"];
    for (let i = 0; i < 3; i++) lines.push(`- C:\\Users\\me\\AppData\\Local\\Temp\\claude\\test\\item-${i}.txt  (file · 5 B)  ← rm C:/x`);
    const reason = lines.join("\n");
    expect(reason.length).toBeGreaterThan(300);
    expect(chatPromptOf("p-abcdef", "Bash", { command: "rm" }, { decisionReason: reason }).reason).toBe(reason);
    const long = chatPromptOf("p-abcdef", "Bash", {}, { decisionReason: "x".repeat(CHAT_LIMITS.maxPromptReason + 50) });
    expect(long.reason).toHaveLength(CHAT_LIMITS.maxPromptReason);
  });

  it("validates prompt answers", () => {
    expect(parseChatPromptAnswer({ decision: "answer", answers: { "Q?": "A" } }).ok).toBe(true);
    expect(parseChatPromptAnswer({ decision: "answer" }).ok).toBe(false);
    expect(parseChatPromptAnswer({ decision: "bypass" }).ok).toBe(false);
    expect(
      validateHostActionCall({
        name: "chatAnswerPrompt",
        args: ["c-abcdef12", "p-abcdef12", { decision: "deny" }],
      }).ok,
    ).toBe(true);
    expect(
      validateHostActionCall({ name: "chatAnswerPrompt", args: ["c-abcdef12", "x", { decision: "deny" }] })
        .ok,
    ).toBe(false);
  });
});

describe("chatEnv", () => {
  it("drops a parent session's variables and keeps provider settings", () => {
    expect(
      chatEnv({
        CLAUDECODE: "1",
        CLAUDE_CODE_ENTRYPOINT: "cli",
        CLAUDE_PID: "9",
        CLAUDE_CODE_USE_BEDROCK: "1",
        CLAUDE_CONFIG_DIR: "/c",
        HOME: "/h",
      }),
    ).toEqual({ CLAUDE_CODE_USE_BEDROCK: "1", CLAUDE_CONFIG_DIR: "/c", HOME: "/h" });
  });
});

describe("mapSdkMessage", () => {
  it("maps tool calls, clipped inputs, tool results with images and subagent threads", () => {
    const ctx = newSdkMapContext();
    const big = "x".repeat(CHAT_LIMITS.maxToolInput + 10);
    const a = mapSdkMessage(
      {
        type: "assistant",
        parent_tool_use_id: "agent-1",
        message: {
          id: "m2",
          model: "m",
          content: [{ type: "tool_use", id: "t1", name: "Read", input: { file_path: big } }],
        },
      },
      ctx,
    );
    expect(a.events[0]).toMatchObject({ kind: "assistant", parentToolUseId: "agent-1" });
    const block = (a.events[0] as { blocks: { truncated: boolean; input: string }[] }).blocks[0]!;
    expect(block.truncated).toBe(true);
    expect(block.input.length).toBe(CHAT_LIMITS.maxToolInput);

    const r = mapSdkMessage(
      {
        type: "user",
        message: {
          content: [
            {
              type: "tool_result",
              tool_use_id: "t1",
              is_error: false,
              content: [
                { type: "text", text: "ok" },
                { type: "image", source: { type: "base64", media_type: "image/png", data: "QUJD" } },
                {
                  type: "image",
                  source: {
                    type: "base64",
                    media_type: "image/png",
                    data: "A".repeat(CHAT_LIMITS.maxImageBase64 + 4),
                  },
                },
                { type: "image", source: { type: "base64", media_type: "image/svg+xml", data: "PHN2Zz4=" } },
              ],
            },
          ],
        },
      },
      ctx,
    );
    expect(r.events[0]).toMatchObject({
      kind: "toolResult",
      toolUseId: "t1",
      text: "ok",
      images: [
        { mediaType: "image/png", data: "QUJD" },
        { mediaType: "image/png", omittedBytes: expect.any(Number) },
      ],
    });
  });

  it("keeps delta message ids per thread and maps rate limits and results", () => {
    const ctx = newSdkMapContext();
    mapSdkMessage(
      {
        type: "stream_event",
        parent_tool_use_id: null,
        event: { type: "message_start", message: { id: "main" } },
      },
      ctx,
    );
    mapSdkMessage(
      {
        type: "stream_event",
        parent_tool_use_id: "sub",
        event: { type: "message_start", message: { id: "child" } },
      },
      ctx,
    );
    const d = mapSdkMessage(
      {
        type: "stream_event",
        parent_tool_use_id: null,
        event: { type: "content_block_delta", index: 1, delta: { type: "text_delta", text: "x" } },
      },
      ctx,
    );
    expect(d.events[0]).toMatchObject({ messageId: "main", index: 1 });
    expect(
      mapSdkMessage(
        {
          type: "rate_limit_event",
          rate_limit_info: {
            rateLimitType: "seven_day",
            status: "allowed_warning",
            utilization: 0.8,
            resetsAt: 9,
          },
        },
        ctx,
      ).events,
    ).toEqual([
      { kind: "rateLimit", window: "seven_day", status: "allowed_warning", utilization: 0.8, resetsAt: 9 },
    ]);
    const res = mapSdkMessage(
      {
        type: "result",
        subtype: "error_max_turns",
        is_error: true,
        duration_ms: 3,
        total_cost_usd: 1.5,
        errors: ["too many"],
        modelUsage: {
          "claude-opus-5-5": {
            inputTokens: 1,
            outputTokens: 2,
            cacheReadInputTokens: 3,
            cacheCreationInputTokens: 4,
            costUSD: 1.5,
          },
        },
      },
      ctx,
    );
    expect(res.signal).toBe("turn-end");
    expect(res.events[0]).toMatchObject({
      kind: "turnEnd",
      ok: false,
      errors: ["too many"],
      models: [{ model: "claude-opus-5-5", cacheWriteTokens: 4 }],
    });
    expect(res.events[0]).not.toHaveProperty("cacheTtlMs");
    const cached = (ttl: "1h" | "5m" | "both") =>
      mapSdkMessage(
        {
          type: "result",
          subtype: "success",
          modelUsage: {
            a: { cacheCreationEphemeral5mInputTokens: ttl === "1h" ? 0 : 10 },
            b: { cacheCreationEphemeral1hInputTokens: ttl === "5m" ? 0 : 10 },
          },
        },
        ctx,
      ).events[0];
    expect(cached("1h")).toMatchObject({ cacheTtlMs: 3_600_000 });
    expect(cached("5m")).toMatchObject({ cacheTtlMs: 300_000 });
    expect(cached("both")).toMatchObject({ cacheTtlMs: 3_600_000 });
    expect(mapSdkMessage("junk", ctx)).toEqual({ events: [], signal: undefined });
  });
});

describe("chat validators", () => {
  it("accepts good start requests and rejects bad ones", () => {
    expect(
      parseChatStartRequest({
        cwd: CWD,
        model: "claude-opus-5-5[1m]",
        effort: "xhigh",
        mode: "acceptEdits",
        resume: "abc-123",
      }).ok,
    ).toBe(true);
    expect(parseChatStartRequest({ cwd: "" }).ok).toBe(false);
    expect(parseChatStartRequest({ cwd: CWD, model: "Opus; rm" }).ok).toBe(false);
    expect(parseChatStartRequest({ cwd: CWD, mode: "bypassPermissions" }).ok).toBe(false);
    expect(parseChatStartRequest({ cwd: CWD, extra: 1 }).ok).toBe(false);
  });

  it("checks input text and images", () => {
    expect(parseChatInput({ text: "hi" }).ok).toBe(true);
    expect(parseChatInput({ text: " " }).ok).toBe(false);
    expect(parseChatInput({ text: "", images: [{ mediaType: "image/png", data: "QUJD" }] }).ok).toBe(true);
    expect(parseChatInput({ text: "x", images: [{ mediaType: "image/svg+xml", data: "QUJD" }] }).ok).toBe(
      false,
    );
    expect(parseChatInput({ text: "x", images: [{ mediaType: "image/png", data: "not base64!" }] }).ok).toBe(
      false,
    );
  });

  it("validates the chat host actions", () => {
    expect(validateHostActionCall({ name: "chatStart", args: [{ cwd: CWD }] }).ok).toBe(true);
    expect(validateHostActionCall({ name: "chatSend", args: ["c-abcdef12", { text: "hi" }] }).ok).toBe(true);
    expect(validateHostActionCall({ name: "chatSend", args: ["../x", { text: "hi" }] }).ok).toBe(false);
    expect(validateHostActionCall({ name: "chatClose", args: ["c-abcdef12"] }).ok).toBe(true);
    expect(validateHostActionCall({ name: "chatInterrupt", args: [] }).ok).toBe(false);
  });

  it("validates the background task actions", () => {
    const ok = (name: string, args: unknown[]) => validateHostActionCall({ name, args } as never).ok;
    expect(ok("chatStopTask", ["c-abcdef12", "b1x9k2"])).toBe(true);
    expect(ok("chatStopTask", ["c-abcdef12"])).toBe(false);
    expect(ok("chatStopTask", ["c-abcdef12", "../x"])).toBe(false);
    expect(ok("chatStopTask", ["c-abcdef12", "x".repeat(129)])).toBe(false);
    expect(ok("chatBackgroundTask", ["c-abcdef12"])).toBe(true);
    expect(ok("chatBackgroundTask", ["c-abcdef12", "toolu_01AbC"])).toBe(true);
    expect(ok("chatBackgroundTask", ["c-abcdef12", "a b"])).toBe(false);
  });
});

describe("background tasks", () => {
  it("maps background_tasks_changed without agents and ambient tasks", () => {
    const ctx = newSdkMapContext();
    const r = mapSdkMessage(
      {
        type: "system",
        subtype: "background_tasks_changed",
        session_id: "s",
        tasks: [
          { task_id: "b1", task_type: "local_bash", description: "npm run dev" },
          { task_id: "a1", task_type: "local_agent", subagent_type: "Explore", description: "explore" },
          { task_id: "w1", task_type: "monitor", description: "watch", ambient: true },
          { task_id: "m1", task_type: "monitor", description: "x".repeat(400) },
          { task_type: "local_bash", description: "no id" },
        ],
      },
      ctx,
    );
    expect(r.events).toEqual([
      {
        kind: "tasks",
        tasks: [
          { id: "b1", type: "local_bash", description: "npm run dev" },
          { id: "m1", type: "monitor", description: "x".repeat(300) },
        ],
      },
    ]);
    expect(
      mapSdkMessage({ type: "system", subtype: "background_tasks_changed", tasks: "junk" }, ctx).events,
    ).toEqual([{ kind: "tasks", tasks: [] }]);
  });

  it("reads the usage on request, before any turn", async () => {
    const { host, queries, posts } = setup();
    const { chatId } = await host.start({ cwd: CWD });
    const q = queries[0]! as FakeQuery & Record<string, unknown>;
    q.getContextUsage = async () => ({ totalTokens: 31_000, maxTokens: 100_000, percentage: 31 });
    expect(await host.usage(chatId)).toBeNull();
    const usage = posts.find((m) => m.event.kind === "usage");
    expect(usage?.event).toMatchObject({ kind: "usage", context: { tokens: 31_000, maxTokens: 100_000 } });
    expect(validateHostActionCall({ name: "chatUsage", args: [chatId] } as never).ok).toBe(true);
  });

  it("stops a task and backgrounds a call only while working", async () => {
    const { host, queries } = setup();
    const { chatId } = await host.start({ cwd: CWD });
    const q = queries[0]! as FakeQuery & { stopTask?: unknown; backgroundTasks?: unknown };
    await expect(host.stopTask(chatId, "b1")).rejects.toMatchObject({ code: "unsupported" });
    const stopped: string[] = [];
    const backgrounded: (string | undefined)[] = [];
    q.stopTask = async (id: string) => void stopped.push(id);
    q.backgroundTasks = async (id?: string) => (backgrounded.push(id), id !== "nope");
    await host.stopTask(chatId, "b1");
    expect(stopped).toEqual(["b1"]);
    expect(await host.backgroundTask(chatId, "toolu_1")).toBe(false);
    expect(backgrounded).toEqual([]);
    await host.send(chatId, { text: "go" });
    expect(await host.backgroundTask(chatId, "toolu_1")).toBe(true);
    expect(await host.backgroundTask(chatId, "nope")).toBe(false);
    expect(await host.backgroundTask(chatId)).toBe(true);
    expect(backgrounded).toEqual(["toolu_1", "nope", undefined]);
  });
});

describe("MCP servers (/mcp)", () => {
  it("maps the status rows, drops bad ones and sorts by name", () => {
    expect(
      mapMcpServers([
        { name: "maomi-board", status: "connected", tools: [{ name: "a" }, { name: "b" }], scope: "user" },
        { name: "figma", status: "failed", error: "spawn ENOENT", source: "plugin", scope: "user" },
        { name: "", status: "connected" },
        { name: "odd", status: "weird" },
        "junk",
      ]),
    ).toEqual([
      { name: "figma", status: "failed", error: "spawn ENOENT", scope: "plugin" },
      { name: "maomi-board", status: "connected", tools: 2, scope: "user" },
    ]);
    expect(mapMcpServers("junk")).toEqual([]);
  });

  it("lists, reconnects and toggles through the SDK", async () => {
    const { host, queries } = setup();
    const { chatId } = await host.start({ cwd: CWD });
    const q = queries[0]! as FakeQuery & Record<string, unknown>;
    await expect(host.mcpStatus(chatId)).rejects.toMatchObject({ code: "unsupported" });
    const calls: unknown[][] = [];
    q.mcpServerStatus = async () => [{ name: "maomi-board", status: "pending" }];
    q.reconnectMcpServer = async (name: string) => void calls.push(["reconnect", name]);
    q.toggleMcpServer = async (name: string, on: boolean) => void calls.push(["toggle", name, on]);
    expect(await host.mcpStatus(chatId)).toEqual([{ name: "maomi-board", status: "pending" }]);
    await host.mcpReconnect(chatId, "maomi-board");
    await host.mcpToggle(chatId, "maomi-board", false);
    expect(calls).toEqual([
      ["reconnect", "maomi-board"],
      ["toggle", "maomi-board", false],
    ]);
  });

  it("validates the /mcp actions", () => {
    const ok = (name: string, args: unknown[]) => validateHostActionCall({ name, args } as never).ok;
    expect(ok("chatMcpStatus", ["c-abcdef12"])).toBe(true);
    expect(ok("chatMcpReconnect", ["c-abcdef12", "claude.ai Figma"])).toBe(true);
    expect(ok("chatMcpReconnect", ["c-abcdef12", ""])).toBe(false);
    expect(ok("chatMcpReconnect", ["c-abcdef12", "a\nb"])).toBe(false);
    expect(ok("chatMcpToggle", ["c-abcdef12", "maomi-board", true])).toBe(true);
    expect(ok("chatMcpToggle", ["c-abcdef12", "maomi-board", "yes"])).toBe(false);
    expect(ok("chatMcpToggle", ["c-abcdef12", "maomi-board"])).toBe(false);
  });
});
