//! The chat's layout: header popups (chats menu, "Used" loadout), the strips under the
//! header (working-on card, subagents, shells), the stream, the dock and the composer.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use base64::Engine as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::message_scroller::MessageScroller;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, Context, FontWeight, Image, ImageFormat, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    px, relative,
};
use maomi_chat::board::{self, TaskState};
use maomi_chat::format;
use maomi_chat::loadout;
use maomi_chat::protocol::ResultImage;
use maomi_chat::state::Phase;
use maomi_chat::transcript::{BlockImage, Kind, ToolStatus};
use serde_json::json;

use super::stream::{Live, Stream};
use super::{ChatPanel, Menu};
use crate::shell::agent::now_ms;
use crate::{Palette, TERMINAL_FAMILY, Theme};

/// The chat column's widest; wider panes centre it.
const MAX_COL: f32 = 860.;

pub(super) fn sect_title(text: &str, p: &Palette) -> AnyElement {
    div()
        .px(px(8.))
        .pt(px(6.))
        .pb(px(2.))
        .text_size(px(10.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(p.muted.to_hsla())
        .child(text.to_uppercase())
        .into_any_element()
}

fn dot(color: gpui_kit::Hsla) -> AnyElement {
    div()
        .flex_none()
        .size(px(8.))
        .rounded_full()
        .bg(color)
        .into_any_element()
}

/// Largest image file a reply's path preview reads.
const MAX_PATH_IMAGE_BYTES: u64 = 20 * 1024 * 1024;

/// The bytes of an image file a reply named, only from the chat's folder, Claude's folders
/// (`~/.claude`, its temp folder) and Maomi's (`~/.maomi-workbench`).
fn readable_image(path: &Path, cwd: &Path) -> Option<Vec<u8>> {
    // Checked before any file call: canonicalize on a UNC path already contacts the server.
    if crate::editor::is_network_path(path) {
        return None;
    }
    let real = path.canonicalize().ok()?;
    let home = std::env::home_dir();
    let roots = [
        Some(cwd.to_owned()),
        home.as_ref().map(|h| h.join(".claude")),
        home.as_ref().map(|h| h.join(".maomi-workbench")),
        Some(std::env::temp_dir().join("claude")),
    ];
    let allowed = roots
        .into_iter()
        .flatten()
        .filter_map(|r| r.canonicalize().ok())
        .any(|root| real.starts_with(root));
    if !allowed {
        return None;
    }
    // Capped while reading too, in case the file grows after a size check.
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(
        &mut std::io::Read::take(std::fs::File::open(&real).ok()?, MAX_PATH_IMAGE_BYTES + 1),
        &mut bytes,
    )
    .ok()?;
    (bytes.len() as u64 <= MAX_PATH_IMAGE_BYTES).then_some(bytes)
}

fn decode_image(media_type: &str, data: &str) -> Option<Arc<Image>> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .ok()?;
    Some(Arc::new(Image::from_bytes(
        image_format(media_type)?,
        bytes,
    )))
}

fn image_format(media_type: &str) -> Option<ImageFormat> {
    Some(match media_type {
        "image/png" => ImageFormat::Png,
        "image/jpeg" | "image/jpg" => ImageFormat::Jpeg,
        "image/gif" => ImageFormat::Gif,
        "image/webp" => ImageFormat::Webp,
        _ => return None,
    })
}

impl ChatPanel {
    /// Image files Claude's replies name, read once from the allowed folders (see
    /// [`readable_image`]) and kept under [`super::stream::file_image_key`].
    fn sync_path_images(&mut self, cx: &mut Context<Self>) {
        let mut wanted: Vec<PathBuf> = Vec::new();
        for e in self.entries.iter() {
            let Kind::Assistant { text, .. } = &e.kind else {
                continue;
            };
            for path in super::stream::image_paths(text, &self.cwd) {
                let row = super::stream::file_image_key(&path);
                if !self.image_cache.contains_key(&row) && self.image_reads.insert(row) {
                    wanted.push(path);
                }
            }
        }
        if wanted.is_empty() {
            return;
        }
        let cwd = self.cwd.clone();
        cx.spawn(async move |this, cx| {
            let read = cx
                .background_executor()
                .spawn(async move {
                    wanted
                        .into_iter()
                        .filter_map(|path| {
                            let bytes = readable_image(&path, &cwd)?;
                            let ext = path.extension()?.to_string_lossy().to_ascii_lowercase();
                            let media = if ext == "jpg" {
                                "image/jpeg".to_owned()
                            } else {
                                format!("image/{ext}")
                            };
                            let format = image_format(&media)?;
                            Some((
                                super::stream::file_image_key(&path),
                                Arc::new(Image::from_bytes(format, bytes)),
                            ))
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            if read.is_empty() {
                return;
            }
            _ = this.update(cx, |chat, cx| {
                let cache = Rc::make_mut(&mut chat.image_cache);
                for (row, image) in read {
                    cache.insert(row, vec![image]);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Images decoded once per row: tool results by tool id (from this session's events, or
    /// read from the transcript) and the user's pasted images by prompt entry key.
    fn sync_images(&mut self, cx: &mut Context<Self>) {
        self.sync_path_images(cx);
        let live: Vec<(String, Vec<Arc<Image>>)> = self
            .session
            .images
            .iter()
            .filter(|(id, _)| !self.image_cache.contains_key(*id))
            .map(|(id, list)| {
                let decoded = list
                    .iter()
                    .filter_map(|i| match i {
                        ResultImage::Data(img) => decode_image(&img.media_type, &img.data),
                        ResultImage::Omitted { .. } => None,
                    })
                    .collect();
                (id.clone(), decoded)
            })
            .collect();
        if !live.is_empty() {
            Rc::make_mut(&mut self.image_cache).extend(live);
        }

        let Some(file) = self.transcript_file() else {
            return;
        };
        let mut wanted = Vec::new();
        for e in self.entries.iter() {
            let (row, r) = match &e.kind {
                Kind::Tool(t) => match &t.result {
                    Some(res) if !res.images.is_empty() => (t.id.clone(), res.r#ref.clone()),
                    _ => continue,
                },
                Kind::User {
                    images,
                    r#ref: Some(r),
                    ..
                } if !images.is_empty() => (e.meta.key.clone(), r.clone()),
                _ => continue,
            };
            if !self.image_cache.contains_key(&row) && self.image_reads.insert(row.clone()) {
                wanted.push((row, r));
            }
        }
        if wanted.is_empty() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let read = cx
                .background_executor()
                .spawn(async move {
                    wanted
                        .into_iter()
                        .filter_map(|(row, r)| {
                            let block = maomi_chat::transcript::read_block(&file, &r).ok()?;
                            let list: Vec<(String, String)> = block
                                .images
                                .into_iter()
                                .filter_map(|i| match i {
                                    BlockImage::Data { media_type, data } => {
                                        Some((media_type, data))
                                    }
                                    BlockImage::Omitted { .. } => None,
                                })
                                .collect();
                            Some((row, list))
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            _ = this.update(cx, |chat, cx| {
                let cache = Rc::make_mut(&mut chat.image_cache);
                for (row, list) in read {
                    let decoded: Vec<_> = list
                        .iter()
                        .filter_map(|(m, d)| decode_image(m, d))
                        .collect();
                    if !decoded.is_empty() {
                        cache.insert(row, decoded);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_chat(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = Theme::current(cx).palette();
        self.sync_images(cx);
        if let Some(blocked) = self.render_blocked(p, cx) {
            return div()
                .track_focus(&self.focus)
                .size_full()
                .flex()
                .flex_col()
                .bg(p.surface.to_hsla())
                .child(blocked)
                .child(self.render_composer(p, false, window, cx))
                .into_any_element();
        }

        let s = &self.session;
        let stream = Rc::new(Stream {
            entries: self.entries.clone(),
            items: self.items.clone(),
            open: Rc::new(self.open.clone()),
            blocks: self.blocks.clone(),
            subagents: self.subagents.clone(),
            images: self.image_cache.clone(),
            board: self.board.clone(),
            held: board::working_on(self.board.as_deref(), self.session.session_id.as_deref())
                .map(|w| (w.plan_id, w.card_id)),
            matcher: Default::default(),
            answered: super::board_ui::answered(),
            live: Live {
                phase: s.phase,
                streaming: s.streaming.as_ref().map(|r| r.text.clone()),
                activity: s.activity.clone(),
                done: s
                    .done_line()
                    .map(|l| (s.last_turn.as_ref().is_some_and(|t| t.ok), l)),
                message: s.message.clone(),
                running: s.running.iter().map(|(id, _)| id.clone()).collect(),
            },
            this: cx.entity().downgrade(),
            p,
            now: now_ms(),
            cwd: self.cwd.clone(),
        });
        let waiting = !s.prompts.is_empty();
        let list = MessageScroller::new("chat-stream", self.scroller.clone(), {
            let stream = stream.clone();
            move |ix, _, cx| stream.render(ix, cx)
        })
        .with_jump_button_label("Jump to latest");

        let dock = self
            .render_prompt(p, window, cx)
            .or_else(|| self.render_setup(p, cx))
            .or_else(|| {
                (self.session.phase == Phase::Error).then(|| self.stopped(p, cx).into_any_element())
            });

        div()
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.surface.to_hsla())
            .text_size(px(13.))
            .on_action(cx.listener(|c, link: &super::OpenChatLink, _, cx| c.open_link(link, cx)))
            // Esc closes the image preview.
            .on_key_down(cx.listener(|c, e: &gpui_kit::KeyDownEvent, _, cx| {
                if c.preview.is_some() && e.keystroke.key == "escape" {
                    c.close_preview(cx);
                    cx.stop_propagation();
                }
            }))
            .children(self.render_strips(p, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .justify_center()
                    // Waiting on the user: the stream dims so the prompt stands out.
                    .when(waiting, |d| d.opacity(0.5))
                    // Clicking the stream focuses the chat, so its links' actions reach it.
                    .on_mouse_down(
                        gpui_kit::MouseButton::Left,
                        cx.listener(|c, _, window, cx| window.focus(&c.focus, cx)),
                    )
                    .child(div().h_full().w_full().max_w(px(MAX_COL)).child(list)),
            )
            .when_some(dock, |d, dock| {
                d.child(
                    div()
                        .flex()
                        .justify_center()
                        .px(px(14.))
                        .pb(px(8.))
                        .child(div().w_full().max_w(px(MAX_COL)).child(dock)),
                )
            })
            .child(self.render_composer(p, true, window, cx))
            .when_some(self.menu, |d, menu| d.child(self.render_menu(menu, p, cx)))
            .children(self.preview.as_ref().map(|pv| {
                crate::image_preview::render(
                    pv,
                    |c: &mut Self| c.preview.as_mut(),
                    |c, cx| c.close_preview(cx),
                    window,
                    cx,
                )
            }))
            .into_any_element()
    }

    // ---- strips ---------------------------------------------------------------------------

    fn strip(
        &self,
        key: &'static str,
        title: String,
        counts: Vec<String>,
        body: Vec<AnyElement>,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = self.open.contains(key);
        div()
            .rounded(px(8.))
            .bg(p.surface_2.to_hsla())
            .child(
                div()
                    .id(key)
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(9.))
                    .py(px(5.))
                    .text_size(px(12.))
                    .cursor_pointer()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.fg_emph.to_hsla())
                            .child(title),
                    )
                    .children(counts.into_iter().map(|c| {
                        div()
                            .flex_none()
                            .text_size(px(11.5))
                            .text_color(p.muted.to_hsla())
                            .child(c)
                    }))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(p.muted.to_hsla())
                            .child(if open { "▴" } else { "▾" }),
                    )
                    .on_click(cx.listener(move |c, _, _, cx| {
                        if !c.open.remove(key) {
                            c.open.insert(key.to_owned());
                        }
                        cx.notify();
                    })),
            )
            .when(open, |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .px(px(9.))
                        .pb(px(9.))
                        .children(body),
                )
            })
            .into_any_element()
    }

    fn render_strips(&self, p: &Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let mut strips: Vec<AnyElement> = Vec::new();
        let now = now_ms();

        if let Some(w) =
            board::working_on(self.board.as_deref(), self.session.session_id.as_deref())
        {
            let tasks = div()
                .flex()
                .flex_col()
                .gap(px(3.))
                .text_size(px(12.))
                .children(w.tasks.iter().map(|(text, state)| {
                    let (mark, color, emph) = match state {
                        TaskState::Done => ("✓", p.ok, false),
                        TaskState::Current => ("●", p.now, true),
                        TaskState::Todo => ("○", p.muted, false),
                    };
                    div()
                        .flex()
                        .gap(px(7.))
                        .when(*state == TaskState::Done, |d| {
                            d.text_color(p.muted.to_hsla())
                        })
                        .when(emph, |d| {
                            d.font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.fg_emph.to_hsla())
                        })
                        .child(div().w(px(12.)).text_color(color.to_hsla()).child(mark))
                        .child(text.clone())
                }));
            let mut chips: Vec<String> = Vec::new();
            chips.extend(w.size.clone());
            chips.extend(w.agent.clone());
            chips.push(w.column.clone());
            let body = vec![
                div()
                    .text_size(px(11.5))
                    .text_color(p.muted.to_hsla())
                    .child(format!("{} · {}", w.plan_title, w.position))
                    .into_any_element(),
                tasks.into_any_element(),
                div()
                    .flex()
                    .gap(px(6.))
                    .text_size(px(11.))
                    .text_color(p.muted.to_hsla())
                    .children(chips.into_iter().map(|c| {
                        div()
                            .px(px(6.))
                            .py(px(1.))
                            .rounded(px(5.))
                            .bg(p.surface_3.to_hsla())
                            .child(c)
                    }))
                    .into_any_element(),
            ];
            let bar = div()
                .w(px(54.))
                .h(px(5.))
                .rounded_full()
                .bg(p.surface_3.to_hsla())
                .child(
                    div()
                        .h_full()
                        .rounded_full()
                        .w(relative(w.percent as f32 / 100.))
                        .bg(p.accent.to_hsla()),
                )
                .into_any_element();
            let strip = self.strip(
                "strip-work",
                w.title.clone(),
                vec![format!("{}/{}", w.done, w.total)],
                body,
                p,
                cx,
            );
            strips.push(
                div()
                    .relative()
                    .child(strip)
                    .child(div().absolute().top(px(10.)).right(px(30.)).child(bar))
                    .into_any_element(),
            );
        }

        let subs: Vec<(String, String, u64)> = self
            .entries
            .iter()
            .filter_map(|e| match &e.kind {
                Kind::Tool(t)
                    if t.status == ToolStatus::Pending && self.session.phase == Phase::Working =>
                {
                    t.subagent.as_ref().map(|s| {
                        (
                            s.agent_type.clone().unwrap_or_else(|| "general".into()),
                            t.description.clone().unwrap_or_default(),
                            e.meta.at,
                        )
                    })
                }
                _ => None,
            })
            .collect();
        if !subs.is_empty() {
            let rows = subs
                .iter()
                .map(|(kind, what, at)| {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .text_size(px(12.))
                        .child(dot(p.now.to_hsla()))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(format!("{kind} · {what}")),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(p.muted.to_hsla())
                                .child(format::elapsed(now.saturating_sub(*at))),
                        )
                        .into_any_element()
                })
                .collect();
            let n = subs.len();
            strips.push(self.strip(
                "strip-subs",
                format!("{n} subagent{} running", if n == 1 { "" } else { "s" }),
                Vec::new(),
                rows,
                p,
                cx,
            ));
        }

        let shells = &self.session.shells;
        let tasks = &self.session.tasks;
        if !shells.is_empty() || !tasks.is_empty() {
            let mut rows: Vec<AnyElement> = Vec::new();
            for sh in shells {
                let id = sh.tool_use_id.clone();
                rows.push(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_family(TERMINAL_FAMILY)
                                .text_size(px(11.5))
                                .child(sh.label.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(p.muted.to_hsla())
                                .child(format::elapsed(now.saturating_sub(sh.at))),
                        )
                        .child(
                            Button::new(SharedString::from(format!("bg:{id}")))
                                .xsmall()
                                .ghost()
                                .label("Background")
                                .tooltip("Move to the background (Ctrl+B)")
                                .on_click(cx.listener(move |c, _, _, cx| {
                                    c.chat_call("chatBackgroundTask", vec![json!(id)], cx)
                                })),
                        )
                        .into_any_element(),
                );
            }
            for t in tasks {
                let id = t.id.clone();
                rows.push(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_family(TERMINAL_FAMILY)
                                .text_size(px(11.5))
                                .child(t.description.clone()),
                        )
                        .child(
                            Button::new(SharedString::from(format!("stop:{id}")))
                                .xsmall()
                                .ghost()
                                .label("Stop")
                                .on_click(cx.listener(move |c, _, _, cx| {
                                    c.chat_call("chatStopTask", vec![json!(id)], cx)
                                })),
                        )
                        .into_any_element(),
                );
            }
            let plural =
                |n: usize, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
            let mut title = Vec::new();
            if !shells.is_empty() {
                title.push(plural(shells.len(), "shell"));
            }
            if !tasks.is_empty() {
                title.push(plural(tasks.len(), "background task"));
            }
            strips.push(self.strip("strip-shells", title.join(" · "), Vec::new(), rows, p, cx));
        }

        (!strips.is_empty()).then(|| {
            div()
                .flex()
                .justify_center()
                .px(px(10.))
                .pt(px(6.))
                .child(
                    div()
                        .w_full()
                        .max_w(px(MAX_COL))
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .children(strips),
                )
                .into_any_element()
        })
    }

    // ---- header popups --------------------------------------------------------------------

    fn render_menu(&self, menu: Menu, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let body = match menu {
            Menu::Chats => self.chats_menu(p, cx),
            Menu::Used => self.used_menu(p, cx),
        };
        div()
            .id("chat-menu")
            .absolute()
            .top(px(4.))
            .right(px(8.))
            .w(px(360.))
            .max_h(px(480.))
            .overflow_y_scroll()
            .p(px(4.))
            .rounded(px(8.))
            .bg(p.surface_2.to_hsla())
            .border_1()
            .border_color(p.line_strong.to_hsla())
            .shadow_lg()
            .occlude()
            .on_mouse_down_out(cx.listener(|c, _, _, cx| {
                c.menu = None;
                cx.notify();
            }))
            .child(body)
            .into_any_element()
    }

    fn menu_item(
        &self,
        id: SharedString,
        color: Option<gpui_kit::Hsla>,
        text: String,
        when: String,
        selected: bool,
        p: &Palette,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let hover = p.surface_3.to_hsla();
        div()
            .id(id)
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(8.))
            .py(px(6.))
            .rounded(px(6.))
            .text_size(px(12.5))
            .text_color(p.fg.to_hsla())
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .when(selected, |d| d.bg(p.accent_soft.to_hsla()))
            .children(color.map(dot))
            .child(div().flex_1().min_w_0().truncate().child(text))
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(p.muted.to_hsla())
                    .child(when),
            )
    }

    fn chats_menu(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let now = now_ms();
        let mine = self.session.session_id.clone();
        let mut col = div().flex().flex_col().child(
            self.menu_item("chat-new".into(), None, "＋ New chat".into(), String::new(), false, p)
                .font_weight(FontWeight::SEMIBOLD)
                .tooltip(|window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(
                        "Start a fresh chat in this tab and folder; the current one stays under Resume in this folder",
                    )
                    .build(window, cx)
                })
                .on_click(cx.listener(|c, _, _, cx| c.switch_session(None, cx))),
        );
        if let Some(title) = &self.title {
            col = col.child(sect_title("This tab", p)).child(self.menu_item(
                "chat-this".into(),
                Some(p.now.to_hsla()),
                title.clone(),
                "this tab".into(),
                true,
                p,
            ));
        }
        let resume: Vec<_> = self
            .recent
            .iter()
            .filter(|(id, _, _)| Some(id) != mine.as_ref())
            .collect();
        if !resume.is_empty() {
            col = col.child(sect_title("Resume in this folder", p));
            for (id, at, title) in resume {
                let sid = id.clone();
                let text = if title.is_empty() {
                    "(no prompt)".to_owned()
                } else {
                    title.clone()
                };
                col = col.child(
                    self.menu_item(
                        SharedString::from(format!("chat-r:{id}")),
                        Some(p.muted.to_hsla()),
                        text,
                        format::when_text(*at, now),
                        false,
                        p,
                    )
                    .on_click(
                        cx.listener(move |c, _, _, cx| c.switch_session(Some(sid.clone()), cx)),
                    ),
                );
            }
        }
        col.into_any_element()
    }

    fn used_menu(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let board = self.board.clone();
        let sections = loadout::sections(&self.loadout, self.mcp.as_deref(), |id| {
            board.as_ref().and_then(|b| b.title_of(id))
        });
        if sections.is_empty() {
            return div()
                .p(px(8.))
                .text_size(px(12.))
                .text_color(p.muted.to_hsla())
                .child("Nothing used yet.")
                .into_any_element();
        }
        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .children(sections.into_iter().map(|s| {
                let key = format!("used:{}", s.id);
                let open = self.open.contains(&key);
                let k = key.clone();
                let hover = p.surface_3.to_hsla();
                div()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id(SharedString::from(key))
                            .flex()
                            .gap(px(6.))
                            .px(px(6.))
                            .py(px(5.))
                            .rounded(px(6.))
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.fg_emph.to_hsla())
                            .cursor_pointer()
                            .hover(move |st| st.bg(hover))
                            .child(div().text_color(p.muted.to_hsla()).child(if open {
                                "▾"
                            } else {
                                "▸"
                            }))
                            .child(s.label)
                            .child(div().flex_1())
                            .child(
                                div()
                                    .font_weight(FontWeight::NORMAL)
                                    .text_color(p.muted.to_hsla())
                                    .child(s.summary),
                            )
                            .on_click(cx.listener(move |c, _, _, cx| {
                                if !c.open.remove(&k) {
                                    c.open.insert(k.clone());
                                }
                                cx.notify();
                            })),
                    )
                    .when(open, |d| {
                        d.child(div().flex().flex_col().ml(px(14.)).mb(px(4.)).children(
                            s.groups.into_iter().flat_map(|g| {
                                let label = g.label.map(|l| {
                                    div()
                                        .px(px(6.))
                                        .pt(px(3.))
                                        .text_size(px(10.5))
                                        .text_color(
                                            if g.flagged { p.warn } else { p.muted }.to_hsla(),
                                        )
                                        .child(l)
                                        .into_any_element()
                                });
                                label.into_iter().chain(g.rows.into_iter().map(|r| {
                                    let path = r.path.clone();
                                    let cwd = self.cwd.clone();
                                    div()
                                        .id(SharedString::from(format!(
                                            "used-row:{}:{}",
                                            s.id, r.name
                                        )))
                                        .flex()
                                        .justify_between()
                                        .gap(px(8.))
                                        .px(px(6.))
                                        .py(px(3.))
                                        .text_size(px(12.))
                                        .when(r.done, |d| d.text_color(p.muted.to_hsla()))
                                        .when(path.is_some(), |d| d.cursor_pointer())
                                        .child(div().flex_1().min_w_0().truncate().child(
                                            match &r.sub {
                                                Some(sub) => format!("{} {sub}", r.name),
                                                None => r.name.clone(),
                                            },
                                        ))
                                        .child(
                                            div()
                                                .text_size(px(11.))
                                                .text_color(p.muted.to_hsla())
                                                .child(r.meta.clone()),
                                        )
                                        .on_click(move |_, _, cx| {
                                            if let Some(path) = &path {
                                                crate::editor::open_file(&cwd.join(path), None, cx);
                                            }
                                        })
                                        .into_any_element()
                                }))
                            }),
                        ))
                    })
            }))
            .into_any_element()
    }
}
