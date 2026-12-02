// src/main.ts
import { execFile } from "node:child_process";
import { promises as fsp2 } from "node:fs";
import path2 from "node:path";
import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";

// src/chatHost.ts
import { randomBytes } from "node:crypto";

// src/chatTypes.ts
var CHAT_LIMITS = {
  /** Characters of one user message. */
  maxInputText: 1e5,
  /** Images attached to one user message. */
  maxInputImages: 8,
  /** Base64 characters of one attached or forwarded image (~3 MB of bytes). */
  maxImageBase64: 4e6,
  /** Characters of a tool result's text forwarded to the UI; the rest is cut. */
  maxToolResultText: 2e4,
  /** Characters of a tool call's input (JSON) forwarded to the UI; the rest is cut. */
  maxToolInput: 8e3,
  /** Characters of an error message forwarded to the UI. */
  maxErrorText: 2e3,
  /** Characters of a permission prompt's reason: a Maomi delete preview lists up to 15 paths and its notes. */
  maxPromptReason: 8e3,
  /** Chat sessions one host runs at once. */
  maxSessions: 8,
  modelMax: 64,
  pathMax: 4096,
  /** Characters of an editor selection sent as context. */
  maxSelectionText: 2e4,
  /** Characters of an @-file search. */
  maxFileQuery: 200,
  /** Files one @-file search lists. */
  maxFileResults: 30,
  /** Background tasks one `tasks` event lists. */
  maxTasks: 50,
  /** Characters of a background task's description. */
  maxTaskText: 300,
  /** Characters of a task or tool_use id the UI sends back. */
  maxTaskId: 128,
  /** Characters of an MCP server name. */
  maxMcpName: 128,
  /** MCP servers one status read lists. */
  maxMcpServers: 64
};
var CHAT_MCP_STATUSES = ["connected", "failed", "needs-auth", "pending", "disabled"];
var CHAT_EFFORTS = ["low", "medium", "high", "xhigh", "max"];
var CHAT_MODES = ["default", "acceptEdits", "plan", "auto"];
var CHAT_IMAGE_TYPES = ["image/png", "image/jpeg", "image/gif", "image/webp"];
var CHAT_PROMPT_DECISIONS = [
  "allow-once",
  "allow-session",
  "deny",
  "plan-auto-edits",
  "plan-manual",
  "answer"
];
var CHAT_ID_PATTERN = /^c-[a-z0-9]{6,32}$/;
var SESSION_PATTERN = /^[A-Za-z0-9][A-Za-z0-9_-]{0,127}$/;
var MODEL_PATTERN = /^[a-z0-9][a-z0-9._\-[\]]*$/;
var BASE64_PATTERN = /^[A-Za-z0-9+/]+={0,2}$/;
function isRecord(v) {
  if (typeof v !== "object" || v === null || Array.isArray(v)) return false;
  const proto = Object.getPrototypeOf(v);
  return proto === Object.prototype || proto === null;
}
function unknownKey(v, allowed, what) {
  const extra = Object.keys(v).find((k) => !allowed.includes(k));
  return extra === void 0 ? void 0 : `${what} has an unknown field "${extra.slice(0, 40)}"`;
}
function hasControl(s2) {
  return /[\u0000-\u001f]/.test(s2);
}
var CHAT_PROMPT_ID_PATTERN = /^p-[a-z0-9]{6,32}$/;
var MAX_ANSWER_TEXT = 2e3;
var MAX_ANSWERS = 8;
function parseChatPromptId(v) {
  return typeof v === "string" && CHAT_PROMPT_ID_PATTERN.test(v) ? { ok: true, value: v } : { ok: false, error: "promptId must be a prompt id" };
}
function parseChatPromptAnswer(v) {
  if (!isRecord(v)) return { ok: false, error: "answer must be an object" };
  const extra = unknownKey(v, ["decision", "message", "answers"], "answer");
  if (extra) return { ok: false, error: extra };
  if (!CHAT_PROMPT_DECISIONS.includes(v.decision))
    return { ok: false, error: `decision must be one of ${CHAT_PROMPT_DECISIONS.join(", ")}` };
  const out = { decision: v.decision };
  if (v.message !== void 0) {
    if (typeof v.message !== "string" || v.message.length > MAX_ANSWER_TEXT)
      return { ok: false, error: `message must be text of at most ${MAX_ANSWER_TEXT} characters` };
    out.message = v.message;
  }
  if (v.answers !== void 0) {
    if (!isRecord(v.answers)) return { ok: false, error: "answers must be an object" };
    const entries = Object.entries(v.answers);
    if (entries.length > MAX_ANSWERS) return { ok: false, error: `at most ${MAX_ANSWERS} answers` };
    const answers = /* @__PURE__ */ Object.create(null);
    for (const [q, a] of entries) {
      if (q.length > MAX_ANSWER_TEXT || typeof a !== "string" || a.length > MAX_ANSWER_TEXT)
        return { ok: false, error: "each answer must be text" };
      answers[q] = a;
    }
    out.answers = answers;
  }
  if (out.decision === "answer" && !out.answers) return { ok: false, error: "an answer needs answers" };
  return { ok: true, value: out };
}
var CHAT_TASK_ID_PATTERN = /^[A-Za-z0-9_-]+$/;
function parseChatTaskId(v, what = "taskId") {
  return typeof v === "string" && v.length <= CHAT_LIMITS.maxTaskId && CHAT_TASK_ID_PATTERN.test(v) ? { ok: true, value: v } : { ok: false, error: `${what} must be a task id` };
}
function parseChatMcpName(v) {
  return typeof v === "string" && v.trim() !== "" && v.length <= CHAT_LIMITS.maxMcpName && !hasControl(v) ? { ok: true, value: v } : { ok: false, error: "server must be an MCP server name" };
}
function parseChatId(v) {
  return typeof v === "string" && CHAT_ID_PATTERN.test(v) ? { ok: true, value: v } : { ok: false, error: "chatId must be a chat id" };
}
function parseChatCwd(v) {
  if (typeof v !== "string" || v === "" || v.length > CHAT_LIMITS.pathMax || hasControl(v))
    return { ok: false, error: "cwd must be a folder path" };
  return { ok: true, value: v };
}
function parseConfigFields(v, out) {
  if (v.model !== void 0) {
    if (typeof v.model !== "string" || v.model.length > CHAT_LIMITS.modelMax || !MODEL_PATTERN.test(v.model))
      return "model must be a model alias or id";
    out.model = v.model;
  }
  if (v.effort !== void 0) {
    if (!CHAT_EFFORTS.includes(v.effort))
      return `effort must be one of ${CHAT_EFFORTS.join(", ")}`;
    out.effort = v.effort;
  }
  if (v.mode !== void 0) {
    if (!CHAT_MODES.includes(v.mode))
      return `mode must be one of ${CHAT_MODES.join(", ")}`;
    out.mode = v.mode;
  }
  return void 0;
}
function parseChatConfig(v) {
  if (!isRecord(v)) return { ok: false, error: "config must be an object" };
  const extra = unknownKey(v, ["model", "effort", "mode"], "config");
  if (extra) return { ok: false, error: extra };
  const out = {};
  const error = parseConfigFields(v, out);
  if (error) return { ok: false, error };
  if (Object.keys(out).length === 0) return { ok: false, error: "config must change model, effort or mode" };
  return { ok: true, value: out };
}
function parseChatStartRequest(v) {
  if (!isRecord(v)) return { ok: false, error: "request must be an object" };
  const extra = unknownKey(v, ["cwd", "model", "effort", "mode", "resume"], "request");
  if (extra) return { ok: false, error: extra };
  const cwd = parseChatCwd(v.cwd);
  if (!cwd.ok) return cwd;
  const out = { cwd: cwd.value };
  const error = parseConfigFields(v, out);
  if (error) return { ok: false, error };
  if (v.resume !== void 0) {
    if (typeof v.resume !== "string" || !SESSION_PATTERN.test(v.resume))
      return { ok: false, error: "resume must be a session id" };
    out.resume = v.resume;
  }
  return { ok: true, value: out };
}
function parseChatImage(img) {
  if (!isRecord(img) || unknownKey(img, ["mediaType", "data"], "image"))
    return { ok: false, error: "each image must be {mediaType, data}" };
  if (!CHAT_IMAGE_TYPES.includes(img.mediaType))
    return { ok: false, error: `image mediaType must be one of ${CHAT_IMAGE_TYPES.join(", ")}` };
  if (typeof img.data !== "string" || img.data.length === 0 || img.data.length > CHAT_LIMITS.maxImageBase64 || !BASE64_PATTERN.test(img.data))
    return { ok: false, error: "image data must be base64 within the size limit" };
  return { ok: true, value: { mediaType: img.mediaType, data: img.data } };
}
function parseChatInput(v) {
  if (!isRecord(v)) return { ok: false, error: "input must be an object" };
  const extra = unknownKey(v, ["text", "images"], "input");
  if (extra) return { ok: false, error: extra };
  if (typeof v.text !== "string" || v.text.length > CHAT_LIMITS.maxInputText)
    return { ok: false, error: `text must be a string of at most ${CHAT_LIMITS.maxInputText} characters` };
  const out = { text: v.text };
  if (v.images !== void 0) {
    if (!Array.isArray(v.images) || v.images.length > CHAT_LIMITS.maxInputImages)
      return { ok: false, error: `images must be a list of at most ${CHAT_LIMITS.maxInputImages}` };
    const images = [];
    for (const img of v.images) {
      const parsed = parseChatImage(img);
      if (!parsed.ok) return parsed;
      images.push(parsed.value);
    }
    if (images.length > 0) out.images = images;
  }
  if (out.text.trim() === "" && out.images === void 0) return { ok: false, error: "input is empty" };
  return { ok: true, value: out };
}

