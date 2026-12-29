//! One chat's state (ported from AgentSummary `chatSession.ts` and `chatControls.ts`):
//! sidecar events folded by [`ChatSession::apply`], plus the queue of messages typed while
//! Claude works and the idle check.
//!
//! The finished conversation comes from the session's transcript; this state adds what the
//! transcript does not hold yet or at all: the reply being written, running tools, tool result
//! images, the turn's end and the chat's process state.

use std::collections::{BTreeMap, HashMap};

use serde_json::Value;

use crate::format;
use crate::protocol::{
    Block, ContextUsage, Event, EventMessage, Image, Mode, ModelInfo, ModelUsage, Prompt,
    ResultImage, State, Task, UsageWindow,
};
use crate::transcript::{self, Entry, Kind, ToolStatus};
use crate::usage;

/// Finished blocks kept for the gap before the transcript has them.
const MAX_UNSAVED: usize = 50;
/// How long a settled prompt is remembered (a hook's twin request may still show).
const SETTLED_KEEP_MS: u64 = 120_000;
const MAX_SETTLED: usize = 20;
/// A queued message waits this long (Cancel puts it back), then goes to the SDK.
pub const QUEUE_GRACE_MS: u64 = 3_000;

/// The chat's process state; `None` before it starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Phase {
    #[default]
    None,
    Starting,
    Idle,
    Working,
    LoggedOut,
    Error,
    Closed,
}

