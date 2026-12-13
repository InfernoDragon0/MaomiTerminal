/**
 * Mock of the Maomi remote server (`crates/remote/PROTOCOL.md`) for working on the page without the desktop app.
 *
 *   npm run build && npm run mock          (serves dist/ on http://127.0.0.1:7400/)
 *   PORT=7500 MOCK_CODE=123456 MOCK_DENY=1 npm run mock
 *
 * - Pairing: the code is printed on start; a right code is allowed after 2 s (MOCK_DENY=1 denies instead).
 * - Two panels, a scripted chat (streamed text, a Bash call, a permission prompt that waits for chatAnswerPrompt;
 *   a message containing "question" raises an AskUserQuestion prompt), transcript pages from an in-memory fixture,
 *   a fake folder tree, remoteOpenPanel.
 * - Checks like the real server: Host, Origin on POST and upgrade, the device cookie, the CSP header.
 * - Dev hooks: GET /mock/revoke (closes sockets with 4401 and forgets the device), GET /mock/drop (drops sockets).
 */
import { createServer } from "node:http";
import { readFile } from "node:fs/promises";
import { randomBytes } from "node:crypto";
import { fileURLToPath } from "node:url";
import { dirname, join, normalize } from "node:path";
import { WebSocketServer } from "ws";

