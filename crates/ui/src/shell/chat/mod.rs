//! A Claude tab's body: a chat with Claude Code through the Agent SDK sidecar (plan
//! p-mx4d15ibs6s8, mockup `claude-tab`). The pane around it gives it the header, focus ring,
//! splits, detach and the Sessions dock row like a terminal.
//!
//! The finished conversation is read from the session's transcript file (paged, newest
//! first); [`ChatSession`] adds what the transcript does not hold yet: the reply being
//! written, running tools, prompts and the turn's end.

mod board_ui;
mod composer;
mod dock;
pub(crate) mod host;
mod menus;
pub(crate) mod remote_ops;
mod stream;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::input::{InputEvent, TextareaState};
use gpui_kit::component::message_scroller::MessageScrollerState;
use gpui_kit::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    Render, Subscription, Task, Window,
};
use maomi_chat::board::ChatBoard;
use maomi_chat::loadout::Loadout;
use maomi_chat::protocol::{
    Config, Decision, EventMessage, Image, Input, McpServer, Mode, PromptAnswer, SdkStatus,
    StartRequest,
};
use maomi_chat::state::{LocalMessage, Phase};
use maomi_chat::transcript::{self, Block, Entry, Kind, PAGE_SIZE, Ref};
use maomi_chat::{ChatSession, HostError, Sidecar, timeline};
use serde_json::{Value, json};

use super::agent::{AgentState, AgentStatus, now_ms};
use crate::settings;

/// What a chat tells its pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatPanelEvent {
    /// Title, state or session changed: the header, tab and Sessions dock refresh.
    Changed,
    /// The logged-out view's "Open terminal tab": a terminal in the chat's folder.
    OpenTerminal,
    /// A `maomi://` link to a board card, plan or mockup (ref chips, card blocks, reviews).
    OpenLink(String),
}

/// A board plan or card id (`p-…`, `m-…`): letters, digits and `-`.
pub(super) fn is_board_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// A link clicked in a reply: `maomi-ref:<plan>/<card or ->` opens a board item, anything
/// else opens in the browser. Markdown link handlers cannot hold the chat, so they dispatch this.
#[derive(Clone, PartialEq, gpui_kit::Action)]
#[action(namespace = chat, no_json)]
pub(crate) struct OpenChatLink {
    pub url: String,
}

/// Why the chat cannot start yet; shown instead of (or docked under) the stream.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
enum Setup {
    #[default]
    Ready,
    NoNode,
    /// The Agent SDK is not installed (the pinned version it wants): the dock offers it.
    Sdk(String),
    Installing,
    /// The user said "Not now".
    Declined,
    /// Neither Claude Code nor Maomi trusts the folder yet: the dock asks before its
    /// `.claude` hooks and MCP servers can run.
    Trust,
}

/// The header popups.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Menu {
    Chats,
    Used,
}

/// A row of the stream list.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Item {
    LoadEarlier,
    Row(timeline::Row),
    /// The open turn's live part: streaming reply, running tools, progress and done line.
    Live,
}

/// The docked prompt's picks and typed text while the user answers.
#[derive(Default)]
struct QuestionDraft {
    /// The prompt these belong to; another prompt starts a fresh draft.
    prompt_id: String,
    /// Question index → picked labels.
    picked: HashMap<usize, Vec<String>>,
    /// Question index → its "type your own answer" box.
    typed: HashMap<usize, Entity<gpui_kit::component::input::InputState>>,
    /// What to tell Claude instead, sent with Deny / Keep planning.
    note: Option<Entity<gpui_kit::component::input::InputState>>,
    subs: Vec<Subscription>,
}

