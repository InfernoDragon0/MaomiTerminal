//! The sidecar's wire shapes (`sidecar/PROTOCOL.md`), mirroring `sidecar/src/chatTypes.ts`.
//! Unknown event kinds and fields are skipped, so a newer sidecar does not break the app.

use serde::{Deserialize, Serialize};

pub const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// Permission modes the composer offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Mode {
    /// Ask: Claude asks before edits and commands.
    #[default]
    #[serde(rename = "default")]
    Ask,
    #[serde(rename = "acceptEdits")]
    AcceptEdits,
    #[serde(rename = "plan")]
    Plan,
    #[serde(rename = "auto")]
    Auto,
}

impl Mode {
    pub const ALL: [Mode; 4] = [Mode::Ask, Mode::AcceptEdits, Mode::Plan, Mode::Auto];

    pub fn label(self) -> &'static str {
        match self {
            Mode::Ask => "Ask",
            Mode::AcceptEdits => "Auto edit",
            Mode::Plan => "Plan",
            Mode::Auto => "Auto",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Mode::Ask => "Claude asks before edits and commands",
            Mode::AcceptEdits => "File edits apply without asking; commands still ask",
            Mode::Plan => "Claude plans first and asks you to approve the plan",
            Mode::Auto => "Claude decides; a safety check reviews risky actions first",
        }
    }

    /// The wire name (`default`, `acceptEdits`, …).
    pub fn wire(self) -> &'static str {
        match self {
            Mode::Ask => "default",
            Mode::AcceptEdits => "acceptEdits",
            Mode::Plan => "plan",
            Mode::Auto => "auto",
        }
    }

    pub fn from_wire(s: &str) -> Option<Mode> {
        Mode::ALL.into_iter().find(|m| m.wire() == s)
    }
}

