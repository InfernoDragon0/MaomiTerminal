// ---------------------------------------------------------------------------------------------------------
// Scalar aliases (documentation only; all are `number`/`string` at runtime)
// ---------------------------------------------------------------------------------------------------------

/** Milliseconds since the Unix epoch (UTC). Source files that use seconds (status line, Codex) are converted. */
export type EpochMs = number;

/** A duration in milliseconds. */
export type DurationMs = number;

/** A non-negative integer number of tokens. */
export type TokenCount = number;

/** An amount in US dollars (e.g. `19.73`). */
export type Usd = number;

/** A percentage on a 0–100 scale (e.g. `13.45` means 13.45 %). */
export type Percent = number;

/** An absolute filesystem path in the host OS's native format (e.g. `C:\\code\\alpha` or `/home/you/alpha`). */
export type FsPath = string;

/** A model identifier exactly as written by the agent (e.g. `claude-opus-5-5`, `claude-haiku-4-5-20251001`). */
export type ModelId = string;

// ---------------------------------------------------------------------------------------------------------
// Agents
// ---------------------------------------------------------------------------------------------------------

/** The coding agents Maomi Workbench understands. `claude` = Claude Code, `codex` = OpenAI Codex CLI. */
export type AgentKind = "claude" | "codex";

/**
 * One rate-limit window (e.g. Claude's 5-hour session window).
 *
 * Source of truth: Claude status line stdin `rate_limits.*` (`used_percentage`, `resets_at` in seconds →
 * converted to ms), the opt-in lookup, or Codex `token_count.rate_limits.primary|secondary`.
 */
export interface LimitWindow {
  /** Used share of the window, 0–100 (may exceed 100 when over the limit). Display 5h with two decimals. */
  usedPercent: Percent;
  /** When the window resets. */
  resetsAt: EpochMs;
  /** Window length in minutes when the source reports it (Codex: 300 / 10080). */
  windowMinutes?: number;
}

/** Where a limits block came from. */
export type LimitSource =
  /** Claude status line bridge file (`~/.maomi-workbench/claude/status/*.json`). */
  | "statusline"
  /** Codex rollout `token_count` event. */
  | "codex-rollout"
  /** Opt-in usage lookup (undocumented endpoint). */
  | "lookup"
  /** Hand-written fixture (MockStore). */
  | "mock"
  /** No data (bridge not installed / no Codex rollouts yet). UI shows "install status line bridge". */
  | "none";

/**
 * Claude Code limits: Session (5h), Weekly (7d), optional spend limit and the model-specific "Weekly Fable".
 */
export interface ClaudeLimits {
  /** "Session · 5hr" meter. Absent until the bridge has seen a rate-limit payload. */
  fiveHour?: LimitWindow;
  /** "Weekly · 7 day" meter. */
  sevenDay?: LimitWindow;
  /** Status line `rate_limits.spend_limit`, when present (extra-usage plans). Not shown in the v1 mockup. */
  spendLimit?: LimitWindow;
  /**
   * `true` when Fable model ids exist in the local model catalog (`~/.claude/cache/model-catalog/*-cc.json`),
   * i.e. the plan allows Fable. The "Weekly Fable" row/bar is rendered only when this is true.
   */
  fableAvailable: boolean;
  /**
   * "Weekly Fable" meter. A window when the opt-in lookup returned a value; `"n/a"` when Fable is available
   * but the value is unknown (lookup off or failed); `undefined` when `fableAvailable` is false.
   */
  weeklyFable?: LimitWindow | "n/a";
  /** Source of `fiveHour` / `sevenDay` / `spendLimit`. `weeklyFable` always comes from the lookup (or mock). */
  source: LimitSource;
  /** When the source data was written (status file `writtenAt`, lookup time). `null` when `source` is none. */
  updatedAt: EpochMs | null;
  /**
   * `true` when the values are known to be outdated (a `resetsAt` has passed since `updatedAt`, or the bridge
   * has not written for a long time). UI dims the meter and shows "as of …".
   */
  stale: boolean;
}

// ---------------------------------------------------------------------------------------------------------
// Token usage & cost
// ---------------------------------------------------------------------------------------------------------

/**
 * Token counters, summed over de-duplicated assistant turns (`message.id` + `requestId`).
 *
 * Mapping (Claude): input = `usage.input_tokens`, output = `usage.output_tokens`, cacheRead =
 * `usage.cache_read_input_tokens`, cacheWrite = `usage.cache_creation_input_tokens`, thinking =
 * `usage.output_tokens_details.thinking_tokens`. Codex: input = `input_tokens - cached_input_tokens`,
 * cacheRead = `cached_input_tokens`, cacheWrite = `cache_write_input_tokens`, output = `output_tokens`,
 * thinking = `reasoning_output_tokens`.
 */
