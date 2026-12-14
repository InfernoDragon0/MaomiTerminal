//! The chat's stream (mockup `claude-tab`, AgentSummary ChatTimeline): a time gutter per
//! turn, "you" bubbles, tool rows that fold open, Worked groups, thoughts, subagents with
//! their transcript in place, notices, compactions and the live end of the open turn.
//!
//! Rows are drawn from a [`Stream`] snapshot because the virtual list renders them outside
//! the panel's own context; clicks reach the panel through its weak handle.

use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::StyledImage as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::text::TextView;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, App, ElementId, FontWeight, Hsla, Image,
    InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, WeakEntity, div, img, linear, px,
};
use maomi_chat::board::{self, CardBlock, ChatBoard, HandoffCall, RefMatcher, RefTarget, Segment};
use maomi_chat::format;
use maomi_chat::state::Phase;
use maomi_chat::timeline::{self, Row, TurnBlock, TurnItem, Via};
use maomi_chat::tool_view::{self, InputView, Sign};
use maomi_chat::transcript::{Block, Entry, Kind, Ref, Tool, ToolStatus};

use super::board_ui::answer_key;
use super::{ChatPanel, Item, ref_key};
use crate::shell::wlo::{tag_badge, tag_color};
use crate::shell::workbench::slot_color;
use crate::{Palette, TERMINAL_FAMILY};

/// The working line: each letter takes a colour from the theme's gradient, and the colours
/// flow along the line.
fn rainbow_flow(text: String, p: &Palette) -> AnyElement {
    let stops: Vec<Hsla> = p.gradient.iter().map(|c| c.to_hsla()).collect();
    let chars: Vec<char> = text.chars().collect();
    div()
        .flex()
        .items_center()
        .text_size(px(12.))
        .with_animation(
            "chat-working",
            Animation::new(std::time::Duration::from_millis(2400))
                .repeat()
                .with_easing(linear)
                .with_max_fps(30.),
            move |d, t| {
                d.children(chars.iter().enumerate().map(|(i, ch)| {
                    let at = (i as f32 * 0.045 - t).rem_euclid(1.);
                    div()
                        .text_color(gradient_at(&stops, at))
                        .child(if *ch == ' ' {
                            '\u{a0}'.to_string()
                        } else {
                            ch.to_string()
                        })
                }))
            },
        )
        .into_any_element()
}

/// The colour `at` (0..1) along `stops`, looping from the last stop back to the first.
fn gradient_at(stops: &[Hsla], at: f32) -> Hsla {
    let n = stops.len();
    let x = at * n as f32;
    let i = (x.floor() as usize) % n;
    let f = x - x.floor();
    let (a, b) = (stops[i], stops[(i + 1) % n]);
    let mut dh = b.h - a.h;
    if dh > 0.5 {
        dh -= 1.;
    } else if dh < -0.5 {
        dh += 1.;
    }
    Hsla {
        h: (a.h + dh * f).rem_euclid(1.),
        s: a.s + (b.s - a.s) * f,
        l: a.l + (b.l - a.l) * f,
        a: a.a + (b.a - a.a) * f,
    }
}

/// Characters of a tool's input or result shown in its open fold.
const MAX_FOLD_CHARS: usize = 6_000;
/// Gutter width for the turn times.
const GUTTER: f32 = 38.;

/// The live end of the open turn.
pub(super) struct Live {
    pub phase: Phase,
    pub streaming: Option<String>,
    pub activity: String,
    pub done: Option<(bool, String)>,
    pub message: String,
    /// Running main-thread tool ids.
    pub running: HashSet<String>,
}

/// What the rows are drawn from.
pub(super) struct Stream {
    pub entries: Rc<Vec<Entry>>,
    pub items: Rc<Vec<Item>>,
    pub open: Rc<HashSet<String>>,
    pub blocks: Rc<HashMap<String, Block>>,
    pub subagents: Rc<HashMap<String, Rc<Vec<Entry>>>>,
    pub images: Rc<HashMap<String, Vec<Arc<Image>>>>,
    pub board: Option<Arc<ChatBoard>>,
    /// (plan id, card id) of the card the session holds.
    pub held: Option<(String, String)>,
    /// Built on first use: compiling it is the costly part.
    pub matcher: OnceCell<RefMatcher>,
    /// Handoff answers sent from here, by `answer_key`.
    pub answered: Rc<HashMap<String, String>>,
    pub live: Live,
    pub this: WeakEntity<ChatPanel>,
    pub p: &'static Palette,
    pub now: u64,
    pub cwd: PathBuf,
}

/// Entry indexes a row draws (its signature hashes them).
pub(super) fn row_entries(row: &Row) -> Vec<usize> {
    match row {
        Row::Gap { .. } => Vec::new(),
        Row::You { entry, .. } => entry.iter().copied().collect(),
        Row::Compaction { entry, .. } => vec![*entry],
        Row::Turn { items, .. } => items
            .iter()
            .flat_map(|it| match it {
                TurnItem::Tools { entries } => entries.clone(),
                TurnItem::Thinking { entry, .. }
                | TurnItem::Reply { entry }
                | TurnItem::Tool { entry }
                | TurnItem::Question { entry }
                | TurnItem::Subagent { entry }
                | TurnItem::Notice { entry } => vec![*entry],
            })
            .collect(),
    }
}

fn id(key: &str) -> ElementId {
    ElementId::Name(SharedString::from(key.to_owned()))
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    format!("{}…", text.chars().take(max).collect::<String>())
}

/// The model's colour: opus, sonnet, haiku from the agent colours; Fable in pink.
pub(super) fn model_color(model: &str, p: &Palette) -> Hsla {
    match format::model_family(model) {
        "opus" => p.agents[0].to_hsla(),
        "sonnet" => p.agents[1].to_hsla(),
        "haiku" => p.agents[2].to_hsla(),
        "fable" => p.c[2].to_hsla(),
        _ => p.muted.to_hsla(),
    }
}

impl Stream {
    pub fn render(&self, ix: usize, cx: &mut App) -> AnyElement {
        let Some(item) = self.items.get(ix) else {
            return div().into_any_element();
        };
        let body = match item {
            Item::LoadEarlier => {
                let this = self.this.clone();
                div()
                    .flex()
                    .justify_center()
                    .pb(px(6.))
                    .child(
                        Button::new("load-earlier")
                            .small()
                            .ghost()
                            .label("Load earlier messages")
                            .on_click(move |_, _, cx| {
                                _ = this.update(cx, |chat, cx| chat.load_earlier(cx));
                            }),
                    )
                    .into_any_element()
            }
            Item::Row(Row::Gap { label, .. }) => self.divider(label),
            Item::Row(Row::You {
                key,
                at,
                text,
                via,
                from,
                ..
            }) => self.you(key, *at, text, *via, from.as_deref()),
            Item::Row(Row::Turn {
                key,
                at,
                items,
                tokens,
                open,
                model,
                effort,
            }) => self.turn(
                key,
                *at,
                items,
                *tokens,
                *open,
                model.as_deref(),
                effort.as_deref(),
                cx,
            ),
            Item::Row(Row::Compaction { key, entry }) => self.compaction(key, *entry),
            Item::Live => self.live(cx),
        };
        div().w_full().px(px(14.)).child(body).into_any_element()
    }

    fn mono(&self) -> gpui_kit::Div {
        div().font_family(TERMINAL_FAMILY)
    }

    fn divider(&self, label: &str) -> AnyElement {
        let line = || div().flex_1().h(px(1.)).bg(self.p.line.to_hsla());
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .my(px(6.))
            .text_size(px(11.))
            .text_color(self.p.muted.to_hsla())
            .child(line())
            .child(label.to_owned())
            .child(line())
            .into_any_element()
    }