// src/sdkMap.ts
var LOGGED_OUT_ERRORS = /* @__PURE__ */ new Set(["authentication_failed", "oauth_org_not_allowed"]);
function rec(v) {
  return typeof v === "object" && v !== null && !Array.isArray(v) ? v : void 0;
}
function s(v) {
  return typeof v === "string" ? v : "";
}
function n(v) {
  return typeof v === "number" && Number.isFinite(v) ? v : 0;
}
function clip(text2, max) {
  return text2.length > max ? { text: text2.slice(0, max), truncated: true } : { text: text2, truncated: false };
}
function parentOf(m) {
  const p = s(m.parent_tool_use_id);
  return p ? { parentToolUseId: p } : {};
}
function newSdkMapContext() {
  return { streaming: /* @__PURE__ */ new Map() };
}
function mapSdkMessage(raw, ctx) {
  const m = rec(raw);
  if (!m) return { events: [], signal: void 0 };
  const sessionId = s(m.session_id) || void 0;
  const out = (events, signal = void 0) => sessionId ? { events, signal, sessionId } : { events, signal };
  switch (m.type) {
    case "system":
      return out(mapSystem(m));
    case "stream_event":
      return out(mapStreamEvent(m, ctx));
    case "assistant": {
      const error = s(m.error);
      if (LOGGED_OUT_ERRORS.has(error)) return out([], "logged-out");
      return out(mapAssistant(m));
    }
    case "user":
      return out(mapToolResults(m));
    case "rate_limit_event":
      return out(mapRateLimit(m));
    case "result":
      return out([mapResult(m)], "turn-end");
    default:
      return out([]);
  }
}
function mapSystem(m) {
  if (m.subtype === "init") {
    return [
      {
        kind: "init",
        sessionId: s(m.session_id),
        model: s(m.model),
        cwd: s(m.cwd),
        permissionMode: s(m.permissionMode),
        claudeVersion: s(m.claude_code_version),
        authSource: s(m.apiKeySource)
      }
    ];
  }
  if (m.subtype === "api_retry") {
    return [
      { kind: "retry", attempt: n(m.attempt), maxRetries: n(m.max_retries), delayMs: n(m.retry_delay_ms) }
    ];
  }
  if (m.subtype === "background_tasks_changed") return [{ kind: "tasks", tasks: mapTasks(m.tasks) }];
  return [];
}
function mapTasks(raw) {
  if (!Array.isArray(raw)) return [];
  const out = [];
  for (const v of raw) {
    const t = rec(v);
    const id = s(t?.task_id);
    const type = s(t?.task_type);
    if (!t || !id || id.length > CHAT_LIMITS.maxTaskId || t.ambient === true) continue;
    if (type === "local_agent" || s(t.subagent_type)) continue;
    out.push({ id, type, description: clip(s(t.description), CHAT_LIMITS.maxTaskText).text });
    if (out.length >= CHAT_LIMITS.maxTasks) break;
  }
  return out;
}
function mapStreamEvent(m, ctx) {
  const ev = rec(m.event);
  if (!ev) return [];
  const thread = s(m.parent_tool_use_id);
  if (ev.type === "message_start") {
    const id = s(rec(ev.message)?.id);
    if (id) ctx.streaming.set(thread, id);
    return [];
  }
  if (ev.type !== "content_block_delta") return [];
  const delta = rec(ev.delta);
  if (!delta || delta.type !== "text_delta") return [];
  const text2 = s(delta.text);
  if (!text2) return [];
  const messageId = ctx.streaming.get(thread) ?? "";
  return [{ kind: "textDelta", messageId, index: n(ev.index), text: text2, ...parentOf(m) }];
}
function mapAssistant(m) {
  const message = rec(m.message);
  if (!message) return [];
  const content = Array.isArray(message.content) ? message.content : [];
  const blocks = [];
  for (const raw of content) {
    const b = rec(raw);
    if (!b) continue;
    if (b.type === "text" && s(b.text)) blocks.push({ type: "text", text: s(b.text) });
    else if (b.type === "thinking" && s(b.thinking)) blocks.push({ type: "thinking", text: s(b.thinking) });
    else if (b.type === "tool_use") {
      let json = "";
      try {
        json = JSON.stringify(b.input ?? {});
      } catch {
        json = "{}";
      }
      const c = clip(json, CHAT_LIMITS.maxToolInput);
      blocks.push({ type: "toolUse", id: s(b.id), name: s(b.name), input: c.text, truncated: c.truncated });
    }
  }
  if (blocks.length === 0) return [];
  return [{ kind: "assistant", messageId: s(message.id), model: s(message.model), blocks, ...parentOf(m) }];
}
function mapToolResults(m) {
  const message = rec(m.message);
  const content = message && Array.isArray(message.content) ? message.content : [];
  const events = [];
  for (const raw of content) {
    const b = rec(raw);
    if (!b || b.type !== "tool_result") continue;
    const parts = typeof b.content === "string" ? [{ type: "text", text: b.content }] : b.content;
    let text2 = "";
    const images = [];
    for (const p of Array.isArray(parts) ? parts : []) {
      const part = rec(p);
      if (!part) continue;
      if (part.type === "text") text2 += (text2 ? "\n" : "") + s(part.text);
      else if (part.type === "image") {
        const img = resultImage(rec(part.source));
        if (img) images.push(img);
      }
    }
    const c = clip(text2, CHAT_LIMITS.maxToolResultText);
    events.push({
      kind: "toolResult",
      toolUseId: s(b.tool_use_id),
      isError: b.is_error === true,
      text: c.text,
      truncated: c.truncated,
      images,
      ...parentOf(m)
    });
  }
  return events;
}
var IMAGE_TYPES = /* @__PURE__ */ new Set(["image/png", "image/jpeg", "image/gif", "image/webp"]);
function resultImage(source) {
  if (!source || source.type !== "base64") return void 0;
  const mediaType = s(source.media_type);
  const data = s(source.data);
  if (!IMAGE_TYPES.has(mediaType) || !data) return void 0;
  if (data.length > CHAT_LIMITS.maxImageBase64)
    return { mediaType, omittedBytes: Math.floor(data.length * 3 / 4) };
  return { mediaType, data };
}
function mapRateLimit(m) {
  const info = rec(m.rate_limit_info);
  if (!info) return [];
  const ev = {
    kind: "rateLimit",
    window: s(info.rateLimitType) || "unknown",
    status: s(info.status)
  };
  if (typeof info.utilization === "number") ev.utilization = info.utilization;
  if (typeof info.resetsAt === "number") ev.resetsAt = info.resetsAt;
  return [ev];
}
var HOUR_MS = 36e5;
var FIVE_MIN_MS = 3e5;
function mapResult(m) {
  const models = [];
  const usage = rec(m.modelUsage);
  let wrote1h = false;
  let wrote5m = false;
  for (const [model, raw] of Object.entries(usage ?? {})) {
    const u = rec(raw);
    if (!u) continue;
    if (n(u.cacheCreationEphemeral1hInputTokens) > 0) wrote1h = true;
    if (n(u.cacheCreationEphemeral5mInputTokens) > 0) wrote5m = true;
    models.push({
      model,
      inputTokens: n(u.inputTokens),
      outputTokens: n(u.outputTokens),
      cacheReadTokens: n(u.cacheReadInputTokens),
      cacheWriteTokens: n(u.cacheCreationInputTokens),
      costUsd: n(u.costUSD)
    });
  }
  const errors = (Array.isArray(m.errors) ? m.errors : []).filter((e) => typeof e === "string").map((e) => clip(e, CHAT_LIMITS.maxErrorText).text);
  const ev = {
    kind: "turnEnd",
    ok: m.subtype === "success" && m.is_error !== true,
    subtype: s(m.subtype),
    durationMs: n(m.duration_ms),
    costUsd: n(m.total_cost_usd),
    models,
    errors
  };
  if (wrote1h) ev.cacheTtlMs = HOUR_MS;
  else if (wrote5m) ev.cacheTtlMs = FIVE_MIN_MS;
  return ev;
}

