import { spawn } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, describe, expect, it } from "vitest";
import { validateHostActionCall } from "../src/protocol.js";

const BUNDLE = path.join(path.dirname(fileURLToPath(import.meta.url)), "..", "dist", "maomi-chat-host.mjs");
const dirs: string[] = [];
afterEach(() => {
  for (const d of dirs.splice(0)) rmSync(d, { recursive: true, force: true });
});

/** Runs the bundled sidecar, sends `requests`, closes stdin and returns every line it wrote. */
function runSidecar(requests: unknown[]): Promise<Record<string, unknown>[]> {
  const data = mkdtempSync(path.join(os.tmpdir(), "maomi-sidecar-"));
  dirs.push(data);
  return new Promise((resolve, reject) => {
    const child = spawn(process.execPath, [BUNDLE], {
      env: { ...process.env, MAOMI_CHAT_DATA: data, MAOMI_CLAUDE: "" },
      stdio: ["pipe", "pipe", "inherit"],
    });
    let out = "";
    child.stdout.on("data", (b: Buffer) => (out += b.toString("utf8")));
    child.on("error", reject);
    child.on("exit", () => resolve(out.split("\n").filter(Boolean).map((l) => JSON.parse(l) as Record<string, unknown>)));
    for (const r of requests) child.stdin.write(`${JSON.stringify(r)}\n`);
    setTimeout(() => child.stdin.end(), 300);
  });
}

describe("sidecar over stdio", () => {
  it("says ready, answers requests by id and refuses bad ones", async () => {
    const lines = await runSidecar([
      { id: 1, name: "sdkStatus", args: [] },
      { id: 2, name: "rm -rf", args: [] },
      { id: 3, name: "chatSend", args: ["../x", { text: "hi" }] },
      { id: 4, name: "chatStart", args: [{ cwd: os.tmpdir() }] },
    ]);
    expect(lines[0]).toMatchObject({ type: "ready", version: 1 });
    const reply = (id: number) => lines.find((l) => l.type === "reply" && l.id === id);
    expect(reply(1)).toMatchObject({ ok: true, result: { status: "missing" } });
    expect(reply(2)).toMatchObject({ ok: false, error: { code: "bad-request" } });
    expect(reply(3)).toMatchObject({ ok: false, error: { code: "bad-request" } });
    // No claude path given: the host refuses with its own code.
    expect(reply(4)).toMatchObject({ ok: false, error: { code: "no-cli" } });
  }, 20_000);
});

describe("validateHostActionCall", () => {
  it("checks the SDK requests", () => {
    expect(validateHostActionCall({ name: "sdkStatus", args: [] }).ok).toBe(true);
    expect(validateHostActionCall({ name: "sdkInstall", args: ["0.3.332"] }).ok).toBe(true);
    expect(validateHostActionCall({ name: "sdkInstall", args: ["latest; rm"] }).ok).toBe(false);
    expect(validateHostActionCall({ name: "sdkLatest", args: [1] }).ok).toBe(false);
  });
});
