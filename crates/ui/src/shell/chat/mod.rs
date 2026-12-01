//! A Claude tab's body: a chat with Claude Code through the Agent SDK sidecar (plan
//! p-mx4d15ibs6s8, mockup `claude-tab`). The pane around it gives it the header, focus ring,
//! splits, detach and the Sessions dock row like a terminal.

use std::path::{Path, PathBuf};

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, Context, EventEmitter, FocusHandle, Focusable, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, Styled as _, Window, div, px,
};

use super::agent::AgentStatus;
use crate::Theme;

/// What a chat tells its pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatPanelEvent {
    /// Title, state or session changed: the header, tab and Sessions dock refresh.
    Changed,
}

pub struct ChatPanel {
    cwd: PathBuf,
    /// The Claude session this chat continues, once known.
    session_id: Option<String>,
    title: Option<String>,
    status: Option<AgentStatus>,
    /// Claude is working, asking, or has a queued message: closing asks first.
    busy: bool,
    draft: String,
    focus: FocusHandle,
}

impl ChatPanel {
    /// A chat in `cwd`; `resume` continues that Claude session.
    pub fn new(cwd: PathBuf, resume: Option<String>, _: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            cwd,
            session_id: resume,
            title: None,
            status: None,
            busy: false,
            draft: String::new(),
            focus: cx.focus_handle(),
        }
    }

    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    /// The chat's title (Claude's summary of the first message), None before the first one.
    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    /// The state for the header dot, tab and Sessions dock, in the terminal agents' terms.
    pub fn status(&self) -> Option<AgentStatus> {
        self.status.clone()
    }

    pub fn is_busy(&self) -> bool {
        self.busy
    }

    /// Text dropped or inserted from the file drawer or a Workbench card goes to the composer.
    pub fn insert_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.draft.push_str(text);
        cx.notify();
    }
}

impl EventEmitter<ChatPanelEvent> for ChatPanel {}

impl Focusable for ChatPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ChatPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Theme::current(cx).palette();
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .text_color(p.muted.to_hsla())
            .child(div().text_color(p.fg_emph.to_hsla()).child("Claude"))
            .child(div().text_size(px(12.)).child(self.cwd.display().to_string()))
            .when(!self.draft.is_empty(), |d| {
                d.child(div().text_size(px(12.)).child(self.draft.clone()))
            })
    }
}