pub struct ChatPanel {
    cwd: PathBuf,
    session: ChatSession,
    title: Option<String>,
    setup: Setup,
    sidecar: Option<Sidecar>,
    /// Messages sent before the chat had started; they go once it has.
    pending: Vec<Input>,
    /// Transcript entries shown, oldest first.
    entries: Rc<Vec<Entry>>,
    /// Cursor of the next older page; None at the start of the file.
    earlier: Option<u64>,
    loaded_tick: Option<u64>,
    /// Reads since the last event that still found blocks missing from the transcript.
    rereads: u32,
    reread: Option<Task<()>>,
    reading: bool,
    board: Option<Arc<ChatBoard>>,
    loadout: Loadout,
    mcp: Option<Vec<McpServer>>,
    /// Keys of the open folds (tool rows, Worked groups, strips, loadout sections).
    open: HashSet<String>,
    /// Full tool inputs and results read when a fold opens, by `Ref` key.
    blocks: Rc<HashMap<String, Block>>,
    /// Subagent transcripts opened in place, by tool id.
    subagents: Rc<HashMap<String, Rc<Vec<Entry>>>>,
    /// Tool result images decoded for display, by tool id.
    image_cache: Rc<HashMap<String, Vec<Arc<gpui_kit::Image>>>>,
    /// Rows whose images were asked from the transcript (tool ids and prompt keys).
    image_reads: HashSet<String>,
    /// The click-to-enlarge modal over the window.
    preview: Option<crate::image_preview::ImagePreview>,
    /// Recent sessions of this folder for the chats menu: (id, modified ms, title).
    recent: Vec<(String, u64, String)>,
    menu: Option<Menu>,
    question: QuestionDraft,
    scroller: Entity<MessageScrollerState>,
    items: Rc<Vec<Item>>,
    /// Signature of each shown item, to splice only what changed.
    shown: Vec<u64>,
    composer: Entity<TextareaState>,
    /// Composer state: attachments, popups, suggestions, usage strip, MCP panel.
    compose: composer::Compose,
    /// Text inserted from outside (file drawer, Workbench) waits for a window to land in.
    inserts: String,
    events: Option<Task<()>>,
    /// Counts starts and closes: a start that finishes after a newer one closes the chat it got.
    starts: u64,
    /// The tab opened on an earlier Claude session, so it never counts as a clean chat.
    resumed: bool,
    _tick: Task<()>,
    focus: FocusHandle,
    _subs: Vec<Subscription>,
}

