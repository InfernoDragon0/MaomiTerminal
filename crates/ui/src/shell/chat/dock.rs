//! What docks under the stream (the first waiting prompt, SDK setup) and the views that
//! replace it (logged out, Node.js missing, stopped).

use std::collections::BTreeMap;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::text::TextView;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, Context, FontWeight, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, div, px,
};
use maomi_chat::protocol::{Decision, Prompt, PromptAnswer, PromptKind};
use maomi_chat::state::Phase;
use maomi_chat::tool_view::{self, InputView};

use super::{ChatPanel, ChatPanelEvent, Setup};
use crate::{Palette, TERMINAL_FAMILY};

/// A docked callout: tinted border in its tone, a small caps kind, then `body`.
fn callout(kind: &str, tone: Hsla, p: &Palette) -> gpui_kit::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .p(px(10.))
        .rounded(px(8.))
        .border_1()
        .border_color(tone)
        .bg(p.surface_2.to_hsla())
        .text_size(px(12.5))
        .text_color(p.fg.to_hsla())
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(5.))
                .text_size(px(11.))
                .font_weight(FontWeight::BOLD)
                .text_color(tone)
                .child(div().size(px(7.)).rounded_full().bg(tone))
                .child(kind.to_uppercase()),
        )
}

fn title(text: impl Into<SharedString>, p: &Palette) -> gpui_kit::Div {
    div()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(p.fg_emph.to_hsla())
        .child(text.into())
}

fn why(text: impl Into<SharedString>, p: &Palette) -> gpui_kit::Div {
    div()
        .text_size(px(12.))
        .text_color(p.muted.to_hsla())
        .child(text.into())
}

fn pre(text: &str, p: &Palette) -> gpui_kit::Div {
    let shown: String = text.chars().take(2_000).collect();
    div()
        .px(px(8.))
        .py(px(5.))
        .rounded(px(6.))
        .bg(p.bg.to_hsla())
        .font_family(TERMINAL_FAMILY)
        .text_size(px(11.5))
        .child(shown)
}

fn buttons() -> gpui_kit::Div {
    div().flex().flex_wrap().gap(px(6.))
}

/// A shell command that deletes files: the prompt says so in red.
fn deletes(prompt: &Prompt) -> Option<String> {
    if !matches!(prompt.tool_name.as_str(), "Bash" | "PowerShell") {
        return None;
    }
    let InputView::Code(cmd) = tool_view::input_view(&prompt.tool_name, &prompt.input) else {
        return None;
    };
    let first = cmd
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        first.as_str(),
        "rm" | "rmdir" | "del" | "erase" | "remove-item" | "ri"
    )
    .then_some(cmd)
}

