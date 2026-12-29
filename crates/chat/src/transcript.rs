//! Reads a Claude Code transcript (`~/.claude/projects/<slug>/<session>.jsonl`) as one
//! chronological chat timeline: prompts, replies, thinking, tool calls with their results,
//! questions, subagent calls, notices and compactions (ported from AgentSummary
//! `claude/transcript.ts`).
//!
//! Paging reads backwards from a byte-offset cursor until `limit` entries were collected, then a
//! few lines more so a message (lines sharing `message.id`) and a tool call with its result
//! are not split. Byte offsets stay valid while a live session appends. Heavy content comes as
//! a preview plus a [`Ref`]; [`read_block`] returns one block in full. Nothing is cached.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Map, Value, json};

/// Preview length of prompts, thinking, subagent prompts and summaries (chars).
pub const PREVIEW_CHARS: usize = 2000;
/// Longest assistant text of one message (chars).
pub const TEXT_MAX_CHARS: usize = 8000;
/// Preview length of tool input summaries and results (chars).
pub const RESULT_PREVIEW_CHARS: usize = 300;
/// Largest block [`read_block`] returns (UTF-8 bytes).
pub const BLOCK_MAX_BYTES: usize = 64 * 1024;
/// Entries one page holds (about; a page finishes the message it ends on).
pub const PAGE_SIZE: usize = 50;
const GROUP_LOOKBACK_LINES: usize = 256;
const MAX_SCAN_BYTES: u64 = 64 * 1024 * 1024;
const CHUNK: usize = 64 * 1024;
const SLUG_MAX: usize = 200;
const BLOCK_MAX_IMAGES: usize = 4;
const BLOCK_MAX_IMAGE_BASE64: usize = 4_000_000;

type Obj = Map<String, Value>;

/// Where one heavy block lives: its line's byte offset, the block index in `message.content`
/// (-1 = the user message's joined text) and which part.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ref {
    pub offset: u64,
    pub block: i64,
    pub part: Part,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uuid: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Part {
    Content,
    Input,
    Prompt,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolStatus {
    Ok,
    Error,
    Pending,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageMeta {
    pub media_type: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ToolResult {
    pub preview: String,
    pub truncated: bool,
    pub bytes: u64,
    pub at: u64,
    pub r#ref: Ref,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImageMeta>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub question: String,
    pub header: String,
    pub options: Vec<(String, String)>,
    pub multi_select: bool,
    pub answer: Option<String>,
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum NoticeSource {
    Command,
    System,
    Hook,
    Interrupt,
    Task,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum NoticeLevel {
    Info,
    Warning,
    Error,
}

/// Fields every entry has.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Meta {
    /// Stable key (line uuid or offset, plus block index).
    pub key: String,
    pub at: u64,
    pub uuid: Option<String>,
    /// The API message an assistant line belongs to.
    pub msg_id: Option<String>,
    pub sidechain: bool,
    /// Output tokens of the API response this entry opens.
    pub output_tokens: Option<u64>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    User {
        text: String,
        truncated: bool,
        images: Vec<ImageMeta>,
        r#ref: Option<Ref>,
    },
    Assistant {
        text: String,
        truncated: bool,
        refs: Vec<Ref>,
    },
    Thinking {
        text: String,
        truncated: bool,
        empty: bool,
        r#ref: Option<Ref>,
    },
    Tool(Box<Tool>),
    Notice {
        source: NoticeSource,
        level: NoticeLevel,
        text: String,
        truncated: bool,
        tool_use_id: Option<String>,
    },
    Compaction {
        summary: Option<String>,
        truncated: bool,
        r#ref: Option<Ref>,
        trigger: Option<String>,
        pre_tokens: Option<u64>,
    },
}

/// A tool call (plain, question or subagent) and its result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tool {
    pub id: String,
    pub name: String,
    pub status: ToolStatus,
    pub result: Option<ToolResult>,
    pub input_ref: Ref,
    /// Short input summary: command, file path, pattern, URL, or clipped JSON.
    pub input: String,
    pub description: Option<String>,
    pub path: Option<String>,
    pub added: Option<u64>,
    pub removed: Option<u64>,
    pub lines: Option<u64>,
    pub hits: Option<u64>,
    /// `AskUserQuestion`.
    pub questions: Vec<Question>,
    /// `Agent` / `Task`.
    pub subagent: Option<Subagent>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Subagent {
    pub agent_type: Option<String>,
    pub prompt: String,
    pub prompt_truncated: bool,
    pub prompt_ref: Option<Ref>,
    pub agent_id: Option<String>,
    pub duration_ms: Option<u64>,
    pub tokens: Option<u64>,
    pub tool_uses: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub meta: Meta,
    pub kind: Kind,
}

/// One page, oldest first.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Page {
    pub entries: Vec<Entry>,
    /// Pass as `before` for the next older page; None at the file start.
    pub prev_cursor: Option<u64>,
    pub file_bytes: u64,
}

/// Full content of one block (clipped at [`BLOCK_MAX_BYTES`]) with a tool result's images.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub text: String,
    pub truncated: bool,
    pub bytes: u64,
    /// (media type, base64) or (media type, omitted bytes) when too large.
    pub images: Vec<BlockImage>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockImage {
    Data { media_type: String, data: String },
    Omitted { media_type: String, bytes: u64 },
}

// JSON for the phone web client: the shapes of AgentSummary's TypeScript `TranscriptPage`,
// `TranscriptEntry` and `TranscriptBlock` (crates/remote/web/src/core/types.ts). Optional fields
// are left out when unset, never written as null (only `prevCursor` is null at the file start).

fn put<T: Serialize>(o: &mut Obj, key: &str, v: Option<T>) {
    if let Some(v) = v {
        o.insert(key.to_owned(), json!(v));
    }
}

fn question_json(q: &Question) -> Value {
    let options: Vec<Value> = q
        .options
        .iter()
        .map(|(label, description)| {
            let mut o = Obj::new();
            o.insert("label".into(), json!(label));
            put(
                &mut o,
                "description",
                Some(description).filter(|d| !d.is_empty()),
            );
            Value::Object(o)
        })
        .collect();
    let mut o = Obj::new();
    o.insert("question".into(), json!(q.question));
    put(&mut o, "header", Some(&q.header).filter(|h| !h.is_empty()));
    o.insert("options".into(), Value::Array(options));
    o.insert("multiSelect".into(), json!(q.multi_select));
    put(&mut o, "answer", q.answer.as_ref());
    put(&mut o, "notes", q.notes.as_ref());
    Value::Object(o)
}

fn entry_json(e: &Entry) -> Value {
    let mut o = Obj::new();
    let m = &e.meta;
    o.insert("key".into(), json!(m.key));
    o.insert("at".into(), json!(m.at));
    put(&mut o, "uuid", m.uuid.as_ref());
    put(&mut o, "sidechain", m.sidechain.then_some(true));
    put(&mut o, "outputTokens", m.output_tokens);
    put(&mut o, "model", m.model.as_ref());
    put(&mut o, "effort", m.effort.as_ref());
    let kind = match &e.kind {
        Kind::User {
            text,
            truncated,
            images,
            r#ref,
        } => {
            o.insert("text".into(), json!(text));
            o.insert("truncated".into(), json!(truncated));
            put(&mut o, "images", Some(images).filter(|i| !i.is_empty()));
            put(&mut o, "ref", r#ref.as_ref());
            "user"
        }
        Kind::Assistant {
            text,
            truncated,
            refs,
        } => {
            o.insert("text".into(), json!(text));
            o.insert("truncated".into(), json!(truncated));
            put(&mut o, "refs", Some(refs).filter(|r| !r.is_empty()));
            "assistant"
        }
        Kind::Thinking {
            text,
            truncated,
            empty,
            r#ref,
        } => {
            o.insert("text".into(), json!(text));
            o.insert("truncated".into(), json!(truncated));
            o.insert("empty".into(), json!(empty));
            put(&mut o, "ref", r#ref.as_ref());
            "thinking"
        }
        Kind::Tool(t) => {
            o.insert("id".into(), json!(t.id));
            o.insert("status".into(), json!(t.status));
            put(&mut o, "result", t.result.as_ref());
            o.insert("inputRef".into(), json!(t.input_ref));
            if let Some(sub) = &t.subagent {
                put(&mut o, "description", t.description.as_ref());
                put(&mut o, "agentType", sub.agent_type.as_ref());
                o.insert("prompt".into(), json!(sub.prompt));
                o.insert("promptTruncated".into(), json!(sub.prompt_truncated));
                // The web client needs a ref here; the call's input is the nearest one.
                o.insert(
                    "promptRef".into(),
                    json!(sub.prompt_ref.as_ref().unwrap_or(&t.input_ref)),
                );
                put(&mut o, "agentId", sub.agent_id.as_ref());
                put(&mut o, "durationMs", sub.duration_ms);
                put(&mut o, "tokens", sub.tokens);
                put(&mut o, "toolUses", sub.tool_uses);
                "subagent"
            } else if !t.questions.is_empty() {
                let qs: Vec<Value> = t.questions.iter().map(question_json).collect();
                o.insert("questions".into(), Value::Array(qs));
                "question"
            } else {
                o.insert("name".into(), json!(t.name));
                o.insert("input".into(), json!(t.input));
                put(&mut o, "description", t.description.as_ref());
                put(&mut o, "path", t.path.as_ref());
                put(&mut o, "added", t.added);
                put(&mut o, "removed", t.removed);
                put(&mut o, "lines", t.lines);
                put(&mut o, "hits", t.hits);
                "tool"
            }
        }
        Kind::Notice {
            source,
            level,
            text,
            truncated,
            tool_use_id,
        } => {
            o.insert("source".into(), json!(source));
            o.insert("level".into(), json!(level));
            o.insert("text".into(), json!(text));
            o.insert("truncated".into(), json!(truncated));
            put(&mut o, "toolUseId", tool_use_id.as_ref());
            "notice"
        }
        Kind::Compaction {
            summary,
            truncated,
            r#ref,
            trigger,
            pre_tokens,
        } => {
            put(&mut o, "summary", summary.as_ref());
            o.insert("truncated".into(), json!(truncated));
            put(&mut o, "ref", r#ref.as_ref());
            put(&mut o, "trigger", trigger.as_ref());
            put(&mut o, "preTokens", *pre_tokens);
            "compaction"
        }
    };
    o.insert("kind".into(), json!(kind));
    Value::Object(o)
}

impl Serialize for Entry {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        entry_json(self).serialize(s)
    }
}

impl Serialize for Page {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        json!({
            "entries": self.entries,
            "prevCursor": self.prev_cursor,
            "fileBytes": self.file_bytes,
        })
        .serialize(s)
    }
}

impl Serialize for BlockImage {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            BlockImage::Data { media_type, data } => {
                json!({ "mediaType": media_type, "data": data })
            }
            BlockImage::Omitted { media_type, bytes } => {
                json!({ "mediaType": media_type, "omittedBytes": bytes })
            }
        }
        .serialize(s)
    }
}

/// The `{"ok":true,…}` arm of the web client's `TranscriptBlock`.
impl Serialize for Block {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut o = Obj::new();
        o.insert("ok".into(), json!(true));
        o.insert("text".into(), json!(self.text));
        o.insert("truncated".into(), json!(self.truncated));
        o.insert("bytes".into(), json!(self.bytes));
        put(
            &mut o,
            "images",
            Some(&self.images).filter(|i| !i.is_empty()),
        );
        Value::Object(o).serialize(s)
    }
}

/// A [`read_block`] answer as the web client's `TranscriptBlock`: the block, or `{"ok":false,"error"}`.
pub fn block_json(result: &Result<Block, String>) -> Value {
    match result {
        Ok(block) => json!(block),
        Err(error) => json!({ "ok": false, "error": error }),
    }
}

/// `f:\Code\my_app` → `f--Code-my-app`: every char outside `[A-Za-z0-9]` becomes `-`.
pub fn project_slug(cwd: &str) -> String {
    cwd.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// `~/.claude/projects`.
pub fn projects_dir() -> Option<PathBuf> {
    let base = std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::home_dir().map(|h| h.join(".claude")))?;
    Some(base.join("projects"))
}

/// The project folder of `cwd` (long slugs are cut and hashed by Claude Code: matched by prefix).
pub fn project_dir(cwd: &str) -> Option<PathBuf> {
    let root = projects_dir()?;
    let slug = project_slug(cwd);
    let exact = root.join(&slug);
    if exact.is_dir() || slug.len() <= SLUG_MAX {
        return Some(exact);
    }
    let prefix = &slug[..SLUG_MAX];
    std::fs::read_dir(&root)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(prefix))
        })
}

