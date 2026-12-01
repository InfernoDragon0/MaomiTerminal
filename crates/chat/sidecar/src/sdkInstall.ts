/**
 * The chat panel's copy of the Claude Agent SDK (plan p-mwwxaoaechi5, card m-mwwxaoafwmjm). Maomi does not ship
 * the SDK (its license reserves all rights): on the first chat, after the user agrees, the host installs it from npm
 * into `<maomiDataDir>/sdk`, pinned to {@link CHAT_SDK_VERSION}. Optional dependencies (a ~385 MB copy of the
 * Claude Code binary per platform) are never installed: chats run the user's own `claude`. Install scripts are off.
 */
import { promises as fsp } from "node:fs";
import path from "node:path";
import { parseClaudeVersion } from "./version.js";

export const CHAT_SDK_PACKAGE = "@anthropic-ai/claude-agent-sdk";
/** The SDK version Maomi was built and tested against. */
export const CHAT_SDK_VERSION = "0.3.332";

export function chatSdkDir(maomiDataDir: string): string {
  return path.join(maomiDataDir, "sdk");
}

function packageDir(dir: string): string {
  return path.join(dir, "node_modules", ...CHAT_SDK_PACKAGE.split("/"));
}

/** The SDK's ESM entry (loaded with `import()` by file URL). */
export function chatSdkEntry(dir: string): string {
  return path.join(packageDir(dir), "sdk.mjs");
}

async function readJson(file: string): Promise<Record<string, unknown> | null> {
  try {
    const v: unknown = JSON.parse(await fsp.readFile(file, "utf8"));
    return v && typeof v === "object" && !Array.isArray(v) ? (v as Record<string, unknown>) : null;
  } catch {
    return null;
  }
}

/** `a` < `b` for `x.y.z` versions (unparsable ones compare as equal). */
export function versionLess(a: string, b: string): boolean {
  const x = parseClaudeVersion(a);
  const y = parseClaudeVersion(b);
  if (!x || !y) return false;
  for (let i = 0; i < 3; i++) if (x[i]! !== y[i]!) return x[i]! < y[i]!;
  return false;
}

export interface ChatSdkInstalled {
  /**
   * `missing`: not installed; `outdated`: older than {@link CHAT_SDK_VERSION}. A newer one (the daily update check
   * installed it) is `ready`.
   */
  status: "ready" | "missing" | "outdated";
  version?: string;
  /** The Claude Code version this SDK release pairs with (its `manifest.json`). */
  cliVersion?: string;
}

export async function chatSdkStatus(dir: string): Promise<ChatSdkInstalled> {
  const pkg = await readJson(path.join(packageDir(dir), "package.json"));
  const version = typeof pkg?.version === "string" ? pkg.version : undefined;
  if (!version) return { status: "missing" };
  try {
    await fsp.access(chatSdkEntry(dir));
  } catch {
    return { status: "missing" };
  }
  const manifest = await readJson(path.join(packageDir(dir), "manifest.json"));
  const out: ChatSdkInstalled = { status: versionLess(version, CHAT_SDK_VERSION) ? "outdated" : "ready", version };
  if (typeof manifest?.version === "string") out.cliVersion = manifest.version;
  return out;
}

/** Runs npm with fixed arguments in `cwd`; resolves with its exit code and output. */
export type NpmRunner = (
  args: readonly string[],
  cwd: string,
) => Promise<{ code: number; stdout?: string; stderr: string }>;

/** The npm arguments of an install: no optional packages, no install scripts, no audit or funding output. */
export const CHAT_SDK_NPM_ARGS = [
  "install",
  "--omit=optional",
  "--ignore-scripts",
  "--no-audit",
  "--no-fund",
  "--loglevel=error",
] as const;

/**
 * Installs `version` (default {@link CHAT_SDK_VERSION}) into `dir` (created when missing). Throws with npm's
 * message on failure.
 */
export async function installChatSdk(
  dir: string,
  runNpm: NpmRunner,
  version: string = CHAT_SDK_VERSION,
): Promise<ChatSdkInstalled> {
  if (!VERSION_PATTERN.test(version)) throw new Error(`Not an SDK version: ${version.slice(0, 40)}`);
  await fsp.mkdir(dir, { recursive: true });
  const manifest = {
    name: "maomi-chat-sdk",
    private: true,
    description: "The Claude Agent SDK for the Maomi chat panel, installed on first use.",
    dependencies: { [CHAT_SDK_PACKAGE]: version },
  };
  await fsp.writeFile(path.join(dir, "package.json"), `${JSON.stringify(manifest, null, 2)}\n`, "utf8");
  const { code, stderr } = await runNpm(CHAT_SDK_NPM_ARGS, dir);
  if (code !== 0) {
    const why = stderr.trim().split("\n").slice(-6).join("\n").slice(0, 1500);
    throw new Error(`npm install failed (exit ${code})${why ? `: ${why}` : ""}`);
  }
  const status = await chatSdkStatus(dir);
  if (status.status !== "ready" || status.version !== version)
    throw new Error(`npm finished but ${CHAT_SDK_PACKAGE}@${version} is not in ${dir}.`);
  return status;
}

/** A plain `x.y.z` release (pre-releases are never picked by the update check). */
const VERSION_PATTERN = /^\d{1,4}\.\d{1,4}\.\d{1,6}$/;
/** The daily update check (option 2, user decision): at most once per this, per data folder. */
export const CHAT_SDK_CHECK_EVERY_MS = 24 * 60 * 60 * 1000;
const CHECK_FILE = ".update-check";

/** Whether the daily check is due; when it is, records `now` so the next one waits a day (even if this one fails). */
export async function claimChatSdkCheck(dir: string, now: number): Promise<boolean> {
  const file = path.join(dir, CHECK_FILE);
  let last = 0;
  try {
    last = Number((await fsp.readFile(file, "utf8")).trim()) || 0;
  } catch {
    // never checked
  }
  if (now - last < CHAT_SDK_CHECK_EVERY_MS && last <= now) return false;
  await fsp.mkdir(dir, { recursive: true });
  await fsp.writeFile(file, String(now), "utf8");
  return true;
}

/** The newest published SDK release (`npm view`), or `undefined` when npm fails or answers something odd. */
export async function latestChatSdkVersion(dir: string, runNpm: NpmRunner): Promise<string | undefined> {
  const { code, stdout } = await runNpm(["view", CHAT_SDK_PACKAGE, "version"], dir);
  const v = (stdout ?? "").trim();
  return code === 0 && VERSION_PATTERN.test(v) ? v : undefined;
}

/**
 * Whether `claude --version` output names an older Claude Code than `wanted` (the SDK's paired CLI version).
 * Unknown versions count as not older (no warning on a guess).
 */
export function cliOlderThan(claudeVersionOutput: string, wanted: string): boolean {
  return versionLess(claudeVersionOutput, wanted);
}