impl ChatPanel {
    /// The first waiting prompt, docked under the stream.
    pub(super) fn render_prompt(
        &mut self,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let prompt = self.session.prompts.first()?.clone();
        let id = prompt.id.clone();
        let el = match prompt.kind {
            PromptKind::Tool => match deletes(&prompt) {
                Some(cmd) => callout("Delete", p.err.to_hsla(), p)
                    .child(title(
                        prompt
                            .title
                            .clone()
                            .unwrap_or_else(|| "Claude wants to delete files".into()),
                        p,
                    ))
                    .child(pre(&cmd, p))
                    .child(
                        buttons()
                            .child(
                                Button::new("p-delete")
                                    .small()
                                    .danger()
                                    .label("Delete")
                                    .on_click(cx.listener({
                                        let id = id.clone();
                                        move |c, _, _, cx| c.decide(&id, Decision::AllowOnce, cx)
                                    })),
                            )
                            .child(self.deny_button(&id, cx)),
                    ),
                None => {
                    let what = match tool_view::input_view(&prompt.tool_name, &prompt.input) {
                        InputView::Code(c) => c,
                        InputView::Diff { path, .. } => path,
                        InputView::Fields(f) => f
                            .into_iter()
                            .map(|(_, v)| v)
                            .collect::<Vec<_>>()
                            .join(" · "),
                        InputView::Json(j) => tool_view::pretty(&j),
                    };
                    let heading =
                        prompt
                            .title
                            .clone()
                            .unwrap_or_else(|| match prompt.tool_name.as_str() {
                                "Bash" | "PowerShell" => "Claude wants to run a command".into(),
                                "Edit" | "MultiEdit" | "Write" => {
                                    "Claude wants to edit a file".into()
                                }
                                name => format!(
                                    "Claude wants to use {}",
                                    super::stream::tool_label(name)
                                ),
                            });
                    let mut reason = vec![prompt.tool_name.clone()];
                    reason.extend(prompt.reason.clone());
                    reason.extend(
                        prompt
                            .blocked_path
                            .clone()
                            .map(|b| format!("outside this project: {b}")),
                    );
                    callout("Permission", p.warn.to_hsla(), p)
                        .child(title(heading, p))
                        .when(!what.is_empty(), |d| d.child(pre(&what, p)))
                        .child(why(reason.join(" · "), p))
                        .child(
                            buttons()
                                .child(Button::new("p-once").small().primary().label("Allow once").on_click(
                                    cx.listener({
                                        let id = id.clone();
                                        move |c, _, _, cx| c.decide(&id, Decision::AllowOnce, cx)
                                    }),
                                ))
                                .when(prompt.can_allow_session, |d| {
                                    d.child(
                                        Button::new("p-session")
                                            .small()
                                            .outline()
                                            .label("Allow in this chat")
                                            .tooltip("For the rest of this chat (not saved to your settings)")
                                            .on_click(cx.listener({
                                                let id = id.clone();
                                                move |c, _, _, cx| c.decide(&id, Decision::AllowSession, cx)
                                            })),
                                    )
                                })
                                .child(self.deny_button(&id, cx)),
                        )
                }
            },
            PromptKind::Plan => callout("Plan", p.ok.to_hsla(), p)
                .child(title("Plan ready", p))
                .when_some(prompt.plan.clone(), |d, plan| {
                    d.child(
                        div()
                            .id("plan-text")
                            .max_h(px(260.))
                            .overflow_y_scroll()
                            .text_size(px(12.5))
                            .child(TextView::markdown("plan-md", plan)),
                    )
                })
                .child(
                    buttons()
                        .child(
                            Button::new("p-plan-auto")
                                .small()
                                .primary()
                                .label("Approve and start")
                                .on_click(cx.listener({
                                    let id = id.clone();
                                    move |c, _, _, cx| c.decide(&id, Decision::PlanAutoEdits, cx)
                                })),
                        )
                        .child(
                            Button::new("p-plan-manual")
                                .small()
                                .outline()
                                .label("Approve, ask before edits")
                                .on_click(cx.listener({
                                    let id = id.clone();
                                    move |c, _, _, cx| c.decide(&id, Decision::PlanManual, cx)
                                })),
                        )
                        .child(
                            Button::new("p-plan-keep")
                                .small()
                                .ghost()
                                .label("Keep planning")
                                .on_click(cx.listener({
                                    let id = id.clone();
                                    move |c, _, _, cx| c.decide(&id, Decision::Deny, cx)
                                })),
                        ),
                ),
            PromptKind::Question => self.question_prompt(&prompt, p, cx),
        };
        Some(el.into_any_element())
    }

    fn deny_button(&self, id: &str, cx: &mut Context<Self>) -> Button {
        let id = id.to_owned();
        Button::new("p-deny")
            .small()
            .ghost()
            .label("Deny")
            .on_click(cx.listener(move |c, _, _, cx| c.decide(&id, Decision::Deny, cx)))
    }