/// The transcript of session `session_id` run in `cwd`.
pub fn transcript_path(cwd: &str, session_id: &str) -> Option<PathBuf> {
    if !is_safe_id(session_id) {
        return None;
    }
    Some(project_dir(cwd)?.join(format!("{session_id}.jsonl")))
}

/// A subagent's own transcript: `<session>/subagents/[workflows/wf_*/]agent-<id>.jsonl`.
pub fn subagent_path(cwd: &str, session_id: &str, agent_id: &str) -> Option<PathBuf> {
    let agent = normalize_agent_id(agent_id);
    if !is_safe_id(session_id) || !is_safe_id(agent) {
        return None;
    }
    let dir = project_dir(cwd)?.join(session_id).join("subagents");
    let name = format!("agent-{agent}.jsonl");
    let direct = dir.join(&name);
    if direct.is_file() {
        return Some(direct);
    }
    std::fs::read_dir(dir.join("workflows"))
        .ok()?
        .flatten()
        .map(|e| e.path().join(&name))
        .find(|p| p.is_file())
}

fn is_safe_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

pub fn normalize_agent_id(id: &str) -> &str {
    match id.strip_prefix("agent-") {
        Some(rest) if !rest.is_empty() => rest,
        _ => id,
    }
}

/// Files looked at to find `max` sessions of the folder (project folders can be shared, see `recent_sessions`).
const SESSION_SCAN: usize = 200;

/// The same folder: separators and, on Windows, letter case do not matter.
fn same_folder(a: &str, b: &str) -> bool {
    let norm = |p: &str| {
        let p = p.replace('\\', "/");
        let p = p.trim_end_matches('/').to_owned();
        if cfg!(windows) { p.to_lowercase() } else { p }
    };
    norm(a) == norm(b)
}

/// Recent sessions that ran in `cwd`, newest first: (session id, modified ms, title). See [`session_infos`].
pub fn recent_sessions(cwd: &str, max: usize) -> Vec<(String, u64, String)> {
    session_infos(cwd, max)
        .into_iter()
        .map(|s| (s.id, s.modified_ms, s.title))
        .collect()
}

/// One entry of [`session_infos`].
#[derive(Debug, Clone)]
pub struct SessionInfo {
    pub id: String,
    pub modified_ms: u64,
    /// Its `/rename` or Claude-given title, else its first prompt; empty when it has neither.
    pub title: String,
    /// Tokens in context after the last reply (input + cache read + cache write).
    pub context_tokens: Option<u64>,
    /// Prompts sent so far.
    pub turns: Option<u64>,
}

/// Recent sessions that ran in `cwd`, newest first. Claude Code maps every non-alphanumeric character
/// to `-` (and cuts long names), so one project folder can hold sessions of several folders: each
/// session's own `cwd` decides.
pub fn session_infos(cwd: &str, max: usize) -> Vec<SessionInfo> {
    let Some(dir) = project_dir(cwd) else {
        return Vec::new();
    };
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<(String, u64, PathBuf)> = read
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            let id = path.file_stem()?.to_str()?.to_owned();
            if path.extension()? != "jsonl" || !is_safe_id(&id) {
                return None;
            }
            let modified = e.metadata().ok()?.modified().ok()?;
            let ms = modified
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_millis() as u64;
            Some((id, ms, path))
        })
        .collect();
    files.sort_by_key(|f| std::cmp::Reverse(f.1));
    files.truncate(SESSION_SCAN);
    files
        .into_iter()
        .filter_map(|(id, ms, path)| {
            let head = session_head(&path);
            // A session without a recorded folder is not shown: it cannot be told apart.
            if !head.cwd.is_some_and(|c| same_folder(&c, cwd)) {
                return None;
            }
            let tail = session_tail(&path);
            Some(SessionInfo {
                id,
                modified_ms: ms,
                title: tail.title().or(head.title).unwrap_or_default(),
                context_tokens: tail.context_tokens,
                turns: tail.turns,
            })
        })
        .take(max)
        .collect()
}

/// Bytes read from a session's end. Claude Code appends a fresh `ai-title` line every few
/// turns, so the newest one sits near the end even in large transcripts, like the last reply.
const TAIL_SCAN: u64 = 256 * 1024;

/// What a session's end says about it; each field is the newest one found.
#[derive(Default)]
struct SessionTail {
    /// From `/rename` (`custom-title`).
    custom_title: Option<String>,
    /// The title Claude gave it (`ai-title`).
    ai_title: Option<String>,
    context_tokens: Option<u64>,
    turns: Option<u64>,
}

impl SessionTail {
    fn title(&self) -> Option<String> {
        self.custom_title.clone().or_else(|| self.ai_title.clone())
    }

    fn complete(&self) -> bool {
        self.custom_title.is_some() && self.context_tokens.is_some() && self.turns.is_some()
    }
}

/// Reads the last [`TAIL_SCAN`] bytes of a session, newest line first.
fn session_tail(path: &Path) -> SessionTail {
    let mut tail = SessionTail::default();
    let Ok(mut file) = File::open(path) else {
        return tail;
    };
    let Ok(end) = file.metadata().map(|m| m.len()) else {
        return tail;
    };
    for (_, line) in lines_backwards(&mut file, end, TAIL_SCAN) {
        // Cheap filters first: a line is parsed only when it can fill a missing field.
        let want_custom = tail.custom_title.is_none() && line.contains("\"custom-title\"");
        let want_ai = tail.ai_title.is_none() && line.contains("\"ai-title\"");
        let want_usage = tail.context_tokens.is_none() && line.contains("\"usage\"");
        let want_turn = tail.turns.is_none() && line.contains("\"turnPosition\"");
        if !(want_custom || want_ai || want_usage || want_turn) {
            continue;
        }
        let Ok(Value::Object(o)) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let text = |key: &str| {
            o.get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(|t| clip(t, 80).0)
        };
        let kind = o.get("type").and_then(Value::as_str);
        match kind {
            Some("custom-title") if want_custom => tail.custom_title = text("customTitle"),
            Some("ai-title") if want_ai => tail.ai_title = text("aiTitle"),
            _ => {}
        }
        // A subagent's reply does not show the main chat's context.
        let sidechain = o.get("isSidechain") == Some(&Value::Bool(true));
        if want_usage && kind == Some("assistant") && !sidechain {
            let usage = o.get("message").and_then(|m| m.get("usage"));
            let count = |key: &str| usage.and_then(|u| u.get(key)).and_then(Value::as_u64);
            if let Some(input) = count("input_tokens") {
                tail.context_tokens = Some(
                    input
                        + count("cache_read_input_tokens").unwrap_or(0)
                        + count("cache_creation_input_tokens").unwrap_or(0),
                );
            }
        }
        if want_turn && !sidechain {
            tail.turns = o
                .get("turnPosition")
                .and_then(|t| t.get("turnIndex"))
                .and_then(Value::as_u64);
        }
        if tail.complete() {
            break;
        }
    }
    tail
}

struct SessionHead {
    /// The folder the session ran in (the first line that names one).
    cwd: Option<String>,
    /// Its `summary` line, else the first prompt (first 80 chars).
    title: Option<String>,
}

fn session_head(path: &Path) -> SessionHead {
    use std::io::BufRead as _;
    let mut head = SessionHead {
        cwd: None,
        title: None,
    };
    let Ok(file) = File::open(path) else {
        return head;
    };
    let mut prompt = None;
    for line in std::io::BufReader::new(file)
        .lines()
        .take(200)
        .map_while(Result::ok)
    {
        let Ok(Value::Object(o)) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if head.cwd.is_none() {
            head.cwd = o.get("cwd").and_then(Value::as_str).map(str::to_owned);
        }
        if o.get("type").and_then(Value::as_str) == Some("summary")
            && let Some(s) = o.get("summary").and_then(Value::as_str)
        {
            head.title = Some(clip(s.trim(), 80).0);
        }
        if prompt.is_none()
            && o.get("type").and_then(Value::as_str) == Some("user")
            && o.get("isMeta") != Some(&Value::Bool(true))
        {
            let text = command_text(&user_text(content_of(&o)));
            let text = text.trim();
            if !text.is_empty() && !text.starts_with('<') {
                prompt = Some(clip(text, 80).0);
            }
        }
        if head.cwd.is_some() && head.title.is_some() {
            break;
        }
    }
    head.title = head.title.or(prompt);
    head
}