impl From<State> for Phase {
    fn from(s: State) -> Self {
        match s {
            State::Starting => Phase::Starting,
            State::Idle => Phase::Idle,
            State::Working => Phase::Working,
            State::LoggedOut => Phase::LoggedOut,
            State::Error => Phase::Error,
            State::Closed => Phase::Closed,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TurnEnd {
    pub at: u64,
    pub ok: bool,
    pub duration_ms: u64,
    pub tokens: u64,
    pub errors: Vec<String>,
}

/// A running foreground shell call of the main thread (Ctrl+B can background it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shell {
    pub tool_use_id: String,
    pub name: String,
    /// Its description, else the command.
    pub label: String,
    pub at: u64,
}

/// A message sent from this chat; the timeline drops it once the transcript has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalMessage {
    pub at: u64,
    pub text: String,
    pub queued: bool,
    /// The paired phone that sent it (remote control); None when typed here.
    pub from: Option<String>,
}

/// One message typed while Claude works, waiting out the grace period.
#[derive(Debug, Clone, PartialEq)]
pub struct Queued {
    pub at: u64,
    /// What the user typed (Cancel puts it back in the box).
    pub typed: String,
    /// What is sent (typed text plus pasted text and context).
    pub full: String,
    pub images: Vec<Image>,
    /// See [`LocalMessage::from`].
    pub from: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub message_id: String,
    pub text: String,
}

/// Fixed semantic colours of the session state: working blue, needs you amber, done green,
/// stopped red.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Now,
    Warn,
    Ok,
    Err,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionBar {
    pub tone: Tone,
    /// `Working`, `Needs you`, `Done 10:05`, `Logged out`.
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ChatSession {
    pub chat_id: Option<String>,
    pub phase: Phase,
    /// Why the chat ended or why an action failed.
    pub message: String,
    pub session_id: Option<String>,
    pub cwd: String,
    pub model: String,
    /// Effort picked here; None = the CLI's default.
    pub effort: Option<String>,
    pub mode: Mode,
    pub local: Vec<LocalMessage>,
    /// The main thread's reply while it streams.
    pub streaming: Option<Reply>,
    /// Finished main-thread blocks (newest last) until the transcript has them.
    pub unsaved: Vec<Entry>,
    /// Images of tool results by `tool_use` id (the transcript keeps no image data).
    pub images: HashMap<String, Vec<ResultImage>>,
    /// Main-thread tool calls without a result yet, in start order: (id, progress phrase).
    pub running: Vec<(String, String)>,
    pub shells: Vec<Shell>,
    pub tasks: Vec<Task>,
    /// The chat's prompts waiting for the user, oldest first.
    pub prompts: Vec<Prompt>,
    pub settled: Vec<(Prompt, u64)>,
    /// The progress line (`Reading usage.rs…`); empty when idle.
    pub activity: String,
    pub last_turn: Option<TurnEnd>,
    pub cache_ttl_ms: Option<u64>,
    pub cost_usd: f64,
    pub windows: BTreeMap<String, UsageWindow>,
    pub context: Option<ContextUsage>,
    pub model_usage: Vec<ModelUsage>,
    pub models: Option<Vec<ModelInfo>>,
    /// Bumped when the transcript gained something: the timeline re-reads its newest page.
    pub transcript_tick: u64,
    pub last_seq: u64,
    pub queue: Vec<Queued>,
    /// When the chat last did anything (idle close counts from here).
    pub last_active: u64,
}

impl ChatSession {
    /// A chat about to start in `cwd` (continuing `resume` when given).
    pub fn starting(cwd: String, resume: Option<String>, mode: Mode, now: u64) -> Self {
        Self {
            phase: Phase::Starting,
            cwd,
            session_id: resume,
            mode,
            last_active: now,
            ..Self::default()
        }
    }

    /// Claude is working or a prompt or queued message waits: closing would cut it off.
    pub fn is_busy(&self) -> bool {
        self.phase == Phase::Working || !self.prompts.is_empty() || !self.queue.is_empty()
    }

    pub fn is_waiting(&self) -> bool {
        !self.prompts.is_empty()
    }

    /// Folds one sidecar event in. Events of another chat or an old `seq` are ignored.
    pub fn apply(&mut self, msg: &EventMessage, now: u64) {
        if self.chat_id.as_deref() != Some(msg.chat_id.as_str()) || msg.seq <= self.last_seq {
            return;
        }
        self.last_seq = msg.seq;
        self.last_active = now;
        match &msg.event {
            Event::State { state, message } => {
                self.phase = (*state).into();
                if let Some(message) = message {
                    self.message.clone_from(message);
                }
                if self.phase != Phase::Working {
                    self.running.clear();
                    self.shells.clear();
                    self.streaming = None;
                    let all = std::mem::take(&mut self.prompts);
                    self.settle(all, now);
                }
                // The task list is per CLI process.
                if !matches!(self.phase, Phase::Working | Phase::Idle) {
                    self.tasks.clear();
                }
                if matches!(self.phase, Phase::Idle | Phase::Closed) {
                    self.transcript_tick += 1;
                }
            }
            Event::Init {
                session_id,
                model,
                cwd,
                permission_mode,
                ..
            } => {
                self.session_id = Some(session_id.clone());
                if !model.is_empty() {
                    self.model.clone_from(model);
                }
                if let Some(mode) = Mode::from_wire(permission_mode) {
                    self.mode = mode;
                }
                if !cwd.is_empty() {
                    self.cwd.clone_from(cwd);
                }
                self.transcript_tick += 1;
            }
            Event::TextDelta {
                message_id,
                text,
                parent_tool_use_id,
                ..
            } => {
                if parent_tool_use_id.is_none() {
                    match &mut self.streaming {
                        Some(r) if r.message_id == *message_id => r.text.push_str(text),
                        _ => {
                            self.streaming = Some(Reply {
                                message_id: message_id.clone(),
                                text: text.clone(),
                            })
                        }
                    }
                }
            }
            Event::Assistant {
                message_id,
                model,
                blocks,
                parent_tool_use_id,
            } => {
                if parent_tool_use_id.is_none() {
                    if self
                        .streaming
                        .as_ref()
                        .is_some_and(|r| r.message_id == *message_id)
                    {
                        self.streaming = None;
                    }
                    for block in blocks {
                        let Block::ToolUse {
                            id, name, input, ..
                        } = block
                        else {
                            continue;
                        };
                        self.running.retain(|(r, _)| r != id);
                        self.running.push((id.clone(), tool_phrase(name, input)));
                        if matches!(name.as_str(), "Bash" | "PowerShell") {
                            self.shells.push(Shell {
                                tool_use_id: id.clone(),
                                name: name.clone(),
                                label: shell_label(input),
                                at: now,
                            });
                        }
                    }
                    self.unsaved
                        .extend(blocks.iter().enumerate().filter_map(|(i, b)| {
                            let id = format!("{now}:{}:{i}", msg.seq);
                            transcript::live_entry(&id, now, message_id, model, b)
                        }));
                    if self.unsaved.len() > MAX_UNSAVED {
                        self.unsaved.drain(..self.unsaved.len() - MAX_UNSAVED);
                    }
                    if !model.is_empty() {
                        self.model.clone_from(model);
                    }
                }
                self.transcript_tick += 1;
            }
            Event::ToolResult {
                tool_use_id,
                is_error,
                images,
                ..
            } => {
                for e in &mut self.unsaved {
                    if let Kind::Tool(t) = &mut e.kind
                        && t.id == *tool_use_id
                    {
                        t.status = if *is_error {
                            ToolStatus::Error
                        } else {
                            ToolStatus::Ok
                        };
                    }
                }
                self.running.retain(|(id, _)| id != tool_use_id);
                self.shells.retain(|s| s.tool_use_id != *tool_use_id);
                if !images.is_empty() {
                    self.images.insert(tool_use_id.clone(), images.clone());
                }
                self.transcript_tick += 1;
            }
            Event::Prompt { prompt } => {
                if !self.prompts.iter().any(|p| p.id == prompt.id) {
                    self.prompts.push(prompt.clone());
                }
            }
            Event::PromptDone { id, .. } => {
                let done: Vec<Prompt> = self
                    .prompts
                    .iter()
                    .filter(|p| p.id == *id)
                    .cloned()
                    .collect();
                self.prompts.retain(|p| p.id != *id);
                self.settle(done, now);
            }
            Event::RateLimit {
                window,
                utilization,
                resets_at,
                ..
            } => {
                if let Some(mut w) = usage::rate_limit_window(window, *utilization, *resets_at) {
                    let prev = self.windows.get(window);
                    // The event's share has two digits (0.33); keep the precise read it rounds to.
                    if let (Some(new), Some(old)) = (w.percent, prev.and_then(|p| p.percent))
                        && (new - old).abs() < 1.0
                    {
                        w.percent = None;
                    }
                    let w = keep_known(w, prev);
                    self.windows.insert(w.id.clone(), w);
                }
            }
            Event::Usage { windows, context } => {
                if let Some(context) = context {
                    self.context = Some(*context);
                }
                // A full read replaces the rows: a per-model row the server stopped listing goes.
                if let Some(windows) = windows {
                    let old = std::mem::take(&mut self.windows);
                    for w in windows {
                        let w = keep_known(w.clone(), old.get(&w.id));
                        self.windows.insert(w.id.clone(), w);
                    }
                }
            }
            Event::Tasks { tasks } => self.tasks.clone_from(tasks),
            Event::Config {
                model,
                effort,
                mode,
            } => {
                if let Some(model) = model {
                    self.model.clone_from(model);
                }
                if effort.is_some() {
                    self.effort.clone_from(effort);
                }
                if let Some(mode) = mode {
                    self.mode = *mode;
                }
            }
            Event::TurnEnd {
                ok,
                duration_ms,
                cost_usd,
                models,
                errors,
                cache_ttl_ms,
                ..
            } => {
                self.last_turn = Some(TurnEnd {
                    at: now,
                    ok: *ok,
                    duration_ms: *duration_ms,
                    tokens: models.iter().map(ModelUsage::tokens).sum(),
                    errors: errors.clone(),
                });
                if cache_ttl_ms.is_some() {
                    self.cache_ttl_ms = *cache_ttl_ms;
                }
                self.cost_usd = *cost_usd;
                if !models.is_empty() {
                    self.model_usage.clone_from(models);
                }
                self.transcript_tick += 1;
            }
            Event::Retry { .. } | Event::Unknown => {}
        }
        self.activity = self.activity_line();
    }

    /// Drops the unsaved blocks `entries` (read from the transcript) has. Lines are written in
    /// order, so everything before a saved block is saved too.
    pub fn drop_saved(&mut self, entries: &[Entry]) {
        let last = self
            .unsaved
            .iter()
            .rposition(|u| entries.iter().rev().any(|e| e.covers(u)));
        if let Some(last) = last {
            self.unsaved.drain(..=last);
        }
    }

    /// Moves `prompts` (already out of the waiting list) into the settled list.
    fn settle(&mut self, prompts: Vec<Prompt>, now: u64) {
        if prompts.is_empty() {
            return;
        }
        self.settled.retain(|(p, at)| {
            now.saturating_sub(*at) < SETTLED_KEEP_MS && !prompts.iter().any(|x| x.id == p.id)
        });
        self.settled.extend(prompts.into_iter().map(|p| (p, now)));
        if self.settled.len() > MAX_SETTLED {
            self.settled.drain(..self.settled.len() - MAX_SETTLED);
        }
    }

    /// Answering a prompt takes it off the list at once; the sidecar confirms with `promptDone`.
    pub fn answered(&mut self, prompt_id: &str, now: u64) {
        let done: Vec<Prompt> = self
            .prompts
            .iter()
            .filter(|p| p.id == prompt_id)
            .cloned()
            .collect();
        self.prompts.retain(|p| p.id != prompt_id);
        self.settle(done, now);
        self.activity = self.activity_line();
    }

    fn activity_line(&self) -> String {
        if self.phase != Phase::Working {
            return String::new();
        }
        if !self.prompts.is_empty() {
            return "Waiting for you…".into();
        }
        if let Some((_, phrase)) = self.running.last() {
            return phrase.clone();
        }
        if self.streaming.is_some() {
            "Writing…".into()
        } else {
            "Thinking…".into()
        }
    }

    /// The header chip: tone and label.
    pub fn bar(&self) -> SessionBar {
        let (tone, label) = match self.phase {
            Phase::LoggedOut => (Tone::Err, "Logged out".to_owned()),
            Phase::Error => (Tone::Err, "Stopped".to_owned()),
            _ if self.is_waiting() => (Tone::Warn, "Needs you".to_owned()),
            Phase::Working | Phase::Starting => (Tone::Now, "Working".to_owned()),
            Phase::Closed => (Tone::Ok, "Ended".to_owned()),
            _ => match &self.last_turn {
                Some(turn) => (Tone::Ok, format!("Done {}", format::hm(turn.at))),
                None => (Tone::Ok, "Ready".to_owned()),
            },
        };
        SessionBar { tone, label }
    }

    /// `✓ Done 10:05 · 3m 12s · 41k tokens`, or `Stopped …` for a failed turn.
    pub fn done_line(&self) -> Option<String> {
        if self.phase == Phase::Working {
            return None;
        }
        let turn = self.last_turn.as_ref()?;
        let head = if turn.ok { "Done" } else { "Stopped" };
        Some(format!(
            "{head} {} · {} · {} tokens",
            format::hm(turn.at),
            format::elapsed(turn.duration_ms),
            format::tokens(turn.tokens)
        ))
    }

    /// Queues a message typed while Claude works; it goes after [`QUEUE_GRACE_MS`].
    pub fn enqueue(&mut self, typed: String, full: String, images: Vec<Image>, now: u64) {
        self.enqueue_from(typed, full, images, None, now);
    }

    /// [`Self::enqueue`] for a message from a paired phone (`from` is its name).
    pub fn enqueue_from(
        &mut self,
        typed: String,
        full: String,
        images: Vec<Image>,
        from: Option<String>,
        now: u64,
    ) {
        let mut at = now;
        while self.queue.iter().any(|q| q.at == at) {
            at += 1;
        }
        self.local.push(LocalMessage {
            at,
            text: if typed.is_empty() {
                "(image)".into()
            } else {
                typed.clone()
            },
            queued: true,
            from: from.clone(),
        });
        self.queue.push(Queued {
            at,
            typed,
            full,
            images,
            from,
        });
    }

    /// Removes a queued message (Cancel); its typed text goes back to the box.
    pub fn cancel_queued(&mut self, at: u64) -> Option<Queued> {
        let i = self.queue.iter().position(|q| q.at == at)?;
        self.local.retain(|l| !(l.queued && l.at == at));
        Some(self.queue.remove(i))
    }

    /// Queued messages to send now: those past the grace period, or all of them (merged)
    /// once Claude is idle again.
    pub fn due(&mut self, now: u64) -> Vec<Queued> {
        if self.queue.is_empty() {
            return Vec::new();
        }
        let ready: Vec<u64> = if self.phase == Phase::Idle {
            self.queue.iter().map(|q| q.at).collect()
        } else {
            self.queue
                .iter()
                .filter(|q| now >= q.at + QUEUE_GRACE_MS)
                .map(|q| q.at)
                .collect()
        };
        let items: Vec<Queued> = ready
            .iter()
            .filter_map(|&at| self.cancel_queued(at))
            .collect();
        if self.phase == Phase::Idle && items.len() > 1 {
            let full = items
                .iter()
                .map(|q| q.full.as_str())
                .filter(|t| !t.is_empty())
                .collect::<Vec<_>>()
                .join("\n\n");
            let images = items.iter().flat_map(|q| q.images.clone()).collect();
            // A merge holding any phone message is marked as the phone's.
            let from = items.iter().find_map(|q| q.from.clone());
            return vec![Queued {
                at: items[0].at,
                typed: String::new(),
                full,
                images,
                from,
            }];
        }
        items
    }

    /// The chat has been idle for `minutes`: its process may stop (the chat stays on screen
    /// and resumes on the next message). Never while Claude works, asks or a message waits.
    pub fn idle_expired(&self, minutes: u32, now: u64) -> bool {
        minutes > 0
            && self.chat_id.is_some()
            && self.phase == Phase::Idle
            && self.prompts.is_empty()
            && self.queue.is_empty()
            && now.saturating_sub(self.last_active) >= u64::from(minutes) * 60_000
    }

    /// The account's model row that `model` names (its alias or resolved id).
    pub fn current_model(&self) -> Option<&ModelInfo> {
        current_model(self.models.as_deref(), &self.model)
    }

    /// The picker button: `Opus 5.5 · high`, `Default model`.
    pub fn picker_label(&self) -> String {
        picker_label(self.models.as_deref(), &self.model, self.effort.as_deref())
    }
}

/// A window update without a value keeps the value known before.
fn keep_known(mut w: UsageWindow, prev: Option<&UsageWindow>) -> UsageWindow {
    if let Some(prev) = prev {
        if w.percent.is_none() {
            w.percent = prev.percent;
        }
        if w.resets_at.is_none() {
            w.resets_at = prev.resets_at;
        }
    }
    w
}

pub fn current_model<'a>(models: Option<&'a [ModelInfo]>, model: &str) -> Option<&'a ModelInfo> {
    if model.is_empty() {
        return None;
    }
    models?
        .iter()
        .find(|m| m.value == model || m.resolved_model.as_deref() == Some(model))
}

