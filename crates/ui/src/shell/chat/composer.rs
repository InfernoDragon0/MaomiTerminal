//! The composer under the stream (mockup `claude-tab`, AgentSummary ChatComposer): the message
//! box with pasted-text and image attachments and `@` file chips, `/` and `@` suggestions,
//! the model + effort picker, the permission mode menu, Reviews and "where we left off",
//! Stop and Send / Queue, the cache-change warning, the usage strip and the MCP panel.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine as _;
use gpui_kit::assets::IconName as AssetIcon;
use gpui_kit::component::Icon;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Textarea;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, ClipboardEntry, ClipboardItem, Context, FontWeight, Hsla, ImageFormat,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, Window, div, img, px, relative,
};
use maomi_chat::board;
use maomi_chat::format;
use maomi_chat::protocol::{Command, Config, EFFORTS, Image, Mode};
use maomi_chat::state::{CacheKey, Phase, cache_change_warning};
use maomi_chat::usage::{self, Level};
use serde_json::json;

use super::ChatPanel;
use super::menus::sect_title;
use crate::shell::agent::now_ms;
use crate::shell::board::aurora_ring;
use crate::{Palette, TERMINAL_FAMILY};

/// The chat column's widest; wider panes centre it.
const MAX_COL: f32 = 860.;
/// Images per message, and their longest side (larger ones are scaled down).
const MAX_IMAGES: usize = 8;
const MAX_IMAGE_SIDE: u32 = 1568;
/// Pasted text this long becomes a "Pasted text" chip instead of filling the box.
const PASTE_FOLD_CHARS: usize = 800;
const PASTE_FOLD_LINES: usize = 12;
/// Files listed for `@` (the walk stops there) and suggestions shown.
const MAX_FILES: usize = 20_000;
const MAX_SUGGESTIONS: usize = 8;
/// Folders `@` never lists.
const SKIP_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    ".build-tmp",
    "dist",
    "build",
    ".next",
    ".venv",
];

/// Commands the panel handles itself: (name, what it does).
const LOCAL_COMMANDS: &[(&str, &str)] = &[
    ("usage", "Show the usage bars"),
    ("model", "Pick the model and effort"),
    ("effort", "Pick the model and effort"),
    ("mcp", "MCP servers: status, reconnect, on / off"),
    ("clear", "Start a fresh chat in this tab"),
    ("new", "Start a fresh chat in this tab"),
];

pub(super) enum Attachment {
    Text {
        lines: usize,
        text: String,
    },
    Image {
        name: String,
        image: Image,
        preview: Arc<gpui_kit::Image>,
    },
    File(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Popup {
    Model,
    Mode,
    Reviews,
    Plans,
}

/// One suggestion row: what is inserted and its description.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Suggestion {
    /// `/name` or a file path.
    value: String,
    label: String,
    hint: String,
    file: bool,
}

#[derive(Default)]
pub(super) struct Compose {
    attachments: Vec<Attachment>,
    popup: Option<Popup>,
    selected: usize,
    /// Esc hides the suggestions until the text changes.
    dismissed: Option<String>,
    commands: Vec<Command>,
    files: Option<Arc<Vec<String>>>,
    listing: bool,
    usage_open: bool,
    mcp_open: bool,
    /// The model and effort the warm prompt cache was written with.
    cache_key: Option<CacheKey>,
}

impl Compose {
    /// The model and effort a resumed session's prompt cache was written with.
    pub(super) fn set_cache_key(&mut self, model: String, effort: Option<String>) {
        self.cache_key = Some(CacheKey { model, effort });
    }

