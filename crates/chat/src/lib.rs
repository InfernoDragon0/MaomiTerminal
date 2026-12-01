//! Claude tabs: runs the chat sidecar (`sidecar/`, the Claude Agent SDK on Node) and keeps each
//! chat's state. Has no GPUI dependency.

pub mod board;
pub mod format;
pub mod loadout;
pub mod host;
pub mod protocol;
pub mod state;
pub mod timeline;
pub mod tool_view;
pub mod transcript;
pub mod trust;
pub mod usage;

pub use host::{HostError, Sidecar, SidecarOptions, find_claude, find_node};
pub use state::ChatSession;

/// The bundled sidecar script (`npm --prefix crates/chat/sidecar run build`); the app writes it
/// to its data folder and runs it with Node.
pub const SIDECAR_JS: &str = include_str!("../sidecar/dist/maomi-chat-host.mjs");