    fn question_prompt(
        &mut self,
        prompt: &Prompt,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let mut card = callout("Question", p.now.to_hsla(), p);
        for (qi, q) in prompt.questions.iter().enumerate() {
            let picked = self.question.picked.get(&qi).cloned().unwrap_or_default();
            card = card.child(title(q.question.clone(), p)).child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .children(q.options.iter().enumerate().map(|(oi, o)| {
                        let on = picked.contains(&o.label);
                        let (label, multi) = (o.label.clone(), q.multi_select);
                        let hover = p.surface_3.to_hsla();
                        div()
                            .id(SharedString::from(format!("q{qi}-{oi}")))
                            .flex()
                            .flex_col()
                            .px(px(9.))
                            .py(px(6.))
                            .rounded(px(6.))
                            .border_1()
                            .border_color(if on { p.now } else { p.line_strong }.to_hsla())
                            .when(on, |d| d.bg(p.accent_soft.to_hsla()))
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(o.label.clone()),
                            )
                            .when(!o.description.is_empty(), |d| {
                                d.child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(p.muted.to_hsla())
                                        .child(o.description.clone()),
                                )
                            })
                            .on_click(cx.listener(move |c, _, _, cx| {
                                let list = c.question.picked.entry(qi).or_default();
                                if multi {
                                    if let Some(i) = list.iter().position(|l| *l == label) {
                                        list.remove(i);
                                    } else {
                                        list.push(label.clone());
                                    }
                                } else {
                                    *list = vec![label.clone()];
                                }
                                cx.notify();
                            }))
                    })),
            );
        }
        let id = prompt.id.clone();
        let questions: Vec<String> = prompt
            .questions
            .iter()
            .map(|q| q.question.clone())
            .collect();
        let ready = (0..questions.len())
            .all(|i| self.question.picked.get(&i).is_some_and(|l| !l.is_empty()));
        card.child(
            buttons()
                .child(
                    Button::new("p-answer")
                        .small()
                        .primary()
                        .label("Answer")
                        .disabled(!ready)
                        .on_click(cx.listener(move |c, _, _, cx| {
                            let answers: BTreeMap<String, String> = questions
                                .iter()
                                .enumerate()
                                .map(|(i, q)| {
                                    (
                                        q.clone(),
                                        c.question
                                            .picked
                                            .get(&i)
                                            .cloned()
                                            .unwrap_or_default()
                                            .join(", "),
                                    )
                                })
                                .collect();
                            c.answer(
                                &id,
                                PromptAnswer {
                                    decision: Decision::Answer,
                                    message: None,
                                    answers: Some(answers),
                                },
                                cx,
                            );
                        })),
                )
                .child(self.deny_button(&prompt.id, cx)),
        )
    }

    /// The SDK install offer, docked like a prompt.
    pub(super) fn render_setup(
        &mut self,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.setup == Setup::Trust {
            return Some(
                callout("Trust", p.warn.to_hsla(), p)
                    .child(title("Do you trust this folder?", p))
                    .child(why(
                        format!(
                            "Claude loads {}'s .claude settings, which can run hooks and MCP servers on your computer. Trust only folders whose code you trust.",
                            self.cwd.display()
                        ),
                        p,
                    ))
                    .child(
                        buttons().child(
                            Button::new("trust-folder")
                                .small()
                                .primary()
                                .label("Trust folder")
                                .on_click(cx.listener(|c, _, _, cx| c.trust_folder(cx))),
                        ),
                    )
                    .into_any_element(),
            );
        }
        let installing = self.setup == Setup::Installing;
        let Setup::Sdk(wanted) = &self.setup else {
            if !installing {
                return None;
            }
            return Some(
                callout("Setup", p.now.to_hsla(), p)
                    .child(title("Installing the Claude Agent SDK…", p))
                    .child(why("npm is installing it into MaomiTerminal's data folder. This can take a few minutes.", p))
                    .into_any_element(),
            );
        };
        let version = if wanted.is_empty() {
            String::new()
        } else {
            format!(" (version {wanted})")
        };
        Some(
            callout("Setup", p.now.to_hsla(), p)
                .child(title("Install the Claude Agent SDK", p))
                .child(why(
                    format!(
                        "Claude tabs need the SDK from npm{version}, installed into MaomiTerminal's data folder. It uses your own claude login."
                    ),
                    p,
                ))
                .when(!self.session.message.is_empty(), |d| {
                    d.child(div().text_size(px(12.)).text_color(p.err.to_hsla()).child(self.session.message.clone()))
                })
                .child(
                    buttons()
                        .child(
                            Button::new("sdk-install")
                                .small()
                                .primary()
                                .label("Install")
                                .on_click(cx.listener(|c, _, _, cx| c.install_sdk(cx))),
                        )
                        .child(Button::new("sdk-later").small().ghost().label("Not now").on_click(cx.listener(
                            |c, _, _, cx| {
                                c.setup = Setup::Declined;
                                cx.notify();
                            },
                        ))),
                )
                .into_any_element(),
        )
    }

    /// Replaces the stream when the chat cannot run: logged out, no Node.js, stopped.
    pub(super) fn render_blocked(
        &mut self,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let view = if self.setup == Setup::NoNode {
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(
                    callout("Setup", p.err.to_hsla(), p)
                        .child(title("Node.js was not found", p))
                        .child(why(
                            "Claude tabs run the Claude Agent SDK on Node.js. Install Node.js, or set its path in Settings > Claude.",
                            p,
                        )),
                )
                .child(buttons().child(
                    Button::new("node-retry").label("Retry").on_click(cx.listener(|c, _, _, cx| c.retry(cx))),
                ))
        } else if self.session.phase == Phase::LoggedOut {
            let step = |n: &str, text: &str| {
                div()
                    .flex()
                    .gap(px(6.))
                    .child(div().text_color(p.muted.to_hsla()).child(n.to_owned()))
                    .child(text.to_owned())
            };
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(
                    callout("Logged out", p.err.to_hsla(), p)
                        .child(title("You're logged out of Claude Code", p))
                        .child(why(
                            "MaomiTerminal uses your own Claude Code login and never asks for it.",
                            p,
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .text_size(px(12.5))
                        .child(step("1.", "Open a terminal tab and run claude"))
                        .child(step("2.", "Type /login and finish signing in"))
                        .child(step("3.", "Come back and press Retry")),
                )
                .child(
                    buttons()
                        .child(
                            Button::new("lo-term")
                                .primary()
                                .label("Open terminal tab")
                                .on_click(
                                    cx.listener(|_, _, _, cx| {
                                        cx.emit(ChatPanelEvent::OpenTerminal)
                                    }),
                                ),
                        )
                        .child(
                            Button::new("lo-retry")
                                .label("Retry")
                                .on_click(cx.listener(|c, _, _, cx| c.retry(cx))),
                        ),
                )
        } else if self.session.phase == Phase::Error && self.entries.is_empty() {
            self.stopped(p, cx)
        } else {
            return None;
        };
        Some(div().flex_1().p(px(20.)).child(view).into_any_element())
    }

    /// "The chat stopped": shown under the stream (or alone when there is none).
    pub(super) fn stopped(&self, p: &Palette, cx: &mut Context<Self>) -> gpui_kit::Div {
        let message = if self.session.message.is_empty() {
            "Claude Code stopped.".to_owned()
        } else {
            self.session.message.clone()
        };
        div().flex().flex_col().gap(px(8.)).child(
            callout("Stopped", p.err.to_hsla(), p)
                .child(title("The chat stopped", p))
                .child(why(
                    format!("{message} Send a message to start it again."),
                    p,
                ))
                .child(
                    buttons().child(
                        Button::new("err-retry")
                            .small()
                            .label("Retry")
                            .on_click(cx.listener(|c, _, _, cx| c.retry(cx))),
                    ),
                ),
        )
    }
}