    /// The chat moved to another folder: its `@` files and `/` commands are listed again.
    pub(super) fn folder_changed(&mut self) {
        self.files = None;
        self.commands.clear();
        self.popup = None;
    }
}

impl ChatPanel {
    /// Models, commands and the usage strip's values, asked once the chat has started.
    pub(super) fn load_lists(&mut self, cx: &mut Context<Self>) {
        self.chat_call("chatUsage", Vec::new(), cx);
        let (Some(sidecar), Some(id)) = (self.sidecar.clone(), self.session.chat_id.clone()) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let models = sidecar
                .call::<Vec<maomi_chat::protocol::ModelInfo>>("chatModels", json!([id]))
                .await;
            let commands = sidecar
                .call::<Vec<Command>>("chatCommands", json!([id]))
                .await;
            _ = this.update(cx, |chat, cx| {
                if let Ok(models) = models {
                    chat.session.models = Some(models);
                }
                if let Ok(commands) = commands {
                    chat.compose.commands = commands;
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// A turn ended: its model and effort wrote the prompt cache.
    pub(super) fn note_cache_key(&mut self) {
        self.compose.cache_key = Some(CacheKey {
            model: self.session.model.clone(),
            effort: self.session.effort.clone(),
        });
    }

    // ---- sending --------------------------------------------------------------------------

    /// Enter or Send: picks the highlighted suggestion when the list is open, runs a panel
    /// command, else sends (or queues while Claude works) the text with its attachments.
    pub(super) fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).value().to_string();
        let suggestions = self.suggestions(&text);
        if let Some(s) = suggestions.get(
            self.compose
                .selected
                .min(suggestions.len().saturating_sub(1)),
        ) {
            self.accept(s.clone(), window, cx);
            return;
        }
        let typed = text.trim().to_owned();
        if let Some(name) = typed.strip_prefix('/')
            && LOCAL_COMMANDS.iter().any(|(n, _)| *n == name)
        {
            self.composer
                .update(cx, |c, cx| c.set_value("", window, cx));
            self.run_local(name, cx);
            return;
        }
        if typed.is_empty() && self.compose.attachments.is_empty() {
            return;
        }
        let mut full = typed.clone();
        let mut images = Vec::new();
        let mut files = Vec::new();
        for a in std::mem::take(&mut self.compose.attachments) {
            match a {
                Attachment::Text { text, .. } => {
                    if !full.is_empty() {
                        full.push_str("\n\n");
                    }
                    full.push_str(&text);
                }
                Attachment::Image { image, .. } => images.push(image),
                Attachment::File(path) => files.push(format!("@{path}")),
            }
        }
        if !files.is_empty() {
            if !full.is_empty() {
                full.push_str("\n\n");
            }
            full.push_str(&files.join(" "));
        }
        self.composer
            .update(cx, |c, cx| c.set_value("", window, cx));
        self.compose.popup = None;
        self.send_text(typed, full, images, None, cx);
        // Paired phones reload the transcript to show the desktop's message.
        crate::shell::remote::desktop_sent(cx.entity_id(), cx);
    }

    fn run_local(&mut self, name: &str, cx: &mut Context<Self>) {
        match name {
            "usage" => self.compose.usage_open = !self.compose.usage_open,
            "model" | "effort" => self.compose.popup = Some(Popup::Model),
            "mcp" => {
                self.compose.mcp_open = true;
                self.refresh_mcp(cx);
            }
            "clear" | "new" => self.switch_session(None, cx),
            _ => {}
        }
        cx.notify();
    }

    /// Picks the model and/or effort for this chat; new chats start with the last pick.
    fn set_model(&mut self, model: Option<String>, effort: Option<String>, cx: &mut Context<Self>) {
        self.pick_model(model, effort, true, cx);
    }

    /// Picks the permission mode for this chat; new chats start in the last pick.
    fn set_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        self.pick_mode(mode, true, cx);
    }

    /// Model and/or effort for this chat; `save` also makes them the default of new chats. A paired
    /// phone never saves, so it cannot change the desktop's defaults.
    pub(super) fn pick_model(
        &mut self,
        model: Option<String>,
        effort: Option<String>,
        save: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(m) = &model {
            self.session.model.clone_from(m);
        }
        if effort.is_some() {
            self.session.effort.clone_from(&effort);
        }
        if save {
            let (m, e) = (model.clone(), effort.clone());
            crate::settings::update_config(cx, |c| {
                if m.is_some() {
                    c.claude.model = m;
                }
                if e.is_some() {
                    c.claude.effort = e;
                }
            });
        }
        self.configure(
            Config {
                model,
                effort,
                mode: None,
            },
            cx,
        );
        cx.notify();
    }

    /// The permission mode of this chat; `save` also makes it the mode new chats start in. A paired
    /// phone never saves: a phone pick of `auto` must not become the desktop's default.
    pub(super) fn pick_mode(&mut self, mode: Mode, save: bool, cx: &mut Context<Self>) {
        self.session.mode = mode;
        if save {
            crate::settings::update_config(cx, |c| c.claude.mode = mode.wire().to_owned());
            self.compose.popup = None;
        }
        self.configure(
            Config {
                model: None,
                effort: None,
                mode: Some(mode),
            },
            cx,
        );
        cx.notify();
    }

    // ---- paste and attachments ------------------------------------------------------------

    /// Long text and images become chips; anything else pastes as usual.
    fn on_paste(&mut self, item: &ClipboardItem, cx: &mut Context<Self>) -> bool {
        let mut handled = false;
        for entry in item.entries() {
            match entry {
                ClipboardEntry::Image(image) => {
                    if self.images() >= MAX_IMAGES {
                        self.session.message =
                            format!("A message takes up to {MAX_IMAGES} images.");
                        handled = true;
                        continue;
                    }
                    if let Some(a) = image_attachment(image.format, image.bytes.clone()) {
                        self.compose.attachments.push(a);
                    }
                    handled = true;
                }
                ClipboardEntry::String(s) => {
                    let text = s.text();
                    let lines = text.lines().count();
                    if text.len() >= PASTE_FOLD_CHARS || lines >= PASTE_FOLD_LINES {
                        self.compose.attachments.push(Attachment::Text {
                            lines,
                            text: text.clone(),
                        });
                        handled = true;
                    }
                }
                ClipboardEntry::ExternalPaths(paths) => {
                    for path in paths.paths() {
                        let rel = path.strip_prefix(&self.cwd).unwrap_or(path);
                        self.compose.attachments.push(Attachment::File(
                            rel.display().to_string().replace('\\', "/"),
                        ));
                    }
                    handled = true;
                }
            }
        }
        if handled {
            cx.notify();
        }
        handled
    }

    fn images(&self) -> usize {
        self.compose
            .attachments
            .iter()
            .filter(|a| matches!(a, Attachment::Image { .. }))
            .count()
    }

    // ---- suggestions ----------------------------------------------------------------------

    /// `/` at the start lists commands; `@word` at the end lists project files.
    fn suggestions(&self, text: &str) -> Vec<Suggestion> {
        if self.compose.dismissed.as_deref() == Some(text) {
            return Vec::new();
        }
        if let Some(q) = text
            .strip_prefix('/')
            .filter(|q| !q.contains(char::is_whitespace))
        {
            let q = q.to_ascii_lowercase();
            let mut out: Vec<Suggestion> = LOCAL_COMMANDS
                .iter()
                .map(|(n, d)| (n.to_string(), d.to_string()))
                .chain(self.compose.commands.iter().map(|c| {
                    (
                        c.name.trim_start_matches('/').to_owned(),
                        c.description.clone(),
                    )
                }))
                .filter(|(n, _)| n.to_ascii_lowercase().contains(&q))
                .map(|(n, d)| Suggestion {
                    value: format!("/{n}"),
                    label: format!("/{n}"),
                    hint: d,
                    file: false,
                })
                .collect();
            out.dedup_by(|a, b| a.value == b.value);
            out.sort_by_key(|s| !s.value[1..].to_ascii_lowercase().starts_with(&q));
            out.truncate(MAX_SUGGESTIONS);
            // An exact command needs no list: Enter runs it.
            if out.len() == 1 && out[0].value == text.trim() {
                return Vec::new();
            }
            return out;
        }
        let Some(q) = mention_query(text) else {
            return Vec::new();
        };
        let Some(files) = &self.compose.files else {
            return Vec::new();
        };
        let q = q.to_ascii_lowercase();
        let mut hits: Vec<(u8, &String)> = files
            .iter()
            .filter_map(|f| {
                let lower = f.to_ascii_lowercase();
                let base = lower.rsplit('/').next().unwrap_or(&lower);
                if base.starts_with(&q) {
                    Some((0, f))
                } else if lower.contains(&q) {
                    Some((1, f))
                } else {
                    None
                }
            })
            .take(2_000)
            .collect();
        hits.sort_by_key(|(rank, f)| (*rank, f.len()));
        hits.into_iter()
            .take(MAX_SUGGESTIONS)
            .map(|(_, f)| Suggestion {
                value: f.clone(),
                label: f.rsplit('/').next().unwrap_or(f).to_owned(),
                hint: f.clone(),
                file: true,
            })
            .collect()
    }

    fn accept(&mut self, s: Suggestion, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).value().to_string();
        let next = if s.file {
            self.compose.attachments.push(Attachment::File(s.value));
            let cut = text.rfind('@').unwrap_or(text.len());
            text[..cut].to_owned()
        } else {
            format!("{} ", s.value)
        };
        self.compose.selected = 0;
        self.composer
            .update(cx, |c, cx| c.set_value(next, window, cx));
        cx.notify();
    }