    /// The time gutter and the turn's column.
    fn gutter(&self, at: u64, content: impl IntoElement) -> AnyElement {
        div()
            .flex()
            .gap(px(8.))
            .py(px(6.))
            .child(
                div()
                    .flex_none()
                    .w(px(GUTTER))
                    .pt(px(4.))
                    .text_right()
                    .font_family(TERMINAL_FAMILY)
                    .text_size(px(11.))
                    .text_color(self.p.muted.to_hsla())
                    .when(at > 0, |d| d.child(format::hm(at))),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .flex_1()
                    .min_w_0()
                    .child(content),
            )
            .into_any_element()
    }

    fn you(&self, key: &str, at: u64, text: &str, via: Via, from: Option<&str>) -> AnyElement {
        let p = self.p;
        let queued = via == Via::Queued;
        let bubble = div()
            .max_w(gpui_kit::relative(0.75))
            .px(px(10.))
            .py(px(7.))
            .rounded_tl(px(10.))
            .rounded_tr(px(10.))
            .rounded_bl(px(10.))
            .rounded_br(px(2.))
            .text_size(px(13.))
            .map(|d| {
                if queued {
                    d.border_1()
                        .border_dashed()
                        .border_color(p.line_strong.to_hsla())
                        .text_color(p.fg.to_hsla())
                } else {
                    d.bg(p.accent_soft.to_hsla())
                        .text_color(p.fg_emph.to_hsla())
                }
            })
            .child(clip(text, 4_000));
        let foot = if queued {
            let this = self.this.clone();
            div()
                .flex()
                .gap(px(4.))
                .child("◷ queued · sends in a moment ·")
                .child(
                    div()
                        .id(id(&format!("cancel:{key}")))
                        .cursor_pointer()
                        .underline()
                        .text_color(p.fg_emph.to_hsla())
                        .child("Cancel")
                        .on_click(move |_, window, cx| {
                            _ = this.update(cx, |chat, cx| chat.cancel_queued(at, window, cx));
                        }),
                )
                .into_any_element()
        } else if let Some(device) = from {
            // Marked so a phone driving the chat (or a stolen cookie) never passes as the desktop user.
            div()
                .text_color(p.warn.to_hsla())
                .child(format!(
                    "From phone \u{201c}{device}\u{201d} · {}",
                    format::hm(at)
                ))
                .into_any_element()
        } else {
            div()
                .child(format!("You · {}", format::hm(at)))
                .into_any_element()
        };
        self.gutter(
            at,
            div()
                .flex()
                .flex_col()
                .items_end()
                .gap(px(4.))
                .child(bubble)
                .children(self.images.get(key).cloned().map(|list| {
                    div()
                        .flex()
                        .flex_col()
                        .items_end()
                        .gap(px(4.))
                        .children(list.into_iter().map(|image| self.shot(image, None)))
                }))
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(p.muted.to_hsla())
                        .child(foot),
                ),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn turn(
        &self,
        key: &str,
        at: u64,
        items: &[TurnItem],
        tokens: Option<u64>,
        open: bool,
        model: Option<&str>,
        effort: Option<&str>,
        cx: &mut App,
    ) -> AnyElement {
        let p = self.p;
        let mut col = div().flex().flex_col().gap(px(6.));
        if let Some(model) = model {
            let label = match effort {
                Some(e) => format!("{} · {e}", format::model_name(model)),
                None => format::model_name(model),
            };
            col = col.child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(5.))
                    .text_size(px(10.5))
                    .text_color(p.muted.to_hsla())
                    .child(div().size(px(6.)).rounded_full().bg(model_color(model, p)))
                    .child(label),
            );
        }
        let mention = self.first_card(items);
        let mut block_done = mention.is_none();
        for block in timeline::turn_blocks(&self.entries, items) {
            let after_reply = match (&block, &mention) {
                (TurnBlock::Item(TurnItem::Reply { entry }), Some((card, Some(anchor))))
                    if entry == anchor =>
                {
                    Some(card.clone())
                }
                _ => None,
            };
            col = col.child(match block {
                TurnBlock::Item(it) => self.turn_item(&self.entries, &it, cx),
                TurnBlock::Work {
                    key,
                    items,
                    thoughts,
                    tools,
                    hooks,
                } => self.work(&key, &items, thoughts, &tools, hooks, cx),
            });
            if let Some(card) = after_reply
                && !block_done
            {
                block_done = true;
                col = col.children(self.card_block_view(key, &card));
            }
        }
        if let (false, Some((card, _))) = (block_done, &mention) {
            col = col.children(self.card_block_view(key, card));
        }
        if let Some(t) = tokens.filter(|_| !open) {
            col = col.child(
                div()
                    .text_size(px(10.5))
                    .text_color(p.muted.to_hsla())
                    .child(format!("↓ {} tokens", format::tokens(t))),
            );
        }
        self.gutter(at, col)
    }

    fn turn_item(&self, entries: &[Entry], it: &TurnItem, cx: &mut App) -> AnyElement {
        let p = self.p;
        match it {
            TurnItem::Thinking { entry, secs } => {
                let e = &entries[*entry];
                match &e.kind {
                    Kind::Thinking {
                        text, empty: false, ..
                    } => div()
                        .text_size(px(12.5))
                        .italic()
                        .text_color(p.muted.to_hsla())
                        .child(clip(text, 1_200))
                        .into_any_element(),
                    Kind::Thinking { r#ref, .. } => {
                        // The transcript often keeps only a signature: opening reads the block,
                        // and says so when there is no text.
                        let fold = format!("thought:{}", e.meta.key);
                        let open = self.open.contains(&fold);
                        let arg = if *secs > 0 {
                            format!("· {secs}s")
                        } else {
                            String::new()
                        };
                        let head = self.fold_button(
                            &fold,
                            r#ref.iter().cloned().collect(),
                            open,
                            |d, p| {
                                d.child(tool_name("Thought", p.fg_emph.to_hsla()))
                                    .child(arg_text(&arg))
                            },
                        );
                        let text = r#ref
                            .as_ref()
                            .and_then(|r| self.blocks.get(&ref_key(r)))
                            .map(|b| b.text.trim().to_owned())
                            .filter(|t| !t.is_empty());
                        let body = match text {
                            Some(t) => div()
                                .text_size(px(12.5))
                                .italic()
                                .text_color(p.muted.to_hsla())
                                .child(clip(&t, MAX_FOLD_CHARS))
                                .into_any_element(),
                            None => div()
                                .text_size(px(12.))
                                .text_color(p.muted.to_hsla())
                                .child("The transcript keeps no text for this thought.")
                                .into_any_element(),
                        };
                        div()
                            .flex()
                            .flex_col()
                            .child(head)
                            .when(open, |d| d.child(self.fold_body(vec![body])))
                            .into_any_element()
                    }
                    _ => div().into_any_element(),
                }
            }
            TurnItem::Reply { entry } => {
                let e = &entries[*entry];
                let Kind::Assistant { text, .. } = &e.kind else {
                    return div().into_any_element();
                };
                self.reply(&e.meta.key, text)
            }
            TurnItem::Tool { entry } => self.tool(entries, *entry, cx),
            TurnItem::Tools { entries: list } => div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .children(list.iter().map(|i| self.tool(entries, *i, cx)))
                .into_any_element(),
            TurnItem::Question { entry } => self.question(&entries[*entry]),
            TurnItem::Subagent { entry } => self.subagent(entries, *entry, cx),
            TurnItem::Notice { entry } => {
                let Kind::Notice { text, level, .. } = &entries[*entry].kind else {
                    return div().into_any_element();
                };
                let color = match level {
                    maomi_chat::transcript::NoticeLevel::Error => p.err,
                    maomi_chat::transcript::NoticeLevel::Warning => p.warn,
                    maomi_chat::transcript::NoticeLevel::Info => p.muted,
                };
                div()
                    .flex()
                    .gap(px(6.))
                    .text_size(px(11.5))
                    .text_color(color.to_hsla())
                    .child(div().font_weight(FontWeight::BOLD).child("›"))
                    .child(clip(text, 600))
                    .into_any_element()
            }
        }
    }

    /// "Worked · 1 thought · 3 tools · Read, Grep, Bash", closed by default.
    fn work(
        &self,
        key: &str,
        items: &[TurnItem],
        thoughts: usize,
        tools: &[usize],
        hooks: usize,
        cx: &mut App,
    ) -> AnyElement {
        let mut names: Vec<String> = Vec::new();
        for i in tools {
            if let Kind::Tool(t) = &self.entries[*i].kind {
                let n = tool_label(&t.name);
                if !names.contains(&n) {
                    names.push(n);
                }
            }
        }
        let mut summary = timeline::work_summary(thoughts, tools.len(), hooks);
        if !names.is_empty() {
            summary = format!("{summary} · {}", names.join(", "));
        }
        let open = self.open.contains(key);
        let head = self.fold_button(key, Vec::new(), open, |d, p| {
            d.child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.fg_emph.to_hsla())
                    .child("Worked"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(p.muted.to_hsla())
                    .child(summary),
            )
        });
        div()
            .flex()
            .flex_col()
            .child(head)
            .when(open, |d| {
                d.child(
                    self.fold_body(
                        items
                            .iter()
                            .map(|it| self.turn_item(&self.entries, it, cx))
                            .collect(),
                    ),
                )
            })
            .into_any_element()
    }

    /// A fold's clickable head: ▸ marker, then what `fill` adds.
    fn fold_button(
        &self,
        key: &str,
        reads: Vec<Ref>,
        open: bool,
        fill: impl FnOnce(
            gpui_kit::Stateful<gpui_kit::Div>,
            &Palette,
        ) -> gpui_kit::Stateful<gpui_kit::Div>,
    ) -> AnyElement {
        let p = self.p;
        let this = self.this.clone();
        let hover = p.surface_2.to_hsla();
        let k = key.to_owned();
        let head = div()
            .id(id(&format!("fold:{key}")))
            .flex()
            .items_center()
            .gap(px(8.))
            .ml(px(-8.))
            .px(px(8.))
            .py(px(4.))
            .rounded(px(6.))
            .text_size(px(12.))
            .text_color(p.fg.to_hsla())
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .child(
                div()
                    .flex_none()
                    .w(px(10.))
                    .text_size(px(11.))
                    .text_color(p.muted.to_hsla())
                    .child(if open { "▾" } else { "▸" }),
            )
            .on_click(move |_, _, cx| {
                let (k, reads) = (k.clone(), reads.clone());
                _ = this.update(cx, |chat, cx| chat.toggle_fold(k, reads, cx));
            });
        fill(head, p).into_any_element()
    }

    /// A plain fold head: name, argument and meta.
    fn fold_head(
        &self,
        key: &str,
        name: &str,
        arg: &str,
        meta: Option<(String, Hsla)>,
        open: bool,
    ) -> AnyElement {
        let (name, arg) = (name.to_owned(), arg.to_owned());
        self.fold_button(key, Vec::new(), open, |d, p| {
            d.child(tool_name(&name, p.fg_emph.to_hsla()))
                .child(arg_text(&arg))
                .when_some(meta, |d, (m, c)| {
                    d.child(div().flex_none().text_size(px(11.5)).text_color(c).child(m))
                })
        })
    }

    fn fold_body(&self, children: Vec<AnyElement>) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .mt(px(2.))
            .mb(px(4.))
            .ml(px(4.))
            .pl(px(12.))
            .py(px(2.))
            .border_l_2()
            .border_color(self.p.line.to_hsla())
            .children(children)
            .into_any_element()
    }

    fn pre(&self, text: &str) -> AnyElement {
        self.mono()
            .px(px(8.))
            .py(px(6.))
            .rounded(px(6.))
            .bg(self.p.bg.to_hsla())
            .text_size(px(11.5))
            .text_color(self.p.fg.to_hsla())
            .child(clip(text, MAX_FOLD_CHARS))
            .into_any_element()
    }

    fn tool(&self, entries: &[Entry], i: usize, cx: &mut App) -> AnyElement {
        let e = &entries[i];
        let Kind::Tool(t) = &e.kind else {
            return div().into_any_element();
        };
        if let Some(h) = board::handoff_call(&t.name, &t.input) {
            return self.handoff(t, h);
        }
        let p = self.p;
        let key = format!("tool:{}", t.id);
        let open = self.open.contains(&key);
        let live = t.status == ToolStatus::Pending && self.live.running.contains(&t.id);
        let board_row = board::board_row(&t.name, &t.input, self.board.as_deref());

        let (name, name_color, arg) = match &board_row {
            Some(row) => (
                "Board".to_owned(),
                if row.review { p.warn } else { p.accent }.to_hsla(),
                row.label.clone(),
            ),
            None => (
                tool_label(&t.name),
                p.fg_emph.to_hsla(),
                t.description
                    .clone()
                    .filter(|_| t.input.is_empty())
                    .unwrap_or_else(|| t.input.clone()),
            ),
        };
        let meta: Option<(String, Hsla)> = if live {
            Some((
                format!(
                    "running {}",
                    format::elapsed(self.now.saturating_sub(e.meta.at))
                ),
                p.now.to_hsla(),
            ))
        } else if t.status == ToolStatus::Error {
            Some(("error".into(), p.err.to_hsla()))
        } else if let Some(row) = &board_row {
            (!row.meta.is_empty()).then(|| (row.meta.clone(), p.muted.to_hsla()))
        } else if t.added.is_some() || t.removed.is_some() {
            Some((
                format!("+{} −{}", t.added.unwrap_or(0), t.removed.unwrap_or(0)),
                p.muted.to_hsla(),
            ))
        } else if let Some(h) = t.hits {
            Some((format!("{h} hits"), p.muted.to_hsla()))
        } else if let Some(l) = t.lines {
            Some((format!("{l} lines"), p.muted.to_hsla()))
        } else if t.result.as_ref().is_some_and(|r| !r.images.is_empty()) {
            Some(("image".into(), p.muted.to_hsla()))
        } else {
            None
        };
        let mut reads = vec![t.input_ref.clone()];
        if let Some(r) = &t.result {
            reads.push(r.r#ref.clone());
        }
        let board_arg = board_row.is_some();
        let head = self.fold_button(&key, reads, open, move |d, p| {
            let d = if live {
                d.border_1()
                    .border_color(p.line.to_hsla())
                    .bg(p.surface_2.to_hsla())
            } else {
                d
            };
            d.child(tool_name(&name, name_color))
                .child(if board_arg {
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(arg)
                        .into_any_element()
                } else {
                    arg_text(&arg)
                })
                .when_some(meta, |d, (m, c)| {
                    d.child(div().flex_none().text_size(px(11.5)).text_color(c).child(m))
                })
        });
        let images = self.images.get(&t.id).cloned().unwrap_or_default();
        div()
            .flex()
            .flex_col()
            .child(head)
            .when(open, |d| d.child(self.tool_body(t, cx)))
            .when(!images.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .children(images.into_iter().map(|image| self.shot(image, None))),
                )
            })
            .into_any_element()
    }

    fn tool_body(&self, t: &Tool, _cx: &mut App) -> AnyElement {
        let p = self.p;
        let mut parts: Vec<AnyElement> = Vec::new();
        let input = self
            .blocks
            .get(&ref_key(&t.input_ref))
            .map(|b| b.text.clone())
            .unwrap_or_else(|| t.input.clone());
        parts.push(self.input_view(tool_view::input_view(&t.name, &input)));
        if let Some(r) = &t.result {
            let text = self
                .blocks
                .get(&ref_key(&r.r#ref))
                .map(|b| b.text.clone())
                .unwrap_or_else(|| r.preview.clone());
            if !text.trim().is_empty() {
                parts.push(self.pre(&text));
            }
        }
        if let Some(path) = t.path.clone() {
            let file = self.cwd.join(&path);
            parts.push(
                div()
                    .flex()
                    .gap(px(6.))
                    .child(
                        Button::new(id(&format!("goto:{}", t.id)))
                            .small()
                            .ghost()
                            .label("Go to file")
                            .on_click(move |_, _, cx| crate::editor::open_file(&file, None, cx)),
                    )
                    .into_any_element(),
            );
        }
        let _ = p;
        self.fold_body(parts)
    }

    fn input_view(&self, view: InputView) -> AnyElement {
        let p = self.p;
        match view {
            InputView::Code(code) => self.pre(&code),
            InputView::Json(json) => self.pre(&tool_view::pretty(&json)),
            InputView::Fields(fields) => div()
                .flex()
                .flex_col()
                .gap(px(3.))
                .text_size(px(12.))
                .children(fields.into_iter().map(|(k, v)| {
                    div()
                        .flex()
                        .gap(px(10.))
                        .child(
                            div()
                                .flex_none()
                                .min_w(px(56.))
                                .text_color(p.muted.to_hsla())
                                .child(k),
                        )
                        .child(
                            self.mono()
                                .min_w_0()
                                .text_color(p.fg.to_hsla())
                                .child(clip(&v, 600)),
                        )
                }))
                .into_any_element(),
            InputView::Diff { hunks, .. } => {
                let lines: Vec<_> = hunks.into_iter().flatten().collect();
                let more = lines.len().saturating_sub(tool_view::MAX_DIFF_LINES);
                self.mono()
                    .flex()
                    .flex_col()
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .bg(p.bg.to_hsla())
                    .text_size(px(11.5))
                    .children(lines.into_iter().take(tool_view::MAX_DIFF_LINES).map(|l| {
                        let (sign, color) = match l.sign {
                            Sign::Removed => ("-", p.err),
                            Sign::Added => ("+", p.ok),
                        };
                        div()
                            .text_color(color.to_hsla())
                            .child(format!("{sign} {}", l.text))
                    }))
                    .when(more > 0, |d| {
                        d.child(
                            div()
                                .text_color(p.muted.to_hsla())
                                .child(format!("{more} more lines")),
                        )
                    })
                    .into_any_element()
            }
        }
    }

    /// An answered AskUserQuestion call.
    fn question(&self, e: &Entry) -> AnyElement {
        let p = self.p;
        let Kind::Tool(t) = &e.kind else {
            return div().into_any_element();
        };
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .children(t.questions.iter().map(|q| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .p(px(8.))
                    .rounded(px(8.))
                    .bg(p.surface_2.to_hsla())
                    .child(
                        div()
                            .text_size(px(11.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(if q.answer.is_some() { p.ok } else { p.now }.to_hsla())
                            .child(if q.answer.is_some() {
                                "ANSWERED"
                            } else {
                                "QUESTION"
                            }),
                    )
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.fg_emph.to_hsla())
                            .child(q.question.clone()),
                    )
                    .when_some(q.answer.clone(), |d, a| {
                        d.child(
                            div()
                                .text_size(px(12.))
                                .text_color(p.muted.to_hsla())
                                .child(format!("“{a}”")),
                        )
                    })
            }))
            .into_any_element()
    }

    /// A subagent call: its row, "Open ›" shows its transcript in place, and what it returned.
    fn subagent(&self, entries: &[Entry], i: usize, cx: &mut App) -> AnyElement {
        let e = &entries[i];
        let Kind::Tool(t) = &e.kind else {
            return div().into_any_element();
        };
        let Some(sub) = &t.subagent else {
            return div().into_any_element();
        };
        let p = self.p;
        let color = p.agents[1].to_hsla();
        let label = t
            .description
            .clone()
            .unwrap_or_else(|| clip(&sub.prompt, 120));
        let mut meta = vec![format::hm(e.meta.at)];
        if let Some(ms) = sub.duration_ms {
            meta.push(format::elapsed(ms));
        }
        if let Some(n) = sub.tokens {
            meta.push(format!("{} tokens", format::tokens(n)));
        }
        let (state, state_color) = match t.status {
            ToolStatus::Pending => ("running", p.now),
            ToolStatus::Error => ("error", p.err),
            ToolStatus::Ok => ("done", p.ok),
        };
        let open_key = format!("sub:{}", t.id);
        let open = self.open.contains(&open_key);
        let this = self.this.clone();
        let (tool_id, agent_id) = (t.id.clone(), sub.agent_id.clone());
        let row = div()
            .flex()
            .items_center()
            .gap(px(7.))
            .px(px(8.))
            .py(px(5.))
            .text_size(px(12.))
            .rounded(px(6.))
            .bg(p.bg.to_hsla())
            .border_1()
            .border_color(p.line_strong.to_hsla())
            .child(
                div()
                    .font_weight(FontWeight::BOLD)
                    .text_color(color)
                    .child("↳"),
            )
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(sub.agent_type.clone().unwrap_or_else(|| "Subagent".into())),
            )
            .child(div().flex_1().min_w_0().truncate().child(label))
            .child(div().text_color(p.muted.to_hsla()).child(meta.join(" · ")))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .text_size(px(11.))
                    .text_color(state_color.to_hsla())
                    .child(div().size(px(6.)).rounded_full().bg(state_color.to_hsla()))
                    .child(state),
            )
            .when(sub.agent_id.is_some(), |d| {
                d.child(
                    Button::new(id(&format!("subopen:{}", t.id)))
                        .xsmall()
                        .ghost()
                        .label(if open { "Close ‹" } else { "Open ›" })
                        .on_click(move |_, _, cx| {
                            let (tool_id, agent_id) = (tool_id.clone(), agent_id.clone());
                            _ = this.update(cx, |chat, cx| {
                                chat.toggle_subagent(&tool_id, agent_id.as_deref(), cx)
                            });
                        }),
                )
            });
        let inner = open.then(|| match self.subagents.get(&t.id) {
            Some(list) => self.fold_body(
                list.iter()
                    .enumerate()
                    .filter_map(|(j, se)| match &se.kind {
                        Kind::Tool(_) => Some(self.tool(list, j, cx)),
                        Kind::Assistant { text, .. } => Some(
                            div()
                                .text_size(px(12.5))
                                .child(TextView::markdown(
                                    id(&format!("smd:{}", se.meta.key)),
                                    text.clone(),
                                ))
                                .into_any_element(),
                        ),
                        _ => None,
                    })
                    .collect(),
            ),
            None => div()
                .text_size(px(11.5))
                .text_color(p.muted.to_hsla())
                .child("Loading…")
                .into_any_element(),
        });
        let returned = t
            .result
            .as_ref()
            .filter(|r| !timeline::is_launch_ack(&r.preview))
            .map(|r| {
                let key = format!("ret:{}", t.id);
                let open = self.open.contains(&key);
                let mut bits = Vec::new();
                if let Some(ms) = sub.duration_ms {
                    bits.push(format::elapsed(ms));
                }
                if let Some(n) = sub.tool_uses {
                    bits.push(format!("{n} tools"));
                }
                let head = self.fold_head(
                    &key,
                    "Returned",
                    &format!("· {}", bits.join(" · ")),
                    None,
                    open,
                );
                let text = self
                    .blocks
                    .get(&ref_key(&r.r#ref))
                    .map(|b| b.text.clone())
                    .unwrap_or_else(|| r.preview.clone());
                div()
                    .flex()
                    .flex_col()
                    .child(head)
                    .when(open, |d| d.child(self.fold_body(vec![self.pre(&text)])))
            });
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(row)
            .children(inner)
            .children(returned)
            .into_any_element()
    }

    fn matcher(&self) -> &RefMatcher {
        self.matcher.get_or_init(|| {
            RefMatcher::new(
                self.board.as_deref(),
                self.held.as_ref().map(|h| h.1.as_str()),
            )
        })
    }

    /// Claude's reply as markdown; board refs become links that open the card or plan
    /// (`maomi-ref:` links, handled by the chat's [`super::OpenChatLink`] action).
    fn reply(&self, key: &str, text: &str) -> AnyElement {
        let p = self.p;
        // An image file the reply names in a code span shows in its place (like AgentSummary's
        // chat panel), once it has loaded; the markdown around it is drawn in parts.
        let mut parts: Vec<AnyElement> = Vec::new();
        let mut md = String::new();
        let mut skip_tick = false;
        let flush = |md: &mut String, parts: &mut Vec<AnyElement>| {
            if md.trim().is_empty() {
                md.clear();
                return;
            }
            let n = parts.len();
            let view =
                TextView::markdown(id(&format!("md:{key}:{n}")), ref_links(md, self.matcher()))
                    .on_link_click(|url, _, window, cx| {
                        window.dispatch_action(
                            Box::new(super::OpenChatLink {
                                url: url.to_string(),
                            }),
                            cx,
                        );
                    });
            parts.push(div().child(view).into_any_element());
            md.clear();
        };
        let text = tick_image_paths(text);
        let chunks: Vec<&str> = text.split('`').collect();
        let mut in_brackets = false;
        for (i, chunk) in chunks.iter().copied().enumerate() {
            if i % 2 == 1
                && let Some((path, image)) = self.loaded_image(chunk)
            {
                // `(renders/shot.png)`: the brackets go away with the path.
                in_brackets =
                    md.ends_with('(') && chunks.get(i + 1).is_some_and(|c| c.starts_with(')'));
                if in_brackets {
                    md.pop();
                }
                flush(&mut md, &mut parts);
                parts.push(self.shot(image, Some(path)));
                skip_tick = true;
                continue;
            }
            if i > 0 && !std::mem::take(&mut skip_tick) {
                md.push('`');
            }
            md.push_str(match std::mem::take(&mut in_brackets) {
                true => &chunk[1..],
                false => chunk,
            });
        }
        flush(&mut md, &mut parts);
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .text_size(px(13.))
            .text_color(p.fg.to_hsla())
            .children(parts)
            .into_any_element()
    }

    /// The loaded picture of an image path written as a code span.
    fn loaded_image(&self, code: &str) -> Option<(PathBuf, Arc<Image>)> {
        let path = image_paths(&format!("`{code}`"), &self.cwd)
            .into_iter()
            .next()?;
        let image = self.images.get(&file_image_key(&path))?.first()?.clone();
        Some((path, image))
    }

    /// A picture in the stream; a click opens the large preview.
    fn shot(&self, image: Arc<Image>, path: Option<PathBuf>) -> AnyElement {
        let this = self.this.clone();
        let open = image.clone();
        div()
            .id(id(&format!("shot:{}", image.id)))
            .cursor(gpui_kit::CursorStyle::PointingHand)
            .child(shot(image, self.p))
            .on_click(move |_, _, cx| {
                let (image, path) = (open.clone(), path.clone());
                _ = this.update(cx, |chat, cx| chat.open_image(image, path, cx));
            })
            .into_any_element()
    }

    /// The first board card a turn names: (card id, entry of the first reply from there on).
    fn first_card(&self, items: &[TurnItem]) -> Option<(String, Option<usize>)> {
        self.board.as_ref()?;
        let mut found: Option<String> = None;
        for it in items {
            match it {
                TurnItem::Reply { entry } => {
                    if found.is_none()
                        && let Kind::Assistant { text, .. } = &self.entries[*entry].kind
                    {
                        found = self
                            .matcher()
                            .split(text)
                            .into_iter()
                            .find_map(|s| match s {
                                Segment::Ref {
                                    target: RefTarget::Card { card_id, .. },
                                    ..
                                } => Some(card_id),
                                _ => None,
                            });
                    }
                    if let Some(card) = found {
                        return Some((card, Some(*entry)));
                    }
                }
                TurnItem::Tool { entry } => found = found.or_else(|| self.tool_card(*entry)),
                TurnItem::Tools { entries } => {
                    for e in entries {
                        found = found.or_else(|| self.tool_card(*e));
                    }
                }
                _ => {}
            }
        }
        found.map(|c| (c, None))
    }

    /// The card a maomi-board call works on.
    fn tool_card(&self, entry: usize) -> Option<String> {
        let Kind::Tool(t) = &self.entries[entry].kind else {
            return None;
        };
        if !t.name.contains("maomi-board__") {
            return None;
        }
        let v: serde_json::Value = serde_json::from_str(&t.input).ok()?;
        let id = v
            .get("milestone")
            .or_else(|| v.get("args").and_then(|a| a.get("milestone")))?
            .as_str()?;
        self.board.as_ref()?.find_card(id).map(|_| id.to_owned())
    }

    /// The card block under a reply: title, type, progress; the fold shows meta, text and tasks.
    fn card_block_view(&self, turn_key: &str, card_id: &str) -> Option<AnyElement> {
        let cb: CardBlock = board::card_block(self.board.as_deref(), card_id)?;
        let p = self.p;
        let key = format!("cardblk:{turn_key}:{card_id}");
        let open = self.open.contains(&key);
        let this = self.this.clone();
        let (plan, card) = (cb.plan_id.clone(), cb.card_id.clone());
        let type_color = cb
            .card_type
            .as_ref()
            .and_then(|(_, tok)| slot_color(tok, p))
            .unwrap_or(p.muted.to_hsla());
        let pct = cb.percent.min(100) as f32 / 100.;
        let summary = cb
            .current
            .clone()
            .map_or_else(|| cb.meta.clone(), |c| format!("● {c}"));
        let top = div()
            .id(id(&format!("cbopen:{key}")))
            .flex()
            .items_center()
            .gap(px(8.))
            .cursor_pointer()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.fg_emph.to_hsla())
                    .child(cb.title.clone()),
            )
            .children(cb.card_type.as_ref().map(|(label, _)| {
                div()
                    .flex_none()
                    .px(px(6.))
                    .rounded(px(5.))
                    .bg(type_color.opacity(0.14))
                    .text_size(px(10.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(type_color)
                    .child(label.clone())
            }))
            .when(cb.total > 0, |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_size(px(11.))
                        .text_color(p.muted.to_hsla())
                        .child(format!("{}/{} tasks", cb.done, cb.total)),
                )
            })
            .on_click(move |_, _, cx| {
                let (plan, card) = (plan.clone(), card.clone());
                _ = this.update(cx, |chat, cx| chat.open_board(&plan, Some(&card), cx));
            });
        let bar = div()
            .w_full()
            .h(px(5.))
            .rounded(px(3.))
            .overflow_hidden()
            .bg(p.surface_3.to_hsla())
            .child(
                div()
                    .h_full()
                    .w(gpui_kit::relative(pct))
                    .bg(p.now.to_hsla()),
            );
        let current_ix = cb
            .current
            .as_ref()
            .and_then(|_| cb.tasks.iter().position(|(_, done)| !done));
        let head = self.fold_button(&key, Vec::new(), open, |d, p| {
            d.ml(px(-6.))
                .text_size(px(12.))
                .text_color(p.muted.to_hsla())
                .child(div().flex_1().min_w_0().truncate().child(summary))
        });
        let mut body: Vec<AnyElement> = vec![
            div()
                .text_size(px(11.5))
                .text_color(p.muted.to_hsla())
                .child(cb.meta.clone())
                .into_any_element(),
        ];
        if !cb.desc.is_empty() {
            body.push(
                div()
                    .text_size(px(12.))
                    .child(cb.desc.clone())
                    .into_any_element(),
            );
        }
        body.push(
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .text_size(px(12.))
                .children(cb.tasks.iter().enumerate().map(|(i, (text, done))| {
                    let (mark, color) = if *done {
                        ("✓", p.ok)
                    } else if Some(i) == current_ix {
                        ("●", p.now)
                    } else {
                        ("○", p.muted)
                    };
                    div()
                        .flex()
                        .gap(px(6.))
                        .child(
                            div()
                                .flex_none()
                                .w(px(12.))
                                .text_color(color.to_hsla())
                                .child(mark),
                        )
                        .child(div().flex_1().min_w_0().child(text.clone()))
                }))
                .into_any_element(),
        );
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .px(px(11.))
                .py(px(9.))
                .rounded(px(8.))
                .bg(p.surface_2.to_hsla())
                .border_1()
                .border_color(p.line_strong.to_hsla())
                .child(top)
                .child(bar)
                .child(head)
                .when(open, |d| d.child(self.fold_body(body)))
                .into_any_element(),
        )
    }

    /// An end_session call: the handoff as a Daydream card.
    fn handoff(&self, t: &Tool, h: HandoffCall) -> AnyElement {
        let p = self.p;
        let section = |title: &str, rows: Vec<AnyElement>| {
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(10.5))
                        .font_weight(FontWeight::BOLD)
                        .text_color(p.muted.to_hsla())
                        .child(title.to_uppercase()),
                )
                .children(rows)
                .into_any_element()
        };
        let line = |mark: &'static str, color: Hsla, tag: &str, text: &str| {
            div()
                .flex()
                .items_baseline()
                .gap(px(6.))
                .text_size(px(12.))
                .child(
                    div()
                        .flex_none()
                        .text_color(color)
                        .font_weight(FontWeight::BOLD)
                        .child(mark),
                )
                .when(!tag.is_empty(), |d| d.child(tag_badge(tag, None, p)))
                .child(div().flex_1().min_w_0().child(text.to_owned()))
                .into_any_element()
        };
        let chip = |text: String, color: Hsla| {
            div()
                .flex_none()
                .px(px(7.))
                .rounded_full()
                .border_1()
                .border_color(color.opacity(0.5))
                .text_size(px(10.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color)
                .child(text)
                .into_any_element()
        };
        let title = if h.daydream.is_some() {
            "Daydream"
        } else {
            "Handoff"
        };
        let mut col = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(12.))
            .py(px(10.))
            .rounded(px(10.))
            .bg(p.surface_2.to_hsla())
            .border_1()
            .border_color(p.c[3].to_hsla().opacity(0.5))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .child(div().text_color(p.c[3].to_hsla()).child("✦"))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.fg_emph.to_hsla())
                            .child(title),
                    ),
            );
        if let Some(dd) = &h.daydream {
            col = col.child(div().text_size(px(12.5)).child(dd.summary.clone()));
        }
        if !h.done.is_empty() {
            col = col.child(section(
                "Tasks completed",
                h.done
                    .iter()
                    .map(|b| line("✓", p.ok.to_hsla(), &b.tag, &b.text))
                    .collect(),
            ));
        }
        if !h.next.is_empty() {
            col = col.child(section(
                "What's next",
                h.next
                    .iter()
                    .map(|b| line("○", p.muted.to_hsla(), &b.tag, &b.text))
                    .collect(),
            ));
        }
        let plan_id = Some(h.plan.clone())
            .filter(|s| !s.is_empty())
            .or_else(|| self.held.as_ref().map(|h| h.0.clone()));
        if !h.blockers.is_empty() || !h.questions.is_empty() {
            let mut rows: Vec<AnyElement> = h
                .blockers
                .iter()
                .map(|b| line("●", p.err.to_hsla(), "", b))
                .collect();
            for (qi, (text, options)) in h.questions.iter().enumerate() {
                rows.push(self.question_card(&t.id, qi, plan_id.as_deref(), text, options));
            }
            col = col.child(section("What's open", rows));
        }
        if let Some(dd) = &h.daydream {
            if !dd.verdicts.is_empty() {
                col = col.child(section(
                    "Lessons and decisions",
                    vec![
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(5.))
                            .children(dd.verdicts.iter().map(|v| {
                                let color = match v.verdict.as_str() {
                                    "keep" => p.ok,
                                    "merge" | "retire" | "drop" => p.warn,
                                    _ => p.now,
                                };
                                let mut text = format!("{} · {}", v.id, v.verdict);
                                if let Some(into) = &v.into {
                                    text = format!("{text} → {into}");
                                }
                                chip(text, color.to_hsla())
                            }))
                            .into_any_element(),
                    ],
                ));
            }
            if !dd.decisions.is_empty() {
                col = col.child(section(
                    "Recorded",
                    dd.decisions
                        .iter()
                        .map(|(lesson, title)| {
                            line(
                                "•",
                                p.c[3].to_hsla(),
                                if *lesson { "lesson" } else { "decision" },
                                title,
                            )
                        })
                        .collect(),
                ));
            }
            if !dd.tools.is_empty() {
                col = col.child(section(
                    "Tools",
                    dd.tools
                        .iter()
                        .map(|tl| {
                            let (mark, color) = if tl.keep {
                                ("✓", p.ok)
                            } else {
                                ("✕", p.muted)
                            };
                            let text = match &tl.note {
                                Some(n) => format!("{} · {n}", tl.path),
                                None => tl.path.clone(),
                            };
                            line(
                                mark,
                                color.to_hsla(),
                                if tl.keep { "kept" } else { "discarded" },
                                &text,
                            )
                        })
                        .collect(),
                ));
            }
        }
        let _ = tag_color;
        col.into_any_element()
    }

    /// An open question of a handoff: its options answer it on the board.
    fn question_card(
        &self,
        tool_id: &str,
        qi: usize,
        plan: Option<&str>,
        text: &str,
        options: &[String],
    ) -> AnyElement {
        let p = self.p;
        let answer = plan.and_then(|pl| self.answered.get(&answer_key(pl, text)));
        let (kind, color) = if answer.is_some() {
            ("ANSWERED", p.ok)
        } else {
            ("QUESTION", p.now)
        };
        let mut card = div()
            .flex()
            .flex_col()
            .gap(px(5.))
            .px(px(10.))
            .py(px(8.))
            .rounded(px(8.))
            .bg(color.to_hsla().opacity(0.12))
            .child(
                div()
                    .text_size(px(10.5))
                    .font_weight(FontWeight::BOLD)
                    .text_color(color.to_hsla())
                    .child(kind),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.fg_emph.to_hsla())
                    .child(text.to_owned()),
            );
        if let Some(a) = answer {
            return card
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(p.muted.to_hsla())
                        .child(format!("“{a}”")),
                )
                .into_any_element();
        }
        let Some(plan) = plan.map(str::to_owned) else {
            return card
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(p.muted.to_hsla())
                        .child(options.join(" · ")),
                )
                .into_any_element();
        };
        card = card.child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(5.))
                .children(options.iter().enumerate().map(|(oi, opt)| {
                    let this = self.this.clone();
                    let (plan, question, answer) = (plan.clone(), text.to_owned(), opt.clone());
                    Button::new(id(&format!("ans:{tool_id}:{qi}:{oi}")))
                        .xsmall()
                        .label(opt.clone())
                        .on_click(move |_, _, cx| {
                            let (plan, question, answer) =
                                (plan.clone(), question.clone(), answer.clone());
                            _ = this.update(cx, |chat, cx| {
                                chat.answer_handoff_question(plan, question, answer, cx)
                            });
                        })
                }))
                .when(options.is_empty(), |d| {
                    d.child(
                        div()
                            .text_size(px(11.5))
                            .text_color(p.muted.to_hsla())
                            .child("Answer it in the plan's card drawer."),
                    )
                }),
        );
        card.into_any_element()
    }

    fn compaction(&self, key: &str, entry: usize) -> AnyElement {
        let Kind::Compaction {
            summary,
            trigger,
            pre_tokens,
            ..
        } = &self.entries[entry].kind
        else {
            return div().into_any_element();
        };
        let mut arg = trigger.clone().unwrap_or_else(|| "manual".into());
        if let Some(n) = pre_tokens {
            arg = format!("{arg} · {} tokens before", format::tokens(*n));
        }
        let open = self.open.contains(key);
        let p = self.p;
        let head = self.fold_button(key, Vec::new(), open, |d, p| {
            d.border_1()
                .border_dashed()
                .border_color(p.line_strong.to_hsla())
                .child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.fg_emph.to_hsla())
                        .child("Context compacted"),
                )
                .child(div().flex_1().min_w_0().truncate().child(arg))
                .when(summary.is_some(), |d| {
                    d.child(
                        div()
                            .text_size(px(11.5))
                            .text_color(p.muted.to_hsla())
                            .child("summary"),
                    )
                })
        });
        let _ = p;
        div()
            .py(px(6.))
            .pl(px(GUTTER + 8.))
            .flex()
            .flex_col()
            .child(head)
            .when(open, |d| {
                d.when_some(summary.clone(), |d, s| {
                    d.child(self.fold_body(vec![self.pre(&s)]))
                })
            })
            .into_any_element()
    }

    /// The open turn's end: the reply being written, the progress line, the done line.
    fn live(&self, _cx: &mut App) -> AnyElement {
        let p = self.p;
        let l = &self.live;
        let mut col = div().flex().flex_col().gap(px(6.));
        if let Some(text) = &l.streaming {
            col = col.child(
                div()
                    .text_size(px(13.))
                    .text_color(p.fg.to_hsla())
                    .child(TextView::markdown("streaming", format!("{text} ▍"))),
            );
        }
        if l.phase == Phase::Working && !l.activity.is_empty() {
            col = col.child(rainbow_flow(format!("✦  {}", l.activity), p));
        }
        if let Some((ok, line)) = &l.done {
            col = col.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_size(px(11.))
                    .text_color(p.muted.to_hsla())
                    .child(
                        div()
                            .font_weight(FontWeight::BOLD)
                            .text_color(if *ok { p.ok } else { p.err }.to_hsla())
                            .child(if *ok { "✓" } else { "✕" }),
                    )
                    .child(line.clone()),
            );
        }
        if !l.message.is_empty() && l.phase != Phase::Error {
            col = col.child(
                div()
                    .text_size(px(11.5))
                    .text_color(p.warn.to_hsla())
                    .child(l.message.clone()),
            );
        }
        self.gutter(0, col)
    }
}