/// Lines of `file` ending before `end`, newest first, with their start offsets; stops after
/// `max_scan` bytes. A line split by the scan limit is dropped.
fn lines_backwards(file: &mut File, end: u64, max_scan: u64) -> Vec<(u64, String)> {
    let mut out = Vec::new();
    let floor = end.saturating_sub(max_scan);
    let mut pos = end;
    let mut tail: Vec<u8> = Vec::new(); // bytes after the last newline seen, in order
    while pos > floor {
        let len = (pos - floor).min(CHUNK as u64) as usize;
        pos -= len as u64;
        let mut buf = vec![0; len];
        if file.seek(SeekFrom::Start(pos)).is_err() || file.read_exact(&mut buf).is_err() {
            break;
        }
        buf.extend_from_slice(&tail);
        let mut cut = buf.len();
        while let Some(nl) = buf[..cut].iter().rposition(|&b| b == b'\n') {
            let line = &buf[nl + 1..cut];
            if !line.iter().all(u8::is_ascii_whitespace) {
                out.push((
                    pos + nl as u64 + 1,
                    String::from_utf8_lossy(line).into_owned(),
                ));
            }
            cut = nl;
        }
        tail = buf[..cut].to_vec();
    }
    if pos == 0 && !tail.iter().all(u8::is_ascii_whitespace) {
        out.push((0, String::from_utf8_lossy(&tail).into_owned()));
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecKind {
    User,
    Assistant,
    Results,
    Summary,
    Boundary,
    Notice,
}

struct Notice {
    source: NoticeSource,
    level: NoticeLevel,
    text: String,
    tool_use_id: Option<String>,
}

struct Rec {
    offset: u64,
    o: Obj,
    kind: RecKind,
    notice: Option<Notice>,
    queued: Option<Value>,
    msg_id: Option<String>,
    tool_uses: Vec<String>,
    results: Vec<String>,
}

fn str_of<'a>(o: &'a Obj, k: &str) -> Option<&'a str> {
    o.get(k).and_then(Value::as_str)
}

fn content_of(o: &Obj) -> Option<&Value> {
    o.get("message")?.get("content")
}

fn clip(text: &str, max: usize) -> (String, bool) {
    if text.chars().count() > max {
        let head: String = text.chars().take(max - 1).collect();
        (format!("{head}…"), true)
    } else {
        (text.to_owned(), false)
    }
}

/// The text of a message: the string, or its text blocks joined with `sep`.
fn joined_text(content: Option<&Value>, sep: &str) -> String {
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(sep),
        _ => String::new(),
    }
}

/// A prompt's text, for classifying it (task notifications, command output).
fn prompt_text(content: Option<&Value>) -> String {
    joined_text(content, "\n")
}

/// A user message's text as shown.
fn user_text(content: Option<&Value>) -> String {
    joined_text(content, "\n\n")
}

fn tag_of(text: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = text.find(&open)? + open.len();
    let end = start + text[start..].find(&close)?;
    Some(text[start..end].trim().to_owned()).filter(|s| !s.is_empty())
}

fn task_notice(text: &str) -> Notice {
    let status = tag_of(text, "status");
    Notice {
        source: NoticeSource::Task,
        level: if matches!(status.as_deref(), Some("failed" | "error")) {
            NoticeLevel::Error
        } else {
            NoticeLevel::Info
        },
        text: tag_of(text, "summary").unwrap_or_else(|| {
            format!(
                "Background task {}",
                status.as_deref().unwrap_or("finished")
            )
        }),
        tool_use_id: tag_of(text, "tool-use-id"),
    }
}

fn agent_message_notice(text: &str) -> Notice {
    let body = text
        .find('>')
        .map(|i| &text[i + 1..])
        .unwrap_or(text)
        .split("</agent-message>")
        .next()
        .unwrap_or("");
    let hand_back = body.contains("[Subagent hand-back]");
    let report = match body.find("The report follows:") {
        Some(i) => &body[i + "The report follows:".len()..],
        None => body,
    };
    let report = report
        .lines()
        .map(|l| l.strip_prefix("  ").unwrap_or(l))
        .collect::<Vec<_>>()
        .join("\n");
    Notice {
        source: NoticeSource::Task,
        level: NoticeLevel::Info,
        text: format!(
            "{}\n{}",
            if hand_back {
                "Subagent report"
            } else {
                "Message from an agent"
            },
            report.trim()
        ),
        tool_use_id: None,
    }
}

fn hook_notice(a: &Obj) -> Option<Notice> {
    let kind = str_of(a, "type").unwrap_or("");
    if !kind.starts_with("hook_") {
        return None;
    }
    let event = str_of(a, "hookEvent")
        .map(str::to_owned)
        .or_else(|| str_of(a, "hookName").map(|n| n.split(':').next().unwrap_or(n).to_owned()))
        .unwrap_or_else(|| "Hook".into());
    if kind == "hook_permission_decision" {
        let d = str_of(a, "decision")?;
        return Some(Notice {
            source: NoticeSource::Hook,
            level: if d == "deny" {
                NoticeLevel::Warning
            } else {
                NoticeLevel::Info
            },
            text: format!("{event} hook: {d}"),
            tool_use_id: None,
        });
    }
    let raw = ["content", "message", "stderr", "blockingError"]
        .iter()
        .find_map(|k| a.get(*k))?;
    let body = match raw {
        Value::Array(items) => items
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("\n"),
        Value::String(s) => s.clone(),
        _ => String::new(),
    };
    let body = body.trim();
    if body.is_empty() {
        return None;
    }
    Some(Notice {
        source: NoticeSource::Hook,
        level: if kind.contains("error") || kind.contains("block") {
            NoticeLevel::Error
        } else {
            NoticeLevel::Info
        },
        text: format!("{event} hook: {body}"),
        tool_use_id: None,
    })
}

/// A slash command as typed: `<command-name>/usage</command-name>…` → `/usage args`.
pub fn command_text(text: &str) -> String {
    let t = text.trim_start();
    let Some(rest) = t.strip_prefix("<command-name>") else {
        return text.to_owned();
    };
    let Some(end) = rest.find("</command-name>") else {
        return text.to_owned();
    };
    let cmd = rest[..end].trim();
    match tag_of(text, "command-args") {
        Some(args) => format!("{cmd} {args}"),
        None => cmd.to_owned(),
    }
}