    fn ensure_files(&mut self, cx: &mut Context<Self>) {
        if self.compose.files.is_some() || self.compose.listing {
            return;
        }
        self.compose.listing = true;
        let root = self.cwd.clone();
        cx.spawn(async move |this, cx| {
            let walked = root.clone();
            let files = cx
                .background_executor()
                .spawn(async move { list_files(&walked) })
                .await;
            _ = this.update(cx, |chat, cx| {
                chat.compose.listing = false;
                // A listing of the folder the chat has left is dropped.
                if chat.cwd == root {
                    chat.compose.files = Some(Arc::new(files));
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The project files `@` lists, walked off the UI thread on first use and kept.
    pub(super) fn project_files(&mut self, cx: &mut Context<Self>) -> Task<Arc<Vec<String>>> {
        if let Some(files) = &self.compose.files {
            return Task::ready(files.clone());
        }
        let root = self.cwd.clone();
        cx.spawn(async move |this, cx| {
            let files = cx
                .background_executor()
                .spawn(async move { list_files(&root) })
                .await;
            let files = Arc::new(files);
            _ = this.update(cx, |chat, _| {
                if chat.compose.files.is_none() {
                    chat.compose.files = Some(files.clone());
                }
            });
            files
        })
    }

    /// Arrow keys, Tab and Esc drive the suggestion list while it shows.
    fn on_composer_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = self.composer.read(cx).value().to_string();
        let list = self.suggestions(&text);
        if list.is_empty() {
            return;
        }
        match event.keystroke.key.as_str() {
            "down" => self.compose.selected = (self.compose.selected + 1) % list.len(),
            "up" => self.compose.selected = (self.compose.selected + list.len() - 1) % list.len(),
            "tab" => {
                let s = list[self.compose.selected.min(list.len() - 1)].clone();
                self.accept(s, window, cx);
            }
            "escape" => self.compose.dismissed = Some(text),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    // ---- render ---------------------------------------------------------------------------

    pub(super) fn render_composer(
        &mut self,
        p: &Palette,
        enabled: bool,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let text = self.composer.read(cx).value().to_string();
        if mention_query(&text).is_some() {
            self.ensure_files(cx);
        }
        let suggestions = if enabled {
            self.suggestions(&text)
        } else {
            Vec::new()
        };
        if self.compose.selected >= suggestions.len() {
            self.compose.selected = 0;
        }
        let working = self.session.phase == Phase::Working;
        let this = cx.entity().downgrade();
        let warning = self.cache_warning();

        let col = div()
            .relative()
            .w_full()
            .max_w(px(MAX_COL))
            .flex()
            .flex_col()
            .gap(px(6.))
            .when_some(warning, |d, (text, back_model, back_effort)| {
                d.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(10.))
                        .p(px(8.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(p.warn.to_hsla())
                        .bg(p.surface_2.to_hsla())
                        .text_size(px(12.))
                        .child(div().flex_1().min_w_0().child(text))
                        .child(
                            Button::new("cache-back")
                                .small()
                                .outline()
                                .label("Switch back")
                                .on_click(cx.listener(move |c, _, _, cx| {
                                    c.set_model(back_model.clone(), back_effort.clone(), cx)
                                })),
                        ),
                )
            })
            .when(!self.compose.attachments.is_empty(), |d| {
                d.child(self.render_attachments(p, cx))
            })
            .child(
                div()
                    .on_key_down(cx.listener(|c, e: &KeyDownEvent, window, cx| {
                        c.on_composer_key(e, window, cx)
                    }))
                    .child(Textarea::new(&self.composer).disabled(!enabled).on_paste(
                        move |item, _, cx| {
                            this.update(cx, |c, cx| c.on_paste(item, cx))
                                .unwrap_or(false)
                        },
                    )),
            )
            .child(self.render_controls(p, enabled, working, cx))
            .when(!suggestions.is_empty(), |d| {
                d.child(self.render_suggestions(&suggestions, p, cx))
            })
            .when_some(self.compose.popup, |d, popup| {
                d.child(self.render_popup(popup, p, cx))
            });

        div()
            .flex()
            .flex_col()
            .when(self.compose.mcp_open, |d| d.child(self.render_mcp(p, cx)))
            .child(
                div()
                    .flex()
                    .justify_center()
                    .px(px(14.))
                    .pb(px(6.))
                    .pt(px(4.))
                    .when(!enabled, |d| d.opacity(0.45))
                    .child(col),
            )
            .when(enabled, |d| d.children(self.render_usage(p, cx)))
            .into_any_element()
    }

    fn cache_warning(&self) -> Option<(String, Option<String>, Option<String>)> {
        let s = &self.session;
        let warm = usage::cache_timer(
            s.last_turn.as_ref().map(|t| t.at),
            s.cache_ttl_ms,
            false,
            now_ms(),
        )
        .is_some_and(|t| !t.expired);
        let current = CacheKey {
            model: s.model.clone(),
            effort: s.effort.clone(),
        };
        let tokens = s.context.as_ref().map_or(0, |c| c.tokens);
        cache_change_warning(
            self.compose.cache_key.as_ref(),
            &current,
            s.models.as_deref(),
            tokens,
            warm,
        )
        .map(|w| (w.text, w.back_model, w.back_effort))
    }

    fn render_attachments(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_wrap()
            .gap(px(6.))
            .children(self.compose.attachments.iter().enumerate().map(|(i, a)| {
                let (icon, label, preview) = match a {
                    Attachment::Text { lines, .. } => {
                        ("≡", format!("Pasted text · {lines} lines"), None)
                    }
                    Attachment::Image { name, preview, .. } => {
                        ("", name.clone(), Some(preview.clone()))
                    }
                    Attachment::File(path) => (
                        "⌖",
                        format!("@{}", path.rsplit('/').next().unwrap_or(path)),
                        None,
                    ),
                };
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .px(px(7.))
                    .py(px(3.))
                    .rounded(px(6.))
                    .bg(p.surface_2.to_hsla())
                    .border_1()
                    .border_color(p.line.to_hsla())
                    .text_size(px(11.5))
                    .when(!icon.is_empty(), |d| {
                        d.child(div().text_color(p.muted.to_hsla()).child(icon))
                    })
                    .when_some(preview, |d, image| {
                        d.child(img(image).size(px(18.)).rounded(px(3.)))
                    })
                    .child(label)
                    .child(
                        div()
                            .id(SharedString::from(format!("att-x-{i}")))
                            .cursor_pointer()
                            .text_color(p.muted.to_hsla())
                            .child("✕")
                            .on_click(cx.listener(move |c, _, _, cx| {
                                if i < c.compose.attachments.len() {
                                    c.compose.attachments.remove(i);
                                }
                                cx.notify();
                            })),
                    )
            }))
            .into_any_element()
    }

    fn pick_button(&self, id: &'static str, p: &Palette) -> gpui_kit::Stateful<gpui_kit::Div> {
        let hover = p.surface_3.to_hsla();
        div()
            .id(id)
            .flex()
            .items_center()
            .gap(px(4.))
            .px(px(8.))
            .py(px(3.))
            .rounded(px(6.))
            .text_size(px(12.))
            .text_color(p.fg.to_hsla())
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
    }

    fn toggle_popup(&mut self, popup: Popup, cx: &mut Context<Self>) {
        self.compose.popup = (self.compose.popup != Some(popup)).then_some(popup);
        cx.notify();
    }

    fn render_controls(
        &self,
        p: &Palette,
        enabled: bool,
        working: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let s = &self.session;
        let model_name = s
            .current_model()
            .map(|m| m.display_name.clone())
            .unwrap_or_else(|| {
                if s.model.is_empty() {
                    "Default model".into()
                } else {
                    format::model_name(&s.model)
                }
            });
        let reviews = board::session_reviews(self.board.as_deref(), s.session_id.as_deref()).len();
        let plans = board::open_plans(self.board.as_deref()).len();
        let mode = s.mode;
        div()
            .flex()
            .items_center()
            .gap(px(4.))
            .child(
                self.pick_button("pick-model", p)
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(super::stream::model_color(&s.model, p))
                            .child(model_name),
                    )
                    .when_some(s.effort.clone(), |d, e| d.child(format!("· {e}")))
                    .child(div().text_color(p.muted.to_hsla()).child("▾"))
                    .on_click(cx.listener(|c, _, _, cx| c.toggle_popup(Popup::Model, cx))),
            )
            .child(
                self.pick_button("pick-mode", p)
                    .text_color(mode_color(mode, p))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(mode.label()))
                    .child(div().text_color(p.muted.to_hsla()).child("▾"))
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(format!(
                            "Permission mode: {}",
                            mode.description()
                        ))
                        .build(window, cx)
                    })
                    .on_click(cx.listener(|c, _, _, cx| c.toggle_popup(Popup::Mode, cx))),
            )
            .when(reviews > 0, |d| {
                d.child(
                    self.pick_button("pick-reviews", p)
                        .child("Reviews")
                        .child(
                            div()
                                .px(px(5.))
                                .rounded_full()
                                .bg(p.warn.to_hsla())
                                .text_color(p.on_warn.to_hsla())
                                .text_size(px(10.5))
                                .child(reviews.to_string()),
                        )
                        .on_click(cx.listener(|c, _, _, cx| c.toggle_popup(Popup::Reviews, cx))),
                )
            })
            .child(div().flex_1())
            .when(plans > 0, |d| {
                // Same rainbow flag as the Workbench dock's plan rows.
                let open = self.compose.popup == Some(Popup::Plans);
                let (hover, emph) = (p.surface_3.to_hsla(), p.fg_emph.to_hsla());
                let face = div()
                    .id("pick-plans")
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(22.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .bg(if open { p.surface_3 } else { p.surface_2 }.to_hsla())
                    .text_color(if open { emph } else { p.muted.to_hsla() })
                    .hover(move |s| s.bg(hover).text_color(emph))
                    .child(Icon::new(AssetIcon::Flag).size(px(12.)))
                    .tooltip(|window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(
                            "Where we left off: continue a plan",
                        )
                        .build(window, cx)
                    })
                    .on_click(cx.listener(|c, _, _, cx| c.toggle_popup(Popup::Plans, cx)));
                d.child(aurora_ring(face, 6., p))
            })
            .when(working, |d| {
                d.child(
                    Button::new("chat-stop")
                        .small()
                        .danger()
                        .label("Stop")
                        .on_click(cx.listener(|c, _, _, cx| c.interrupt(cx))),
                )
            })
            .child(
                Button::new("chat-send")
                    .small()
                    .primary()
                    .label(if working { "Queue" } else { "Send" })
                    .tooltip(if working {
                        "Queue: sends when Claude finishes this turn (Enter)"
                    } else {
                        "Send (Enter)"
                    })
                    .disabled(!enabled)
                    .on_click(cx.listener(|c, _, window, cx| c.submit(window, cx))),
            )
            .into_any_element()
    }

    /// A popup over the composer, anchored above it.
    fn popup_box(
        &self,
        id: &'static str,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        div()
            .id(id)
            .absolute()
            .bottom(px(70.))
            .left_0()
            .w(px(380.))
            .max_h(px(420.))
            .overflow_y_scroll()
            .p(px(4.))
            .rounded(px(8.))
            .bg(p.surface_2.to_hsla())
            .border_1()
            .border_color(p.line_strong.to_hsla())
            .shadow_lg()
            .occlude()
            .on_mouse_down_out(cx.listener(|c, _, _, cx| {
                c.compose.popup = None;
                cx.notify();
            }))
    }

    fn row(id: SharedString, selected: bool, p: &Palette) -> gpui_kit::Stateful<gpui_kit::Div> {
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
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .when(selected, |d| d.bg(p.accent_soft.to_hsla()))
    }

    fn render_popup(&self, popup: Popup, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let s = &self.session;
        match popup {
            Popup::Model => {
                let models = s.models.clone().unwrap_or_default();
                let current = s.current_model().map(|m| m.value.clone());
                let efforts: Vec<String> = s
                    .current_model()
                    .map(|m| m.efforts.clone())
                    .filter(|e| !e.is_empty())
                    .unwrap_or_else(|| EFFORTS.iter().map(|e| e.to_string()).collect());
                // The model list scrolls on its own so the effort row below always shows.
                let mut list = div().id("model-list").max_h(px(300.)).overflow_y_scroll();
                if models.is_empty() {
                    list = list.child(
                        div()
                            .px(px(8.))
                            .py(px(6.))
                            .text_size(px(12.))
                            .text_color(p.muted.to_hsla())
                            .child("The model list arrives once the chat has started."),
                    );
                }
                for m in models {
                    let value = m.value.clone();
                    list = list.child(
                        Self::row(
                            SharedString::from(format!("model:{}", m.value)),
                            current.as_deref() == Some(&m.value),
                            p,
                        )
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(super::stream::model_color(
                                    m.resolved_model.as_deref().unwrap_or(&m.value),
                                    p,
                                ))
                                .child(m.display_name.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(11.5))
                                .text_color(p.muted.to_hsla())
                                .child(m.description.clone()),
                        )
                        .on_click(cx.listener(move |c, _, _, cx| {
                            c.set_model(Some(value.clone()), None, cx)
                        })),
                    );
                }
                let effort = div()
                    .flex_none()
                    .border_t_1()
                    .border_color(p.line.to_hsla())
                    .child(sect_title("Effort", p))
                    .child(div().flex().gap(px(4.)).px(px(8.)).pb(px(6.)).children(
                        efforts.into_iter().map(|e| {
                            let on = s.effort.as_deref() == Some(e.as_str());
                            let effort = e.clone();
                            let b = Button::new(SharedString::from(format!("effort:{e}")))
                                .xsmall()
                                .label(e);
                            let b = if on { b.primary() } else { b.ghost() };
                            b.on_click(cx.listener(move |c, _, _, cx| {
                                c.set_model(None, Some(effort.clone()), cx)
                            }))
                        }),
                    ));
                self.popup_box("pop-model", p, cx)
                    .flex()
                    .flex_col()
                    .child(sect_title("Model", p))
                    .child(list)
                    .child(effort)
                    .into_any_element()
            }
            Popup::Mode => {
                let mut list = self
                    .popup_box("pop-mode", p, cx)
                    .child(sect_title("Permission mode", p));
                for mode in Mode::ALL {
                    list = list.child(
                        Self::row(
                            SharedString::from(format!("mode:{}", mode.wire())),
                            s.mode == mode,
                            p,
                        )
                        .child(
                            div()
                                .flex_none()
                                .w(px(70.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(mode_color(mode, p))
                                .child(mode.label()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(11.5))
                                .text_color(p.muted.to_hsla())
                                .child(mode.description()),
                        )
                        .on_click(cx.listener(move |c, _, _, cx| c.set_mode(mode, cx))),
                    );
                }
                list.into_any_element()
            }
            Popup::Reviews => {
                let reviews =
                    board::session_reviews(self.board.as_deref(), s.session_id.as_deref());
                let project = self
                    .board
                    .as_ref()
                    .map(|b| b.project_key.clone())
                    .unwrap_or_default();
                let mut list = self
                    .popup_box("pop-reviews", p, cx)
                    .child(sect_title("Waiting for your review", p));
                for r in reviews {
                    let link = match &r.target {
                        board::ReviewTarget::Card { plan_id, card_id } => {
                            format!("maomi://plans?project={project}&plan={plan_id}&card={card_id}")
                        }
                        board::ReviewTarget::Mockup { id } => {
                            format!("maomi://mockups?project={project}&id={id}")
                        }
                    };
                    list = list.child(
                        Self::row(SharedString::from(format!("rev:{}", r.key)), false, p)
                            .child(
                                div()
                                    .flex_none()
                                    .max_w(px(180.))
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(r.title),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(p.muted.to_hsla())
                                    .child(r.sub),
                            )
                            .on_click(cx.listener(move |c, _, _, cx| {
                                c.compose.popup = None;
                                cx.emit(super::ChatPanelEvent::OpenLink(link.clone()));
                            })),
                    );
                }
                list.into_any_element()
            }
            Popup::Plans => {
                let mut list = self
                    .popup_box("pop-plans", p, cx)
                    .child(sect_title("Where we left off", p));
                for board::OpenPlan {
                    id, title, percent, ..
                } in board::open_plans(self.board.as_deref())
                {
                    let prompt = format!(
                        "Continue plan \"{title}\" ({id}) on the Maomi board: open_plan {{plan: \"{id}\"}}, then frontier {{plan}} with your own agent limits, then claim {{start: true}} the card it ranks first."
                    );
                    list = list.child(
                        Self::row(SharedString::from(format!("plan:{id}")), false, p)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(p.muted.to_hsla())
                                    .child(format!("{percent}%")),
                            )
                            .on_click(cx.listener(move |c, _, _, cx| {
                                c.compose.popup = None;
                                c.inserts.push_str(&prompt);
                                cx.notify();
                            })),
                    );
                }
                list.into_any_element()
            }
        }
    }

    fn render_suggestions(
        &self,
        list: &[Suggestion],
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.compose.selected;
        let mut col = div()
            .id("suggestions")
            .absolute()
            .bottom(px(70.))
            .left_0()
            .w(px(420.))
            .p(px(4.))
            .rounded(px(8.))
            .bg(p.surface_2.to_hsla())
            .border_1()
            .border_color(p.line_strong.to_hsla())
            .shadow_lg()
            .occlude();
        for (i, s) in list.iter().enumerate() {
            let pick = s.clone();
            col = col.child(
                Self::row(SharedString::from(format!("sg:{i}")), i == selected, p)
                    .child(
                        div()
                            .flex_none()
                            .font_weight(FontWeight::SEMIBOLD)
                            .when(!s.file, |d| d.font_family(TERMINAL_FAMILY))
                            .child(s.label.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(p.muted.to_hsla())
                            .child(s.hint.clone()),
                    )
                    .on_click(
                        cx.listener(move |c, _, window, cx| c.accept(pick.clone(), window, cx)),
                    ),
            );
        }
        col.into_any_element()
    }

    // ---- usage strip ----------------------------------------------------------------------

    fn render_usage(&self, p: &Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let s = &self.session;
        let now = now_ms();
        let rows = usage::usage_rows(&s.windows, now);
        let ctx = usage::context_row(s.context.as_ref());
        let cache = usage::cache_timer(
            s.last_turn.as_ref().map(|t| t.at),
            s.cache_ttl_ms,
            s.phase == Phase::Working,
            now,
        );
        let totals = usage::session_totals(&s.model_usage, s.cost_usd);
        // Always shown, like the mockup; the sidecar reports usage when a turn ends, so values
        // read "–" until the first one has.
        let open = self.compose.usage_open;
        let bar = |percent: f64, level: Level, w: f32| {
            div()
                .w(px(w))
                .h(px(5.))
                .rounded_full()
                .bg(p.surface_3.to_hsla())
                .child(
                    div()
                        .h_full()
                        .rounded_full()
                        .w(relative((percent / 100.).clamp(0., 1.) as f32))
                        .bg(level_color(level, p)),
                )
        };
        let mut line = div()
            .id("usage-line")
            .flex()
            .items_center()
            .gap(px(12.))
            .px(px(14.))
            .py(px(4.))
            .text_size(px(11.5))
            .text_color(p.muted.to_hsla())
            .cursor_pointer()
            .on_click(cx.listener(|c, _, _, cx| {
                c.compose.usage_open = !c.compose.usage_open;
                cx.notify();
            }));
        let placeholder = |short: &str| {
            div()
                .flex()
                .gap(px(4.))
                .child(short.to_owned())
                .child(div().font_weight(FontWeight::SEMIBOLD).child("–"))
        };
        if rows.is_empty() {
            line = line.child(placeholder("5h")).child(placeholder("7d"));
        }
        for r in rows.iter().filter(|r| r.folded) {
            line = line.child(
                div().flex().gap(px(4.)).child(r.short.clone()).child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(level_color(r.level, p))
                        .child(r.percent.map_or("–".into(), usage::percent_text)),
                ),
            );
        }
        if let Some(c) = &ctx {
            line = line.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .child("ctx")
                    .child(bar(c.percent, c.level, 54.))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(level_color(c.level, p))
                            .child(usage::percent_text(c.percent)),
                    ),
            );
        } else {
            line = line.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .child("ctx")
                    .child(bar(0., Level::Ok, 54.))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("–")),
            );
        }
        line = line.child(div().flex_1());
        if let Some(t) = &cache {
            line = line.child(
                div().flex().gap(px(4.)).child("◷").child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(level_color(t.level, p))
                        .child(t.label.clone()),
                ),
            );
        }
        line = line.child(if open { "▴" } else { "▾" });