pub fn picker_label(models: Option<&[ModelInfo]>, model: &str, effort: Option<&str>) -> String {
    let name = match current_model(models, model) {
        Some(row) => row.display_name.clone(),
        None if !model.is_empty() && model != "default" => format::model_name(model),
        None => "Default model".into(),
    };
    match effort {
        Some(effort) => format!("{name} · {effort}"),
        None => name,
    }
}

/// The model and effort a prompt cache was written with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheKey {
    pub model: String,
    pub effort: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheWarning {
    pub text: String,
    /// The change that restores the cached model and effort.
    pub back_model: Option<String>,
    pub back_effort: Option<String>,
}

/// Warns before a message would re-send the whole context: the picked model or effort
/// differs from the ones the warm cache was written with.
pub fn cache_change_warning(
    cached: Option<&CacheKey>,
    current: &CacheKey,
    models: Option<&[ModelInfo]>,
    context_tokens: u64,
    cache_warm: bool,
) -> Option<CacheWarning> {
    let cached = cached?;
    if !cache_warm || context_tokens == 0 || cached.model.is_empty() {
        return None;
    }
    let key = |m: &str| {
        current_model(models, m)
            .and_then(|r| r.resolved_model.clone())
            .unwrap_or_else(|| m.to_owned())
    };
    let model_changed = !current.model.is_empty() && key(&current.model) != key(&cached.model);
    let effort_changed = current.effort != cached.effort;
    if !model_changed && !effort_changed {
        return None;
    }
    let now = picker_label(models, &current.model, current.effort.as_deref());
    let was = picker_label(models, &cached.model, cached.effort.as_deref());
    Some(CacheWarning {
        text: format!(
            "{} context will be re-sent at full price: {now} instead of {was}.",
            format::tokens(context_tokens)
        ),
        back_model: model_changed.then(|| cached.model.clone()),
        back_effort: if effort_changed {
            cached.effort.clone()
        } else {
            None
        },
    })
}