export interface TokenTotals {
  inputTokens: TokenCount;
  outputTokens: TokenCount;
  cacheReadTokens: TokenCount;
  cacheWriteTokens: TokenCount;
  /** Thinking/reasoning tokens. Already **included** in `outputTokens` (informational, not priced twice). */
  thinkingTokens?: TokenCount;
  /** `inputTokens + outputTokens + cacheReadTokens + cacheWriteTokens` (the "Tokens" column everywhere). */
  totalTokens: TokenCount;
}

// ---------------------------------------------------------------------------------------------------------
// Agent HQ (live sessions)
// ---------------------------------------------------------------------------------------------------------

/**
 * Live status of an open session. Colour meaning (fixed across themes, see `--mw-status-*` tokens):
 * - `running` — green/emerald: the agent is working (`claude agents` status `busy`).
 * - `waiting-permission` — blue/sapphire: blocked on a tool permission prompt (`waitingFor: "permission prompt"`).
 * - `waiting-you` — amber/gold: finished its turn or needs input (`waiting` with any other `waitingFor`).
 * - `idle` — grey: open but inactive (`idle`).
 * - `error` — red/wine: last turn failed (`StopFailure` hook: rate limit, overloaded, auth, billing…).
 */
export type SessionStatus = "running" | "waiting-permission" | "waiting-you" | "idle" | "error";

/** Subagent status: a {@link SessionStatus} or `done` (finished; ✓ marker). */
export type SubagentStatus = SessionStatus | "done";

/**
 * A pending tool-permission prompt raised through the Maomi `PermissionRequest` hook and answerable inline
 * (Allow once / Allow for this session / Deny). Mirrors `~/.maomi-workbench/claude/permissions/<id>.request.json`
 * (see `bridge/README.md`).
 */
export interface PermissionRequest {
  /** Request id = request file stem (`<epochMs>-<8 hex>`), unique on this machine. */
  id: string;
  agent: AgentKind;
  sessionId: string;
  /** Set when the request was raised by a subagent (hook input `agent_id`). */
  agentId?: string;
  /** Subagent type (hook input `agent_type`). */
  agentType?: string;
  /** Tool name, e.g. `Bash`, `Edit`, `mcp__example-mcp__query`. */
  toolName: string;
  /** Tool input as received by the hook (may be truncated by the hook; treat as opaque, display via `summary`). */
  toolInput: unknown;
  /**
   * One-line human summary shown in the command box, e.g. the Bash command, the edited file path. Max 500 chars.
   */
  summary: string;
  /**
   * The short reason the agent gave with the call (the tool input's `description`, e.g. Bash "Install
   * dependencies"), one line, max 200 chars. Absent when the tool has none.
   */
  reason?: string;
  /** Working directory of the requesting session. */
  cwd?: FsPath;
  requestedAt: EpochMs;
  /** After this instant the hook gives up and Claude shows its normal prompt; the request is then dropped. */
  expiresAt: EpochMs;
  /**
   * No timeout (D93, `permissionTimeoutSec: 0`): the request stays until answered, settled in Claude Code or
   * its session ends; `expiresAt` is only the hook's 24 h safety cap (UI shows no countdown). Additive.
   */
  noTimeout?: boolean;
  /**
   * Set when this is not a permission prompt but a question Claude asks with `AskUserQuestion` (D96, opt-in
   * `Settings.questionsInAgentHq`): answer it with `HostActions.answerQuestion`, not `answerPermission`.
   * `toolName` is then `"AskUserQuestion"`. Additive.
   */
  questions?: QuestionItem[];
}

/** One option of an `AskUserQuestion` question (D96). */
export interface QuestionOption {
  label: string;
  description?: string;
}

/** One question of an `AskUserQuestion` call (1–4 per call; D96). */
export interface QuestionItem {
  /** Full question text; also the key of its answer in {@link QuestionAnswers}. */
  question: string;
  /** Short chip label (≤ 12 chars by Claude's rules). */
  header?: string;
  /** 2–4 choices; the user may also type their own answer ("Other"). */
  options: QuestionOption[];
  /** More than one option may be picked (answer = labels joined with ", "). */
  multiSelect: boolean;
}