/// A slash command's output without its stdout tags and ANSI colours.
pub fn local_output(text: &str) -> String {
    let t = text
        .replace("<local-command-stdout>", "")
        .replace("</local-command-stdout>", "")
        .replace("<local-command-stderr>", "")
        .replace("</local-command-stderr>", "");
    strip_ansi(&t).trim().to_owned()
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            for d in chars.by_ref() {
                if d.is_ascii_alphabetic() {
                    break;
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

fn notice(rec: &mut Rec, n: Option<Notice>) -> bool {
    match n {
        Some(n) => {
            rec.kind = RecKind::Notice;
            rec.notice = Some(n);
            true
        }
        None => false,
    }
}

fn level_of(v: Option<&str>) -> NoticeLevel {
    match v {
        Some("warning") => NoticeLevel::Warning,
        Some("error") => NoticeLevel::Error,
        _ => NoticeLevel::Info,
    }
}

fn classify(raw: &str, offset: u64, main_thread: bool, agent: Option<&str>) -> Option<Rec> {
    let Ok(Value::Object(o)) = serde_json::from_str::<Value>(raw) else {
        return None;
    };
    if main_thread && o.get("isSidechain") == Some(&Value::Bool(true)) {
        return None;
    }
    if let Some(agent) = agent
        && str_of(&o, "agentId").map(normalize_agent_id) != Some(agent)
    {
        return None;
    }
    let ty = str_of(&o, "type").unwrap_or("").to_owned();
    let mut rec = Rec {
        offset,
        o,
        kind: RecKind::User,
        notice: None,
        queued: None,
        msg_id: None,
        tool_uses: Vec::new(),
        results: Vec::new(),
    };
    let o = &rec.o;
    match ty.as_str() {
        "system" => {
            let sub = str_of(o, "subtype").unwrap_or("");
            let n = match sub {
                "local_command" => {
                    let out = local_output(str_of(o, "content").unwrap_or(""));
                    (!out.is_empty()).then_some(Notice {
                        source: NoticeSource::Command,
                        level: NoticeLevel::Info,
                        text: out,
                        tool_use_id: None,
                    })
                }
                "informational" => {
                    let t = str_of(o, "content").unwrap_or("").trim().to_owned();
                    (!t.is_empty()).then(|| Notice {
                        source: NoticeSource::System,
                        level: level_of(str_of(o, "level")),
                        text: t,
                        tool_use_id: None,
                    })
                }
                "compact_boundary" => {
                    rec.kind = RecKind::Boundary;
                    return Some(rec);
                }
                _ => return None,
            };
            return notice(&mut rec, n).then_some(rec);
        }
        "attachment" => {
            let a = o
                .get("attachment")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            if str_of(&a, "type") == Some("queued_command") {
                let t = prompt_text(a.get("prompt"));
                let tt = t.trim_start();
                if tt.starts_with("<task-notification>") {
                    let n = task_notice(&t);
                    return notice(&mut rec, Some(n)).then_some(rec);
                }
                if tt.starts_with("<agent-message") {
                    let n = agent_message_notice(&t);
                    return notice(&mut rec, Some(n)).then_some(rec);
                }
                let images = a.get("prompt").and_then(Value::as_array).is_some_and(|p| {
                    p.iter()
                        .any(|b| b.get("type").and_then(Value::as_str) == Some("image"))
                });
                if t.trim().is_empty() && !images {
                    return None;
                }
                rec.queued = a.get("prompt").cloned();
                return Some(rec);
            }
            let n = hook_notice(&a);
            return notice(&mut rec, n).then_some(rec);
        }
        "assistant" => {
            let content = content_of(o)?.as_array()?.clone();
            rec.kind = RecKind::Assistant;
            rec.msg_id = o
                .get("message")
                .and_then(|m| m.get("id"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            for b in &content {
                if b.get("type").and_then(Value::as_str) == Some("tool_use")
                    && let Some(id) = b.get("id").and_then(Value::as_str)
                {
                    rec.tool_uses.push(id.to_owned());
                }
            }
            return Some(rec);
        }
        "user" => {}
        _ => return None,
    }
    if o.get("isMeta") == Some(&Value::Bool(true)) {
        return None;
    }
    if o.get("isCompactSummary") == Some(&Value::Bool(true)) {
        rec.kind = RecKind::Summary;
        return Some(rec);
    }
    let content = content_of(o).cloned();
    let typed = prompt_text(content.as_ref());
    let typed = typed.trim();
    if typed.starts_with("<task-notification>") {
        let n = task_notice(typed);
        return notice(&mut rec, Some(n)).then_some(rec);
    }
    if typed.starts_with("<local-command-stdout>") || typed.starts_with("<local-command-stderr>") {
        let out = local_output(typed);
        let n = (!out.is_empty()).then_some(Notice {
            source: NoticeSource::Command,
            level: NoticeLevel::Info,
            text: out,
            tool_use_id: None,
        });
        return notice(&mut rec, n).then_some(rec);
    }
    if typed.starts_with("[Request interrupted by user") && typed.ends_with(']') {
        let n = Notice {
            source: NoticeSource::Interrupt,
            level: NoticeLevel::Info,
            text: typed[1..typed.len() - 1].to_owned(),
            tool_use_id: None,
        };
        return notice(&mut rec, Some(n)).then_some(rec);
    }
    match content {
        Some(Value::String(s)) => (!s.trim().is_empty()).then_some(rec),
        Some(Value::Array(blocks)) => {
            for b in &blocks {
                if b.get("type").and_then(Value::as_str) == Some("tool_result")
                    && let Some(id) = b.get("tool_use_id").and_then(Value::as_str)
                {
                    rec.results.push(id.to_owned());
                }
            }
            if !rec.results.is_empty() {
                rec.kind = RecKind::Results;
                return Some(rec);
            }
            let shown = blocks
                .iter()
                .any(|b| match b.get("type").and_then(Value::as_str) {
                    Some("text") => b
                        .get("text")
                        .and_then(Value::as_str)
                        .is_some_and(|t| !t.trim().is_empty()),
                    Some("image") => true,
                    _ => false,
                });
            shown.then_some(rec)
        }
        _ => None,
    }
}

/// Entries a line adds (approximate; text blocks of one message count once).
fn units_of(rec: &Rec, text_ids: &mut HashSet<String>) -> usize {
    match rec.kind {
        RecKind::Results => 0,
        RecKind::Assistant => {
            let mut n = 0;
            for b in content_of(&rec.o)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                match b.get("type").and_then(Value::as_str) {
                    Some("text") => match &rec.msg_id {
                        Some(id) => {
                            if text_ids.insert(id.clone()) {
                                n += 1;
                            }
                        }
                        None => n += 1,
                    },
                    Some("thinking" | "redacted_thinking" | "tool_use") => n += 1,
                    _ => {}
                }
            }
            n
        }
        _ => 1,
    }
}

/// One page of `file`'s main thread (or of subagent `agent`'s inline lines), oldest first.
/// An unreadable file gives an empty page.
pub fn read_page(file: &Path, before: Option<u64>, limit: usize, agent: Option<&str>) -> Page {
    let want = limit.clamp(1, 200);
    let Ok(mut f) = File::open(file) else {
        return Page::default();
    };
    let size = f.metadata().map(|m| m.len()).unwrap_or(0);
    let end = before.unwrap_or(size).min(size);
    let agent = agent.map(normalize_agent_id);
    let main_thread = agent.is_none();
    let lines = lines_backwards(&mut f, end, MAX_SCAN_BYTES);
    let mut kept: Vec<Rec> = Vec::new(); // newest first
    let mut last_offset: Option<u64> = None;
    let (mut units, mut since) = (0usize, 0usize);
    let mut msg_ids: HashSet<String> = HashSet::new();
    let mut text_ids: HashSet<String> = HashSet::new();
    let mut waiting: HashSet<String> = HashSet::new();
    let mut summary_first = false;
    for (offset, text) in lines {
        let rec = classify(&text, offset, main_thread, agent);
        let take = if units < want {
            true
        } else {
            let related = rec.as_ref().is_some_and(|r| {
                r.msg_id.as_ref().is_some_and(|id| msg_ids.contains(id))
                    || r.tool_uses.iter().any(|id| waiting.contains(id))
                    || (summary_first && r.kind == RecKind::Boundary)
            });
            if related {
                since = 0;
                true
            } else {
                since += 1;
                if since > GROUP_LOOKBACK_LINES {
                    break;
                }
                false
            }
        };
        if !take {
            continue;
        }
        last_offset = Some(offset);
        if let Some(rec) = rec {
            units += units_of(&rec, &mut text_ids);
            if let Some(id) = &rec.msg_id {
                msg_ids.insert(id.clone());
            }
            waiting.extend(rec.results.iter().cloned());
            for id in &rec.tool_uses {
                waiting.remove(id);
            }
            summary_first = rec.kind == RecKind::Summary;
            kept.push(rec);
        }
    }
    let prev_cursor = match last_offset {
        Some(offset) => offset,
        None if end <= MAX_SCAN_BYTES => 0,
        None => end - MAX_SCAN_BYTES,
    };
    kept.reverse();
    Page {
        entries: build_entries(kept),
        prev_cursor: (prev_cursor > 0).then_some(prev_cursor),
        file_bytes: size,
    }
}

fn time_of(o: &Obj) -> u64 {
    str_of(o, "timestamp")
        .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
        .map(|t| t.timestamp_millis().max(0) as u64)
        .unwrap_or(0)
}

fn base64_bytes(data: &str) -> u64 {
    let pad = if data.ends_with("==") {
        2
    } else if data.ends_with('=') {
        1
    } else {
        0
    };
    ((data.len() * 3) / 4).saturating_sub(pad) as u64
}

fn image_of(b: &Value) -> ImageMeta {
    let src = b.get("source");
    ImageMeta {
        media_type: src
            .and_then(|s| s.get("media_type"))
            .and_then(Value::as_str)
            .unwrap_or("image")
            .to_owned(),
        bytes: src
            .and_then(|s| s.get("data"))
            .and_then(Value::as_str)
            .map(base64_bytes)
            .unwrap_or(0),
    }
}

fn images_of(content: &[Value]) -> Vec<ImageMeta> {
    content
        .iter()
        .filter(|b| b.get("type").and_then(Value::as_str) == Some("image"))
        .map(image_of)
        .collect()
}

/// A tool result's text (images as placeholders) and size.
fn result_text(content: Option<&Value>) -> (String, u64) {
    match content {
        Some(Value::String(s)) => (s.clone(), s.len() as u64),
        Some(Value::Array(blocks)) => {
            let mut parts = Vec::new();
            let mut bytes = 0;
            for b in blocks {
                match b.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        if let Some(t) = b.get("text").and_then(Value::as_str) {
                            parts.push(t.to_owned());
                            bytes += t.len() as u64;
                        }
                    }
                    Some("image") => {
                        let img = image_of(b);
                        parts.push(format!(
                            "[image {}, {} KB]",
                            img.media_type,
                            (img.bytes / 1024).max(1)
                        ));
                        bytes += img.bytes;
                    }
                    _ => {}
                }
            }
            (parts.join("\n"), bytes)
        }
        _ => (String::new(), 0),
    }
}

fn input_summary(name: &str, input: &Obj) -> String {
    let s = |k: &str| str_of(input, k).map(str::to_owned);
    let text = match name {
        "Bash" | "PowerShell" => s("command"),
        "Read" | "Edit" | "MultiEdit" | "Write" => s("file_path"),
        "NotebookEdit" => s("notebook_path"),
        "Grep" => match (s("pattern"), s("path")) {
            (Some(p), Some(w)) if !w.is_empty() => Some(format!("{p} in {w}")),
            (p, _) => p,
        },
        "Glob" => s("pattern"),
        "WebFetch" => s("url"),
        "WebSearch" => s("query"),
        "Skill" => s("skill"),
        _ => None,
    };
    let text = text.unwrap_or_else(|| Value::Object(input.clone()).to_string());
    // Board rows, card blocks and the Daydream card parse maomi-board inputs as JSON, which
    // would not parse once clipped.
    if name.contains("maomi-board__") {
        return text;
    }
    clip(&text, RESULT_PREVIEW_CHARS).0
}

fn questions_of(input: &Obj) -> Vec<Question> {
    let Some(list) = input.get("questions").and_then(Value::as_array) else {
        return Vec::new();
    };
    list.iter()
        .take(4)
        .filter_map(|q| {
            let question = q.get("question")?.as_str()?.to_owned();
            let options = q
                .get("options")?
                .as_array()?
                .iter()
                .take(8)
                .filter_map(|o| {
                    let label = o.get("label")?.as_str()?.to_owned();
                    let d = o
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    Some((label, d))
                })
                .collect();
            Some(Question {
                question,
                header: q
                    .get("header")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                options,
                multi_select: q.get("multiSelect") == Some(&Value::Bool(true)),
                answer: None,
                notes: None,
            })
        })
        .collect()
}

fn tool_of(b: &Value, input_ref: Ref, prompt_ref: Ref) -> Tool {
    let name = b
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("tool")
        .to_owned();
    let input = b
        .get("input")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut tool = Tool {
        id: b.get("id").and_then(Value::as_str).unwrap_or("").to_owned(),
        status: ToolStatus::Pending,
        result: None,
        input_ref,
        input: input_summary(&name, &input),
        description: str_of(&input, "description")
            .map(str::trim)
            .filter(|d| !d.is_empty())
            .map(|d| clip(d, 200).0),
        path: match name.as_str() {
            "NotebookEdit" => str_of(&input, "notebook_path"),
            "Read" | "Edit" | "MultiEdit" | "Write" => str_of(&input, "file_path"),
            _ => None,
        }
        .filter(|p| p.len() <= 4096)
        .map(str::to_owned),
        added: None,
        removed: None,
        lines: None,
        hits: None,
        questions: Vec::new(),
        subagent: None,
        name,
    };
    if tool.name == "AskUserQuestion" {
        tool.questions = questions_of(&input);
    }
    if tool.name == "Agent" || tool.name == "Task" {
        let (prompt, prompt_truncated) =
            clip(str_of(&input, "prompt").unwrap_or(""), PREVIEW_CHARS);
        tool.subagent = Some(Subagent {
            agent_type: str_of(&input, "subagent_type").map(str::to_owned),
            prompt,
            prompt_truncated,
            prompt_ref: Some(prompt_ref),
            ..Subagent::default()
        });
    }
    tool
}

/// Key prefix of [`live_entry`] entries.
const LIVE_KEY: &str = "live:";

/// A finished block the chat reported, as the entry it will be once the transcript has it.
/// Claude Code writes transcript lines late, so the timeline shows these until then.
pub fn live_entry(
    id: &str,
    at: u64,
    message_id: &str,
    model: &str,
    block: &crate::protocol::Block,
) -> Option<Entry> {
    use crate::protocol::Block as Live;
    // Points at no line: opening the fold reads nothing until the transcript entry takes over.
    let r = |part: Part| Ref {
        offset: u64::MAX,
        block: 0,
        part,
        uuid: None,
    };
    let kind = match block {
        Live::Text { text } => {
            let (text, truncated) = clip(text.trim(), TEXT_MAX_CHARS);
            (!text.is_empty()).then_some(Kind::Assistant {
                text,
                truncated,
                refs: Vec::new(),
            })?
        }
        Live::Thinking { text } => {
            let (text, truncated) = clip(text.trim(), PREVIEW_CHARS);
            (!text.is_empty()).then_some(Kind::Thinking {
                text,
                truncated,
                empty: false,
                r#ref: None,
            })?
        }
        Live::ToolUse {
            id, name, input, ..
        } => {
            // A long input arrives cut and does not parse; the row then shows only the name.
            let input = serde_json::from_str(input).unwrap_or(Value::Null);
            let b = json!({ "id": id, "name": name, "input": input });
            Kind::Tool(Box::new(tool_of(&b, r(Part::Input), r(Part::Prompt))))
        }
    };
    Some(Entry {
        meta: Meta {
            key: format!("{LIVE_KEY}{id}"),
            at,
            msg_id: Some(message_id.to_owned()),
            model: Some(model.to_owned()).filter(|m| !m.is_empty()),
            ..Meta::default()
        },
        kind,
    })
}

impl Entry {
    /// Made by [`live_entry`], not read from the transcript.
    pub fn is_live(&self) -> bool {
        self.meta.key.starts_with(LIVE_KEY)
    }

    /// Whether this transcript entry holds the block `live` was made from.
    pub fn covers(&self, live: &Entry) -> bool {
        let holds = |whole: &str, cut: bool, part: &str| {
            let part: String = part.trim_end_matches('…').chars().take(200).collect();
            cut || whole.contains(part.trim_end())
        };
        match (&self.kind, &live.kind) {
            (Kind::Tool(a), Kind::Tool(b)) => a.id == b.id,
            _ if self.meta.msg_id != live.meta.msg_id => false,
            (
                Kind::Assistant {
                    text, truncated, ..
                },
                Kind::Assistant { text: part, .. },
            ) => holds(text, *truncated, part),
            (Kind::Thinking { text, .. }, Kind::Thinking { text: part, .. }) => {
                holds(text, false, part)
            }
            _ => false,
        }
    }
}

/// Structured details from a result's `toolUseResult`.
fn apply_hints(tool: &mut Tool, model: &mut Option<String>, tur: Option<&Obj>, text: &str) {
    if !tool.questions.is_empty() {
        let parsed;
        let answers: &Obj = match tur
            .and_then(|t| t.get("answers"))
            .and_then(Value::as_object)
        {
            Some(a) => a,
            None => {
                parsed = parse_answers(text);
                &parsed
            }
        };
        let notes = tur
            .and_then(|t| t.get("annotations"))
            .and_then(Value::as_object);
        for q in &mut tool.questions {
            q.answer = answers
                .get(&q.question)
                .and_then(Value::as_str)
                .map(str::to_owned);
            q.notes = notes
                .and_then(|n| n.get(&q.question))
                .and_then(|n| n.get("notes"))
                .and_then(Value::as_str)
                .map(str::to_owned);
        }
        return;
    }
    if let Some(sub) = &mut tool.subagent {
        sub.agent_id = tur
            .and_then(|t| str_of(t, "agentId"))
            .map(str::to_owned)
            .or_else(|| {
                text.split("agentId: ").nth(1).map(|r| {
                    r.chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '-' || *c == '_')
                        .collect()
                })
            })
            .filter(|s: &String| !s.is_empty());
        if model.is_none() {
            *model = tur
                .and_then(|t| str_of(t, "resolvedModel").or_else(|| str_of(t, "model")))
                .map(str::to_owned);
        }
        let n = |k: &str| tur.and_then(|t| t.get(k)).and_then(Value::as_u64);
        sub.duration_ms = n("totalDurationMs");
        sub.tokens = n("totalTokens");
        sub.tool_uses = n("totalToolUseCount");
        return;
    }
    let Some(tur) = tur else { return };
    match tool.name.as_str() {
        "Edit" | "MultiEdit" | "Write" => {
            let hunks = tur.get("structuredPatch").and_then(Value::as_array);
            let (mut added, mut removed) = (0, 0);
            for h in hunks.into_iter().flatten() {
                for l in h
                    .get("lines")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    match l.as_str() {
                        Some(l) if l.starts_with('+') => added += 1,
                        Some(l) if l.starts_with('-') => removed += 1,
                        _ => {}
                    }
                }
            }
            let created = str_of(tur, "type") == Some("create");
            if hunks.is_none_or(|h| h.is_empty())
                && created
                && let Some(c) = str_of(tur, "content")
            {
                added = if c.is_empty() {
                    0
                } else {
                    c.trim_end_matches('\n').split('\n').count() as u64
                };
            }
            if hunks.is_some_and(|h| !h.is_empty()) || created {
                tool.added = Some(added);
                tool.removed = Some(removed);
            }
        }
        "Read" => {
            tool.lines = tur
                .get("file")
                .and_then(|f| f.get("numLines"))
                .and_then(Value::as_u64);
        }
        "Grep" => {
            tool.hits = ["numMatches", "numLines", "numFiles"]
                .iter()
                .find_map(|k| tur.get(*k).and_then(Value::as_u64));
        }
        _ => {}
    }
}