const PORT = Number(process.env.PORT ?? 7400);
const HOST = "127.0.0.1";
const DIST = join(dirname(fileURLToPath(import.meta.url)), "..", "dist");
const CODE = process.env.MOCK_CODE ?? String(100000 + Math.floor(Math.random() * 900000));
const COOKIE = "maomi_remote";
const MIME = { ".html": "text/html; charset=utf-8", ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml", ".woff2": "font/woff2" };

const now = () => Date.now();
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const rid = (n = 12) => randomBytes(n).toString("hex").slice(0, n);

// ---- devices and pairing ----------------------------------------------------------------------------------
let device = null; // { id, name, token }
const pairs = new Map(); // pairId -> { name, state, delivered }
let codeUsed = false;
const posts = [];

function cookieOf(req) {
  const m = new RegExp(`(?:^|;\\s*)${COOKIE}=([^;]+)`).exec(req.headers.cookie ?? "");
  return m?.[1] ?? null;
}
const authed = (req) => !!device && cookieOf(req) === device.token;

// ---- panels and chats ---------------------------------------------------------------------------------------
const sessions = new Map(); // sessionId -> entries[]
const runtimes = new Map(); // panel.id -> runtime
let panelOrder = [];

function entry(base) {
  return { key: `e${rid(6)}`, at: now(), ...base };
}
function userEntry(text) {
  return entry({ kind: "user", text, truncated: false });
}
function assistantEntry(text) {
  return entry({ kind: "assistant", text, truncated: false, model: "claude-sonnet-5-5", effort: "medium" });
}
function toolEntry(id, name, input, status, result) {
  const ref = { offset: 1, block: 0, part: "input" };
  return entry({
    kind: "tool", id, name, input: typeof input === "string" ? input : JSON.stringify(input), status, inputRef: ref,
    ...(result ? { result: { preview: result, truncated: false, bytes: result.length, at: now(), ref: { offset: 1, block: 0, part: "content" } } } : {}),
  });
}

function makeRuntime(panel, entries) {
  sessions.set(panel.sessionId, entries);
  const rt = {
    panel, seq: 0, sticky: new Map(), turn: [], subs: new Set(), prompts: new Map(), interrupted: false, busy: false,
  };
  const publishInit = () => {
    publish(rt, { kind: "init", sessionId: panel.sessionId, model: "claude-sonnet-5-5", cwd: panel.cwd, permissionMode: "default", claudeVersion: "mock", authSource: "none" });
    publish(rt, { kind: "config", mode: "default" });
  };
  runtimes.set(panel.id, rt);
  panelOrder.push(panel.id);
  rt.publishInit = publishInit;
  publishInit();
  return rt;
}

function publish(rt, event) {
  const seq = ++rt.seq;
  const stickyKey = { init: "init", config: "config", usage: "usage", tasks: "tasks", state: "state" }[event.kind];
  if (stickyKey) rt.sticky.set(stickyKey, { seq, event });
  else if (event.kind === "rateLimit") rt.sticky.set(`rl:${event.window}`, { seq, event });
  else if (event.kind === "prompt") rt.prompts.set(event.prompt.id, { seq, event });
  else if (event.kind === "promptDone") rt.prompts.delete(event.id);
  if (rt.panel.status !== "idle" && rt.panel.status !== "none") rt.turn.push({ seq, event });
  const frame = JSON.stringify({ type: "chatEvent", chatId: rt.panel.chatId, seq, event });
  for (const ws of rt.subs) if (ws.readyState === 1) ws.send(frame);
}

function setStatus(rt, status) {
  rt.panel.status = status;
  broadcast({ type: "remotePanels", panels: panels() });
}
const panels = () => panelOrder.map((id) => runtimes.get(id).panel);

function newPanel(cwd, title) {
  const panel = { id: `p${runtimes.size + 1}-${rid(4)}`, chatId: `c-${rid(12)}`, cwd, sessionId: `sess-${rid(6)}`, status: "none" };
  if (title) panel.title = title;
  makeRuntime(panel, []);
  return panel;
}

function seed() {
  const a = {
    id: "p1", chatId: "c-aaaaaaaaaaaa", cwd: "F:\\work\\maomi", title: "Fix the build", sessionId: "sess-1", status: "idle",
  };
  const t0 = now() - 3_600_000;
  const entries = [
    userEntry("The release build fails on the remote crate. Can you look?"),
    assistantEntry("I'll start with the build log."),
    toolEntry("t1", "Bash", { command: "cargo build -p maomi-remote", description: "Build the remote crate" }, "ok", "error[E0432]: unresolved import `tungstenite`\n  --> crates/remote/src/ws.rs:3:5"),
    assistantEntry("The `tungstenite` import is missing from `Cargo.toml`. I added it and the crate builds now.\n\n- `crates/remote/Cargo.toml`: added the dependency\n- `crates/remote/src/ws.rs`: unchanged"),
  ];
  entries.forEach((e, i) => (e.at = t0 + i * 20_000));
  makeRuntime(a, entries);
  const b = { id: "p2", chatId: "c-bbbbbbbbbbbb", cwd: "F:\\work\\site", sessionId: "sess-2", status: "none" };
  makeRuntime(b, []);
}

// ---- the scripted turn --------------------------------------------------------------------------------------
async function stream(rt, messageId, text) {
  const words = text.split(/(?<=\s)/);
  for (let i = 0; i < words.length; i += 2) {
    if (rt.interrupted) return;
    publish(rt, { kind: "textDelta", messageId, index: 0, text: words.slice(i, i + 2).join("") });
    await sleep(70);
  }
}

function waitPrompt(rt, id) {
  return new Promise((resolve) => (rt.prompts.get(id).resolve = resolve));
}

async function runTurn(rt, input) {
  const text = input.text ?? "";
  const entries = sessions.get(rt.panel.sessionId);
  rt.busy = true;
  rt.interrupted = false;
  rt.turn = [];
  setStatus(rt, "working");
  publish(rt, { kind: "state", state: "working" });
  entries.push(userEntry(text || "(image)"));
  publish(rt, { kind: "usage", context: { tokens: 31000, maxTokens: 200000, percent: 15.5 } });
  await sleep(300);
  const wantsQuestion = /question/i.test(text);

  const m1 = `m-${rid(6)}`;
  const intro = "Let me look at the folder first, then I will write the notes file.";
  await stream(rt, m1, intro);
  if (rt.interrupted) return finish(rt, false);
  const bashId = `tu-${rid(6)}`;
  const bashInput = JSON.stringify({ command: "ls -la", description: "List the folder" });
  publish(rt, { kind: "assistant", messageId: m1, model: "claude-sonnet-5-5", blocks: [{ type: "text", text: intro }, { type: "toolUse", id: bashId, name: "Bash", input: bashInput, truncated: false }] });
  entries.push(assistantEntry(intro));
  const bash = toolEntry(bashId, "Bash", { command: "ls -la", description: "List the folder" }, "pending");
  entries.push(bash);
  await sleep(700);
  const out = "total 8\ndrwxr-xr-x  src\n-rw-r--r--  Cargo.toml\n-rw-r--r--  README.md";
  publish(rt, { kind: "toolResult", toolUseId: bashId, isError: false, text: out, truncated: false, images: [] });
  Object.assign(bash, toolEntry(bashId, "Bash", { command: "ls -la", description: "List the folder" }, "ok", out), { key: bash.key });

  // The permission prompt (or a question) waits for chatAnswerPrompt.
  const promptId = `p-${rid(8)}`;
  const m2 = `m-${rid(6)}`;
  const toolId = `tu-${rid(6)}`;
  const toolName = wantsQuestion ? "AskUserQuestion" : "Write";
  const toolInput = wantsQuestion
    ? { questions: [{ question: "Which format should the notes use?", header: "Format", multiSelect: false, options: [{ label: "Markdown", description: "A .md file" }, { label: "Plain text", description: "A .txt file" }] }] }
    : { file_path: `${rt.panel.cwd}\\notes.md`, content: "# Notes\n\nWritten by the mock chat.\n" };
  const lead = wantsQuestion ? "I need one answer from you." : "I will write notes.md now.";
  await stream(rt, m2, lead);
  publish(rt, { kind: "assistant", messageId: m2, model: "claude-sonnet-5-5", blocks: [{ type: "text", text: lead }, { type: "toolUse", id: toolId, name: toolName, input: JSON.stringify(toolInput), truncated: false }] });
  entries.push(assistantEntry(lead));
  const tool2 = toolEntry(toolId, toolName, toolInput, "pending");
  entries.push(tool2);
  const prompt = wantsQuestion
    ? { id: promptId, kind: "question", toolName, input: JSON.stringify(toolInput), canAllowSession: false, questions: toolInput.questions }
    : { id: promptId, kind: "tool", toolName, input: JSON.stringify(toolInput), title: "Claude wants to write notes.md", canAllowSession: true };
  setStatus(rt, "waiting");
  publish(rt, { kind: "prompt", prompt });
  const answer = await waitPrompt(rt, promptId);
  setStatus(rt, "working");
  const denied = answer?.decision === "deny";
  publish(rt, { kind: "promptDone", id: promptId, outcome: denied ? "denied" : "allowed" });
  if (rt.interrupted) return finish(rt, false);
  const res = denied ? "The user denied this call." : wantsQuestion ? `Answer: ${JSON.stringify(answer.answers ?? {})}` : "File written.";
  publish(rt, { kind: "toolResult", toolUseId: toolId, isError: denied, text: res, truncated: false, images: [] });
  Object.assign(tool2, toolEntry(toolId, toolName, toolInput, denied ? "error" : "ok", res), { key: tool2.key });

  const m3 = `m-${rid(6)}`;
  const closing = denied ? "Understood, I left the file alone." : "Done. The notes are in place and the folder looks clean.";
  await stream(rt, m3, closing);
  publish(rt, { kind: "assistant", messageId: m3, model: "claude-sonnet-5-5", blocks: [{ type: "text", text: closing }] });
  entries.push(assistantEntry(closing));
  await finish(rt, true);
}

async function finish(rt, ok) {
  publish(rt, {
    kind: "turnEnd", ok, subtype: ok ? "success" : "interrupted", durationMs: 4200, costUsd: 0.0312,
    models: [{ model: "claude-sonnet-5-5", inputTokens: 12000, outputTokens: 640, cacheReadTokens: 9000, cacheWriteTokens: 0, costUsd: 0.0312 }],
    errors: [], cacheTtlMs: 300000,
  });
  publish(rt, { kind: "usage", context: { tokens: 33000, maxTokens: 200000, percent: 16.5 } });
  setStatus(rt, "idle");
  publish(rt, { kind: "state", state: "idle" });
  rt.turn = [];
  rt.busy = false;
}

// ---- actions ------------------------------------------------------------------------------------------------
class ActionError extends Error {
  constructor(code, message) {
    super(message);
    this.code = code;
  }
}

const TREE = {
  "F:\\work": ["maomi", "site", "notes", "secret"],
  "F:\\work\\maomi": ["crates", "src", "tools"],
  "F:\\work\\maomi\\crates": ["remote", "ui", "chat"],
  "F:\\work\\site": ["pages"],
  "F:\\work\\notes": [],
};
const dirname_ = (p) => (p.includes("\\") ? p.slice(0, p.lastIndexOf("\\")) : p.slice(0, p.lastIndexOf("/")));

function rtByChat(chatId) {
  for (const rt of runtimes.values()) if (rt.panel.chatId === chatId) return rt;
  throw new ActionError("unknown-chat", "No such chat");
}

const MODELS = [
  { value: "default", displayName: "Default (Sonnet)", description: "Recommended", efforts: ["low", "medium", "high"], resolvedModel: "claude-sonnet-5-5" },
  { value: "opus", displayName: "Opus", description: "Most capable", efforts: ["medium", "high", "xhigh"], resolvedModel: "claude-opus-5-5" },
];

async function handleAction(ws, name, args) {
  switch (name) {
    case "remotePanels":
      return panels();
    case "remoteFolders": {
      const [path] = args;
      if (path === undefined) return { roots: [{ path: "F:\\work\\maomi", label: "maomi", kind: "open" }, { path: "F:\\work\\site", label: "site", kind: "trusted" }, { path: "F:\\work", label: "work", kind: "trusted" }] };
      if (typeof path !== "string") throw new ActionError("bad-request", "path must be a string");
      if (path.includes("secret")) throw new ActionError("untrusted", "The folder is not trusted");
      if (!(path in TREE) && !path.startsWith("F:\\work")) throw new ActionError("bad-request", "Unknown folder");
      const out = { path, dirs: TREE[path] ?? [] };
      if (path !== "F:\\work") out.parent = dirname_(path);
      return out;
    }
    case "remoteOpenPanel": {
      const [cwd] = args;
      if (typeof cwd !== "string" || !cwd.startsWith("F:\\work")) throw new ActionError("bad-request", "cwd must be an existing absolute folder");
      if (cwd.includes("secret")) throw new ActionError("untrusted", "The folder is not trusted");
      const panel = newPanel(cwd);
      broadcast({ type: "remotePanels", panels: panels() });
      return panel;
    }
    case "chatStart": {
      const [req] = args;
      const rt = runtimes.get(req?.panel);
      if (!rt) throw new ActionError("unknown-chat", "No such panel");
      // Replay follows the answer: sticky events, open prompts, then the turn so far.
      setTimeout(() => {
        rt.subs.add(ws);
        const replay = [...rt.sticky.values(), ...rt.prompts.values(), ...rt.turn]
          .filter((v, i, a) => a.findIndex((x) => x.seq === v.seq) === i)
          .sort((x, y) => x.seq - y.seq);
        for (const { seq, event } of replay) ws.send(JSON.stringify({ type: "chatEvent", chatId: rt.panel.chatId, seq, event }));
      }, 0);
      return { chatId: rt.panel.chatId };
    }
    case "chatClose": {
      rtByChat(args[0]).subs.delete(ws);
      return null;
    }
    case "chatSend": {
      const rt = rtByChat(args[0]);
      if (rt.busy) throw new ActionError("failed", "Claude is working");
      void runTurn(rt, args[1] ?? {});
      return null;
    }
    case "chatInterrupt": {
      const rt = rtByChat(args[0]);
      rt.interrupted = true;
      for (const p of rt.prompts.values()) p.resolve?.({ decision: "deny" });
      return null;
    }
    case "chatAnswerPrompt": {
      const rt = rtByChat(args[0]);
      const p = rt.prompts.get(args[1]);
      if (!p) throw new ActionError("failed", "No such prompt");
      p.resolve?.(args[2]);
      return null;
    }
    case "chatConfigure": {
      const rt = rtByChat(args[0]);
      publish(rt, { kind: "config", ...args[1] });
      return null;
    }
    case "chatModels":
      rtByChat(args[0]);
      return MODELS;
    case "chatModelsCached":
      return { models: MODELS, at: now() };
    case "chatCommands":
      return [{ name: "compact", description: "Free up context", argumentHint: "" }, { name: "review", description: "Review a change", argumentHint: "<file>" }];
    case "chatUsage":
    case "chatStopTask":
      return null;
    case "chatBackgroundTask":
      return false;
    case "chatMcpStatus":
      return [{ name: "maomi-board", status: "connected", tools: 14, scope: "user" }, { name: "figma", status: "needs-auth", scope: "plugin" }];
    case "chatFindFiles":
      return ["src/main.rs", "src/lib.rs", "Cargo.toml"].filter((f) => f.includes(String(args[1] ?? "")));
    case "getTranscriptPage": {
      const [sessionId, req] = args;
      const entries = sessions.get(sessionId);
      if (!entries) return null;
      const end = Math.min(req?.before ?? entries.length, entries.length);
      const start = Math.max(0, end - (req?.limit ?? 40));
      return { entries: entries.slice(start, end), prevCursor: start > 0 ? start : null, fileBytes: entries.length * 400 };
    }
    case "getTranscriptBlock": {
      const [sessionId, ref] = args;
      const e = (sessions.get(sessionId) ?? []).find((x) => x.inputRef?.offset === ref.offset);
      return { ok: true, text: e?.input ?? "(fixture)", truncated: false, bytes: 10 };
    }
    default:
      throw new ActionError("not-allowed", `The action ${name} is not served`);
  }
}

// ---- HTTP ---------------------------------------------------------------------------------------------------
const sockets = new Set();
const broadcast = (msg) => {
  const frame = JSON.stringify(msg);
  for (const ws of sockets) if (ws.readyState === 1) ws.send(frame);
};

function csp(host) {
  return `default-src 'self'; connect-src 'self' ws://${host}; img-src 'self' data: blob:; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'`;
}

function hostOk(req) {
  return req.headers.host === `${HOST}:${PORT}` || req.headers.host === `localhost:${PORT}`;
}

function send(res, status, body, headers = {}) {
  res.writeHead(status, {
    "X-Content-Type-Options": "nosniff", "Referrer-Policy": "no-referrer", "X-Frame-Options": "DENY",
    "Content-Security-Policy": csp(res.req.headers.host), ...headers,
  });
  res.end(body);
}
const json = (res, status, obj, headers = {}) => send(res, status, JSON.stringify(obj), { "Content-Type": "application/json", "Cache-Control": "no-store", ...headers });

async function readBody(req) {
  const chunks = [];
  let size = 0;
  for await (const c of req) {
    size += c.length;
    if (size > 65536) throw new Error("too large");
    chunks.push(c);
  }
  return Buffer.concat(chunks).toString("utf8");
}

const server = createServer(async (req, res) => {
  try {
    if (!hostOk(req)) return send(res, 403, "");
    const url = new URL(req.url, `http://${req.headers.host}`);
    const path = url.pathname;
    if (req.method === "POST") {
      if (req.headers.origin !== `http://${req.headers.host}`) return send(res, 403, "");
      if (!String(req.headers["content-type"] ?? "").startsWith("application/json")) return send(res, 403, "");
    }
    if (path === "/api/session") {
      return json(res, 200, authed(req) ? { paired: true, device: { id: device.id, name: device.name } } : { paired: false });
    }
    if (path === "/api/pair" && req.method === "POST") {
      const t = now();
      while (posts.length && t - posts[0] > 60000) posts.shift();
      if (posts.length >= 10) return json(res, 429, { error: "rate-limited" });
      posts.push(t);
      let body;
      try {
        body = JSON.parse(await readBody(req));
      } catch {
        return json(res, 400, { error: "bad-request" });
      }
      if (body.code !== CODE || codeUsed) return json(res, 403, { error: "wrong-code" });
      codeUsed = true;
      const name = String(body.name ?? "Browser").replace(/[\u0000-\u001f]/g, "").slice(0, 40);
      const pairId = rid(16);
      pairs.set(pairId, { name, state: "waiting", delivered: false });
      console.log(`[mock] pairing request from "${name}": allowing in 2 s${process.env.MOCK_DENY ? " (will deny)" : ""}`);
      setTimeout(() => {
        const p = pairs.get(pairId);
        if (p) p.state = process.env.MOCK_DENY ? "denied" : "allowed";
      }, 2000);
      return json(res, 202, { pairId });
    }
    const pm = /^\/api\/pair\/([a-f0-9]+)$/.exec(path);
    if (pm) {
      const p = pairs.get(pm[1]);
      if (!p) return json(res, 200, { state: "expired" });
      if (p.state === "allowed") {
        if (p.delivered) return json(res, 200, { state: "expired" });
        p.delivered = true;
        device = { id: `d-${rid(8)}`, name: p.name, token: randomBytes(32).toString("base64url") };
        console.log(`[mock] device "${device.name}" paired`);
        return json(res, 200, { state: "allowed" }, { "Set-Cookie": `${COOKIE}=${device.token}; HttpOnly; SameSite=Strict; Path=/; Max-Age=5184000` });
      }
      return json(res, 200, { state: p.state });
    }
    if (path === "/api/unpair" && req.method === "POST") {
      if (!authed(req)) return send(res, 401, "");
      revoke();
      return send(res, 204, "", { "Cache-Control": "no-store" });
    }
    if (path === "/mock/revoke") {
      revoke();
      return send(res, 200, "revoked\n", { "Content-Type": "text/plain" });
    }
    if (path === "/mock/drop") {
      for (const ws of sockets) ws.terminate();
      return send(res, 200, "dropped\n", { "Content-Type": "text/plain" });
    }
    if (path.startsWith("/api/")) return send(res, authed(req) ? 404 : 401, "");
    // static files from dist/
    const rel = path === "/" ? "index.html" : path.replace(/^\//, "");
    const file = normalize(join(DIST, rel));
    if (!file.startsWith(DIST)) return send(res, 403, "");
    try {
      const data = await readFile(file);
      const ext = file.slice(file.lastIndexOf("."));
      // Asset names are fixed (no hashes), so the browser must revalidate on each load.
      return send(res, 200, data, { "Content-Type": MIME[ext] ?? "application/octet-stream", "Cache-Control": "no-cache" });
    } catch {
      return send(res, 404, "");
    }
  } catch (err) {
    console.error(err);
    send(res, 500, "");
  }
});

function revoke() {
  device = null;
  for (const ws of sockets) ws.close(4401, "revoked");
}

// ---- WebSocket ----------------------------------------------------------------------------------------------
const wss = new WebSocketServer({ noServer: true, maxPayload: 16 * 1024 * 1024 });
server.on("upgrade", (req, socket, head) => {
  const reject = (code) => {
    socket.write(`HTTP/1.1 ${code} X\r\nConnection: close\r\n\r\n`);
    socket.destroy();
  };
  if (!hostOk(req) || new URL(req.url, "http://x").pathname !== "/ws") return reject(403);
  if (req.headers.origin !== `http://${req.headers.host}`) return reject(403);
  if (!authed(req)) return reject(401);
  wss.handleUpgrade(req, socket, head, (ws) => wss.emit("connection", ws, req));
});

wss.on("connection", (ws) => {
  sockets.add(ws);
  let ready = false;
  ws.on("close", () => {
    sockets.delete(ws);
    for (const rt of runtimes.values()) rt.subs.delete(ws);
  });
  ws.on("message", async (data) => {
    let msg;
    try {
      msg = JSON.parse(String(data));
    } catch {
      return;
    }
    if (msg.type === "ready") {
      ready = true;
      ws.send(JSON.stringify({
        type: "init", protocolVersion: 1, host: { kind: "remote", version: "mock", capabilities: [] },
        theme: { skin: process.env.MOCK_SKIN ?? "mochi", mode: "dark" },
        remote: { device: { id: device.id, name: device.name }, panels: panels() },
      }));
      return;
    }
    if (msg.type !== "action" || !ready) return;
    const { requestId, action } = msg;
    try {
      const result = await handleAction(ws, action.name, action.args ?? []);
      ws.send(JSON.stringify({ type: "actionResult", requestId, ok: true, result }));
    } catch (err) {
      ws.send(JSON.stringify({ type: "actionResult", requestId, ok: false, error: { code: err.code ?? "failed", message: err.message } }));
    }
  });
});

seed();
server.listen(PORT, HOST, () => {
  console.log(`[mock] serving ${DIST}`);
  console.log(`[mock] open http://${HOST}:${PORT}/#pair=${CODE}   (pairing code ${CODE})`);
});