/** A subagent row in the Agent HQ tree (`<sessionId>/subagents/agent-*.jsonl` + `SubagentStart/Stop` hooks). */
export interface Subagent {
  /** Subagent id (`agentId` in the transcript / `agent_id` in hooks). */
  agentId: string;
  /** Subagent type, e.g. `general-purpose`, `Explore`. */
  agentType?: string;
  /** Short task label (the Task tool `description`), e.g. `research-data-schemas`. Not prompt text. */
  description?: string;
  /** Workflow phase of a workflow subagent (`workflowPhase` in its meta). */
  phase?: string;
  /** Model used by the subagent (its label "Sonnet" is derived via `modelFamilyLabel`). */
  model?: ModelId;
  /** Reasoning effort of the subagent's newest turn (same values as `LiveSession.effort`), when recorded. */
  effort?: string;
  status: SubagentStatus;
  startedAt: EpochMs;
  /** Set once `status` is `done` (or the subagent errored). */
  endedAt?: EpochMs;
  /** `(endedAt ?? now) - startedAt`. */
  elapsedMs: DurationMs;
  /** Total tokens spent by this subagent ({@link TokenTotals.totalTokens}). */
  tokens: TokenCount;
  contextTokens?: TokenCount;
  contextWindow?: TokenCount;
  contextPercent?: Percent;
  costUsd: Usd | null;
  /** Current activity, e.g. "Grep src/". */
  activity?: string;
  /** Pending permission raised by this subagent (also listed in `Snapshot.pendingPermissions`). */
  pendingPermission?: PermissionRequest;
}

/**
 * Where one heavy block of a transcript lives, for {@link TranscriptBlock} reads (Agent HQ chat timeline, D105):
 * the byte offset of its line, the index of the block in `message.content` (0 for string content) and which part.
 */
export interface TranscriptRef {
  offset: number;
  block: number;
  /**
   * `content`: the block's text (prompt, thinking, tool result, compaction summary); `input`: a tool call's
   * input JSON; `prompt`: a subagent call's task prompt (`input.prompt`).
   */
  part: "content" | "input" | "prompt";
  /** `uuid` of the line, checked on read when present (the file may have been rewritten). */
  uuid?: string;
}

/** Fields every {@link TranscriptEntry} has. */
export interface TranscriptEntryBase {
  /** Stable key (line uuid or byte offset, plus block index). */
  key: string;
  at: EpochMs;
  /** `uuid` of the (first) line. */
  uuid?: string;
  /** Written by a subagent inline in the main transcript (or a subagent transcript's own line). */
  sidechain?: boolean;
  /**
   * `usage.output_tokens` of the API response this entry opens (set on the first entry of each `message.id`;
   * streamed lines keep the largest). Absent when unknown.
   */
  outputTokens?: TokenCount;
  /** Claude's entries: the model and reasoning effort that wrote them (both can change mid-session). */
  model?: ModelId;
  effort?: string;
}

/** An image the user attached: metadata only, never the data. */
export interface TranscriptImage {
  mediaType: string;
  /** Decoded size, approximated from the base64 length. */
  bytes: number;
}

/** A prompt the user typed (tool results are never user entries). */
export interface TranscriptUserEntry extends TranscriptEntryBase {
  kind: "user";
  /** Preview, cut at `TRANSCRIPT_PREVIEW_CHARS`. */
  text: string;
  truncated: boolean;
  images?: TranscriptImage[];
  /** Full text (set when `truncated`). */
  ref?: TranscriptRef;
}

/** Text blocks of one assistant message (lines sharing `message.id`), joined. */
export interface TranscriptAssistantEntry extends TranscriptEntryBase {
  kind: "assistant";
  text: string;
  truncated: boolean;
  model?: ModelId;
  /** One ref per text block (set when `truncated`). */
  refs?: TranscriptRef[];
}

/** A thinking block; `empty` when only a signature (or redacted thinking) was written. */
export interface TranscriptThinkingEntry extends TranscriptEntryBase {
  kind: "thinking";
  text: string;
  truncated: boolean;
  empty: boolean;
  ref?: TranscriptRef;
}

/** Outcome of a tool call: `pending` while its result is not on the page (still running, or on a newer page). */
export type TranscriptToolStatus = "ok" | "error" | "pending";

/** The paired `tool_result` of a tool call. */
export interface TranscriptToolResult {
  /** Preview, cut at `TRANSCRIPT_RESULT_PREVIEW_CHARS`. */
  preview: string;
  truncated: boolean;
  /** Size of the full result (UTF-8 bytes of its text, plus decoded image bytes). */
  bytes: number;
  at: EpochMs;
  ref: TranscriptRef;
  /** Images in the result (type and size only; `getTranscriptBlock` on `ref` returns their data). Additive. */
  images?: TranscriptImage[];
}