fn parse_answers(text: &str) -> Obj {
    let mut out = Obj::new();
    let mut rest = text;
    while let Some(start) = rest.find('"') {
        let after = &rest[start + 1..];
        let Some(q_end) = after.find("\"=\"") else {
            break;
        };
        let q = &after[..q_end];
        let after_a = &after[q_end + 3..];
        let Some(a_end) = after_a.find('"') else {
            break;
        };
        out.insert(q.to_owned(), Value::String(after_a[..a_end].to_owned()));
        rest = &after_a[a_end + 1..];
    }
    out
}

fn build_entries(recs: Vec<Rec>) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    // Assistant entry index → its text parts and refs.
    let mut texts: HashMap<usize, (Vec<String>, Vec<Ref>)> = HashMap::new();
    let mut by_msg: HashMap<String, usize> = HashMap::new();
    let mut first_by_msg: HashMap<String, usize> = HashMap::new();
    let mut tools: HashMap<String, usize> = HashMap::new();
    let mut compaction: Option<usize> = None;
    for rec in recs {
        let o = &rec.o;
        let uuid = str_of(o, "uuid").map(str::to_owned);
        let base = |block: i64| Meta {
            key: format!(
                "{}:{block}",
                uuid.clone().unwrap_or_else(|| rec.offset.to_string())
            ),
            at: time_of(o),
            uuid: uuid.clone(),
            msg_id: rec.msg_id.clone(),
            sidechain: o.get("isSidechain") == Some(&Value::Bool(true)),
            ..Meta::default()
        };
        let r = |block: i64, part: Part| Ref {
            offset: rec.offset,
            block,
            part,
            uuid: uuid.clone(),
        };
        let content = content_of(o);
        match rec.kind {
            RecKind::Boundary => {
                let meta = o.get("compactMetadata");
                out.push(Entry {
                    meta: base(0),
                    kind: Kind::Compaction {
                        summary: None,
                        truncated: false,
                        r#ref: None,
                        trigger: meta
                            .and_then(|m| m.get("trigger"))
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        pre_tokens: meta
                            .and_then(|m| m.get("preTokens"))
                            .and_then(Value::as_u64),
                    },
                });
                compaction = Some(out.len() - 1);
            }
            RecKind::Summary => {
                let (text, truncated) = clip(user_text(content).trim(), PREVIEW_CHARS);
                let target = match compaction.take() {
                    Some(i) if matches!(&out[i].kind, Kind::Compaction { summary: None, .. }) => i,
                    _ => {
                        out.push(Entry {
                            meta: base(0),
                            kind: Kind::Compaction {
                                summary: None,
                                truncated: false,
                                r#ref: None,
                                trigger: None,
                                pre_tokens: None,
                            },
                        });
                        out.len() - 1
                    }
                };
                if let Kind::Compaction {
                    summary,
                    truncated: t,
                    r#ref,
                    ..
                } = &mut out[target].kind
                {
                    *summary = Some(text);
                    *t = truncated;
                    *r#ref = Some(r(-1, Part::Content));
                }
            }
            RecKind::Notice => {
                let Some(n) = rec.notice.as_ref() else {
                    continue;
                };
                let (text, truncated) = clip(&n.text, PREVIEW_CHARS);
                out.push(Entry {
                    meta: base(0),
                    kind: Kind::Notice {
                        source: n.source,
                        level: n.level,
                        text,
                        truncated,
                        tool_use_id: n.tool_use_id.clone(),
                    },
                });
            }
            RecKind::User => {
                let body = rec.queued.as_ref().or(content);
                let (text, truncated) = clip(command_text(&user_text(body)).trim(), PREVIEW_CHARS);
                let images = body
                    .and_then(Value::as_array)
                    .map(|b| images_of(b))
                    .unwrap_or_default();
                let r#ref = ((truncated || !images.is_empty()) && rec.queued.is_none())
                    .then(|| r(-1, Part::Content));
                out.push(Entry {
                    meta: base(0),
                    kind: Kind::User {
                        text,
                        truncated,
                        images,
                        r#ref,
                    },
                });
            }
            RecKind::Assistant => {
                let msg = o.get("message");
                let model = msg
                    .and_then(|m| m.get("model"))
                    .and_then(Value::as_str)
                    .filter(|m| *m != "<synthetic>")
                    .map(str::to_owned);
                let effort = str_of(o, "effort").map(str::to_owned);
                let before = out.len();
                for (i, b) in content
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .enumerate()
                {
                    let i = i as i64;
                    match b.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            let text = b.get("text").and_then(Value::as_str).unwrap_or("");
                            if text.trim().is_empty() {
                                continue;
                            }
                            let idx = match rec.msg_id.as_ref().and_then(|id| by_msg.get(id)) {
                                Some(&idx) => idx,
                                None => {
                                    out.push(Entry {
                                        meta: base(i),
                                        kind: Kind::Assistant {
                                            text: String::new(),
                                            truncated: false,
                                            refs: Vec::new(),
                                        },
                                    });
                                    let idx = out.len() - 1;
                                    if let Some(id) = &rec.msg_id {
                                        by_msg.insert(id.clone(), idx);
                                    }
                                    idx
                                }
                            };
                            let t = texts.entry(idx).or_default();
                            t.0.push(text.to_owned());
                            t.1.push(r(i, Part::Content));
                        }
                        Some(kind @ ("thinking" | "redacted_thinking")) => {
                            let text = if kind == "thinking" {
                                b.get("thinking")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .trim()
                            } else {
                                ""
                            };
                            let (preview, truncated) = clip(text, PREVIEW_CHARS);
                            out.push(Entry {
                                meta: base(i),
                                kind: Kind::Thinking {
                                    text: preview,
                                    truncated,
                                    empty: text.is_empty(),
                                    r#ref: truncated.then(|| r(i, Part::Content)),
                                },
                            });
                        }
                        Some("tool_use") if b.get("id").and_then(Value::as_str).is_some() => {
                            let tool = tool_of(b, r(i, Part::Input), r(i, Part::Prompt));
                            let mut meta = base(i);
                            if let Some(m) = b
                                .get("input")
                                .and_then(|inp| inp.get("model"))
                                .and_then(Value::as_str)
                                .filter(|_| tool.subagent.is_some())
                            {
                                meta.model = Some(m.to_owned());
                            }
                            tools.insert(tool.id.clone(), out.len());
                            out.push(Entry {
                                meta,
                                kind: Kind::Tool(Box::new(tool)),
                            });
                        }
                        _ => {}
                    }
                }
                for e in &mut out[before..] {
                    if e.meta.model.is_none() {
                        e.meta.model.clone_from(&model);
                    }
                    if effort.is_some() {
                        e.meta.effort.clone_from(&effort);
                    }
                }
                let out_tokens = msg
                    .and_then(|m| m.get("usage"))
                    .and_then(|u| u.get("output_tokens"))
                    .and_then(Value::as_u64);
                if let (Some(tokens), Some(id)) = (out_tokens, &rec.msg_id) {
                    let first = first_by_msg
                        .get(id)
                        .copied()
                        .or((before < out.len()).then_some(before));
                    if let Some(first) = first {
                        first_by_msg.insert(id.clone(), first);
                        let t = &mut out[first].meta.output_tokens;
                        *t = Some(t.unwrap_or(0).max(tokens));
                    }
                }
            }
            RecKind::Results => {
                let Some(blocks) = content.and_then(Value::as_array) else {
                    continue;
                };
                let only = rec.results.len() == 1;
                let tur = o
                    .get("toolUseResult")
                    .and_then(Value::as_object)
                    .filter(|_| only);
                for (i, b) in blocks.iter().enumerate() {
                    if b.get("type").and_then(Value::as_str) != Some("tool_result") {
                        continue;
                    }
                    let Some(&idx) = b
                        .get("tool_use_id")
                        .and_then(Value::as_str)
                        .and_then(|id| tools.get(id))
                    else {
                        continue; // its call is on an older page
                    };
                    let (text, bytes) = result_text(b.get("content"));
                    let (preview, truncated) = clip(&text, RESULT_PREVIEW_CHARS);
                    let is_error = b.get("is_error") == Some(&Value::Bool(true));
                    let entry = &mut out[idx];
                    let Kind::Tool(tool) = &mut entry.kind else {
                        continue;
                    };
                    tool.status = if is_error {
                        ToolStatus::Error
                    } else {
                        ToolStatus::Ok
                    };
                    tool.result = Some(ToolResult {
                        preview,
                        truncated,
                        bytes,
                        at: time_of(o),
                        r#ref: r(i as i64, Part::Content),
                        images: b
                            .get("content")
                            .and_then(Value::as_array)
                            .map(|c| images_of(c))
                            .unwrap_or_default(),
                    });
                    apply_hints(tool, &mut entry.meta.model, tur, &text);
                    // A Maomi safeguard that stopped the call writes its reason as the error.
                    if is_error
                        && let Some(line) = text
                            .trim_start()
                            .lines()
                            .next()
                            .filter(|l| l.starts_with("Maomi"))
                    {
                        let (text, truncated) = clip(line.trim(), PREVIEW_CHARS);
                        let mut meta = base(i as i64);
                        meta.key.push_str(":maomi");
                        out.push(Entry {
                            meta,
                            kind: Kind::Notice {
                                source: NoticeSource::Hook,
                                level: NoticeLevel::Warning,
                                text,
                                truncated,
                                tool_use_id: None,
                            },
                        });
                    }
                }
            }
        }
    }
    for (idx, (parts, refs)) in texts {
        let (text, truncated) = clip(parts.join("\n\n").trim(), TEXT_MAX_CHARS);
        if let Kind::Assistant {
            text: t,
            truncated: tr,
            refs: rf,
        } = &mut out[idx].kind
        {
            *t = text;
            *tr = truncated;
            if truncated {
                *rf = refs;
            }
        }
    }
    out
}

