import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import {
  CHAT_SDK_CHECK_EVERY_MS,
  CHAT_SDK_NPM_ARGS,
  CHAT_SDK_VERSION,
  chatSdkDir,
  chatSdkEntry,
  chatSdkStatus,
  claimChatSdkCheck,
  cliOlderThan,
  installChatSdk,
  latestChatSdkVersion,
  versionLess,
  type NpmRunner,
} from "../src/sdkInstall.js";

const dirs: string[] = [];
function tempDir(): string {
  const d = mkdtempSync(path.join(os.tmpdir(), "maomi-sdk-"));
  dirs.push(d);
  return d;
}
afterEach(() => {
  for (const d of dirs.splice(0)) rmSync(d, { recursive: true, force: true });
});

/** A fake npm that lays out the package as `npm install` would. */
function fakeNpm(version = CHAT_SDK_VERSION, cli = "2.1.332"): NpmRunner & { calls: { args: readonly string[]; cwd: string }[] } {
  const calls: { args: readonly string[]; cwd: string }[] = [];
  const run = (async (args: readonly string[], cwd: string) => {
    calls.push({ args, cwd });
    const pkg = path.join(cwd, "node_modules", "@anthropic-ai", "claude-agent-sdk");
    mkdirSync(pkg, { recursive: true });
    writeFileSync(path.join(pkg, "package.json"), JSON.stringify({ version }));
    writeFileSync(path.join(pkg, "manifest.json"), JSON.stringify({ version: cli }));
    writeFileSync(path.join(pkg, "sdk.mjs"), "export function query() {}");
    return { code: 0, stderr: "" };
  }) as NpmRunner & { calls: { args: readonly string[]; cwd: string }[] };
  run.calls = calls;
  return run;
}

describe("chat SDK install", () => {
  it("is missing at first, then installs the pinned version without optional packages or scripts", async () => {
    const dir = chatSdkDir(tempDir());
    expect(await chatSdkStatus(dir)).toEqual({ status: "missing" });
    const npm = fakeNpm();
    const st = await installChatSdk(dir, npm);
    expect(st).toEqual({ status: "ready", version: CHAT_SDK_VERSION, cliVersion: "2.1.332" });
    expect(npm.calls[0]!.cwd).toBe(dir);
    expect(npm.calls[0]!.args).toEqual(CHAT_SDK_NPM_ARGS);
    expect(npm.calls[0]!.args).toContain("--omit=optional");
    expect(npm.calls[0]!.args).toContain("--ignore-scripts");
    const manifest = JSON.parse(readFileSync(path.join(dir, "package.json"), "utf8"));
    expect(manifest.dependencies).toEqual({ "@anthropic-ai/claude-agent-sdk": CHAT_SDK_VERSION });
    expect(chatSdkEntry(dir).endsWith(path.join("claude-agent-sdk", "sdk.mjs"))).toBe(true);
  });

  it("reports an older installed version as outdated and a newer one as ready", async () => {
    const dir = chatSdkDir(tempDir());
    await fakeNpm("0.3.1")([], dir);
    expect((await chatSdkStatus(dir)).status).toBe("outdated");
    await fakeNpm("9.0.0")([], dir);
    expect((await chatSdkStatus(dir)).status).toBe("ready");
  });

  it("throws npm's message when the install fails or leaves no package", async () => {
    const dir = chatSdkDir(tempDir());
    await expect(installChatSdk(dir, async () => ({ code: 1, stderr: "line\nnpm ERR! network down" }))).rejects.toThrow(
      /exit 1.*network down/s,
    );
    await expect(installChatSdk(dir, async () => ({ code: 0, stderr: "" }))).rejects.toThrow(/is not in/);
  });
});

describe("daily SDK update check", () => {
  it("is due once a day per folder, and a clock moved back makes it due again", async () => {
    const dir = chatSdkDir(tempDir());
    const day = CHAT_SDK_CHECK_EVERY_MS;
    expect(await claimChatSdkCheck(dir, 10 * day)).toBe(true);
    expect(await claimChatSdkCheck(dir, 10 * day + 1000)).toBe(false);
    expect(await claimChatSdkCheck(dir, 11 * day + 1)).toBe(true);
    expect(await claimChatSdkCheck(dir, 5 * day)).toBe(true);
  });

  it("reads the newest version from npm view and ignores odd answers", async () => {
    const dir = tempDir();
    expect(await latestChatSdkVersion(dir, async () => ({ code: 0, stdout: "0.3.400\n", stderr: "" }))).toBe("0.3.400");
    expect(await latestChatSdkVersion(dir, async () => ({ code: 0, stdout: "0.4.0-beta.1", stderr: "" }))).toBeUndefined();
    expect(await latestChatSdkVersion(dir, async () => ({ code: 1, stdout: "", stderr: "offline" }))).toBeUndefined();
  });

  it("installs a newer version on request and counts it as ready", async () => {
    const dir = chatSdkDir(tempDir());
    const st = await installChatSdk(dir, fakeNpm("0.3.400"), "0.3.400");
    expect(st).toMatchObject({ status: "ready", version: "0.3.400" });
    const manifest = JSON.parse(readFileSync(path.join(dir, "package.json"), "utf8"));
    expect(manifest.dependencies["@anthropic-ai/claude-agent-sdk"]).toBe("0.3.400");
    await expect(installChatSdk(dir, fakeNpm(), "latest; rm")).rejects.toThrow(/Not an SDK version/);
    expect(versionLess("0.3.332", "0.3.400")).toBe(true);
  });
});

describe("cliOlderThan", () => {
  it("compares claude --version output with the SDK's paired version", () => {
    expect(cliOlderThan("2.1.300 (Claude Code)", "2.1.332")).toBe(true);
    expect(cliOlderThan("2.1.332 (Claude Code)", "2.1.332")).toBe(false);
    expect(cliOlderThan("2.2.0 (Claude Code)", "2.1.332")).toBe(false);
    expect(cliOlderThan("garbage", "2.1.332")).toBe(false);
  });
});