/// The chat's process state, as the sidecar reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum State {
    Starting,
    Idle,
    Working,
    LoggedOut,
    Error,
    Closed,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StartRequest {
    pub cwd: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<Mode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resume: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Config {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<Mode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Image {
    pub media_type: String,
    /// Base64, no `data:` prefix.
    pub data: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Input {
    pub text: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<Image>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelInfo {
    pub value: String,
    #[serde(default)]
    pub resolved_model: Option<String>,
    pub display_name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub efforts: Vec<String>,
    #[serde(default)]
    pub auto_mode: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Command {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub argument_hint: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct McpServer {
    pub name: String,
    /// connected, failed, needs-auth, pending, disabled.
    pub status: String,
    #[serde(default)]
    pub tools: Option<u32>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Task {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Block {
    Text {
        text: String,
    },
    Thinking {
        text: String,
    },
    #[serde(rename_all = "camelCase")]
    ToolUse {
        id: String,
        name: String,
        input: String,
        #[serde(default)]
        truncated: bool,
    },
}

/// An image of a tool result: forwarded when small enough, else only its type and size.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum ResultImage {
    Data(Image),
    #[serde(rename_all = "camelCase")]
    Omitted {
        media_type: String,
        omitted_bytes: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct QuestionOption {
    pub label: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Question {
    pub question: String,
    #[serde(default)]
    pub header: String,
    #[serde(default)]
    pub multi_select: bool,
    #[serde(default)]
    pub options: Vec<QuestionOption>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PromptKind {
    Tool,
    Plan,
    Question,
}

/// The chat's own permission prompt (the SDK's `canUseTool`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Prompt {
    pub id: String,
    pub kind: PromptKind,
    pub tool_name: String,
    /// Tool input as JSON, cut by the sidecar.
    pub input: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub blocked_path: Option<String>,
    #[serde(default)]
    pub can_allow_session: bool,
    #[serde(default)]
    pub plan: Option<String>,
    #[serde(default)]
    pub questions: Vec<Question>,
    #[serde(default)]
    pub parent_tool_use_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Decision {
    AllowOnce,
    AllowSession,
    Deny,
    PlanAutoEdits,
    PlanManual,
    Answer,
}

#[derive(Debug, Clone, Serialize)]
pub struct PromptAnswer {
    pub decision: Decision,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Question text → answer, with [`Decision::Answer`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answers: Option<std::collections::BTreeMap<String, String>>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelUsage {
    pub model: String,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_read_tokens: u64,
    #[serde(default)]
    pub cache_write_tokens: u64,
    #[serde(default)]
    pub cost_usd: f64,
}

impl ModelUsage {
    pub fn tokens(&self) -> u64 {
        self.input_tokens + self.output_tokens + self.cache_read_tokens + self.cache_write_tokens
    }
}

/// One plan window of the usage strip (5-hour, 7-day, or a per-model weekly row).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageWindow {
    pub id: String,
    pub short: String,
    pub label: String,
    /// Used share, 0–100 (may exceed 100); None when the server gave no value.
    pub percent: Option<f64>,
    /// Epoch ms.
    #[serde(default)]
    pub resets_at: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextUsage {
    pub tokens: u64,
    pub max_tokens: u64,
    pub percent: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PromptOutcome {
    Allowed,
    Denied,
    Cancelled,
}

/// What a chat reports. `parent_tool_use_id` marks a subagent's events.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Event {
    State {
        state: State,
        #[serde(default)]
        message: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    Init {
        session_id: String,
        #[serde(default)]
        model: String,
        #[serde(default)]
        cwd: String,
        #[serde(default)]
        permission_mode: String,
        #[serde(default)]
        claude_version: String,
        #[serde(default)]
        auth_source: String,
    },
    #[serde(rename_all = "camelCase")]
    TextDelta {
        message_id: String,
        #[serde(default)]
        index: u32,
        text: String,
        #[serde(default)]
        parent_tool_use_id: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    Assistant {
        message_id: String,
        #[serde(default)]
        model: String,
        blocks: Vec<Block>,
        #[serde(default)]
        parent_tool_use_id: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    ToolResult {
        tool_use_id: String,
        #[serde(default)]
        is_error: bool,
        #[serde(default)]
        text: String,
        #[serde(default)]
        truncated: bool,
        #[serde(default)]
        images: Vec<ResultImage>,
        #[serde(default)]
        parent_tool_use_id: Option<String>,
    },
    Prompt {
        prompt: Prompt,
    },
    PromptDone {
        id: String,
        outcome: PromptOutcome,
    },
    #[serde(rename_all = "camelCase")]
    RateLimit {
        window: String,
        status: String,
        #[serde(default)]
        utilization: Option<f64>,
        #[serde(default)]
        resets_at: Option<f64>,
    },
    Usage {
        #[serde(default)]
        windows: Option<Vec<UsageWindow>>,
        #[serde(default)]
        context: Option<ContextUsage>,
    },
    #[serde(rename_all = "camelCase")]
    Retry {
        #[serde(default)]
        attempt: u32,
        #[serde(default)]
        max_retries: u32,
        #[serde(default)]
        delay_ms: u64,
    },
    Tasks {
        tasks: Vec<Task>,
    },
    Config {
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        effort: Option<String>,
        #[serde(default)]
        mode: Option<Mode>,
    },
    #[serde(rename_all = "camelCase")]
    TurnEnd {
        ok: bool,
        #[serde(default)]
        subtype: String,
        #[serde(default)]
        duration_ms: u64,
        #[serde(default)]
        cost_usd: f64,
        #[serde(default)]
        models: Vec<ModelUsage>,
        #[serde(default)]
        errors: Vec<String>,
        #[serde(default)]
        cache_ttl_ms: Option<u64>,
    },
    /// A kind this build does not know.
    #[serde(other)]
    Unknown,
}

/// One event of one chat; `seq` counts up per chat.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventMessage {
    pub chat_id: String,
    pub seq: u64,
    pub event: Event,
}

/// A `chatEvent` line as the sidecar wrote it. `event` keeps every field, including those
/// [`Event`] does not model.
#[derive(Debug, Clone, PartialEq)]
pub struct RawEvent {
    pub chat_id: String,
    pub seq: u64,
    pub event: serde_json::Value,
}

impl RawEvent {
    /// None when the line lacks `chatId`, `seq` or `event`.
    pub fn from_line(line: &serde_json::Value) -> Option<Self> {
        Some(Self {
            chat_id: line.get("chatId")?.as_str()?.to_owned(),
            seq: line.get("seq")?.as_u64()?,
            event: line.get("event")?.clone(),
        })
    }
}

/// `sdkStatus` answer.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SdkStatus {
    /// ready, missing or outdated.
    pub status: String,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub cli_version: Option<String>,
    #[serde(default)]
    pub wanted: String,
    #[serde(default)]
    pub claude_version: Option<String>,
    #[serde(default)]
    pub claude_older: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_parse_and_unknown_kinds_are_skipped() {
        let m: EventMessage = serde_json::from_str(
            r#"{"chatId":"c-1","seq":3,"event":{"kind":"assistant","messageId":"m","model":"claude-opus-5-5",
            "blocks":[{"type":"text","text":"hi"},{"type":"toolUse","id":"t1","name":"Read","input":"{}","truncated":false}]}}"#,
        )
        .unwrap();
        assert_eq!(m.seq, 3);
        let Event::Assistant { blocks, .. } = m.event else {
            panic!("not assistant");
        };
        assert_eq!(blocks.len(), 2);
        let e: Event = serde_json::from_str(r#"{"kind":"somethingNew","x":1}"#).unwrap();
        assert_eq!(e, Event::Unknown);
        let e: Event = serde_json::from_str(r#"{"kind":"state","state":"logged-out"}"#).unwrap();
        assert_eq!(
            e,
            Event::State {
                state: State::LoggedOut,
                message: None
            }
        );
    }

    #[test]
    fn requests_serialize_like_the_sidecar_expects() {
        let r = StartRequest {
            cwd: "/p".into(),
            mode: Some(Mode::AcceptEdits),
            ..Default::default()
        };
        assert_eq!(
            serde_json::to_string(&r).unwrap(),
            r#"{"cwd":"/p","mode":"acceptEdits"}"#
        );
        let a = PromptAnswer {
            decision: Decision::AllowSession,
            message: None,
            answers: None,
        };
        assert_eq!(
            serde_json::to_string(&a).unwrap(),
            r#"{"decision":"allow-session"}"#
        );
    }

    #[test]
    fn result_images_keep_omitted_sizes() {
        let i: ResultImage =
            serde_json::from_str(r#"{"mediaType":"image/png","omittedBytes":9000000}"#).unwrap();
        assert!(matches!(
            i,
            ResultImage::Omitted {
                omitted_bytes: 9000000,
                ..
            }
        ));
        let i: ResultImage =
            serde_json::from_str(r#"{"mediaType":"image/png","data":"AA=="}"#).unwrap();
        assert!(matches!(i, ResultImage::Data(_)));
    }
}