/** Fields of entries made from a `tool_use` block. */
export interface TranscriptToolBase extends TranscriptEntryBase {
  /** `tool_use` id. */
  id: string;
  status: TranscriptToolStatus;
  result?: TranscriptToolResult;
  /** Input JSON. */
  inputRef: TranscriptRef;
}

/** A tool call and its result. */
export interface TranscriptToolEntry extends TranscriptToolBase {
  kind: "tool";
  name: string;
  /** Short input summary: command, file path, pattern, URL, or clipped JSON. */
  input: string;
  /** The `description` the call gave (Bash, PowerShell, …): the row's headline when present. */
  description?: string;
  /** Read / Edit / MultiEdit / Write / NotebookEdit: the file it works on, as the model gave it. */
  path?: FsPath;
  /** Edit / Write / MultiEdit: lines added and removed (from the structured patch). */
  added?: number;
  removed?: number;
  /** Read: lines read. */
  lines?: number;
  /** Grep: matches (or matching lines / files, whichever the result reports). */
  hits?: number;
}

/** One `AskUserQuestion` question with the user's answer when known. */
export interface TranscriptQuestion extends QuestionItem {
  answer?: string;
  notes?: string;
}

/** An `AskUserQuestion` call. */
export interface TranscriptQuestionEntry extends TranscriptToolBase {
  kind: "question";
  questions: TranscriptQuestion[];
}

/** A subagent call (`Agent` / `Task` tool). */
export interface TranscriptSubagentEntry extends TranscriptToolBase {
  kind: "subagent";
  description?: string;
  agentType?: string;
  model?: ModelId;
  /** Task prompt preview. */
  prompt: string;
  promptTruncated: boolean;
  promptRef: TranscriptRef;
  /** The subagent's id (from the tool result), to page its own transcript. */
  agentId?: string;
  /** From the hand-back (`toolUseResult`), when the subagent finished in this call. */
  durationMs?: number;
  tokens?: TokenCount;
  toolUses?: number;
}

/**
 * A line Claude Code shows the user but that is neither a prompt nor a reply (grey notices in its own panel):
 * `command` = a slash command's output, `system` = a Claude Code message (`level` set), `hook` = a hook's message,
 * `interrupt` = the user stopped the turn, `task` = a background task (subagent, shell) reported back.
 */
export interface TranscriptNoticeEntry extends TranscriptEntryBase {
  kind: "notice";
  source: "command" | "system" | "hook" | "interrupt" | "task";
  level?: "info" | "warning" | "error";
  /** Preview, cut at `TRANSCRIPT_PREVIEW_CHARS`. */
  text: string;
  truncated: boolean;
  /** `task`: the `tool_use` id of the call that started it. */
  toolUseId?: string;
}

/** A compaction: boundary marker and / or the summary the session continued from. */
export interface TranscriptCompactionEntry extends TranscriptEntryBase {
  kind: "compaction";
  summary?: string;
  truncated?: boolean;
  ref?: TranscriptRef;
  trigger?: string;
  preTokens?: number;
}

/** One item of the Agent HQ chat timeline (D105), read on demand and never stored. */
export type TranscriptEntry =
  | TranscriptUserEntry
  | TranscriptAssistantEntry
  | TranscriptThinkingEntry
  | TranscriptToolEntry
  | TranscriptQuestionEntry
  | TranscriptSubagentEntry
  | TranscriptCompactionEntry
  | TranscriptNoticeEntry;

/** One page of a transcript, oldest first. */
export interface TranscriptPage {
  entries: TranscriptEntry[];
  /** Pass as `before` for the next older page; `null` at the file start. */
  prevCursor: number | null;
  /** File size when read. */
  fileBytes: number;
}

/** What `Store.readTranscriptPage` is asked for. */
export interface TranscriptPageRequest {
  /** `prevCursor` of the newer page (default: newest page). */
  before?: number;
  limit: number;
  /** A subagent of the session instead of its main thread. */
  agentId?: string;
}

/** Full content of one block (clipped at `TRANSCRIPT_BLOCK_MAX_BYTES`), or why it could not be read. */
export type TranscriptBlock =
  | {
      ok: true;
      text: string;
      truncated: boolean;
      /** UTF-8 size of the full content. */
      bytes: number;
      /**
       * A tool result's images (base64), at most {@link TRANSCRIPT_BLOCK_MAX_IMAGES}; one larger than
       * `TRANSCRIPT_BLOCK_MAX_IMAGE_BASE64` comes as its type and size only. Additive.
       */
      images?: ({ mediaType: string; data: string } | { mediaType: string; omittedBytes: number })[];
    }
  | { ok: false; error: string };