/// The full block `r` names in `file`; Err with why it could not be read.
pub fn read_block(file: &Path, r: &Ref) -> Result<Block, String> {
    let mut f = File::open(file).map_err(|_| "transcript not readable".to_owned())?;
    let size = f.metadata().map(|m| m.len()).unwrap_or(0);
    if r.offset >= size {
        return Err("offset past the end of the transcript".into());
    }
    if r.offset > 0 {
        let mut prev = [0u8; 1];
        f.seek(SeekFrom::Start(r.offset - 1))
            .map_err(|e| e.to_string())?;
        f.read_exact(&mut prev).map_err(|e| e.to_string())?;
        if prev[0] != b'\n' {
            return Err("no transcript line starts at this offset".into());
        }
    }
    f.seek(SeekFrom::Start(r.offset))
        .map_err(|e| e.to_string())?;
    let mut line = Vec::new();
    let mut buf = vec![0u8; CHUNK];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        if let Some(nl) = buf[..n].iter().position(|&b| b == b'\n') {
            line.extend_from_slice(&buf[..nl]);
            break;
        }
        line.extend_from_slice(&buf[..n]);
        if line.len() as u64 > MAX_SCAN_BYTES {
            return Err("line too long".into());
        }
    }
    let Ok(Value::Object(o)) = serde_json::from_slice::<Value>(&line) else {
        return Err("transcript line does not parse".into());
    };
    if r.uuid
        .as_deref()
        .is_some_and(|u| str_of(&o, "uuid") != Some(u))
    {
        return Err("transcript line changed".into());
    }
    let content = content_of(&o);
    let text = if r.block == -1 {
        if r.part != Part::Content || str_of(&o, "type") != Some("user") {
            return Err("block -1 is only valid for user text".into());
        }
        user_text(content)
    } else {
        let b = match content {
            Some(Value::String(s)) if r.block == 0 && r.part == Part::Content => {
                return Ok(finish_block(s.clone(), Vec::new()));
            }
            Some(Value::Array(blocks)) => blocks.get(r.block as usize),
            _ => None,
        }
        .ok_or("no such block")?;
        match (r.part, b.get("type").and_then(Value::as_str)) {
            (Part::Input, Some("tool_use")) => {
                serde_json::to_string_pretty(b.get("input").unwrap_or(&Value::Null))
                    .unwrap_or_default()
            }
            (Part::Prompt, Some("tool_use")) => b
                .get("input")
                .and_then(|i| i.get("prompt"))
                .and_then(Value::as_str)
                .ok_or("tool call has no prompt")?
                .to_owned(),
            (Part::Input | Part::Prompt, _) => return Err("block is not a tool call".into()),
            (Part::Content, Some("text")) => b
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            (Part::Content, Some("thinking")) => b
                .get("thinking")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            (Part::Content, Some("redacted_thinking")) => String::new(),
            (Part::Content, Some("tool_result")) => result_text(b.get("content")).0,
            _ => return Err("block has no text".into()),
        }
    };
    Ok(finish_block(text, block_images(content, r)))
}

fn finish_block(text: String, images: Vec<BlockImage>) -> Block {
    let bytes = text.len() as u64;
    if text.len() <= BLOCK_MAX_BYTES {
        return Block {
            text,
            truncated: false,
            bytes,
            images,
        };
    }
    let mut cut = BLOCK_MAX_BYTES;
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    Block {
        text: text[..cut].to_owned(),
        truncated: true,
        bytes,
        images,
    }
}