/// `Read`, or `maomi-board · claim` for an MCP tool.
pub(super) fn tool_label(name: &str) -> String {
    match name
        .strip_prefix("mcp__")
        .and_then(|rest| rest.split_once("__"))
    {
        Some((server, tool)) => format!("{} · {tool}", server.replace("claude_ai_", "")),
        None => name.to_owned(),
    }
}

fn tool_name(name: &str, color: Hsla) -> AnyElement {
    div()
        .flex_none()
        .min_w(px(52.))
        .font_family(TERMINAL_FAMILY)
        .text_size(px(11.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color)
        .child(name.to_owned())
        .into_any_element()
}

fn arg_text(arg: &str) -> AnyElement {
    div()
        .flex_1()
        .min_w_0()
        .truncate()
        .font_family(TERMINAL_FAMILY)
        .text_size(px(12.))
        .child(arg.lines().next().unwrap_or_default().to_owned())
        .into_any_element()
}

/// Board refs in `text` as markdown links (`[title](maomi-ref:plan/card)`), and code spans
/// naming a file as `maomi-file:` links; other code and fences stay as they are.
fn ref_links(text: &str, matcher: &RefMatcher) -> String {
    let mut out = String::with_capacity(text.len());
    let mut linked = false;
    // Odd chunks between backticks are code (a ``` fence splits the same way).
    for (i, chunk) in text.split('`').enumerate() {
        if i > 0 && !std::mem::take(&mut linked) {
            out.push('`');
        }
        if i % 2 == 1 {
            match file_ref(chunk) {
                Some((path, line)) => {
                    out.pop();
                    // Forward slashes: a backslash before punctuation is a markdown escape.
                    let mut url = format!("maomi-file:{}", path.replace('\\', "/"));
                    if let Some(line) = line {
                        url.push_str(&format!(":{line}"));
                    }
                    out.push_str(&format!("[`{chunk}`](<{url}>)"));
                    linked = true;
                }
                None => out.push_str(chunk),
            }
            continue;
        }
        for seg in matcher.split(chunk) {
            match seg {
                Segment::Text(t) => out.push_str(&t),
                Segment::Ref { text, target } => {
                    let (title, plan, card) = match target {
                        RefTarget::Card {
                            plan_id,
                            card_id,
                            title,
                            ..
                        } => (title, Some(plan_id), Some(card_id)),
                        RefTarget::Plan { plan_id, title, .. } => (title, Some(plan_id), None),
                        RefTarget::Decision { plan_id, title, .. } => (title, plan_id, None),
                    };
                    let shown = if text.eq_ignore_ascii_case(&title) {
                        title
                    } else {
                        format!("{text} · {title}")
                    };
                    let shown = shown.replace(['[', ']'], "");
                    match plan {
                        Some(plan) => {
                            let card = card.unwrap_or_else(|| "-".into());
                            out.push_str(&format!("[{shown}](maomi-ref:{plan}/{card})"));
                        }
                        None => out.push_str(&text),
                    }
                }
            }
        }
    }
    out
}

/// Longest side of an image in the stream.
const SHOT_W: f32 = 420.;
const SHOT_H: f32 = 320.;

/// An image at its own size scaled into [`SHOT_W`] x [`SHOT_H`]. The size is set up front:
/// the virtual list measures a row once, before the image has decoded.
fn shot(image: Arc<Image>, p: &Palette) -> AnyElement {
    let (w, h) = image_size(&image)
        .map(|(w, h)| {
            let scale = (SHOT_W / w as f32).min(SHOT_H / h as f32).min(1.);
            ((w as f32 * scale).max(16.), (h as f32 * scale).max(16.))
        })
        .unwrap_or((SHOT_W, SHOT_H * 0.8));
    div()
        .flex_none()
        .overflow_hidden()
        .rounded(px(8.))
        .border_1()
        .border_color(p.line_strong.to_hsla())
        .bg(p.bg.to_hsla())
        .child(
            img(image)
                .w(px(w))
                .h(px(h))
                .object_fit(gpui_kit::ObjectFit::Contain),
        )
        .into_any_element()
}

/// Pixel size from a PNG, GIF or JPEG header.
fn image_size(image: &Image) -> Option<(u32, u32)> {
    let b = image.bytes();
    let be = |i: usize| u32::from(u16::from_be_bytes([b[i], b[i + 1]]));
    match image.format() {
        gpui_kit::ImageFormat::Png if b.len() >= 24 => Some((
            u32::from_be_bytes([b[16], b[17], b[18], b[19]]),
            u32::from_be_bytes([b[20], b[21], b[22], b[23]]),
        )),
        gpui_kit::ImageFormat::Gif if b.len() >= 10 => Some((
            u32::from(u16::from_le_bytes([b[6], b[7]])),
            u32::from(u16::from_le_bytes([b[8], b[9]])),
        )),
        gpui_kit::ImageFormat::Jpeg => {
            let mut i = 2;
            while i + 9 < b.len() {
                if b[i] != 0xFF {
                    return None;
                }
                let marker = b[i + 1];
                // SOF0..SOF15 except DHT (C4), JPG (C8) and DAC (CC) carry the size.
                if (0xC0..=0xCF).contains(&marker) && ![0xC4, 0xC8, 0xCC].contains(&marker) {
                    return Some((be(i + 7), be(i + 5)));
                }
                i += 2 + be(i + 2) as usize;
            }
            None
        }
        _ => None,
    }
    .filter(|(w, h)| *w > 0 && *h > 0)
}

/// A code span that names a file (`src/main.rs:42`, `C:\x\shot.png`): its path and line.
fn file_ref(code: &str) -> Option<(String, Option<u32>)> {
    let code = code.trim();
    if code.is_empty()
        || code.contains(char::is_whitespace) && !code.contains(['\\', '/'])
        || code.contains('\n')
    {
        return None;
    }
    let (path, line) = match code.rsplit_once(':') {
        Some((p, l)) if !l.is_empty() && l.chars().all(|c| c.is_ascii_digit()) => {
            (p, l.parse().ok())
        }
        _ => (code, None),
    };
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let ext = name.rsplit_once('.').map(|(_, e)| e)?;
    let ok = !ext.is_empty()
        && ext.len() <= 8
        && ext.chars().all(|c| c.is_ascii_alphanumeric())
        && (path.contains(['/', '\\']) || line.is_some());
    ok.then(|| (path.to_owned(), line))
}

/// The cache key of an image file a reply names.
pub(super) fn file_image_key(path: &std::path::Path) -> String {
    format!("file:{}", path.display())
}

/// Whether `path` ends like a picture the chat can show (PNG, JPEG, GIF, WebP).
fn is_image_name(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    [".png", ".jpg", ".jpeg", ".gif", ".webp"]
        .iter()
        .any(|e| lower.ends_with(e))
}

/// `text` with the image paths Claude wrote as plain words (`renders/shot.png`) put in code
/// spans, so they link and preview like the ones written in backticks.
fn tick_image_paths(text: &str) -> Cow<'_, str> {
    let mut out = String::with_capacity(text.len() + 8);
    let mut changed = false;
    // Odd chunks between backticks are code already.
    for (i, chunk) in text.split('`').enumerate() {
        if i > 0 {
            out.push('`');
        }
        if i % 2 == 1 {
            out.push_str(chunk);
            continue;
        }
        let mut rest = chunk;
        while !rest.is_empty() {
            let word = rest
                .find(|c: char| !c.is_whitespace())
                .unwrap_or(rest.len());
            out.push_str(&rest[..word]);
            rest = &rest[word..];
            let (token, tail) = rest.split_at(rest.find(char::is_whitespace).unwrap_or(rest.len()));
            rest = tail;
            match bare_image_path(token) {
                Some((start, end)) => {
                    out.push_str(&token[..start]);
                    out.push('`');
                    out.push_str(&token[start..end]);
                    out.push('`');
                    out.push_str(&token[end..]);
                    changed = true;
                }
                None => out.push_str(token),
            }
        }
    }
    if changed {
        Cow::Owned(out)
    } else {
        Cow::Borrowed(text)
    }
}