fn base_name(p: &str) -> &str {
    p.rsplit(['/', '\\']).find(|s| !s.is_empty()).unwrap_or(p)
}

/// `Reading usage.rs…` from a tool call's name and input JSON.
pub fn tool_phrase(name: &str, input_json: &str) -> String {
    let input: Value = serde_json::from_str(input_json).unwrap_or(Value::Null);
    let str_of = |k: &str| input.get(k).and_then(Value::as_str).unwrap_or("");
    let file = base_name(
        [str_of("file_path"), str_of("notebook_path"), str_of("path")]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or(""),
    );
    let cut = |t: &str| {
        if t.chars().count() > 48 {
            format!("{}…", t.chars().take(47).collect::<String>())
        } else {
            format!("{t}…")
        }
    };
    match name {
        "Read" if !file.is_empty() => format!("Reading {file}…"),
        "Read" => "Reading…".into(),
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" if !file.is_empty() => {
            format!("Editing {file}…")
        }
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => "Editing…".into(),
        "Bash" | "PowerShell" if !str_of("description").is_empty() => cut(str_of("description")),
        "Bash" | "PowerShell" if !str_of("command").is_empty() => {
            format!("Running {}", cut(str_of("command")))
        }
        "Bash" | "PowerShell" => "Running a command…".into(),
        "Grep" | "Glob" => "Searching the code…".into(),
        "WebSearch" | "WebFetch" => "Searching the web…".into(),
        "Agent" | "Task" if !str_of("description").is_empty() => {
            format!("Subagent: {}…", str_of("description"))
        }
        "Agent" | "Task" => "Running a subagent…".into(),
        _ => match name.strip_prefix("mcp__") {
            Some(rest) => format!("Using {}…", rest.split("__").collect::<Vec<_>>().join(" ")),
            None => format!("Using {name}…"),
        },
    }
}