        let body = open.then(|| {
            let bar_row = |label: String, bar_el: gpui_kit::Div, right: String| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .text_size(px(11.5))
                    .child(div().w(px(110.)).child(label))
                    .child(div().flex_1().child(bar_el))
                    .child(div().w(px(110.)).text_color(p.muted.to_hsla()).child(right))
            };
            let mut col = div().flex().flex_col().gap(px(5.)).px(px(14.)).pb(px(8.));
            for r in &rows {
                col = col.child(bar_row(
                    r.label.clone(),
                    bar(r.percent.unwrap_or(0.), r.level, 200.).w_full(),
                    r.resets.clone(),
                ));
            }
            if let Some(c) = &ctx {
                col = col.child(bar_row(
                    "Context".into(),
                    bar(c.percent, c.level, 200.).w_full(),
                    c.text.clone(),
                ));
            }
            if let Some(t) = &cache {
                col = col.child(bar_row(
                    "Prompt cache".into(),
                    bar(f64::from(t.fraction) * 100., t.level, 200.).w_full(),
                    t.detail.clone(),
                ));
            }
            if let Some(t) = &totals {
                let mut foot = vec![format!("This chat {} tokens", format::tokens(t.tokens))];
                if let Some(c) = t.cache_percent {
                    foot.push(format!("cache {c}%"));
                }
                foot.push(format!("est. {}", format::usd(t.cost_usd)));
                col = col.child(
                    div()
                        .flex()
                        .gap(px(14.))
                        .text_size(px(11.))
                        .text_color(p.muted.to_hsla())
                        .children(foot),
                );
            }
            col
        });
        Some(
            div()
                .flex()
                .justify_center()
                .border_t_1()
                .border_color(p.line.to_hsla())
                .child(
                    div()
                        .w_full()
                        .max_w(px(MAX_COL + 28.))
                        .flex()
                        .flex_col()
                        .child(line)
                        .children(body),
                )
                .into_any_element(),
        )
    }

    // ---- MCP panel ------------------------------------------------------------------------

    fn render_mcp(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let mut col = div()
            .w_full()
            .max_w(px(MAX_COL))
            .flex()
            .flex_col()
            .gap(px(4.))
            .p(px(10.))
            .rounded(px(8.))
            .bg(p.surface_2.to_hsla())
            .border_1()
            .border_color(p.line.to_hsla())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex_1()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.fg_emph.to_hsla())
                            .child("MCP servers"),
                    )
                    .child(
                        Button::new("mcp-refresh")
                            .xsmall()
                            .ghost()
                            .label("Refresh")
                            .on_click(cx.listener(|c, _, _, cx| c.refresh_mcp(cx))),
                    )
                    .child(
                        Button::new("mcp-close")
                            .xsmall()
                            .ghost()
                            .label("✕")
                            .on_click(cx.listener(|c, _, _, cx| {
                                c.compose.mcp_open = false;
                                cx.notify();
                            })),
                    ),
            );
        match &self.mcp {
            None => {
                col = col.child(
                    div()
                        .text_size(px(12.))
                        .text_color(p.muted.to_hsla())
                        .child(if self.session.chat_id.is_some() {
                            "Loading…"
                        } else {
                            "The list arrives once the chat has started."
                        }),
                );
            }
            Some(list) if list.is_empty() => {
                col = col.child(
                    div()
                        .text_size(px(12.))
                        .text_color(p.muted.to_hsla())
                        .child("No MCP servers in this chat."),
                );
            }
            Some(list) => {
                for server in list {
                    let (color, label) = match server.status.as_str() {
                        "connected" => (p.ok, "connected"),
                        "needs-auth" => (p.warn, "needs auth"),
                        "failed" => (p.err, "failed"),
                        "pending" => (p.now, "connecting"),
                        _ => (p.muted, "off"),
                    };
                    let mut status = label.to_owned();
                    if let Some(n) = server.tools.filter(|_| server.status == "connected") {
                        status = format!("{status} · {n} tools");
                    }
                    let on = server.status != "disabled";
                    let (name_r, name_t) = (server.name.clone(), server.name.clone());
                    col = col.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .py(px(3.))
                            .text_size(px(12.5))
                            .child(
                                div()
                                    .flex_none()
                                    .size(px(8.))
                                    .rounded_full()
                                    .bg(color.to_hsla()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(server.name.clone()),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!("mcp-st:{}", server.name)))
                                    .text_size(px(11.5))
                                    .text_color(p.muted.to_hsla())
                                    .when_some(server.error.clone(), |d, e| {
                                        d.tooltip(move |window, cx| {
                                            gpui_kit::component::tooltip::Tooltip::new(e.clone())
                                                .build(window, cx)
                                        })
                                    })
                                    .child(status),
                            )
                            .when(
                                matches!(server.status.as_str(), "failed" | "needs-auth"),
                                |d| {
                                    d.child(
                                        Button::new(SharedString::from(format!(
                                            "mcp-re:{}",
                                            server.name
                                        )))
                                        .xsmall()
                                        .outline()
                                        .label("Reconnect")
                                        .on_click(
                                            cx.listener(move |c, _, _, cx| {
                                                c.chat_call(
                                                    "chatMcpReconnect",
                                                    vec![json!(name_r)],
                                                    cx,
                                                );
                                                c.refresh_mcp(cx);
                                            }),
                                        ),
                                    )
                                },
                            )
                            .child(
                                Switch::new(SharedString::from(format!("mcp-on:{}", server.name)))
                                    .checked(on)
                                    .on_click(cx.listener(move |c, checked: &bool, _, cx| {
                                        c.chat_call(
                                            "chatMcpToggle",
                                            vec![json!(name_t), json!(*checked)],
                                            cx,
                                        );
                                        c.refresh_mcp(cx);
                                    })),
                            ),
                    );
                }
            }
        }
        div()
            .flex()
            .justify_center()
            .px(px(14.))
            .pb(px(6.))
            .child(col)
            .into_any_element()
    }
}