impl ChatPanel {
    /// A chat in `cwd`; `resume` continues that Claude session.
    pub fn new(
        cwd: PathBuf,
        resume: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let claude = settings::config(cx).claude;
        let mode = Mode::from_wire(&claude.mode).unwrap_or_default();
        let on_session = resume.is_some();
        let mut session = ChatSession::starting(cwd.display().to_string(), resume, mode, now_ms());
        let resumed = seed(&mut session, &claude);
        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 10)
                .submit_on_enter(true)
                .placeholder(
                    "Message Claude… (@ to mention a file, / for commands, paste images or text)",
                )
        });
        let subs = vec![
            cx.subscribe_in(
                &composer,
                window,
                |chat, _, event: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { shift: false, .. } = event {
                        chat.submit(window, cx);
                    }
                },
            ),
            // The tab closed: end its Claude process (the session stays resumable).
            cx.on_release(|chat: &mut Self, cx: &mut App| {
                if let (Some(sidecar), Some(id)) =
                    (chat.sidecar.clone(), chat.session.chat_id.take())
                {
                    sidecar.forget(&id);
                    cx.background_executor()
                        .spawn(async move {
                            _ = sidecar.call::<Value>("chatClose", json!([id])).await;
                        })
                        .detach();
                }
            }),
        ];
        let scroller = cx.new(|cx| MessageScrollerState::new(0, cx));
        // Once a second: queued messages go out, idle chats close, elapsed times count up.
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, |chat, cx| chat.on_tick(cx)).is_err() {
                    break;
                }
            }
        });
        let mut chat = Self {
            cwd,
            session,
            title: None,
            setup: Setup::Ready,
            sidecar: None,
            pending: Vec::new(),
            entries: Rc::new(Vec::new()),
            earlier: None,
            loaded_tick: None,
            rereads: 0,
            reread: None,
            reading: false,
            board: None,
            loadout: Loadout::default(),
            mcp: None,
            open: HashSet::new(),
            blocks: Rc::default(),
            subagents: Rc::default(),
            image_cache: Rc::default(),
            image_reads: HashSet::new(),
            preview: None,
            recent: Vec::new(),
            menu: None,
            question: QuestionDraft::default(),
            scroller,
            items: Rc::new(Vec::new()),
            shown: Vec::new(),
            composer,
            compose: composer::Compose::default(),
            inserts: String::new(),
            events: None,
            starts: 0,
            resumed: on_session,
            _tick: tick,
            focus: cx.focus_handle(),
            _subs: subs,
        };
        if let Some((model, effort)) = resumed {
            chat.compose.set_cache_key(model, effort);
        }
        chat.reload_transcript(cx);
        chat.start(cx);
        chat
    }

    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    pub fn session_id(&self) -> Option<&str> {
        self.session.session_id.as_deref()
    }

    /// The chat's title (its first prompt), None before the first one.
    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    /// The state for the header dot, tab and Sessions dock, in the terminal agents' terms.
    pub fn status(&self) -> Option<AgentStatus> {
        status_of(&self.session, &self.entries)
    }

    pub fn is_busy(&self) -> bool {
        self.session.is_busy()
    }

    /// Text dropped or inserted from the file drawer or a Workbench card goes to the composer.
    pub fn insert_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.inserts.push_str(text);
        cx.notify();
    }

    /// Tool calls this chat made, for the header's "Used" button.
    pub fn used_count(&self) -> u32 {
        self.loadout.tools.iter().map(|(_, n)| n).sum()
    }

    pub(crate) fn toggle_menu(&mut self, menu: Menu, cx: &mut Context<Self>) {
        self.menu = (self.menu != Some(menu)).then_some(menu);
        match self.menu {
            Some(Menu::Used) => self.refresh_mcp(cx),
            Some(Menu::Chats) => self.refresh_recent(cx),
            None => {}
        }
        cx.notify();
    }

    fn open_link(&mut self, link: &OpenChatLink, cx: &mut Context<Self>) {
        match link.url.strip_prefix("maomi-ref:") {
            Some(rest) => {
                let (plan, card) = rest.split_once('/').unwrap_or((rest, "-"));
                let card = (card != "-").then_some(card);
                // A reply can write its own maomi-ref links: ids only, so nothing extra lands in the deep link.
                if is_board_id(plan) && card.is_none_or(is_board_id) {
                    self.open_board(plan, card, cx);
                }
            }
            None => match link.url.strip_prefix("maomi-file:") {
                Some(rest) => {
                    let (path, line) = match rest.rsplit_once(':') {
                        Some((p, l)) if !l.is_empty() && l.chars().all(|c| c.is_ascii_digit()) => {
                            (p, l.parse().ok())
                        }
                        _ => (rest, None),
                    };
                    let path = self.cwd.join(path);
                    crate::editor::open_file(&path, line, cx);
                }
                None if link.url.starts_with("http://") || link.url.starts_with("https://") => {
                    cx.open_url(&link.url);
                }
                None => {}
            },
        }
    }

    /// Opens the large preview of a picture in the stream.
    fn open_image(
        &mut self,
        image: Arc<gpui_kit::Image>,
        path: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        self.preview = Some(crate::image_preview::ImagePreview::of_image(image, path));
        cx.notify();
    }

    fn close_preview(&mut self, cx: &mut Context<Self>) {
        if self.preview.take().is_some() {
            cx.notify();
        }
    }

    /// Opens a board card (or its plan) through the workspace's deep-link handler.
    pub(super) fn open_board(
        &mut self,
        plan_id: &str,
        card_id: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let Some(board) = &self.board else {
            return;
        };
        let mut link = format!("maomi://plans?project={}&plan={plan_id}", board.project_key);
        if let Some(card) = card_id {
            link.push_str(&format!("&card={card}"));
        }
        cx.emit(ChatPanelEvent::OpenLink(link));
    }

    // ---- lifecycle ------------------------------------------------------------------------

    /// Starts (or restarts) the Claude process: checks Node and the SDK, then `chatStart`.
    fn start(&mut self, cx: &mut Context<Self>) {
        if !maomi_chat::trust::is_trusted(&self.cwd, &settings::config(cx).claude.trusted_folders) {
            self.setup = Setup::Trust;
            self.session.phase = Phase::None;
            cx.notify();
            return;
        }
        let sidecar = match host::sidecar(cx) {
            Ok(sidecar) => sidecar,
            Err(HostError::NoNode) => {
                self.setup = Setup::NoNode;
                cx.notify();
                return;
            }
            Err(err) => return self.fail(err.to_string(), cx),
        };
        if self.setup != Setup::Declined {
            self.setup = Setup::Ready;
        }
        self.sidecar = Some(sidecar.clone());
        self.session.phase = Phase::Starting;
        self.session.message.clear();
        self.starts += 1;
        let epoch = self.starts;
        let claude = settings::config(cx).claude;
        let request = StartRequest {
            cwd: self.cwd.display().to_string(),
            model: Some(self.session.model.clone())
                .filter(|m| !m.is_empty())
                .or(claude.model),
            effort: self.session.effort.clone().or(claude.effort),
            mode: Some(self.session.mode),
            resume: self.session.session_id.clone(),
        };
        self.events = Some(cx.spawn(async move |this, cx| {
            if let Ok(status) = sidecar.call::<SdkStatus>("sdkStatus", json!([])).await
                && status.status == "missing"
            {
                _ = this.update(cx, |chat, cx| {
                    if chat.starts != epoch {
                        return;
                    }
                    if chat.setup != Setup::Declined {
                        chat.setup = Setup::Sdk(status.wanted);
                    }
                    chat.session.phase = Phase::None;
                    chat.events = None;
                    cx.notify();
                });
                return;
            }
            let reply = sidecar.call::<Value>("chatStart", json!([request])).await;
            let chat_id = match reply {
                Ok(v) => v
                    .get("chatId")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                Err(err) => {
                    _ = this.update(cx, |chat, cx| {
                        if chat.starts == epoch {
                            chat.events = None;
                            chat.fail(start_error(&err), cx);
                        }
                    });
                    return;
                }
            };
            let events = sidecar.subscribe(&chat_id);
            let ok = this.update(cx, |chat, cx| {
                if chat.starts != epoch {
                    return false;
                }
                chat.session.chat_id = Some(chat_id.clone());
                chat.load_lists(cx);
                for input in std::mem::take(&mut chat.pending) {
                    chat.call("chatSend", json!([chat_id, input]), cx);
                }
                // Changed, so remote control learns the new chat id and forwards its events.
                chat.changed(cx);
                true
            });
            // The tab closed or moved on while this start ran: end the chat nobody holds.
            if !ok.unwrap_or(false) {
                sidecar.forget(&chat_id);
                _ = sidecar.call::<Value>("chatClose", json!([chat_id])).await;
                return;
            }
            while let Ok(msg) = events.recv().await {
                if this.update(cx, |chat, cx| chat.on_event(&msg, cx)).is_err() {
                    break;
                }
            }
        }));
        cx.notify();
    }

    /// The user trusted this tab's folder: remember it and start the chat.
    fn trust_folder(&mut self, cx: &mut Context<Self>) {
        let folder = self.cwd.clone();
        settings::update_config(cx, |c| {
            if !c.claude.trusted_folders.contains(&folder) {
                c.claude.trusted_folders.push(folder);
            }
        });
        self.setup = Setup::Ready;
        self.start(cx);
    }

    fn fail(&mut self, message: String, cx: &mut Context<Self>) {
        self.session.phase = Phase::Error;
        self.session.message = message;
        self.changed(cx);
    }

    /// Ends this tab's Claude process; the chat stays on screen and resumes on the next message.
    fn close_process(&mut self, cx: &mut Context<Self>) {
        self.starts += 1;
        match self.session.chat_id.take() {
            Some(id) => {
                self.call("chatClose", json!([id]), cx);
                if let Some(sidecar) = &self.sidecar {
                    sidecar.forget(&id);
                }
                self.events = None;
            }
            // Still starting: the start runs on and closes the chat it gets.
            None => {
                if let Some(start) = self.events.take() {
                    start.detach();
                }
            }
        }
        if !matches!(self.session.phase, Phase::Error | Phase::LoggedOut) {
            self.session.phase = Phase::Closed;
        }
    }

    /// "New chat" (None) or "Resume": this tab switches to that Claude session.
    fn switch_session(&mut self, resume: Option<String>, cx: &mut Context<Self>) {
        self.close_process(cx);
        self.resumed = resume.is_some();
        let mode = self.session.mode;
        self.session =
            ChatSession::starting(self.cwd.display().to_string(), resume, mode, now_ms());
        if let Some((model, effort)) = seed(&mut self.session, &settings::config(cx).claude) {
            self.compose.set_cache_key(model, effort);
        }
        self.title = None;
        self.entries = Rc::new(Vec::new());
        self.earlier = None;
        self.loaded_tick = None;
        self.loadout = Loadout::default();
        self.open.clear();
        self.blocks = Rc::default();
        self.subagents = Rc::default();
        self.image_cache = Rc::default();
        self.image_reads.clear();
        self.menu = None;
        self.scroller.update(cx, |s, cx| s.reset(0, cx));
        self.shown.clear();
        self.reload_transcript(cx);
        self.start(cx);
        self.changed(cx);
    }

    /// No message was sent and no earlier session is open: the chat can still move to another
    /// folder.
    pub fn is_clean(&self) -> bool {
        !self.resumed
            && self.entries.is_empty()
            && self.pending.is_empty()
            && self.session.local.is_empty()
            && self.session.unsaved.is_empty()
            && self.session.streaming.is_none()
            && !self.session.is_busy()
    }

    /// Moves a clean chat to `dir`: the idle Claude process ends and a new one starts there,
    /// after the trust check for that folder.
    pub fn move_to(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        if !self.is_clean() || dir == self.cwd {
            return;
        }
        self.cwd = dir;
        // The board, recent chats, MCP servers and `@` files belong to the old folder.
        self.board = None;
        self.recent.clear();
        self.mcp = None;
        self.compose.folder_changed();
        self.switch_session(None, cx);
    }

    fn retry(&mut self, cx: &mut Context<Self>) {
        self.close_process(cx);
        self.start(cx);
    }

    fn install_sdk(&mut self, cx: &mut Context<Self>) {
        let Some(sidecar) = self.sidecar.clone() else {
            return;
        };
        self.setup = Setup::Installing;
        self.session.message.clear();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = sidecar.call::<SdkStatus>("sdkInstall", json!([])).await;
            _ = this.update(cx, |chat, cx| match result {
                Ok(status) if status.status != "missing" => {
                    chat.setup = Setup::Ready;
                    chat.start(cx);
                }
                Ok(status) => {
                    chat.setup = Setup::Sdk(status.wanted);
                    cx.notify();
                }
                Err(err) => {
                    chat.setup = Setup::Sdk(String::new());
                    chat.session.message = format!("The install failed: {err}");
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn on_event(&mut self, msg: &EventMessage, cx: &mut Context<Self>) {
        let before_session = self.session.session_id.clone();
        let tick = self.session.transcript_tick;
        if matches!(msg.event, maomi_chat::protocol::Event::TurnEnd { .. }) {
            self.note_cache_key();
        }
        self.session.apply(msg, now_ms());
        if self.session.session_id != before_session {
            self.loaded_tick = None;
        }
        if self.session.transcript_tick != tick || self.loaded_tick.is_none() {
            timeline::show_unsaved(Rc::make_mut(&mut self.entries), &self.session.unsaved);
            self.rereads = 0;
            self.reload_transcript(cx);
        }
        self.changed(cx);
    }

    fn on_tick(&mut self, cx: &mut Context<Self>) {
        let now = now_ms();
        for queued in self.session.due(now) {
            self.session.local.push(LocalMessage {
                at: queued.at,
                text: if queued.typed.is_empty() {
                    queued.full.clone()
                } else {
                    queued.typed.clone()
                },
                queued: false,
                from: queued.from,
            });
            self.send_input(
                Input {
                    text: queued.full,
                    images: queued.images,
                },
                cx,
            );
            self.changed(cx);
        }
        let minutes = settings::config(cx).claude.idle_close_minutes;
        if self.session.idle_expired(minutes, now) {
            self.close_process(cx);
            self.changed(cx);
        }
        // Live rows show running times; queued messages count down.
        if self.session.phase == Phase::Working || !self.session.queue.is_empty() {
            cx.notify();
        }
    }

    /// Tells the pane that what it shows (status, title, session) may have moved.
    fn changed(&mut self, cx: &mut Context<Self>) {
        cx.emit(ChatPanelEvent::Changed);
        cx.notify();
    }

    // ---- transcript -------------------------------------------------------------------------

    fn transcript_file(&self) -> Option<PathBuf> {
        let sid = self.session.session_id.as_deref()?;
        transcript::transcript_path(&self.session.cwd, sid)
    }

    /// Re-reads the newest page (plus the board and the "Used" loadout) off the UI thread.
    fn reload_transcript(&mut self, cx: &mut Context<Self>) {
        let Some(file) = self.transcript_file() else {
            // A new chat has no transcript yet; the composer's plan flag still needs the board.
            if self.board.is_none() {
                self.load_board(cx);
            }
            return;
        };
        if self.reading {
            return;
        }
        self.reading = true;
        let tick = self.session.transcript_tick;
        let cwd = self.cwd.clone();
        let sid = self.session.session_id.clone();
        cx.spawn(async move |this, cx| {
            let (page, board, loadout) = cx
                .background_executor()
                .spawn(async move {
                    let page = transcript::read_page(&file, None, PAGE_SIZE, None);
                    let board = maomi_chat::board::load(&cwd, sid.as_deref());
                    let loadout = maomi_chat::loadout::read(&file);
                    (page, board, loadout)
                })
                .await;
            _ = this.update(cx, |chat, cx| {
                chat.reading = false;
                chat.loaded_tick = Some(tick);
                let mut current = std::mem::take(Rc::make_mut(&mut chat.entries));
                timeline::show_unsaved(&mut current, &[]);
                let first = current.is_empty();
                let (mut merged, reset) = timeline::merge_newest(current, page.entries);
                if reset || first {
                    chat.earlier = page.prev_cursor;
                }
                chat.session.drop_saved(&merged);
                timeline::show_unsaved(&mut merged, &chat.session.unsaved);
                chat.entries = Rc::new(merged);
                chat.board = board.map(Arc::new);
                chat.loadout = loadout;
                if chat.title.is_none() {
                    chat.title = first_prompt(&chat.entries);
                }
                if chat.session.transcript_tick != tick {
                    chat.reload_transcript(cx);
                } else {
                    chat.reread_later(cx);
                }
                chat.changed(cx);
            });
        })
        .detach();
    }

    /// Claude Code writes its transcript up to seconds late, and after a turn's last block no
    /// event asks for another read: reads again, ever slower, while blocks are missing.
    fn reread_later(&mut self, cx: &mut Context<Self>) {
        const MAX_REREADS: u32 = 10;
        self.reread = None;
        if self.session.unsaved.is_empty() || self.rereads >= MAX_REREADS {
            return;
        }
        let delay = std::time::Duration::from_millis(300 << self.rereads.min(4));
        self.rereads += 1;
        self.reread = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            _ = this.update(cx, |chat, cx| chat.reload_transcript(cx));
        }));
    }

    fn load_board(&mut self, cx: &mut Context<Self>) {
        let cwd = self.cwd.clone();
        cx.spawn(async move |this, cx| {
            let board = cx
                .background_executor()
                .spawn(async move { maomi_chat::board::load(&cwd, None) })
                .await;
            _ = this.update(cx, |chat, cx| {
                // A transcript read may have landed first with the session's own view.
                if chat.board.is_none() {
                    chat.board = board.map(Arc::new);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn load_earlier(&mut self, cx: &mut Context<Self>) {
        let (Some(file), Some(before)) = (self.transcript_file(), self.earlier) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let page = cx
                .background_executor()
                .spawn(async move { transcript::read_page(&file, Some(before), PAGE_SIZE, None) })
                .await;
            _ = this.update(cx, |chat, cx| {
                let current = std::mem::take(Rc::make_mut(&mut chat.entries));
                chat.entries = Rc::new(timeline::prepend_older(current, page.entries));
                chat.earlier = page.prev_cursor;
                cx.notify();
            });
        })
        .detach();
    }

    fn refresh_recent(&mut self, cx: &mut Context<Self>) {
        let cwd = self.session.cwd.clone();
        cx.spawn(async move |this, cx| {
            let recent = cx
                .background_executor()
                .spawn(async move { transcript::recent_sessions(&cwd, 12) })
                .await;
            _ = this.update(cx, |chat, cx| {
                chat.recent = recent;
                cx.notify();
            });
        })
        .detach();
    }

    /// The full text of a heavy block (tool input or result), read once when its fold opens.
    fn read_block(&mut self, r: &Ref, cx: &mut Context<Self>) {
        let key = ref_key(r);
        if self.blocks.contains_key(&key) {
            return;
        }
        let Some(file) = self.transcript_file() else {
            return;
        };
        let r = r.clone();
        cx.spawn(async move |this, cx| {
            let block = cx
                .background_executor()
                .spawn(async move { transcript::read_block(&file, &r) })
                .await;
            if let Ok(block) = block {
                _ = this.update(cx, |chat, cx| {
                    Rc::make_mut(&mut chat.blocks).insert(key, block);
                    chat.scroller.update(cx, |s, cx| s.remeasure(cx));
                });
            }
        })
        .detach();
    }

    /// Opens (or closes) a subagent's own transcript in place under its row.
    fn toggle_subagent(&mut self, tool_id: &str, agent_id: Option<&str>, cx: &mut Context<Self>) {
        let key = format!("sub:{tool_id}");
        if !self.open.remove(&key) {
            self.open.insert(key);
        }
        let file = agent_id
            .zip(self.session.session_id.as_deref())
            .and_then(|(agent, sid)| transcript::subagent_path(&self.session.cwd, sid, agent));
        if let Some(file) = file.filter(|_| !self.subagents.contains_key(tool_id)) {
            let tool_id = tool_id.to_owned();
            cx.spawn(async move |this, cx| {
                let page = cx
                    .background_executor()
                    .spawn(async move { transcript::read_page(&file, None, PAGE_SIZE, None) })
                    .await;
                _ = this.update(cx, |chat, cx| {
                    Rc::make_mut(&mut chat.subagents).insert(tool_id, Rc::new(page.entries));
                    chat.scroller.update(cx, |s, cx| s.remeasure(cx));
                });
            })
            .detach();
        }
        self.scroller.update(cx, |s, cx| s.remeasure(cx));
        cx.notify();
    }

    fn toggle_fold(&mut self, key: String, reads: Vec<Ref>, cx: &mut Context<Self>) {
        if !self.open.remove(&key) {
            self.open.insert(key);
            for r in reads {
                self.read_block(&r, cx);
            }
        }
        self.scroller.update(cx, |s, cx| s.remeasure(cx));
        cx.notify();
    }

    fn refresh_mcp(&mut self, cx: &mut Context<Self>) {
        let (Some(sidecar), Some(id)) = (self.sidecar.clone(), self.session.chat_id.clone()) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            if let Ok(list) = sidecar
                .call::<Vec<McpServer>>("chatMcpStatus", json!([id]))
                .await
            {
                _ = this.update(cx, |chat, cx| {
                    chat.mcp = Some(list);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    // ---- sending and answering ------------------------------------------------------------

    /// A request whose reply only matters when it fails.
    fn call(&self, name: &'static str, args: Value, cx: &mut Context<Self>) {
        let Some(sidecar) = self.sidecar.clone() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            if let Err(err) = sidecar.call::<Value>(name, args).await {
                tracing::warn!(%err, name, "chat request failed");
                _ = this.update(cx, |chat, cx| {
                    chat.session.message = err.to_string();
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// `typed` shows in the bubble; `full` (typed plus pasted text and context) is sent. `from` names the paired
    /// phone that sent it, so the desktop marks the message.
    fn send_text(
        &mut self,
        typed: String,
        full: String,
        images: Vec<Image>,
        from: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let now = now_ms();
        if self.session.phase == Phase::Working {
            self.session.enqueue_from(typed, full, images, from, now);
        } else {
            self.session.local.push(LocalMessage {
                at: now,
                text: if typed.is_empty() {
                    "(image)".into()
                } else {
                    typed
                },
                queued: false,
                from,
            });
            self.send_input(Input { text: full, images }, cx);
        }
        self.session.last_active = now;
        self.scroller.update(cx, |s, cx| s.scroll_to_end(cx));
        self.changed(cx);
    }

    fn send_input(&mut self, input: Input, cx: &mut Context<Self>) {
        match self.session.chat_id.clone() {
            Some(id) => self.call("chatSend", json!([id, input]), cx),
            None => {
                self.pending.push(input);
                // Closed while idle, stopped or never started: (re)start, resuming the session.
                if self.events.is_none() {
                    self.start(cx);
                }
            }
        }
    }

    fn interrupt(&mut self, cx: &mut Context<Self>) {
        self.chat_call("chatInterrupt", Vec::new(), cx);
    }

    fn cancel_queued(&mut self, at: u64, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(q) = self.session.cancel_queued(at) {
            let mut text = self.composer.read(cx).value().to_string();
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&q.typed);
            self.composer
                .update(cx, |c, cx| c.set_value(text, window, cx));
            cx.notify();
        }
    }

    fn answer(&mut self, prompt_id: &str, answer: PromptAnswer, cx: &mut Context<Self>) {
        if self.session.chat_id.is_none() {
            return;
        }
        self.session.answered(prompt_id, now_ms());
        self.question = QuestionDraft::default();
        self.chat_call(
            "chatAnswerPrompt",
            vec![json!(prompt_id), json!(answer)],
            cx,
        );
        self.changed(cx);
    }

    fn decide(&mut self, prompt_id: &str, decision: Decision, cx: &mut Context<Self>) {
        self.answer(
            prompt_id,
            PromptAnswer {
                decision,
                message: None,
                answers: None,
            },
            cx,
        );
    }

    /// Request `name` for this chat: its id, then `args`. Nothing happens before it started.
    fn chat_call(&self, name: &'static str, args: Vec<Value>, cx: &mut Context<Self>) {
        if let Some(id) = self.session.chat_id.clone() {
            let mut all = vec![Value::String(id)];
            all.extend(args);
            self.call(name, Value::Array(all), cx);
        }
    }

    #[allow(dead_code)] // The composer's model, effort and mode pickers call it.
    fn configure(&mut self, config: Config, cx: &mut Context<Self>) {
        self.chat_call("chatConfigure", vec![json!(config)], cx);
    }

    // ---- stream list ----------------------------------------------------------------------

    /// Rebuilds the stream's items and splices the scroller where they changed, so the
    /// scroll position holds and only changed rows are measured again.
    fn sync_items(&mut self, cx: &mut Context<Self>) {
        let rows = timeline::build(&self.entries, &self.session.local, true, now_ms());
        let mut items = Vec::with_capacity(rows.len() + 2);
        if self.earlier.is_some() {
            items.push(Item::LoadEarlier);
        }
        items.extend(rows.into_iter().map(Item::Row));
        if self.has_live() {
            items.push(Item::Live);
        }
        let sigs: Vec<u64> = items.iter().map(|it| self.signature(it)).collect();
        let old = &self.shown;
        let prefix = old.iter().zip(&sigs).take_while(|(a, b)| a == b).count();
        let max_suffix = old.len().min(sigs.len()) - prefix;
        let suffix = old
            .iter()
            .rev()
            .zip(sigs.iter().rev())
            .take(max_suffix)
            .take_while(|(a, b)| a == b)
            .count();
        if prefix != old.len() || prefix != sigs.len() {
            let (old_end, new_count) = (old.len() - suffix, sigs.len() - suffix - prefix);
            self.scroller
                .update(cx, |s, cx| s.splice(prefix..old_end, new_count, cx));
        }
        self.shown = sigs;
        self.items = Rc::new(items);
    }

    fn has_live(&self) -> bool {
        let s = &self.session;
        s.phase == Phase::Working
            || s.streaming.is_some()
            || s.done_line().is_some()
            || !s.message.is_empty()
    }

    /// Changes when what the item draws changes (its entries, not only their indexes).
    fn signature(&self, item: &Item) -> u64 {
        use std::hash::{Hash as _, Hasher as _};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        match item {
            Item::LoadEarlier => 0u8.hash(&mut h),
            // Always measured again: it holds the streaming text and running times.
            Item::Live => (1u8, now_ms()).hash(&mut h),
            Item::Row(row) => {
                format!("{row:?}").hash(&mut h);
                // A handoff question answered from the Daydream card, or images that finished
                // loading, redraw the rows.
                board_ui::answered().len().hash(&mut h);
                self.image_cache.len().hash(&mut h);
                for i in stream::row_entries(row) {
                    if let Some(e) = self.entries.get(i) {
                        format!("{e:?}").hash(&mut h);
                    }
                }
            }
        }
        h.finish()
    }
}

impl EventEmitter<ChatPanelEvent> for ChatPanel {}

impl Focusable for ChatPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ChatPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.inserts.is_empty() {
            let mut text = self.composer.read(cx).value().to_string();
            text.push_str(&std::mem::take(&mut self.inserts));
            self.composer
                .update(cx, |c, cx| c.set_value(text, window, cx));
        }
        self.sync_items(cx);
        self.render_chat(window, cx)
    }
}

/// The pane's agent status, in the terms terminal agents use.
fn status_of(s: &ChatSession, entries: &[Entry]) -> Option<AgentStatus> {
    let at = s.last_active;
    let status = |state, tool: Option<String>| {
        Some(AgentStatus {
            state,
            tool,
            pid: None,
            at,
        })
    };
    if let Some(prompt) = s.prompts.first() {
        return status(AgentState::Permission, Some(prompt.tool_name.clone()));
    }
    match s.phase {
        Phase::Working | Phase::Starting => {
            let tool = s.running.last().and_then(|(id, _)| {
                entries.iter().rev().find_map(|e| match &e.kind {
                    Kind::Tool(t) if &t.id == id => Some(t.name.clone()),
                    _ => None,
                })
            });
            status(AgentState::Working, tool)
        }
        Phase::LoggedOut | Phase::Error => status(AgentState::Error, None),
        Phase::Idle if s.last_turn.is_some() => status(AgentState::Waiting, None),
        _ => None,
    }
}

fn start_error(err: &HostError) -> String {
    match err.code() {
        "no-cli" => {
            "Claude Code was not found. Install it, or set its path in Settings > Claude.".into()
        }
        "sdk-missing" => "The Claude Agent SDK is not installed.".into(),
        "too-many" => "Too many Claude chats are open. Close one and try again.".into(),
        _ => err.to_string(),
    }
}

fn first_prompt(entries: &[Entry]) -> Option<String> {
    entries.iter().find_map(|e| match &e.kind {
        Kind::User { text, .. } if !text.trim().is_empty() => {
            let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
            Some(if line.chars().count() > 80 {
                format!("{}…", line.chars().take(79).collect::<String>())
            } else {
                line
            })
        }
        _ => None,
    })
}

/// What a chat shows and starts with before Claude confirms it: a resumed session keeps the
/// model and effort of its last reply (its prompt cache was written with them, like
/// AgentSummary); a new chat takes the last pick here, else Claude Code's own settings.
/// Returns the resumed session's model and effort.
fn seed(
    session: &mut ChatSession,
    claude: &maomi_config::ClaudeSettings,
) -> Option<(String, Option<String>)> {
    let (cli_model, cli_effort) = cli_defaults();
    session.model = claude.model.clone().or(cli_model).unwrap_or_default();
    session.effort = claude
        .effort
        .clone()
        .or(cli_effort)
        .filter(|e| maomi_chat::protocol::EFFORTS.contains(&e.as_str()));
    let resumed = session
        .session_id
        .as_deref()
        .and_then(|sid| transcript::transcript_path(&session.cwd, sid))
        .and_then(|file| last_model(&file));
    if let Some((model, effort)) = &resumed {
        session.model.clone_from(model);
        if effort.is_some() {
            session.effort.clone_from(effort);
        }
    }
    resumed
}

/// The `model` and `effortLevel` of Claude Code's user settings (`~/.claude/settings.json`,
/// or `$CLAUDE_CONFIG_DIR`), which a chat without its own pick runs with.
fn cli_defaults() -> (Option<String>, Option<String>) {
    let dir = std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::home_dir().map(|h| h.join(".claude")));
    let Some(text) = dir.and_then(|d| std::fs::read_to_string(d.join("settings.json")).ok()) else {
        return (None, None);
    };
    let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    let s = |k: &str| {
        v.get(k)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    (s("model"), s("effortLevel"))
}

/// The model and effort of the newest reply in a transcript.
fn last_model(file: &Path) -> Option<(String, Option<String>)> {
    let page = transcript::read_page(file, None, 40, None);
    page.entries
        .iter()
        .rev()
        .find_map(|e| e.meta.model.clone().map(|m| (m, e.meta.effort.clone())))
}

fn ref_key(r: &Ref) -> String {
    format!("{}:{}:{:?}", r.offset, r.block, r.part)
}
