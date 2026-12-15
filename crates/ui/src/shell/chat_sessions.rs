//! The Claude sessions dock: every Claude Code session that ran in the focused pane's folder,
//! from the console and from Claude panels alike. The console's `/resume` hides panel (SDK)
//! sessions, so this list is the way back to them. The workspace opens and pastes (see
//! [`ClaudeSessionsEvent`]).

use std::path::PathBuf;

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, IconName};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, Context, ElementId, EventEmitter, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
    div, px,
};
use maomi_chat::format;
use maomi_chat::transcript::{self, SessionInfo};

use super::agent::now_ms;
use super::snippets::{header, icon_button};
use crate::{Palette, Theme};

/// Sessions listed per folder.
const MAX_SESSIONS: usize = 40;

/// What the panel asks the workspace to do.
pub enum ClaudeSessionsEvent {
    /// A new Claude tab in `cwd` that resumes session `id`.
    Open {
        cwd: PathBuf,
        id: String,
    },
    /// Types this text into the focused terminal without pressing Enter.
    Paste(String),
    Collapse,
}

pub struct ClaudeSessionsPanel {
    cwd: Option<PathBuf>,
    /// Whether the focused pane is a terminal that can take the resume command.
    can_paste: bool,
    sessions: Vec<SessionInfo>,
    loading: bool,
    /// Bumped per load so a slow scan of an old folder cannot overwrite a newer one.
    generation: u64,
}

impl EventEmitter<ClaudeSessionsEvent> for ClaudeSessionsPanel {}

impl ClaudeSessionsPanel {
    pub fn new() -> Self {
        Self {
            cwd: None,
            can_paste: false,
            sessions: Vec::new(),
            loading: false,
            generation: 0,
        }
    }

    /// Follows the focused pane; reloads only when the folder changed.
    pub fn follow(&mut self, cwd: Option<PathBuf>, can_paste: bool, cx: &mut Context<Self>) {
        if self.can_paste != can_paste {
            self.can_paste = can_paste;
            cx.notify();
        }
        if self.cwd != cwd {
            self.cwd = cwd;
            self.reload(cx);
        }
    }

    /// Reads the folder's session list again, off the UI thread.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        let Some(cwd) = self.cwd.clone() else {
            self.sessions.clear();
            self.loading = false;
            cx.notify();
            return;
        };
        self.loading = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let cwd = cwd.display().to_string();
            let found = cx
                .background_executor()
                .spawn(async move { transcript::session_infos(&cwd, MAX_SESSIONS) })
                .await;
            _ = this.update(cx, |panel, cx| {
                if panel.generation != generation {
                    return;
                }
                panel.sessions = found;
                panel.loading = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn render_row(
        &self,
        index: usize,
        session: &SessionInfo,
        now: u64,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let title: SharedString = if session.title.is_empty() {
            "(no prompt)".into()
        } else {
            session.title.clone().into()
        };
        let open_id = session.id.clone();
        let open_cwd = self.cwd.clone();
        let command = format!("claude --resume {}", session.id);
        let hover = p.surface_2.to_hsla();
        let mut sub = format::when_text(session.modified_ms, now);
        if let Some(tokens) = session.context_tokens {
            sub.push_str(&format!(" \u{b7} {} context", format::tokens(tokens)));
        }
        if let Some(turns) = session.turns {
            let s = if turns == 1 { "" } else { "s" };
            sub.push_str(&format!(" \u{b7} {turns} turn{s}"));
        }
        let paste_tip = if self.can_paste {
            "Paste resume command (press Enter to run it)"
        } else {
            "Focus a terminal pane to paste the resume command"
        };
        div()
            .id(("claude-session", index))
            .flex()
            .items_center()
            .gap(px(6.))
            .pl(px(10.))
            .pr(px(4.))
            .py(px(4.))
            .rounded(px(9.))
            .hover(move |s| s.bg(hover))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(p.fg_emph.to_hsla())
                            .child(title),
                    )
                    .child(
                        div()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(11.))
                            .text_color(p.muted.to_hsla())
                            .child(sub),
                    ),
            )
            .child(
                row_icon(
                    ("claude-session-open", index),
                    gpui_kit::assets::IconName::SquareArrowOutUpRight,
                    "Open in Claude panel",
                    true,
                    p,
                )
                .on_click(cx.listener(move |_, _, _, cx| {
                    if let Some(cwd) = open_cwd.clone() {
                        cx.emit(ClaudeSessionsEvent::Open {
                            cwd,
                            id: open_id.clone(),
                        });
                    }
                })),
            )
            .child(
                row_icon(
                    ("claude-session-paste", index),
                    gpui_kit::assets::IconName::ClipboardPaste,
                    paste_tip,
                    self.can_paste,
                    p,
                )
                .when(self.can_paste, |d| {
                    d.on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(ClaudeSessionsEvent::Paste(command.clone()));
                    }))
                }),
            )
            .into_any_element()
    }
}

