import type { ChatEvent, ChatEventMessage, ChatTask } from "@maomi/core";
import { describe, expect, it } from "vitest";
import { createSSRApp } from "vue";
import { renderToString } from "vue/server-renderer";
import { applyChatEvent, emptyChatState, type ChatSessionState, type ChatShell } from "../src/ui/chatSession.js";
import ChatShellStrip from "../src/ui/components/ChatShellStrip.vue";

function chat(): ChatSessionState {
  const s = emptyChatState();
  s.chatId = "c-test0001";
  return s;
}
let seq = 0;
function push(s: ChatSessionState, event: ChatEvent, at = 1000): void {
  const msg: ChatEventMessage = { type: "chatEvent", chatId: "c-test0001", seq: ++seq, event };
  applyChatEvent(s, msg, at);
}
const shellCall = (id: string, name: string, input: object): ChatEvent => ({
  kind: "assistant",
  messageId: `m-${id}`,
  model: "claude-opus-5-5",
  blocks: [{ type: "toolUse", id, name, input: JSON.stringify(input), truncated: false }],
});

describe("chat shells state", () => {
  it("tracks running foreground shell calls of the main thread only", () => {
    const s = chat();
    push(s, { kind: "state", state: "working" });
    push(s, shellCall("t1", "Bash", { command: "npm test", description: "Run the tests" }), 2000);
    push(s, shellCall("t2", "PowerShell", { command: "Get-Date" }), 3000);
    push(s, shellCall("t3", "Read", { file_path: "a.ts" }));
    push(s, { ...shellCall("t4", "Bash", { command: "ls" }), parentToolUseId: "agent1" } as ChatEvent);
    expect(s.shells).toEqual({
      t1: { name: "Bash", label: "Run the tests", at: 2000 },
      t2: { name: "PowerShell", label: "Get-Date", at: 3000 },
    });
    push(s, { kind: "toolResult", toolUseId: "t1", isError: false, text: "", truncated: false, images: [] });
    expect(Object.keys(s.shells)).toEqual(["t2"]);
    push(s, { kind: "state", state: "idle" });
    expect(s.shells).toEqual({});
  });

  it("replaces the task list on each event, keeps it while idle and clears it when the chat ends", () => {
    const s = chat();
    const tasks: ChatTask[] = [{ id: "b1", type: "local_bash", description: "npm run dev" }];
    push(s, { kind: "tasks", tasks });
    push(s, { kind: "state", state: "idle" });
    expect(s.tasks).toEqual(tasks);
    push(s, { kind: "tasks", tasks: [] });
    expect(s.tasks).toEqual([]);
    push(s, { kind: "tasks", tasks });
    push(s, { kind: "state", state: "closed" });
    expect(s.tasks).toEqual([]);
  });
});

async function render(shells: Record<string, ChatShell>, tasks: ChatTask[]): Promise<string> {
  const app = createSSRApp(ChatShellStrip, { shells, tasks, now: 65_000 });
  return (await renderToString(app)).replace(/ data-v-[\w-]+/g, "");
}

describe("ChatShellStrip", () => {
  it("is hidden with nothing running", async () => {
    expect(await render({}, [])).not.toContain("shells");
  });

  it("counts foreground calls and background tasks in the head", async () => {
    const html = await render({ t1: { name: "Bash", label: "Run the tests", at: 5000 } }, [
      { id: "b1", type: "local_bash", description: "npm run dev" },
      { id: "m1", type: "monitor", description: "watch logs" },
    ]);
    expect(html).toContain("<b>3 shells running</b>");
    expect(html).toContain("1 in front · 2 in the background");
    expect(await render({}, [{ id: "b1", type: "local_bash", description: "x" }])).toContain(
      "<b>1 shell running</b>",
    );
  });
});