// src/sdkUsage.ts
function rec2(v) {
  return typeof v === "object" && v !== null && !Array.isArray(v) ? v : void 0;
}
var FIXED_WINDOWS = [
  ["five_hour", "5h", "5-hour"],
  ["seven_day", "7d", "7-day"],
  ["seven_day_opus", "Opus", "Opus 7-day"],
  ["seven_day_sonnet", "Sonnet", "Sonnet 7-day"]
];
var MAX_MODEL_ROWS = 6;
var MAX_LABEL = 40;
function percentOf(v) {
  return typeof v === "number" && Number.isFinite(v) ? Math.max(0, v) : null;
}
function isoMs(v) {
  if (typeof v !== "string") return void 0;
  const ms = Date.parse(v);
  return Number.isFinite(ms) ? ms : void 0;
}
function windowOf(id, short, label, raw) {
  const w = { id, short, label, percent: percentOf(raw.utilization_precise) ?? percentOf(raw.utilization) };
  const at = isoMs(raw.resets_at);
  if (at !== void 0) w.resetsAt = at;
  return w;
}
function mapUsageWindows(raw) {
  const m = rec2(raw);
  const limits = rec2(m?.rate_limits);
  if (!m || m.rate_limits_available !== true || !limits) return void 0;
  const out = [];
  for (const [key, short, label] of FIXED_WINDOWS) {
    const w = rec2(limits[key]);
    if (w) out.push(windowOf(key, short, label, w));
  }
  const scoped = Array.isArray(limits.model_scoped) ? limits.model_scoped : [];
  for (const row of scoped.slice(0, MAX_MODEL_ROWS)) {
    const w = rec2(row);
    const name = typeof w?.display_name === "string" ? w.display_name.trim().slice(0, MAX_LABEL) : "";
    if (w && name) out.push(windowOf(`model:${name}`, name, `${name} 7-day`, w));
  }
  return out;
}
function mapContextUsage(raw) {
  const m = rec2(raw);
  if (!m) return void 0;
  const tokens = m.totalTokens;
  const max = m.maxTokens;
  if (typeof tokens !== "number" || typeof max !== "number" || !(max > 0)) return void 0;
  return { tokens, maxTokens: max, percent: Math.max(0, tokens / max * 100) };
}