/// A small icon button for a session row; a disabled one is dimmed and only shows its tooltip.
fn row_icon(
    id: impl Into<ElementId>,
    icon: impl Into<Icon>,
    tooltip: &'static str,
    enabled: bool,
    p: &Palette,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let (hover, emph) = (p.surface.to_hsla(), p.fg_emph.to_hsla());
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(22.))
        .rounded(px(6.))
        .text_color(p.muted.to_hsla())
        .map(|d| {
            if enabled {
                d.hover(move |s| s.bg(hover).text_color(emph))
            } else {
                d.opacity(0.4)
            }
        })
        .tooltip(move |window, cx| Tooltip::new(tooltip).build(window, cx))
        .child(icon.into().size(px(14.)))
}

impl Render for ClaudeSessionsPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Theme::current(cx).palette();
        let now = now_ms();
        let rows: Vec<AnyElement> = self
            .sessions
            .iter()
            .enumerate()
            .map(|(i, s)| self.render_row(i, s, now, p, cx))
            .collect();
        let empty = rows.is_empty().then_some(match (&self.cwd, self.loading) {
            (None, _) => "Focus a pane to list its folder's Claude sessions.",
            (Some(_), true) => "Loading…",
            (Some(_), false) => "No Claude sessions in this folder yet.",
        });
        let folder = self
            .cwd
            .as_ref()
            .map(|d| d.display().to_string())
            .unwrap_or_default();
        let body = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .size_full()
            .min_h_0()
            .child(header(
                "CLAUDE SESSIONS",
                p,
                vec![
                    icon_button(
                        "claude-sessions-reload",
                        gpui_kit::assets::IconName::RefreshCw,
                        "Reload",
                        p,
                    )
                    .on_click(cx.listener(|panel, _, _, cx| panel.reload(cx)))
                    .into_any_element(),
                    icon_button(
                        "claude-sessions-collapse",
                        IconName::PanelLeftClose,
                        "Collapse dock",
                        p,
                    )
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(ClaudeSessionsEvent::Collapse)))
                    .into_any_element(),
                ],
            ))
            .when(!folder.is_empty(), |d| {
                d.child(
                    div()
                        .id("claude-sessions-folder")
                        .px(px(4.))
                        .text_size(px(11.))
                        .text_color(p.muted.to_hsla())
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .tooltip({
                            let folder = folder.clone();
                            move |window, cx| Tooltip::new(folder.clone()).build(window, cx)
                        })
                        .child(folder),
                )
            })
            .child(
                div()
                    .id("claude-sessions-list")
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(rows)
                    .when_some(empty, |d, text| {
                        d.child(
                            div()
                                .px(px(4.))
                                .py(px(8.))
                                .text_size(px(12.))
                                .text_color(p.muted.to_hsla())
                                .child(text),
                        )
                    }),
            );
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(300.))
            .h_full()
            .px(px(10.))
            .py(px(12.))
            .overflow_hidden()
            .bg(p.bg.to_hsla())
            .border_r_1()
            .border_color(p.line.to_hsla())
            .child(body)
    }
}
