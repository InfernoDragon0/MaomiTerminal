//! Shapes shared by the server and the glue.

use serde::{Deserialize, Serialize};

/// One Claude pane as the phone sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Panel {
    /// Stable while the pane lives.
    pub id: String,
    /// `c-` and 12 lowercase hex characters, fixed for the pane. Stands for the pane on the wire.
    pub chat_id: String,
    pub cwd: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The pane's current Claude session, once it has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub status: PanelStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PanelStatus {
    None,
    Idle,
    Working,
    /// A prompt is open.
    Waiting,
    Error,
}

/// The desktop theme, by name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Theme {
    pub skin: String,
    pub mode: String,
}

/// The error of a failed action, sent as `{"code","message"}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{code}: {message}")]
pub struct ActionError {
    /// `bad-request`, `not-allowed`, `unknown-chat`, `untrusted`, `failed`, or a sidecar code.
    pub code: String,
    pub message: String,
}

impl ActionError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new("bad-request", message)
    }

    pub fn not_allowed(name: &str) -> Self {
        let shown: String = name.chars().take(64).collect();
        Self::new("not-allowed", format!("{shown} is not served"))
    }

    pub fn unknown_chat() -> Self {
        Self::new("unknown-chat", "no open pane has this chat")
    }

    pub fn untrusted() -> Self {
        Self::new("untrusted", "the folder is not trusted")
    }

    pub fn failed(message: impl Into<String>) -> Self {
        Self::new("failed", message)
    }
}