// src/chatHost.ts
var CHAT_USAGE_MIN_INTERVAL_MS = 1e4;
var CHAT_USAGE_LIVE_INTERVAL_MS = 5e3;
var ChatError = class extends Error {
  constructor(code, message) {
    super(message);
    this.code = code;
    this.name = "ChatError";
  }
  code;
};
var SESSION_ENV_PREFIXES = ["CLAUDECODE", "CLAUDE_CODE_", "CLAUDE_PID"];
var KEEP_ENV = /* @__PURE__ */ new Set(["CLAUDE_CODE_USE_BEDROCK", "CLAUDE_CODE_USE_VERTEX", "CLAUDE_CODE_USE_FOUNDRY"]);
function chatEnv(env) {
  const out = {};
  for (const [k, v] of Object.entries(env)) {
    if (v === void 0) continue;
    if (!KEEP_ENV.has(k) && SESSION_ENV_PREFIXES.some((p) => k.startsWith(p))) continue;
    out[k] = v;
  }
  return out;
}
var InputQueue = class {
  items = [];
  waiter;
  ended = false;
  push(item) {
    if (this.ended) return;
    if (this.waiter) {
      const w = this.waiter;
      this.waiter = void 0;
      w({ value: item, done: false });
    } else this.items.push(item);
  }
  end() {
    this.ended = true;
    if (this.waiter) {
      const w = this.waiter;
      this.waiter = void 0;
      w({ value: void 0, done: true });
    }
  }
  [Symbol.asyncIterator]() {
    return {
      next: () => {
        if (this.items.length > 0) return Promise.resolve({ value: this.items.shift(), done: false });
        if (this.ended) return Promise.resolve({ value: void 0, done: true });
        return new Promise((resolve) => this.waiter = resolve);
      },
      return: () => {
        this.end();
        return Promise.resolve({ value: void 0, done: true });
      }
    };
  }
};
var MAX_COMMANDS = 200;
function mapCommands(raw) {
  const byName = /* @__PURE__ */ new Map();
  for (const r of Array.isArray(raw) ? raw.slice(0, MAX_COMMANDS) : []) {
    if (!r || typeof r !== "object") continue;
    const c = r;
    const name = text(c.name, 80).replace(/^\//, "");
    if (!name || /\s/.test(name) || byName.has(name)) continue;
    byName.set(name, { name, description: text(c.description, 300), argumentHint: text(c.argumentHint, 80) });
  }
  return [...byName.values()].sort((a, b) => a.name.localeCompare(b.name));
}
var MAX_MODELS = 16;
var MODELS_TIMEOUT_MS = 2e4;
function withTimeout(p, ms, message) {
  let timer;
  const timeout = new Promise((_, reject) => {
    timer = setTimeout(() => reject(new Error(message)), ms);
  });
  return Promise.race([p, timeout]).finally(() => clearTimeout(timer));
}
function mapModels(raw) {
  const out = [];
  for (const r of Array.isArray(raw) ? raw.slice(0, MAX_MODELS) : []) {
    if (!r || typeof r !== "object") continue;
    const m = r;
    const value = text(m.value, CHAT_LIMITS.modelMax);
    if (!value) continue;
    const info = {
      value,
      displayName: text(m.displayName, 80) || value,
      description: text(m.description, 200),
      efforts: (Array.isArray(m.supportedEffortLevels) ? m.supportedEffortLevels : []).filter(
        (e) => CHAT_EFFORTS.includes(e)
      )
    };
    if (typeof m.supportsAutoMode === "boolean") info.autoMode = m.supportsAutoMode;
    const resolved = text(m.resolvedModel, CHAT_LIMITS.modelMax);
    if (resolved) info.resolvedModel = resolved;
    out.push(info);
  }
  return out;
}
function mapMcpServers(raw) {
  const out = [];
  for (const r of Array.isArray(raw) ? raw.slice(0, CHAT_LIMITS.maxMcpServers) : []) {
    if (!r || typeof r !== "object") continue;
    const m = r;
    const name = text(m.name, CHAT_LIMITS.maxMcpName);
    const status = m.status;
    if (!name || !CHAT_MCP_STATUSES.includes(status)) continue;
    const server = { name, status };
    if (Array.isArray(m.tools)) server.tools = m.tools.length;
    const error = text(m.error, 300);
    if (error) server.error = error;
    const scope = text(m.source, 40) || text(m.scope, 40);
    if (scope) server.scope = scope;
    out.push(server);
  }
  return out.sort((a, b) => a.name.localeCompare(b.name));
}
var PLAN_TOOL = "ExitPlanMode";
var QUESTION_TOOL = "AskUserQuestion";
var DENY_MESSAGE = "Denied in the Maomi chat.";
function text(v, max) {
  return typeof v === "string" ? v.slice(0, max) : "";
}
function questionsOf(input) {
  const list = Array.isArray(input.questions) ? input.questions : [];
  const out = [];
  for (const raw of list.slice(0, 4)) {
    if (!raw || typeof raw !== "object") continue;
    const q = raw;
    const options = (Array.isArray(q.options) ? q.options : []).slice(0, 6).filter((o) => !!o && typeof o === "object").map((o) => ({ label: text(o.label, 200), description: text(o.description, 600) })).filter((o) => o.label);
    const question = text(q.question, 600);
    if (question)
      out.push({ question, header: text(q.header, 40), multiSelect: q.multiSelect === true, options });
  }
  return out;
}
function chatPromptOf(id, toolName, input, opts, parentToolUseId) {
  let json = "{}";
  try {
    json = JSON.stringify(input);
  } catch {
  }
  const kind = toolName === PLAN_TOOL ? "plan" : toolName === QUESTION_TOOL ? "question" : "tool";
  const prompt = {
    id,
    kind,
    toolName,
    input: json.slice(0, CHAT_LIMITS.maxToolInput),
    canAllowSession: Array.isArray(opts.suggestions) && opts.suggestions.length > 0
  };
  if (text(opts.title, 300)) prompt.title = text(opts.title, 300);
  if (text(opts.decisionReason, CHAT_LIMITS.maxPromptReason))
    prompt.reason = text(opts.decisionReason, CHAT_LIMITS.maxPromptReason);
  if (text(opts.blockedPath, CHAT_LIMITS.pathMax))
    prompt.blockedPath = text(opts.blockedPath, CHAT_LIMITS.pathMax);
  if (kind === "plan") prompt.plan = text(input.plan, 2e4);
  if (kind === "question") prompt.questions = questionsOf(input);
  if (parentToolUseId) prompt.parentToolUseId = parentToolUseId;
  return prompt;
}
function chatPromptResult(pending, answer) {
  const deny = { behavior: "deny", message: answer.message?.trim() || DENY_MESSAGE };
  switch (answer.decision) {
    case "deny":
      return deny;
    case "allow-once":
      return { behavior: "allow", updatedInput: pending.input };
    case "allow-session":
      return {
        behavior: "allow",
        updatedInput: pending.input,
        updatedPermissions: pending.suggestions.filter((s2) => !!s2 && typeof s2 === "object").map((s2) => ({ ...s2, destination: "session" }))
      };
    case "plan-auto-edits":
    case "plan-manual":
      if (pending.toolName !== PLAN_TOOL) return deny;
      return {
        behavior: "allow",
        updatedInput: pending.input,
        updatedPermissions: [
          {
            type: "setMode",
            mode: answer.decision === "plan-auto-edits" ? "acceptEdits" : "default",
            destination: "session"
          }
        ]
      };
    case "answer":
      if (pending.toolName !== QUESTION_TOOL || !answer.answers) return deny;
      return { behavior: "allow", updatedInput: { ...pending.input, answers: { ...answer.answers } } };
  }
}
var ChatHost = class {
  constructor(options) {
    this.options = options;
  }
  options;
  chats = /* @__PURE__ */ new Map();
  sdk;
  disposed = false;
  /** Starts a chat; it waits in state `idle` for the first `send`. */
  async start(request) {
    if (this.disposed) throw new ChatError("closed", "The chat host is shut down.");
    if (!this.options.allowCwd(request.cwd))
      throw new ChatError("not-allowed", "Chats run only in a folder open in this window.");
    if (this.chats.size >= CHAT_LIMITS.maxSessions)
      throw new ChatError(
        "too-many",
        `At most ${CHAT_LIMITS.maxSessions} chats run at once; close one first.`
      );
    const claudePath2 = await this.options.claudePath();
    if (!claudePath2)
      throw new ChatError(
        "no-cli",
        "Claude Code is not installed: Maomi needs the `claude` command to run chats."
      );
    let sdk;
    try {
      sdk = await (this.sdk ??= this.options.loadSdk());
    } catch (err) {
      this.sdk = void 0;
      throw new ChatError(
        "sdk-missing",
        `The Claude Agent SDK could not load: ${String(err?.message ?? err)}`
      );
    }
    const id = this.options.newId?.() ?? `c-${randomBytes(8).toString("hex")}`;
    const input = new InputQueue();
    const options = {
      cwd: request.cwd,
      pathToClaudeCodeExecutable: claudePath2,
      env: chatEnv(this.options.env?.() ?? process.env),
      includePartialMessages: true,
      settingSources: ["user", "project", "local"],
      systemPrompt: { type: "preset", preset: "claude_code" },
      permissionMode: request.mode ?? "default"
    };
    if (request.model) options.model = request.model;
    if (request.effort) options.effort = request.effort;
    if (request.resume) options.resume = request.resume;
    let chat;
    options.canUseTool = (toolName, toolInput, opts) => chat ? this.ask(chat, toolName, toolInput, opts) : Promise.resolve({ behavior: "deny", message: DENY_MESSAGE });
    const query = sdk.query({ prompt: input, options });
    chat = { id, seq: 0, state: "starting", input, query, prompts: /* @__PURE__ */ new Map(), usageAt: 0, liveAt: 0, usageBusy: false };
    this.chats.set(id, chat);
    this.setState(chat, "idle");
    void this.run(chat);
    return { chatId: id };
  }
  /** Sends one user message; the answer streams as events. */
  async send(chatId, input) {
    const chat = this.live(chatId);
    const content = [];
    for (const img of input.images ?? [])
      content.push({ type: "image", source: { type: "base64", media_type: img.mediaType, data: img.data } });
    if (input.text.trim() !== "") content.push({ type: "text", text: input.text });
    chat.input.push({
      type: "user",
      message: { role: "user", content },
      parent_tool_use_id: null,
      session_id: chat.sessionId ?? ""
    });
    this.setState(chat, "working");
  }
  /**
   * Reads the usage now (context fill, plan windows) and pushes it as a `usage` event, so a chat that just opened or
   * resumed shows its strip before its first turn ends.
   */
  async usage(chatId) {
    await this.refreshUsage(this.live(chatId));
    return null;
  }
  /** The models the account offers, with their effort levels (asked once per chat). */
  async models(chatId) {
    const chat = this.live(chatId);
    if (typeof chat.query.supportedModels !== "function")
      throw new ChatError("unsupported", "This Claude Agent SDK cannot list models.");
    chat.models ??= withTimeout(
      chat.query.supportedModels(),
      MODELS_TIMEOUT_MS,
      "Claude did not list its models in time."
    ).then(mapModels);
    try {
      return await chat.models;
    } catch (err) {
      chat.models = void 0;
      throw err;
    }
  }
  /** The slash commands the chat offers (asked once per chat). */
  async commands(chatId) {
    const chat = this.live(chatId);
    if (typeof chat.query.supportedCommands !== "function")
      throw new ChatError("unsupported", "This Claude Agent SDK cannot list commands.");
    chat.commands ??= withTimeout(
      chat.query.supportedCommands(),
      MODELS_TIMEOUT_MS,
      "Claude did not list its commands in time."
    ).then(mapCommands);
    try {
      return await chat.commands;
    } catch (err) {
      chat.commands = void 0;
      throw err;
    }
  }
  /** Changes the model, effort or permission mode of a running chat; a `config` event confirms each change. */
  async configure(chatId, config) {
    const chat = this.live(chatId);
    const q = chat.query;
    const need = (fn, what) => {
      if (typeof fn !== "function")
        throw new ChatError("unsupported", `This Claude Agent SDK cannot change the ${what}.`);
    };
    if (config.model !== void 0) need(q.setModel, "model");
    if (config.effort !== void 0) need(q.applyFlagSettings, "effort");
    if (config.mode !== void 0) need(q.setPermissionMode, "permission mode");
    const done = { kind: "config" };
    try {
      if (config.model !== void 0) {
        await q.setModel(config.model === "default" ? void 0 : config.model);
        done.model = config.model;
      }
      if (config.effort !== void 0) {
        await q.applyFlagSettings({ effortLevel: config.effort });
        done.effort = config.effort;
      }
      if (config.mode !== void 0) {
        await q.setPermissionMode(config.mode);
        done.mode = config.mode;
      }
    } finally {
      if (Object.keys(done).length > 1) this.emit(chat, done);
    }
  }
  /** The running chat of a Claude session, if this host runs it (Agent HQ shows it in the Maomi panel). */
  chatOfSession(sessionId) {
    for (const chat of this.chats.values()) if (chat.sessionId === sessionId) return chat.id;
    return void 0;
  }
  /** Stops the running turn; the chat stays open. Open prompts end as cancelled (denied). */
  async interrupt(chatId) {
    const chat = this.live(chatId);
    if (chat.state !== "working") return;
    this.cancelPrompts(chat);
    await chat.query.interrupt();
  }
  /** The chat's MCP servers with their status (read fresh each time: a reconnect changes it). */
  async mcpStatus(chatId) {
    const q = this.live(chatId).query;
    if (typeof q.mcpServerStatus !== "function")
      throw new ChatError("unsupported", "This Claude Agent SDK cannot list MCP servers.");
    return mapMcpServers(
      await withTimeout(
        q.mcpServerStatus(),
        MODELS_TIMEOUT_MS,
        "Claude did not list its MCP servers in time."
      )
    );
  }
  /** Reconnects one MCP server (after a rebuild of its code, say). */
  async mcpReconnect(chatId, server) {
    const q = this.live(chatId).query;
    if (typeof q.reconnectMcpServer !== "function")
      throw new ChatError("unsupported", "This Claude Agent SDK cannot reconnect MCP servers.");
    await withTimeout(
      q.reconnectMcpServer(server),
      MODELS_TIMEOUT_MS,
      `${server} did not reconnect in time.`
    );
  }
  /** Turns one MCP server on or off for this chat. */
  async mcpToggle(chatId, server, enabled) {
    const q = this.live(chatId).query;
    if (typeof q.toggleMcpServer !== "function")
      throw new ChatError("unsupported", "This Claude Agent SDK cannot turn MCP servers on or off.");
    await withTimeout(
      q.toggleMcpServer(server, enabled),
      MODELS_TIMEOUT_MS,
      `${server} did not change in time.`
    );
  }
  /** Stops one of the chat's background tasks (the SDK's `stopTask`); its `tasks` event drops it. */
  async stopTask(chatId, taskId) {
    const q = this.live(chatId).query;
    if (typeof q.stopTask !== "function")
      throw new ChatError("unsupported", "This Claude Agent SDK cannot stop background tasks.");
    await q.stopTask(taskId);
  }
  /**
   * Moves a running foreground call to the background (Ctrl+B; the SDK's `backgroundTasks`): the one `toolUseId`
   * started, or every foreground task without one. False when `toolUseId` matched no foreground task.
   */
  async backgroundTask(chatId, toolUseId) {
    const chat = this.live(chatId);
    if (chat.state !== "working") return false;
    const q = chat.query;
    if (typeof q.backgroundTasks !== "function")
      throw new ChatError("unsupported", "This Claude Agent SDK cannot move tasks to the background.");
    return q.backgroundTasks(toolUseId);
  }
  /** Answers one of the chat's own prompts. An unknown or already answered prompt is a no-op. */
  async answerPrompt(chatId, promptId, answer) {
    const chat = this.live(chatId);
    const pending = chat.prompts.get(promptId);
    if (!pending) return;
    chat.prompts.delete(promptId);
    const result = chatPromptResult(pending, answer);
    pending.resolve(result);
    this.emit(chat, {
      kind: "promptDone",
      id: promptId,
      outcome: result.behavior === "allow" ? "allowed" : "denied"
    });
  }
  /** `canUseTool`: show the prompt and wait for the answer, a stop, or the SDK's own abort. */
  ask(chat, toolName, input, opts) {
    const id = `p-${randomBytes(6).toString("hex")}`;
    const parent = typeof opts.parentToolUseId === "string" ? opts.parentToolUseId : void 0;
    const prompt = chatPromptOf(id, toolName, input ?? {}, opts, parent);
    return new Promise((resolve) => {
      chat.prompts.set(id, {
        toolName,
        input: input ?? {},
        suggestions: Array.isArray(opts.suggestions) ? opts.suggestions : [],
        resolve
      });
      const signal = opts.signal;
      signal?.addEventListener(
        "abort",
        () => {
          if (!chat.prompts.delete(id)) return;
          resolve({ behavior: "deny", message: DENY_MESSAGE });
          this.emit(chat, { kind: "promptDone", id, outcome: "cancelled" });
        },
        { once: true }
      );
      this.emit(chat, { kind: "prompt", prompt });
    });
  }
  cancelPrompts(chat) {
    for (const [id, p] of chat.prompts) {
      p.resolve({ behavior: "deny", message: DENY_MESSAGE, interrupt: true });
      this.emit(chat, { kind: "promptDone", id, outcome: "cancelled" });
    }
    chat.prompts.clear();
  }
  /** Ends a chat and its CLI process. Closing an unknown or closed chat is a no-op. */
  async close(chatId) {
    const chat = this.chats.get(chatId);
    if (!chat) return;
    this.finish(chat, "closed");
  }
  dispose() {
    this.disposed = true;
    for (const chat of this.chats.values()) this.finish(chat, "closed");
  }
  /** A running chat; ended chats leave the map in {@link finish}, so their ids answer `unknown-chat`. */
  live(chatId) {
    const chat = this.chats.get(chatId);
    if (!chat) throw new ChatError("unknown-chat", "That chat is not running; start a new one.");
    return chat;
  }
  async run(chat) {
    const ctx = newSdkMapContext();
    try {
      for await (const raw of chat.query) {
        const mapped = mapSdkMessage(raw, ctx);
        if (mapped.sessionId) chat.sessionId = mapped.sessionId;
        for (const event of mapped.events) this.emit(chat, event);
        if (mapped.signal === "logged-out") {
          this.finish(
            chat,
            "logged-out",
            "You're logged out of Claude Code. Run `claude`, then `/login`, and retry."
          );
          return;
        }
        if (mapped.signal === "turn-end") {
          if (chat.state === "working") this.setState(chat, "idle");
          void this.refreshUsage(chat);
        } else if (chat.state === "working" && raw?.type === "user") {
          const now = (this.options.now ?? Date.now)();
          if (now - chat.liveAt >= CHAT_USAGE_LIVE_INTERVAL_MS) void this.refreshUsage(chat);
        }
      }
      this.finish(chat, "closed");
    } catch (err) {
      if (chat.state === "logged-out" || chat.state === "closed") return;
      const message = String(err?.message ?? err).slice(0, CHAT_LIMITS.maxErrorText);
      this.options.log?.("warn", `Chat ${chat.id} ended with an error: ${message}`);
      this.finish(chat, "error", message);
    }
  }
  /**
   * Reads the context fill and (throttled) the plan windows, and pushes them as one `usage` event. Either call may
   * be missing from an older SDK or fail; the strip then keeps the rate-limit events and the status line values.
   */
  async refreshUsage(chat) {
    if (chat.usageBusy) return;
    chat.usageBusy = true;
    chat.liveAt = (this.options.now ?? Date.now)();
    const q = chat.query;
    const event = { kind: "usage" };
    try {
      if (typeof q.getContextUsage === "function") {
        try {
          const context = mapContextUsage(await q.getContextUsage({ detail: "summary" }));
          if (context) event.context = context;
        } catch (err) {
          this.options.log?.(
            "debug",
            `Chat ${chat.id} context usage: ${String(err?.message ?? err)}`
          );
        }
      }
      const now = (this.options.now ?? Date.now)();
      const usage = q.usage_EXPERIMENTAL_MAY_CHANGE_DO_NOT_RELY_ON_THIS_API_YET;
      if (typeof usage === "function" && now - chat.usageAt >= CHAT_USAGE_MIN_INTERVAL_MS) {
        chat.usageAt = now;
        try {
          const windows = mapUsageWindows(await usage.call(q, { skipBehaviors: true }));
          if (windows) event.windows = windows;
        } catch (err) {
          this.options.log?.("debug", `Chat ${chat.id} usage: ${String(err?.message ?? err)}`);
        }
      }
    } finally {
      chat.usageBusy = false;
    }
    if (!this.chats.has(chat.id)) return;
    if (event.context || event.windows) this.emit(chat, event);
  }
  finish(chat, state, message) {
    if (chat.state === "closed" || chat.state === "logged-out" || chat.state === "error") return;
    this.cancelPrompts(chat);
    this.setState(chat, state, message);
    chat.input.end();
    try {
      chat.query.close();
    } catch (err) {
      this.options.log?.("debug", `Chat ${chat.id} close: ${String(err?.message ?? err)}`);
    }
    this.chats.delete(chat.id);
  }
  setState(chat, state, message) {
    if (chat.state === state && message === void 0) return;
    chat.state = state;
    this.emit(chat, message === void 0 ? { kind: "state", state } : { kind: "state", state, message });
  }
  emit(chat, event) {
    chat.seq += 1;
    try {
      this.options.post({ type: "chatEvent", chatId: chat.id, seq: chat.seq, event });
    } catch (err) {
      this.options.log?.("warn", `Chat event post failed: ${String(err?.message ?? err)}`);
    }
  }
};

// src/sdkInstall.ts
import { promises as fsp } from "node:fs";
import path from "node:path";

// src/version.ts
function parseClaudeVersion(stdout) {
  const m = /(\d+)\.(\d+)\.(\d+)/.exec(stdout);
  return m ? [Number(m[1]), Number(m[2]), Number(m[3])] : null;
}

// src/sdkInstall.ts
var CHAT_SDK_PACKAGE = "@anthropic-ai/claude-agent-sdk";
var CHAT_SDK_VERSION = "0.3.332";
function chatSdkDir(maomiDataDir) {
  return path.join(maomiDataDir, "sdk");
}
function packageDir(dir) {
  return path.join(dir, "node_modules", ...CHAT_SDK_PACKAGE.split("/"));
}
function chatSdkEntry(dir) {
  return path.join(packageDir(dir), "sdk.mjs");
}
async function readJson(file) {
  try {
    const v = JSON.parse(await fsp.readFile(file, "utf8"));
    return v && typeof v === "object" && !Array.isArray(v) ? v : null;
  } catch {
    return null;
  }
}
function versionLess(a, b) {
  const x = parseClaudeVersion(a);
  const y = parseClaudeVersion(b);
  if (!x || !y) return false;
  for (let i = 0; i < 3; i++) if (x[i] !== y[i]) return x[i] < y[i];
  return false;
}
async function chatSdkStatus(dir) {
  const pkg = await readJson(path.join(packageDir(dir), "package.json"));
  const version = typeof pkg?.version === "string" ? pkg.version : void 0;
  if (!version) return { status: "missing" };
  try {
    await fsp.access(chatSdkEntry(dir));
  } catch {
    return { status: "missing" };
  }
  const manifest = await readJson(path.join(packageDir(dir), "manifest.json"));
  const out = { status: versionLess(version, CHAT_SDK_VERSION) ? "outdated" : "ready", version };
  if (typeof manifest?.version === "string") out.cliVersion = manifest.version;
  return out;
}
var CHAT_SDK_NPM_ARGS = [
  "install",
  "--omit=optional",
  "--ignore-scripts",
  "--no-audit",
  "--no-fund",
  "--loglevel=error"
];
async function installChatSdk(dir, runNpm, version = CHAT_SDK_VERSION) {
  if (!VERSION_PATTERN.test(version)) throw new Error(`Not an SDK version: ${version.slice(0, 40)}`);
  await fsp.mkdir(dir, { recursive: true });
  const manifest = {
    name: "maomi-chat-sdk",
    private: true,
    description: "The Claude Agent SDK for the Maomi chat panel, installed on first use.",
    dependencies: { [CHAT_SDK_PACKAGE]: version }
  };
  await fsp.writeFile(path.join(dir, "package.json"), `${JSON.stringify(manifest, null, 2)}
`, "utf8");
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
var VERSION_PATTERN = /^\d{1,4}\.\d{1,4}\.\d{1,6}$/;
var CHAT_SDK_CHECK_EVERY_MS = 24 * 60 * 60 * 1e3;
var CHECK_FILE = ".update-check";
async function claimChatSdkCheck(dir, now) {
  const file = path.join(dir, CHECK_FILE);
  let last = 0;
  try {
    last = Number((await fsp.readFile(file, "utf8")).trim()) || 0;
  } catch {
  }
  if (now - last < CHAT_SDK_CHECK_EVERY_MS && last <= now) return false;
  await fsp.mkdir(dir, { recursive: true });
  await fsp.writeFile(file, String(now), "utf8");
  return true;
}
async function latestChatSdkVersion(dir, runNpm) {
  const { code, stdout } = await runNpm(["view", CHAT_SDK_PACKAGE, "version"], dir);
  const v = (stdout ?? "").trim();
  return code === 0 && VERSION_PATTERN.test(v) ? v : void 0;
}

// src/protocol.ts
var ARITY = {
  chatStart: [1, 1],
  chatSend: [2, 2],
  chatInterrupt: [1, 1],
  chatStopTask: [2, 2],
  chatBackgroundTask: [1, 2],
  chatMcpStatus: [1, 1],
  chatMcpReconnect: [2, 2],
  chatMcpToggle: [3, 3],
  chatClose: [1, 1],
  chatAnswerPrompt: [3, 3],
  chatModels: [1, 1],
  chatUsage: [1, 1],
  chatConfigure: [2, 2],
  chatCommands: [1, 1],
  sdkStatus: [0, 0],
  sdkInstall: [0, 1],
  sdkLatest: [0, 0]
};
var Refused = class extends Error {
};
function fail(message) {
  throw new Refused(message);
}
function check(parsed) {
  if (!parsed.ok) fail(parsed.error);
  return parsed.value;
}
function validateHostActionCall(call) {
  try {
    const name = typeof call.name === "string" ? call.name : "";
    const arity = ARITY[name];
    if (!arity) fail(`unknown request ${String(call.name).slice(0, 40)}`);
    if (!Array.isArray(call.args)) fail("args must be a list");
    const a = call.args;
    if (a.length < arity[0] || a.length > arity[1]) fail(`${name} takes ${arity[0]}\u2013${arity[1]} arguments`);
    switch (name) {
      case "chatStart":
        return { ok: true, call: { name, args: [check(parseChatStartRequest(a[0]))] } };
      case "chatSend":
        return { ok: true, call: { name, args: [check(parseChatId(a[0])), check(parseChatInput(a[1]))] } };
      case "chatConfigure":
        return { ok: true, call: { name, args: [check(parseChatId(a[0])), check(parseChatConfig(a[1]))] } };
      case "chatCommands":
      case "chatModels":
      case "chatUsage":
      case "chatInterrupt":
      case "chatClose":
      case "chatMcpStatus":
        return { ok: true, call: { name, args: [check(parseChatId(a[0]))] } };
      case "chatStopTask":
        return { ok: true, call: { name, args: [check(parseChatId(a[0])), check(parseChatTaskId(a[1]))] } };
      case "chatBackgroundTask": {
        const id = check(parseChatId(a[0]));
        if (a[1] === void 0) return { ok: true, call: { name, args: [id] } };
        return { ok: true, call: { name, args: [id, check(parseChatTaskId(a[1], "toolUseId"))] } };
      }
      case "chatMcpReconnect":
        return { ok: true, call: { name, args: [check(parseChatId(a[0])), check(parseChatMcpName(a[1]))] } };
      case "chatMcpToggle": {
        const id = check(parseChatId(a[0]));
        const server = check(parseChatMcpName(a[1]));
        if (typeof a[2] !== "boolean") fail("enabled must be true or false");
        return { ok: true, call: { name, args: [id, server, a[2]] } };
      }
      case "chatAnswerPrompt":
        return {
          ok: true,
          call: {
            name,
            args: [check(parseChatId(a[0])), check(parseChatPromptId(a[1])), check(parseChatPromptAnswer(a[2]))]
          }
        };
      case "sdkInstall": {
        if (a[0] !== void 0 && (typeof a[0] !== "string" || !/^\d{1,4}\.\d{1,4}\.\d{1,6}$/.test(a[0])))
          fail("version must be x.y.z");
        return { ok: true, call: { name, args: a[0] === void 0 ? [] : [a[0]] } };
      }
      default:
        return { ok: true, call: { name, args: [] } };
    }
  } catch (err) {
    if (err instanceof Refused) return { ok: false, error: err.message };
    throw err;
  }
}

// src/main.ts
var NPM_INSTALL_TIMEOUT_MS = 5 * 6e4;
var NPM_VIEW_TIMEOUT_MS = 15e3;
function write(message) {
  process.stdout.write(`${JSON.stringify(message)}
`);
}
function log(level, message) {
  write({ type: "log", level, message });
}
function npmRunner(timeout) {
  return (args, cwd) => new Promise((resolve) => {
    execFile(
      "npm",
      [...args],
      { cwd, shell: process.platform === "win32", windowsHide: true, timeout, maxBuffer: 4 * 1024 * 1024 },
      (err, stdout, stderr) => {
        const code = err ? typeof err.code === "number" ? err.code : 1 : 0;
        const text2 = String(stderr ?? "") || (err && code !== 0 ? err.message : "");
        resolve({ code, stdout: String(stdout ?? ""), stderr: text2 });
      }
    );
  });
}
function claudeVersion(claude) {
  return new Promise((resolve) => {
    execFile(
      claude,
      ["--version"],
      { windowsHide: true, timeout: 1e4 },
      (err, stdout) => resolve(err ? "" : String(stdout).trim())
    );
  });
}
var dataDir = process.env.MAOMI_CHAT_DATA ?? "";
var sdkDir = dataDir ? chatSdkDir(dataDir) : "";
var claudePath = process.env.MAOMI_CLAUDE || void 0;
async function loadSdk() {
  if (!sdkDir) throw new Error("MAOMI_CHAT_DATA is not set.");
  const status = await chatSdkStatus(sdkDir);
  if (status.status !== "ready") throw new Error(`${CHAT_SDK_PACKAGE} is not installed (${status.status}).`);
  const mod = await import(pathToFileURL(chatSdkEntry(sdkDir)).href);
  if (typeof mod.query !== "function") throw new Error(`${CHAT_SDK_PACKAGE} has no query()`);
  return mod;
}
var checkedDirs = /* @__PURE__ */ new Map();
async function isDir(dir) {
  try {
    return (await fsp2.stat(dir)).isDirectory();
  } catch {
    return false;
  }
}
var host = new ChatHost({
  loadSdk,
  claudePath: () => Promise.resolve(claudePath),
  post: (message) => write(message),
  allowCwd: (cwd) => path2.isAbsolute(cwd) && checkedDirs.get(cwd) === true,
  log
});
async function sdkStatus() {
  const installed = sdkDir ? await chatSdkStatus(sdkDir) : { status: "missing" };
  const out = { ...installed, wanted: CHAT_SDK_VERSION, dir: sdkDir };
  if (claudePath) {
    const cli = await claudeVersion(claudePath);
    out.claudeVersion = cli;
    if (installed.cliVersion && versionLess(cli, installed.cliVersion)) out.claudeOlder = true;
  }
  return out;
}
async function handle(name, args) {
  switch (name) {
    case "chatStart": {
      const request = args[0];
      checkedDirs.set(request.cwd, await isDir(request.cwd));
      return host.start(request);
    }
    case "chatSend":
      return host.send(args[0], args[1]);
    case "chatInterrupt":
      return host.interrupt(args[0]);
    case "chatClose":
      return host.close(args[0]);
    case "chatModels":
      return host.models(args[0]);
    case "chatUsage":
      return host.usage(args[0]);
    case "chatCommands":
      return host.commands(args[0]);
    case "chatConfigure":
      return host.configure(args[0], args[1]);
    case "chatAnswerPrompt":
      return host.answerPrompt(args[0], args[1], args[2]);
    case "chatMcpStatus":
      return host.mcpStatus(args[0]);
    case "chatMcpReconnect":
      return host.mcpReconnect(args[0], args[1]);
    case "chatMcpToggle":
      return host.mcpToggle(args[0], args[1], args[2]);
    case "chatStopTask":
      return host.stopTask(args[0], args[1]);
    case "chatBackgroundTask":
      return host.backgroundTask(args[0], args[1]);
    case "sdkStatus":
      return sdkStatus();
    case "sdkInstall":
      if (!sdkDir) throw new Error("MAOMI_CHAT_DATA is not set.");
      return installChatSdk(sdkDir, npmRunner(NPM_INSTALL_TIMEOUT_MS), args[0] ?? CHAT_SDK_VERSION);
    case "sdkLatest": {
      if (!sdkDir || !await claimChatSdkCheck(sdkDir, Date.now())) return null;
      return await latestChatSdkVersion(sdkDir, npmRunner(NPM_VIEW_TIMEOUT_MS)) ?? null;
    }
  }
  throw new Error(`unhandled ${name}`);
}
async function onLine(line) {
  if (!line.trim()) return;
  let request;
  try {
    request = JSON.parse(line);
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
    const message = String(err?.message ?? err).slice(0, 2e3);
    write({ type: "reply", id, ok: false, error: { code, message } });
  }
}
var lines = createInterface({ input: process.stdin, crlfDelay: Infinity });
lines.on("line", (line) => void onLine(line));
lines.on("close", () => {
  host.dispose();
  setTimeout(() => process.exit(0), 500);
});
write({ type: "ready", version: 1, sdk: CHAT_SDK_VERSION });
