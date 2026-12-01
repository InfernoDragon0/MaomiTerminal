/**
 * MaomiTerminal's chat sidecar: runs AgentSummary's `ChatHost` (the Claude Agent SDK) for the Claude tabs and talks
 * to the app over stdio, one JSON object per line. See PROTOCOL.md.
 *
 * - The app starts one sidecar and sends requests `{id, name, args}`; each gets one reply `{type: "reply", id, ...}`.
 * - Chat events arrive as `{type: "chatEvent", chatId, seq, event}` lines, logs as `{type: "log", level, message}`.
 * - Environment: `MAOMI_CHAT_DATA` (folder for the SDK install), `MAOMI_CLAUDE` (the user's `claude`; the app
 *   finds it). stdin closing ends every chat and the process.
 */
import { execFile } from "node:child_process";
import { promises as fsp } from "node:fs";
import path from "node:path";
import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";
import { ChatError, ChatHost, type ChatSdk } from "./chatHost.js";
import type { ChatConfig, ChatInput, ChatPromptAnswer, ChatStartRequest } from "./chatTypes.js";
import {
  CHAT_SDK_PACKAGE,
  CHAT_SDK_VERSION,
  chatSdkDir,
  chatSdkEntry,
  chatSdkStatus,
  claimChatSdkCheck,
  installChatSdk,
  latestChatSdkVersion,
  versionLess,
  type NpmRunner,
} from "./sdkInstall.js";
import { validateHostActionCall } from "./protocol.js";

const NPM_INSTALL_TIMEOUT_MS = 5 * 60_000;
/** The daily `npm view` must not hold a chat back long when offline. */
const NPM_VIEW_TIMEOUT_MS = 15_000;

function write(message: Record<string, unknown>): void {
  process.stdout.write(`${JSON.stringify(message)}\n`);
}

function log(level: "debug" | "warn", message: string): void {
  write({ type: "log", level, message });
}

/**
 * npm with fixed arguments (never text from the UI). On Windows npm is `npm.cmd`, which Node only starts through a
 * shell; the arguments are constants and the version was checked against `x.y.z`.
 */
function npmRunner(timeout: number): NpmRunner {
  return (args, cwd) =>
    new Promise((resolve) => {
      execFile(
        "npm",
        [...args],
        { cwd, shell: process.platform === "win32", windowsHide: true, timeout, maxBuffer: 4 * 1024 * 1024 },
        (err, stdout, stderr) => {
          const code = err ? (typeof err.code === "number" ? err.code : 1) : 0;
          const text = String(stderr ?? "") || (err && code !== 0 ? err.message : "");
          resolve({ code, stdout: String(stdout ?? ""), stderr: text });
        },
      );
    });
}

function claudeVersion(claude: string): Promise<string> {
  return new Promise((resolve) => {
    execFile(claude, ["--version"], { windowsHide: true, timeout: 10_000 }, (err, stdout) =>
      resolve(err ? "" : String(stdout).trim()),
    );
  });
}

const dataDir = process.env.MAOMI_CHAT_DATA ?? "";
const sdkDir = dataDir ? chatSdkDir(dataDir) : "";
const claudePath = process.env.MAOMI_CLAUDE || undefined;

/** Loads the installed SDK; the app installs it first (`sdkInstall`) after asking the user. */
async function loadSdk(): Promise<ChatSdk> {
  if (!sdkDir) throw new Error("MAOMI_CHAT_DATA is not set.");
  const status = await chatSdkStatus(sdkDir);
  if (status.status !== "ready") throw new Error(`${CHAT_SDK_PACKAGE} is not installed (${status.status}).`);
  const mod = (await import(pathToFileURL(chatSdkEntry(sdkDir)).href)) as Partial<ChatSdk>;
  if (typeof mod.query !== "function") throw new Error(`${CHAT_SDK_PACKAGE} has no query()`);
  return mod as ChatSdk;
}

/** The user picked the folder in MaomiTerminal: any existing absolute folder may host a chat. */
const checkedDirs = new Map<string, boolean>();
async function isDir(dir: string): Promise<boolean> {
  try {
    return (await fsp.stat(dir)).isDirectory();
  } catch {
    return false;
  }
}