fn shell_label(input_json: &str) -> String {
    let input: Value = serde_json::from_str(input_json).unwrap_or(Value::Null);
    let get = |k: &str| {
        input
            .get(k)
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned()
    };
    let description = get("description");
    if !description.is_empty() {
        return description;
    }
    let command = get("command");
    if command.is_empty() {
        "A command".into()
    } else {
        command
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::PromptKind;

    fn msg(seq: u64, event: Event) -> EventMessage {
        EventMessage {
            chat_id: "c-1".into(),
            seq,
            event,
        }
    }

    fn chat() -> ChatSession {
        let mut s = ChatSession::starting("/p".into(), None, Mode::Ask, 0);
        s.chat_id = Some("c-1".into());
        s
    }

    fn state(state: State) -> Event {
        Event::State {
            state,
            message: None,
        }
    }

    fn prompt(id: &str) -> Prompt {
        Prompt {
            id: id.into(),
            kind: PromptKind::Tool,
            tool_name: "Bash".into(),
            input: "{}".into(),
            title: None,
            reason: None,
            blocked_path: None,
            can_allow_session: false,
            plan: None,
            questions: Vec::new(),
            parent_tool_use_id: None,
        }
    }

    #[test]
    fn old_seq_and_other_chats_are_ignored() {
        let mut s = chat();
        s.apply(&msg(2, state(State::Working)), 1);
        s.apply(&msg(1, state(State::Idle)), 2);
        assert_eq!(s.phase, Phase::Working);
        let mut other = msg(3, state(State::Idle));
        other.chat_id = "c-2".into();
        s.apply(&other, 3);
        assert_eq!(s.phase, Phase::Working);
    }

    #[test]
    fn streaming_tools_and_activity() {
        let mut s = chat();
        s.apply(&msg(1, state(State::Working)), 0);
        assert_eq!(s.activity, "Thinking…");
        s.apply(
            &msg(
                2,
                Event::TextDelta {
                    message_id: "m1".into(),
                    index: 0,
                    text: "Hel".into(),
                    parent_tool_use_id: None,
                },
            ),
            0,
        );
        assert_eq!(s.activity, "Writing…");
        s.apply(
            &msg(
                3,
                Event::Assistant {
                    message_id: "m1".into(),
                    model: "claude-opus-5-5".into(),
                    blocks: vec![
                        Block::Text {
                            text: "Hello".into(),
                        },
                        Block::ToolUse {
                            id: "t1".into(),
                            name: "Bash".into(),
                            input: r#"{"command":"cargo test","description":"Run the tests"}"#
                                .into(),
                            truncated: false,
                        },
                    ],
                    parent_tool_use_id: None,
                },
            ),
            5,
        );
        assert!(s.streaming.is_none());
        assert_eq!(s.unsaved.len(), 2);
        assert!(matches!(&s.unsaved[0].kind, Kind::Assistant { text, .. } if text == "Hello"));
        assert_eq!(s.activity, "Run the tests…");
        assert_eq!(s.shells[0].label, "Run the tests");
        s.apply(
            &msg(
                4,
                Event::ToolResult {
                    tool_use_id: "t1".into(),
                    is_error: false,
                    text: String::new(),
                    truncated: false,
                    images: Vec::new(),
                    parent_tool_use_id: None,
                },
            ),
            6,
        );
        assert!(s.shells.is_empty());
        assert_eq!(s.activity, "Thinking…");
        assert!(matches!(&s.unsaved[1].kind, Kind::Tool(t) if t.status == ToolStatus::Ok));

        // The same words in another message do not count as saved.
        let saved = |message_id: &str| {
            let block = Block::Text {
                text: "Hello".into(),
            };
            transcript::live_entry("x", 9, message_id, "", &block).unwrap()
        };
        s.drop_saved(&[saved("m0")]);
        assert_eq!(s.unsaved.len(), 2);
        s.drop_saved(&[saved("m1")]);
        assert_eq!(s.unsaved.len(), 1);
    }

    #[test]
    fn prompts_make_it_wait_and_settle() {
        let mut s = chat();
        s.apply(&msg(1, state(State::Working)), 0);
        s.apply(
            &msg(
                2,
                Event::Prompt {
                    prompt: prompt("p1"),
                },
            ),
            0,
        );
        assert!(s.is_waiting());
        assert_eq!(s.bar().label, "Needs you");
        assert_eq!(s.activity, "Waiting for you…");
        s.answered("p1", 1);
        assert!(!s.is_waiting());
        assert_eq!(s.settled.len(), 1);
        assert_eq!(s.bar().tone, Tone::Now);
    }

    #[test]
    fn bar_labels() {
        let mut s = chat();
        s.phase = Phase::LoggedOut;
        assert_eq!(s.bar().label, "Logged out");
        s.phase = Phase::Error;
        assert_eq!(s.bar().label, "Stopped");
        s.phase = Phase::Idle;
        assert_eq!(s.bar().label, "Ready");
    }

    #[test]
    fn queue_waits_the_grace_then_merges_when_idle() {
        let mut s = chat();
        s.phase = Phase::Working;
        s.enqueue("one".into(), "one".into(), Vec::new(), 1_000);
        s.enqueue("two".into(), "two".into(), Vec::new(), 1_000);
        assert_eq!(s.queue[1].at, 1_001);
        assert!(s.is_busy());
        assert!(s.due(2_000).is_empty());
        let first = s.due(4_000);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].typed, "one");
        s.phase = Phase::Idle;
        s.enqueue("three".into(), "three".into(), Vec::new(), 4_100);
        let merged = s.due(4_200);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].full, "two\n\nthree");
        assert!(s.local.iter().all(|l| !l.queued));
    }

    #[test]
    fn cancel_puts_the_text_back() {
        let mut s = chat();
        s.phase = Phase::Working;
        s.enqueue("typed".into(), "typed + paste".into(), Vec::new(), 10);
        let q = s.cancel_queued(10).unwrap();
        assert_eq!(q.typed, "typed");
        assert!(s.local.is_empty());
    }

    #[test]
    fn idle_close_waits_for_quiet() {
        let mut s = chat();
        s.phase = Phase::Idle;
        s.last_active = 0;
        assert!(!s.idle_expired(30, 29 * 60_000));
        assert!(s.idle_expired(30, 30 * 60_000));
        assert!(!s.idle_expired(0, u64::MAX));
        s.prompts.push(prompt("p"));
        assert!(!s.idle_expired(30, 31 * 60_000));
    }

    #[test]
    fn phrases() {
        assert_eq!(
            tool_phrase("Read", r#"{"file_path":"C:\\x\\usage.rs"}"#),
            "Reading usage.rs…"
        );
        assert_eq!(tool_phrase("Grep", "{}"), "Searching the code…");
        assert_eq!(
            tool_phrase("mcp__maomi-board__claim", "{}"),
            "Using maomi-board claim…"
        );
        assert_eq!(tool_phrase("Edit", "{not json"), "Editing…");
    }

    #[test]
    fn cache_warning_on_model_change() {
        let cached = CacheKey {
            model: "claude-opus-5-5".into(),
            effort: Some("medium".into()),
        };
        let current = CacheKey {
            model: "claude-fable-5-2".into(),
            effort: Some("medium".into()),
        };
        let w = cache_change_warning(Some(&cached), &current, None, 500_000, true).unwrap();
        assert!(
            w.text
                .starts_with("500k context will be re-sent at full price")
        );
        assert_eq!(w.back_model.as_deref(), Some("claude-opus-5-5"));
        assert!(cache_change_warning(Some(&cached), &cached, None, 500_000, true).is_none());
        assert!(cache_change_warning(Some(&cached), &current, None, 500_000, false).is_none());
    }
}