fn mode_color(mode: Mode, p: &Palette) -> Hsla {
    match mode {
        Mode::Ask => p.fg_emph,
        Mode::AcceptEdits => p.now,
        Mode::Plan => p.agents[0],
        Mode::Auto => p.c[2],
    }
    .to_hsla()
}

fn level_color(level: Level, p: &Palette) -> Hsla {
    match level {
        Level::Ok => p.ok,
        Level::Warn => p.warn,
        Level::Hot => p.c[1],
        Level::Err => p.err,
    }
    .to_hsla()
}

/// The `@word` being typed at the end of the text, if any.
fn mention_query(text: &str) -> Option<&str> {
    let at = text.rfind('@')?;
    let before_ok = at == 0 || text[..at].ends_with(char::is_whitespace);
    let q = &text[at + 1..];
    (before_ok && !q.contains(char::is_whitespace)).then_some(q)
}

/// A pasted image, scaled down to [`MAX_IMAGE_SIDE`] when it is a larger PNG.
fn image_attachment(format: ImageFormat, bytes: Vec<u8>) -> Option<Attachment> {
    let media_type = match format {
        ImageFormat::Png => "image/png",
        ImageFormat::Jpeg => "image/jpeg",
        ImageFormat::Gif => "image/gif",
        ImageFormat::Webp => "image/webp",
        _ => return None,
    };
    let bytes = if format == ImageFormat::Png {
        scaled_png(bytes)
    } else {
        bytes
    };
    let preview = Arc::new(gpui_kit::Image::from_bytes(format, bytes.clone()));
    let ext = media_type.trim_start_matches("image/");
    Some(Attachment::Image {
        name: format!("image.{ext}"),
        image: Image {
            media_type: media_type.into(),
            data: base64::engine::general_purpose::STANDARD.encode(&bytes),
        },
        preview,
    })
}

fn scaled_png(bytes: Vec<u8>) -> Vec<u8> {
    let Ok(img) = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png) else {
        return bytes;
    };
    if img.width().max(img.height()) <= MAX_IMAGE_SIDE {
        return bytes;
    }
    let scaled = img.resize(
        MAX_IMAGE_SIDE,
        MAX_IMAGE_SIDE,
        image::imageops::FilterType::Triangle,
    );
    let mut out = std::io::Cursor::new(Vec::new());
    match scaled.write_to(&mut out, image::ImageFormat::Png) {
        Ok(()) => out.into_inner(),
        Err(_) => bytes,
    }
}

/// Project files for `@`, relative with `/`, skipping build and VCS folders.
fn list_files(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack: Vec<PathBuf> = vec![root.to_owned()];
    while let Some(dir) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in read.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                if !SKIP_DIRS.contains(&name.as_str()) {
                    stack.push(path);
                }
            } else if let Ok(rel) = path.strip_prefix(root) {
                out.push(rel.to_string_lossy().replace('\\', "/"));
                if out.len() >= MAX_FILES {
                    return out;
                }
            }
        }
    }
    out.sort();
    out
}
