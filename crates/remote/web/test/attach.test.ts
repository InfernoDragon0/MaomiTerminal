import { effectScope } from "vue";
import { describe, expect, it } from "vitest";
import type { ChatEvent, HostToUi, UiClient } from "@maomi/core";
import { useChatSession } from "../src/ui/chatSession.js";
import type { Maomi } from "../src/ui/composables.js";

/** A client whose calls the test answers by hand. */
function fake() {
  const handlers = new Set<(m: HostToUi) => void>();
  const calls: { name: string; args: unknown[]; resolve: (v: unknown) => void; reject: (e: unknown) => void }[] = [];
  const client = {
    call: (name: string, ...args: unknown[]) =>
      new Promise((resolve, reject) => calls.push({ name, args, resolve, reject })),
    onMessage: (h: (m: HostToUi) => void) => (handlers.add(h), () => handlers.delete(h)),
    ready() {},
    dispose() {},
  } as unknown as UiClient;
  const push = (m: HostToUi) => handlers.forEach((h) => h(m));
  return { client, calls, push, m: { client, state: {} as never } as Maomi };
}

const ev = (chatId: string, seq: number, event: ChatEvent): HostToUi => ({ type: "chatEvent", chatId, seq, event });
const PANEL = { id: "p1", chatId: "c-aaaaaaaaaaaa", cwd: "F:\\x", sessionId: "s1" };

describe("chat attach (the desktop owns the chat)", () => {
  it("subscribes with the panel id and takes the stable chat id", async () => {
    const f = fake();
    const scope = effectScope();
    const chat = scope.run(() => useChatSession(f.m))!;
    const p = chat.attach(PANEL);
    // events that race the answer are applied: the chat id is set before asking
    expect(chat.state.chatId).toBe("c-aaaaaaaaaaaa");
    expect(chat.state.state).toBe("starting");
    expect(chat.state.sessionId).toBe("s1");
    expect(f.calls[0]).toMatchObject({ name: "chatStart", args: [{ panel: "p1" }] });
    f.calls[0]!.resolve({ chatId: "c-aaaaaaaaaaaa" });
    expect(await p).toBe(true);
    expect(chat.state.state).toBe("idle");
    scope.stop();
  });

  it("applies replayed events with their seq, and starts empty on a second attach", async () => {
    const f = fake();
    const scope = effectScope();
    const chat = scope.run(() => useChatSession(f.m))!;
    const p = chat.attach(PANEL);
    f.calls[0]!.resolve({ chatId: PANEL.chatId });
    await p;
    f.push(ev(PANEL.chatId, 40, { kind: "state", state: "working" }));
    f.push(ev(PANEL.chatId, 41, { kind: "textDelta", messageId: "m", index: 0, text: "Hel" }));
    expect(chat.state.state).toBe("working");
    expect(chat.state.streaming?.text).toBe("Hel");
    // reconnect: a new attach clears everything, so replayed seq 40 is accepted again
    const p2 = chat.attach(PANEL);
    expect(chat.state.streaming).toBeNull();
    expect(chat.state.lastSeq).toBe(0);
    f.calls[1]!.resolve({ chatId: PANEL.chatId });
    await p2;
    f.push(ev(PANEL.chatId, 40, { kind: "state", state: "working" }));
    expect(chat.state.state).toBe("working");
    scope.stop();
  });

  it("re-reads the transcript on chatResync of its own chat only", async () => {
    const f = fake();
    const scope = effectScope();
    const chat = scope.run(() => useChatSession(f.m))!;
    const p = chat.attach(PANEL);
    f.calls[0]!.resolve({ chatId: PANEL.chatId });
    await p;
    const before = chat.state.transcriptTick;
    f.push({ type: "chatResync", chatId: "c-other0000000" });
    expect(chat.state.transcriptTick).toBe(before);
    f.push({ type: "chatResync", chatId: PANEL.chatId });
    expect(chat.state.transcriptTick).toBe(before + 1);
    scope.stop();
  });

  it("shows an error state when chatStart fails and ignores an answer of an older attach", async () => {
    const f = fake();
    const scope = effectScope();
    const chat = scope.run(() => useChatSession(f.m))!;
    const first = chat.attach(PANEL);
    const second = chat.attach(PANEL);
    f.calls[0]!.reject(new Error("old"));
    expect(await first).toBe(false);
    expect(chat.state.state).toBe("starting");
    f.calls[1]!.reject(new Error("unknown panel"));
    expect(await second).toBe(false);
    expect(chat.state.state).toBe("error");
    expect(chat.state.message).toBe("unknown panel");
    scope.stop();
  });

  it("closes (unsubscribes) when the panel unmounts", async () => {
    const f = fake();
    const scope = effectScope();
    const chat = scope.run(() => useChatSession(f.m))!;
    const p = chat.attach(PANEL);
    f.calls[0]!.resolve({ chatId: PANEL.chatId });
    await p;
    scope.stop();
    expect(f.calls.at(-1)).toMatchObject({ name: "chatClose", args: [PANEL.chatId] });
  });
});