fn block_images(content: Option<&Value>, r: &Ref) -> Vec<BlockImage> {
    let Some(Value::Array(content)) = content else {
        return Vec::new();
    };
    if r.part != Part::Content {
        return Vec::new();
    }
    let parts: &[Value] = if r.block == -1 {
        content
    } else {
        match content.get(r.block as usize) {
            Some(b) if b.get("type").and_then(Value::as_str) == Some("tool_result") => {
                match b.get("content") {
                    Some(Value::Array(p)) => p,
                    _ => return Vec::new(),
                }
            }
            _ => return Vec::new(),
        }
    };
    parts
        .iter()
        .filter(|p| p.get("type").and_then(Value::as_str) == Some("image"))
        .filter_map(|p| {
            let src = p.get("source")?;
            if src.get("type").and_then(Value::as_str) != Some("base64") {
                return None;
            }
            let media_type = src.get("media_type")?.as_str()?.to_owned();
            if !matches!(
                media_type.as_str(),
                "image/png" | "image/jpeg" | "image/gif" | "image/webp"
            ) {
                return None;
            }
            let data = src.get("data")?.as_str()?;
            Some(if data.len() > BLOCK_MAX_IMAGE_BASE64 {
                BlockImage::Omitted {
                    media_type,
                    bytes: base64_bytes(data),
                }
            } else {
                BlockImage::Data {
                    media_type,
                    data: data.to_owned(),
                }
            })
        })
        .take(BLOCK_MAX_IMAGES)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    fn write_lines(lines: &[Value]) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "maomi-transcript-{}-{}.jsonl",
            std::process::id(),
            rand_suffix()
        ));
        let mut f = File::create(&path).unwrap();
        for l in lines {
            writeln!(f, "{l}").unwrap();
        }
        path
    }

    fn rand_suffix() -> u64 {
        use std::sync::atomic::{AtomicU64, Ordering};
        static N: AtomicU64 = AtomicU64::new(0);
        N.fetch_add(1, Ordering::Relaxed)
    }

    fn sample() -> Vec<Value> {
        serde_json::json!([
            {"type":"user","uuid":"u1","timestamp":"2026-12-01T09:58:12Z","message":{"role":"user","content":"Take a screenshot"}},
            {"type":"assistant","uuid":"a1","timestamp":"2026-12-01T09:58:15Z","effort":"high","message":{"id":"m1","model":"claude-opus-5-5","usage":{"output_tokens":40},"content":[
                {"type":"thinking","thinking":"Looking at the layout"},
                {"type":"text","text":"Reading it."},
                {"type":"tool_use","id":"t1","name":"Read","input":{"file_path":"C:\\p\\view.rs"}}]}},
            {"type":"user","uuid":"r1","timestamp":"2026-12-01T09:58:16Z","toolUseResult":{"file":{"numLines":212}},"message":{"content":[
                {"type":"tool_result","tool_use_id":"t1","content":"1 fn main() {}"}]}},
            {"type":"assistant","uuid":"a2","timestamp":"2026-12-01T09:58:20Z","message":{"id":"m2","model":"claude-opus-5-5","content":[
                {"type":"tool_use","id":"t2","name":"Agent","input":{"description":"Find uses","subagent_type":"Explore","prompt":"Find every LimitWindow use","model":"sonnet"}}]}},
            {"type":"user","uuid":"r2","timestamp":"2026-12-01T09:58:40Z","toolUseResult":{"agentId":"abc123","totalDurationMs":6000,"totalTokens":31700,"totalToolUseCount":2},"message":{"content":[
                {"type":"tool_result","tool_use_id":"t2","content":[{"type":"text","text":"3 places"}]}]}},
            {"type":"user","uuid":"n1","timestamp":"2026-12-01T09:59:00Z","message":{"content":"[Request interrupted by user]"}},
            {"type":"system","subtype":"compact_boundary","uuid":"b1","timestamp":"2026-12-01T10:00:00Z","compactMetadata":{"trigger":"auto","preTokens":120000}},
            {"type":"user","uuid":"s1","isCompactSummary":true,"timestamp":"2026-12-01T10:00:01Z","message":{"content":"The summary"}},
            {"type":"user","uuid":"u2","isSidechain":true,"timestamp":"2026-12-01T10:00:02Z","message":{"content":"subagent line"}}
        ])
        .as_array()
        .unwrap()
        .clone()
    }

    #[test]
    fn page_builds_every_kind() {
        let path = write_lines(&sample());
        let page = read_page(&path, None, 50, None);
        std::fs::remove_file(&path).ok();
        let kinds: Vec<&str> = page
            .entries
            .iter()
            .map(|e| match &e.kind {
                Kind::User { .. } => "user",
                Kind::Assistant { .. } => "assistant",
                Kind::Thinking { .. } => "thinking",
                Kind::Tool(t) if t.subagent.is_some() => "subagent",
                Kind::Tool(_) => "tool",
                Kind::Notice { .. } => "notice",
                Kind::Compaction { .. } => "compaction",
            })
            .collect();
        assert_eq!(
            kinds,
            [
                "user",
                "thinking",
                "assistant",
                "tool",
                "subagent",
                "notice",
                "compaction"
            ]
        );
        assert_eq!(page.prev_cursor, None);
        let Kind::Tool(read) = &page.entries[3].kind else {
            panic!()
        };
        assert_eq!(read.status, ToolStatus::Ok);
        assert_eq!(read.lines, Some(212));
        assert_eq!(read.path.as_deref(), Some("C:\\p\\view.rs"));
        assert_eq!(
            page.entries[1].meta.model.as_deref(),
            Some("claude-opus-5-5")
        );
        assert_eq!(page.entries[1].meta.effort.as_deref(), Some("high"));
        assert_eq!(page.entries[1].meta.output_tokens, Some(40));
        let Kind::Tool(agent) = &page.entries[4].kind else {
            panic!()
        };
        let sub = agent.subagent.as_ref().unwrap();
        assert_eq!(sub.agent_id.as_deref(), Some("abc123"));
        assert_eq!(sub.tokens, Some(31_700));
        assert_eq!(page.entries[4].meta.model.as_deref(), Some("sonnet"));
        let Kind::Compaction {
            summary,
            pre_tokens,
            ..
        } = &page.entries[6].kind
        else {
            panic!()
        };
        assert_eq!(summary.as_deref(), Some("The summary"));
        assert_eq!(*pre_tokens, Some(120_000));
    }

    #[test]
    fn small_pages_keep_messages_whole_and_page_back() {
        let path = write_lines(&sample());
        let newest = read_page(&path, None, 1, None);
        assert!(newest.prev_cursor.is_some());
        let older = read_page(&path, newest.prev_cursor, 50, None);
        std::fs::remove_file(&path).ok();
        let total = newest.entries.len() + older.entries.len();
        assert_eq!(total, 7);
    }

    #[test]
    fn blocks_read_in_full() {
        let path = write_lines(&sample());
        let page = read_page(&path, None, 50, None);
        let Kind::Tool(read) = &page.entries[3].kind else {
            panic!()
        };
        let input = read_block(&path, &read.input_ref).unwrap();
        assert!(input.text.contains("view.rs"));
        let result = read_block(&path, &read.result.as_ref().unwrap().r#ref).unwrap();
        assert_eq!(result.text, "1 fn main() {}");
        let mut bad = read.input_ref.clone();
        bad.uuid = Some("other".into());
        assert!(read_block(&path, &bad).is_err());
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn board_inputs_stay_whole() {
        let done: Vec<String> = (0..40)
            .map(|i| format!("[added] item {i} with some longer text"))
            .collect();
        let name = "mcp__maomi-board__end_session";
        let input = serde_json::json!({"plan": "p-1", "done": done});
        let other = input_summary("mcp__x__y", input.as_object().unwrap());
        let whole = input_summary(name, input.as_object().unwrap());
        assert!(other.len() < whole.len());
        let h = crate::board::handoff_call(name, &whole).unwrap();
        assert_eq!(h.done.len(), 40);
    }

    fn r(offset: u64, block: i64, part: Part) -> Ref {
        Ref {
            offset,
            block,
            part,
            uuid: Some("u".into()),
        }
    }

    fn meta(key: &str) -> Meta {
        Meta {
            key: key.into(),
            at: 1000,
            ..Meta::default()
        }
    }

    fn plain_tool(id: &str, name: &str) -> Tool {
        Tool {
            id: id.into(),
            name: name.into(),
            status: ToolStatus::Pending,
            result: None,
            input_ref: r(10, 1, Part::Input),
            input: "x".into(),
            description: None,
            path: None,
            added: None,
            removed: None,
            lines: None,
            hits: None,
            questions: Vec::new(),
            subagent: None,
        }
    }

    /// Fixture: the JSON the web client's `TranscriptPage` type describes, one entry per shape.
    #[test]
    fn page_serializes_like_the_web_client_reads_it() {
        let mut full = meta("u1:0");
        full.uuid = Some("u1".into());
        full.sidechain = true;
        full.output_tokens = Some(40);
        full.model = Some("claude-opus-5-5".into());
        full.effort = Some("high".into());
        let mut read = plain_tool("t1", "Read");
        read.status = ToolStatus::Ok;
        read.path = Some("C:\\p\\a.rs".into());
        read.lines = Some(212);
        read.description = Some("look".into());
        read.result = Some(ToolResult {
            preview: "1 fn".into(),
            truncated: false,
            bytes: 4,
            at: 1500,
            r#ref: r(11, 0, Part::Content),
            images: vec![ImageMeta {
                media_type: "image/png".into(),
                bytes: 2048,
            }],
        });
        let mut edit = plain_tool("t2", "Edit");
        edit.status = ToolStatus::Error;
        edit.added = Some(3);
        edit.removed = Some(0);
        edit.hits = Some(1);
        let mut ask = plain_tool("t3", "AskUserQuestion");
        ask.questions = vec![
            Question {
                question: "Which?".into(),
                header: "Pick".into(),
                options: vec![("A".into(), "first".into()), ("B".into(), String::new())],
                multi_select: true,
                answer: Some("A".into()),
                notes: Some("because".into()),
            },
            Question {
                question: "Bare?".into(),
                header: String::new(),
                options: Vec::new(),
                multi_select: false,
                answer: None,
                notes: None,
            },
        ];
        let mut agent = plain_tool("t4", "Agent");
        agent.description = Some("Find uses".into());
        agent.subagent = Some(Subagent {
            agent_type: Some("Explore".into()),
            prompt: "Find it".into(),
            prompt_truncated: true,
            prompt_ref: Some(r(12, 0, Part::Prompt)),
            agent_id: Some("abc".into()),
            duration_ms: Some(6000),
            tokens: Some(31_700),
            tool_uses: Some(2),
        });
        let mut bare_agent = plain_tool("t5", "Task");
        bare_agent.subagent = Some(Subagent::default());
        let entry = |meta, kind| Entry { meta, kind };
        let page = Page {
            entries: vec![
                entry(
                    full,
                    Kind::User {
                        text: "hi".into(),
                        truncated: true,
                        images: vec![ImageMeta {
                            media_type: "image/png".into(),
                            bytes: 9,
                        }],
                        r#ref: Some(r(1, -1, Part::Content)),
                    },
                ),
                entry(
                    meta("u2:0"),
                    Kind::User {
                        text: "plain".into(),
                        truncated: false,
                        images: Vec::new(),
                        r#ref: None,
                    },
                ),
                entry(
                    meta("a1:1"),
                    Kind::Assistant {
                        text: "reply".into(),
                        truncated: true,
                        refs: vec![r(2, 1, Part::Content), r(2, 2, Part::Content)],
                    },
                ),
                entry(
                    meta("a2:1"),
                    Kind::Assistant {
                        text: "short".into(),
                        truncated: false,
                        refs: Vec::new(),
                    },
                ),
                entry(
                    meta("th:0"),
                    Kind::Thinking {
                        text: String::new(),
                        truncated: false,
                        empty: true,
                        r#ref: None,
                    },
                ),
                entry(
                    meta("th:1"),
                    Kind::Thinking {
                        text: "hmm".into(),
                        truncated: true,
                        empty: false,
                        r#ref: Some(r(3, 0, Part::Content)),
                    },
                ),
                entry(meta("t1:0"), Kind::Tool(Box::new(read))),
                entry(meta("t2:0"), Kind::Tool(Box::new(edit))),
                entry(meta("t3:0"), Kind::Tool(Box::new(ask))),
                entry(meta("t4:0"), Kind::Tool(Box::new(agent))),
                entry(meta("t5:0"), Kind::Tool(Box::new(bare_agent))),
                entry(
                    meta("n1:0"),
                    Kind::Notice {
                        source: NoticeSource::Task,
                        level: NoticeLevel::Warning,
                        text: "done".into(),
                        truncated: false,
                        tool_use_id: Some("t4".into()),
                    },
                ),
                entry(
                    meta("n2:0"),
                    Kind::Notice {
                        source: NoticeSource::Interrupt,
                        level: NoticeLevel::Error,
                        text: "stop".into(),
                        truncated: false,
                        tool_use_id: None,
                    },
                ),
                entry(
                    meta("b1:0"),
                    Kind::Compaction {
                        summary: Some("sum".into()),
                        truncated: true,
                        r#ref: Some(r(4, -1, Part::Content)),
                        trigger: Some("auto".into()),
                        pre_tokens: Some(120_000),
                    },
                ),
                entry(
                    meta("b2:0"),
                    Kind::Compaction {
                        summary: None,
                        truncated: false,
                        r#ref: None,
                        trigger: None,
                        pre_tokens: None,
                    },
                ),
            ],
            prev_cursor: None,
            file_bytes: 5000,
        };
        let ref_json = |o: u64, b: i64, p: &str| json!({"offset":o,"block":b,"part":p,"uuid":"u"});
        let want = json!({
            "entries": [
                {"kind":"user","key":"u1:0","at":1000,"uuid":"u1","sidechain":true,"outputTokens":40,
                 "model":"claude-opus-5-5","effort":"high","text":"hi","truncated":true,
                 "images":[{"mediaType":"image/png","bytes":9}],"ref":ref_json(1,-1,"content")},
                {"kind":"user","key":"u2:0","at":1000,"text":"plain","truncated":false},
                {"kind":"assistant","key":"a1:1","at":1000,"text":"reply","truncated":true,
                 "refs":[ref_json(2,1,"content"),ref_json(2,2,"content")]},
                {"kind":"assistant","key":"a2:1","at":1000,"text":"short","truncated":false},
                {"kind":"thinking","key":"th:0","at":1000,"text":"","truncated":false,"empty":true},
                {"kind":"thinking","key":"th:1","at":1000,"text":"hmm","truncated":true,"empty":false,
                 "ref":ref_json(3,0,"content")},
                {"kind":"tool","key":"t1:0","at":1000,"id":"t1","name":"Read","status":"ok","input":"x",
                 "description":"look","path":"C:\\p\\a.rs","lines":212,"inputRef":ref_json(10,1,"input"),
                 "result":{"preview":"1 fn","truncated":false,"bytes":4,"at":1500,
                           "ref":ref_json(11,0,"content"),"images":[{"mediaType":"image/png","bytes":2048}]}},
                {"kind":"tool","key":"t2:0","at":1000,"id":"t2","name":"Edit","status":"error","input":"x",
                 "added":3,"removed":0,"hits":1,"inputRef":ref_json(10,1,"input")},
                {"kind":"question","key":"t3:0","at":1000,"id":"t3","status":"pending",
                 "inputRef":ref_json(10,1,"input"),
                 "questions":[
                    {"question":"Which?","header":"Pick","multiSelect":true,"answer":"A","notes":"because",
                     "options":[{"label":"A","description":"first"},{"label":"B"}]},
                    {"question":"Bare?","multiSelect":false,"options":[]}]},
                {"kind":"subagent","key":"t4:0","at":1000,"id":"t4","status":"pending",
                 "inputRef":ref_json(10,1,"input"),"description":"Find uses","agentType":"Explore",
                 "prompt":"Find it","promptTruncated":true,"promptRef":ref_json(12,0,"prompt"),
                 "agentId":"abc","durationMs":6000,"tokens":31700,"toolUses":2},
                {"kind":"subagent","key":"t5:0","at":1000,"id":"t5","status":"pending",
                 "inputRef":ref_json(10,1,"input"),"prompt":"","promptTruncated":false,
                 "promptRef":ref_json(10,1,"input")},
                {"kind":"notice","key":"n1:0","at":1000,"source":"task","level":"warning","text":"done",
                 "truncated":false,"toolUseId":"t4"},
                {"kind":"notice","key":"n2:0","at":1000,"source":"interrupt","level":"error","text":"stop",
                 "truncated":false},
                {"kind":"compaction","key":"b1:0","at":1000,"summary":"sum","truncated":true,
                 "ref":ref_json(4,-1,"content"),"trigger":"auto","preTokens":120000},
                {"kind":"compaction","key":"b2:0","at":1000,"truncated":false}
            ],
            "prevCursor": null,
            "fileBytes": 5000
        });
        assert_eq!(serde_json::to_value(&page).unwrap(), want);
        let older = Page {
            prev_cursor: Some(777),
            ..Page::default()
        };
        assert_eq!(
            serde_json::to_value(&older).unwrap(),
            json!({"entries":[],"prevCursor":777,"fileBytes":0})
        );
    }

    #[test]
    fn blocks_serialize_like_the_web_client_reads_them() {
        let block = Block {
            text: "t".into(),
            truncated: true,
            bytes: 99,
            images: vec![
                BlockImage::Data {
                    media_type: "image/png".into(),
                    data: "AA==".into(),
                },
                BlockImage::Omitted {
                    media_type: "image/jpeg".into(),
                    bytes: 9_000_000,
                },
            ],
        };
        assert_eq!(
            block_json(&Ok(block)),
            json!({"ok":true,"text":"t","truncated":true,"bytes":99,"images":[
                {"mediaType":"image/png","data":"AA=="},
                {"mediaType":"image/jpeg","omittedBytes":9_000_000}]})
        );
        let bare = Block {
            text: String::new(),
            truncated: false,
            bytes: 0,
            images: Vec::new(),
        };
        assert_eq!(
            block_json(&Ok(bare)),
            json!({"ok":true,"text":"","truncated":false,"bytes":0})
        );
        assert_eq!(
            block_json(&Err("no such block".into())),
            json!({"ok":false,"error":"no such block"})
        );
    }

    #[test]
    fn refs_round_trip_through_json() {
        let sent = json!({"offset":5,"block":-1,"part":"prompt"});
        let got: Ref = serde_json::from_value(sent.clone()).unwrap();
        assert_eq!(got.part, Part::Prompt);
        assert_eq!(got.uuid, None);
        assert_eq!(serde_json::to_value(&got).unwrap(), sent);
    }

    /// A page read from a real file serializes without nulls beyond `prevCursor`.
    #[test]
    fn read_page_json_has_no_nulls() {
        let path = write_lines(&sample());
        let page = read_page(&path, None, 50, None);
        std::fs::remove_file(&path).ok();
        fn nulls(v: &Value, path: &str, out: &mut Vec<String>) {
            match v {
                Value::Null => out.push(path.to_owned()),
                Value::Array(a) => a.iter().for_each(|x| nulls(x, path, out)),
                Value::Object(o) => o
                    .iter()
                    .for_each(|(k, x)| nulls(x, &format!("{path}.{k}"), out)),
                _ => {}
            }
        }
        let mut found = Vec::new();
        nulls(&serde_json::to_value(&page).unwrap(), "", &mut found);
        assert_eq!(found, [".prevCursor"]);
    }

    #[test]
    fn slugs_and_commands() {
        assert_eq!(project_slug(r"f:\Code\my_app"), "f--Code-my-app");
        assert_eq!(
            command_text("<command-name>/model</command-name><command-args>opus</command-args>"),
            "/model opus"
        );
        assert_eq!(
            local_output("<local-command-stdout>\u{1b}[1mhi\u{1b}[0m</local-command-stdout>"),
            "hi"
        );
        assert!(transcript_path("/p", "../x").is_none());
    }

    #[test]
    fn sessions_belong_to_the_folder_they_ran_in() {
        assert_eq!(same_folder("F:\\Work\\app", "f:/work/app/"), cfg!(windows));
        assert!(same_folder("/w/app", "/w/app/"));
        assert!(!same_folder("F:\\Work\\my-app", "F:\\Work\\my app"));

        let dir = std::env::temp_dir().join(format!("maomi-head-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.jsonl");
        let lines = [
            r#"{"type":"user","isMeta":true,"cwd":"F:\\Work\\my app","message":{"content":"<x>"}}"#,
            r#"{"type":"user","cwd":"F:\\Work\\other","message":{"content":"fix the bug"}}"#,
        ];
        std::fs::write(&path, lines.join("\n")).unwrap();
        let head = session_head(&path);
        assert_eq!(
            head.cwd.as_deref(),
            Some("F:\\Work\\my app"),
            "the first folder named"
        );
        assert_eq!(head.title.as_deref(), Some("fix the bug"));
        assert_eq!(session_tail(&path).title(), None, "no title lines yet");

        let titled = [
            lines[1],
            r#"{"type":"ai-title","aiTitle":"Old name","sessionId":"s"}"#,
            r#"{"type":"user","turnPosition":{"promptIndex":0,"turnIndex":3},"message":{"content":"go"}}"#,
            r#"{"type":"assistant","message":{"usage":{"input_tokens":2,"cache_read_input_tokens":1000,"cache_creation_input_tokens":50}}}"#,
            r#"{"type":"assistant","isSidechain":true,"message":{"usage":{"input_tokens":9}}}"#,
            r#"{"type":"ai-title","aiTitle":"Fix the login bug","sessionId":"s"}"#,
        ];
        std::fs::write(&path, titled.join("\n")).unwrap();
        let tail = session_tail(&path);
        assert_eq!(
            tail.title().as_deref(),
            Some("Fix the login bug"),
            "the newest ai-title"
        );
        assert_eq!(
            tail.context_tokens,
            Some(1052),
            "the main chat's last reply"
        );
        assert_eq!(tail.turns, Some(3));

        let renamed = [
            titled[0],
            r#"{"type":"custom-title","customTitle":"my rename","sessionId":"s"}"#,
            titled[5],
        ];
        std::fs::write(&path, renamed.join("\n")).unwrap();
        assert_eq!(
            session_tail(&path).title().as_deref(),
            Some("my rename"),
            "a /rename beats Claude's title"
        );
        _ = std::fs::remove_dir_all(&dir);
    }
}