/// Where the image path sits in a word, without the punctuation around it. Web addresses and
/// markdown links (`[shot](a/b.png)`) are left alone.
fn bare_image_path(token: &str) -> Option<(usize, usize)> {
    let core = token.trim_start_matches(['(', '[', '"', '\'', '<', '*']);
    let start = token.len() - core.len();
    let core = core.trim_end_matches([')', ']', '"', '\'', '>', '.', ',', ';', ':', '!', '?', '*']);
    let ok = is_image_name(core)
        && core.contains(['/', '\\'])
        && !core.contains("://")
        && !core.contains("](")
        && !core.contains('*')
        && file_ref(core).is_some();
    ok.then_some((start, start + core.len()))
}

/// Image files (PNG, JPEG, GIF, WebP) `text` names, in code spans or as plain words, resolved
/// against `cwd`.
pub(super) fn image_paths(text: &str, cwd: &std::path::Path) -> Vec<PathBuf> {
    let text = tick_image_paths(text);
    let mut out: Vec<PathBuf> = Vec::new();
    for (i, chunk) in text.split('`').enumerate() {
        if i % 2 == 0 {
            continue;
        }
        let Some((path, _)) = file_ref(chunk) else {
            continue;
        };
        if !is_image_name(&path) || path.split(['/', '\\']).any(|part| part == "..") {
            continue;
        }
        let full = cwd.join(&path);
        if crate::editor::is_network_path(&full) {
            continue;
        }
        if !out.contains(&full) {
            out.push(full);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_image_paths_get_code_spans() {
        assert_eq!(
            tick_image_paths("Rose closet (models/props/06c_rose.png) and **out/a.JPG**."),
            "Rose closet (`models/props/06c_rose.png`) and **`out/a.JPG`**."
        );
        assert_eq!(
            tick_image_paths(r"saved C:\shots\paw.webp, done"),
            r"saved `C:\shots\paw.webp`, done"
        );
    }

    #[test]
    fn other_text_keeps_its_shape() {
        for text in [
            "already `models/a.png` here",
            "see https://example.com/a.png",
            "a [shot](renders/a.png) and ![alt text](renders/b.png)",
            "```\nrenders/a.png\n```",
            "just shot.png and renders/*.png",
            "code in src/main.rs",
        ] {
            assert!(matches!(tick_image_paths(text), Cow::Borrowed(_)), "{text}");
        }
    }

    #[test]
    fn image_paths_cover_both_spellings() {
        let cwd = std::path::Path::new("/work");
        assert_eq!(
            image_paths(
                "one (renders/a.png), two `renders/b.gif`, again renders/a.png",
                cwd
            ),
            [cwd.join("renders/a.png"), cwd.join("renders/b.gif")]
        );
        assert!(image_paths("up ../secret/a.png", cwd).is_empty());
    }
}