const host = new ChatHost({
  loadSdk,
  claudePath: () => Promise.resolve(claudePath),
  post: (message) => write(message as unknown as Record<string, unknown>),
  allowCwd: (cwd) => path.isAbsolute(cwd) && checkedDirs.get(cwd) === true,
  log,
});

async function sdkStatus(): Promise<Record<string, unknown>> {
  const installed = sdkDir ? await chatSdkStatus(sdkDir) : { status: "missing" as const };
  const out: Record<string, unknown> = { ...installed, wanted: CHAT_SDK_VERSION, dir: sdkDir };
  if (claudePath) {
    const cli = await claudeVersion(claudePath);
    out.claudeVersion = cli;
    if (installed.cliVersion && versionLess(cli, installed.cliVersion)) out.claudeOlder = true;
  }
  return out;
}

async function handle(name: string, args: unknown[]): Promise<unknown> {
  switch (name) {
    case "chatStart": {
      const request = args[0] as ChatStartRequest;
      checkedDirs.set(request.cwd, await isDir(request.cwd));
      return host.start(request);
    }
    case "chatSend":
      return host.send(args[0] as string, args[1] as ChatInput);
    case "chatInterrupt":
      return host.interrupt(args[0] as string);
    case "chatClose":
      return host.close(args[0] as string);
    case "chatModels":
      return host.models(args[0] as string);
    case "chatUsage":
      return host.usage(args[0] as string);
    case "chatCommands":
      return host.commands(args[0] as string);
    case "chatConfigure":
      return host.configure(args[0] as string, args[1] as ChatConfig);
    case "chatAnswerPrompt":
      return host.answerPrompt(args[0] as string, args[1] as string, args[2] as ChatPromptAnswer);
    case "chatMcpStatus":
      return host.mcpStatus(args[0] as string);
    case "chatMcpReconnect":
      return host.mcpReconnect(args[0] as string, args[1] as string);
    case "chatMcpToggle":
      return host.mcpToggle(args[0] as string, args[1] as string, args[2] as boolean);
    case "chatStopTask":
      return host.stopTask(args[0] as string, args[1] as string);
    case "chatBackgroundTask":
      return host.backgroundTask(args[0] as string, args[1] as string | undefined);
    case "sdkStatus":
      return sdkStatus();
    case "sdkInstall":
      if (!sdkDir) throw new Error("MAOMI_CHAT_DATA is not set.");
      return installChatSdk(sdkDir, npmRunner(NPM_INSTALL_TIMEOUT_MS), (args[0] as string) ?? CHAT_SDK_VERSION);
    case "sdkLatest": {
      // At most once a day; undefined when not due, offline or npm is missing.
      if (!sdkDir || !(await claimChatSdkCheck(sdkDir, Date.now()))) return null;
      return (await latestChatSdkVersion(sdkDir, npmRunner(NPM_VIEW_TIMEOUT_MS))) ?? null;
    }
  }
  throw new Error(`unhandled ${name}`);
}

async function onLine(line: string): Promise<void> {
  if (!line.trim()) return;
  let request: { id?: unknown; name?: unknown; args?: unknown };
  try {
    request = JSON.parse(line) as typeof request;
  } catch {
    log("warn", "A request line was not JSON.");
    return;
  }
  const id = typeof request.id === "number" ? request.id : null;
  const checked = validateHostActionCall({ name: request.name, args: request.args });
  if (!checked.ok) {
    write({ type: "reply", id, ok: false, error: { code: "bad-request", message: checked.error } });
    return;
  }
  try {
    const result = await handle(checked.call.name, checked.call.args);
    write({ type: "reply", id, ok: true, result: result ?? null });
  } catch (err) {
    const code = err instanceof ChatError ? err.code : "failed";
    const message = String((err as Error)?.message ?? err).slice(0, 2000);
    write({ type: "reply", id, ok: false, error: { code, message } });
  }
}

const lines = createInterface({ input: process.stdin, crlfDelay: Infinity });
lines.on("line", (line) => void onLine(line));
lines.on("close", () => {
  host.dispose();
  // Let the SDK close its CLI processes before exiting.
  setTimeout(() => process.exit(0), 500);
});
write({ type: "ready", version: 1, sdk: CHAT_SDK_VERSION });
