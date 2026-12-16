//! Remote control glue: runs the `maomi-remote` server while `remote.enabled` is on, keeps the list
//! of Claude panes it serves, runs a paired phone's calls through those panes on the UI thread and
//! forwards their chat events. Wire contract: `crates/remote/PROTOCOL.md`.
//!
//! Settings > Remote draws from the functions under "Settings API" and redraws on
//! `cx.observe_global::<RemoteControl>`.

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::hash::{BuildHasher as _, Hasher as _};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::notification::Notification;
use gpui_kit::{
    AnyWindowHandle, App, Entity, EntityId, Global, SharedString, Subscription, Task, WeakEntity,
    Window,
};
use maomi_chat::protocol::{Config, Decision, EFFORTS, Image, PromptAnswer, RawEvent};
use maomi_chat::{HostError, Sidecar, transcript, trust};
use maomi_config::RemoteSettings;
use maomi_remote::{
    ActionError, ActionReply, Panel, Remote, RemoteConfig, RemoteError, Request, TailscalePeer,
};
pub(crate) use maomi_remote::{AddressKind, DeviceInfo, PairingCode, ServedAddress, TrafficReport};
use serde_json::{Map, Value, json};

use super::chat::remote_ops::phone_mode;
use super::chat::{ChatPanel, ChatPanelEvent, host};
use super::workspace::Workspace;
use crate::settings;

/// Pairing requests shown at once; the server allows 4 waiting.
const MAX_PAIRING_REQUESTS: usize = 8;
/// Sidecar chats whose events wait for a pane to claim them, and events kept per chat.
const PENDING_CHATS: usize = 8;
const PENDING_EVENTS: usize = 512;
/// Folder names one `remoteFolders` answer holds.
const MAX_DIRS: usize = 500;
/// Limits of the sidecar's validators (`crates/chat/sidecar/src/chatTypes.ts`), checked again here.
const MAX_INPUT_TEXT: usize = 100_000;
const MAX_INPUT_IMAGES: usize = 8;
const MAX_IMAGE_BASE64: usize = 4_000_000;
const IMAGE_TYPES: &[&str] = &["image/png", "image/jpeg", "image/gif", "image/webp"];
const MAX_ANSWER_TEXT: usize = 2000;
const MAX_ANSWERS: usize = 8;
const MAX_FILE_QUERY: usize = 200;
const MAX_TRANSCRIPT_PAGE: u64 = 500;
const PATH_MAX: usize = 4096;
/// Past sessions `chatSessions` lists (as the desktop's chats menu); `chatSwitch` resumes only these.
const MAX_SESSIONS: usize = 12;

// ---- state ------------------------------------------------------------------------------------

/// Whether the server runs, for Settings > Remote.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum ServerState {
    #[default]
    Off,
    Starting,
    Running,
    /// It could not start; the text says why.
    Failed(String),
}

/// A phone that entered the right code and waits for "Allow this device?" (60 s, then denied).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PairingRequest {
    pub pair_id: String,
    pub name: String,
    pub ip: IpAddr,
    /// The Tailscale node that asked; None over LAN.
    pub tailscale: Option<TailscalePeer>,
    /// The match words the phone page shows too.
    pub word: String,
    pub asked: Instant,
}

/// Keys the "Allow this device?" toasts (one per request, in every window).
struct PairToast;

/// The server and what Settings > Remote shows. Changes (state, addresses, devices, pairing code,
/// pairing requests) notify `cx.observe_global::<RemoteControl>` observers.
#[derive(Default)]
pub(crate) struct RemoteControl {
    server: Option<Remote>,
    state: ServerState,
    requests: Vec<PairingRequest>,
}

impl Global for RemoteControl {}

/// The served panes and the tasks feeding the server. Kept apart from [`RemoteControl`] because it
/// changes with every chat event and nothing redraws from it.
#[derive(Default)]
struct Glue {
    entries: Vec<Entry>,
    next_panel: u64,
    /// Bumped by every start and stop, so a start that finishes late sees it was superseded.
    generation: u64,
    /// The settings the server runs (or is starting) with; None while off.
    applied: Option<RemoteSettings>,
    requests: Option<Task<()>>,
    tap: Option<Task<()>>,
    /// Events of sidecar chats no pane claims yet: a chat's first events can land before its pane
    /// records the chat id.
    pending: VecDeque<(String, Vec<Value>)>,
    /// The newest `chatModels` answer, for `chatModelsCached`.
    models: Option<Value>,
    _settings: Option<Subscription>,
}

impl Global for Glue {}

/// One Claude pane the phone can see.
struct Entry {
    id: String,
    /// `c-` and 12 hex characters; stands for the pane on the wire.
    chat_id: String,
    entity: EntityId,
    panel: WeakEntity<ChatPanel>,
    /// The desktop sent a message: resync once more at the chat's next `state` event, when the
    /// transcript is more likely to hold it.
    poke: bool,
    _subs: [Subscription; 2],
}

/// Called once from [`super::init`], after the settings global exists.
pub(crate) fn install(cx: &mut App) {
    cx.set_global(RemoteControl::default());
    cx.set_global(Glue::default());
    let settings = cx.observe_global::<settings::Settings>(apply_settings);
    cx.global_mut::<Glue>()._settings = Some(settings);
    apply_settings(cx);
}

fn server(cx: &App) -> Option<Remote> {
    cx.try_global::<RemoteControl>()
        .and_then(|c| c.server.clone())
}

fn notify_settings(cx: &mut App) {
    // Taking the global mutably notifies its observers.
    cx.global_mut::<RemoteControl>();
}

// ---- start / stop -----------------------------------------------------------------------------

/// Starts, stops or restarts the server when `remote` in the config changed.
fn apply_settings(cx: &mut App) {
    let want = Some(settings::config(cx).remote).filter(|r| r.enabled);
    if cx.global::<Glue>().applied == want {
        return;
    }
    stop(cx);
    if let Some(want) = want {
        start(want, cx);
    }
}

fn start(want: RemoteSettings, cx: &mut App) {
    let glue = cx.global_mut::<Glue>();
    glue.generation += 1;
    let generation = glue.generation;
    glue.applied = Some(want.clone());
    let devices = match maomi_config::remote_devices_path() {
        Ok(path) => path,
        Err(err) => {
            cx.global_mut::<RemoteControl>().state = ServerState::Failed(err.to_string());
            return;
        }
    };
    cx.global_mut::<RemoteControl>().state = ServerState::Starting;
    let config = RemoteConfig::new(want.port, want.lan, devices, env!("CARGO_PKG_VERSION"));
    // Binding waits on the server thread: off the UI thread.
    let started = cx
        .background_executor()
        .spawn(async move { Remote::start(config) });
    cx.spawn(async move |cx| {
        let started = started.await;
        cx.update(|cx| on_started(generation, started, cx));
    })
    .detach();
}

fn on_started(
    generation: u64,
    started: Result<(Remote, async_channel::Receiver<Request>), RemoteError>,
    cx: &mut App,
) {
    if cx.global::<Glue>().generation != generation {
        // Turned off or restarted meanwhile.
        if let Ok((remote, _)) = started {
            remote.stop();
        }
        return;
    }
    let (remote, requests) = match started {
        Ok(started) => started,
        Err(err) => {
            tracing::warn!(%err, "remote control did not start");
            cx.global_mut::<RemoteControl>().state = ServerState::Failed(err.to_string());
            return;
        }
    };
    let control = cx.global_mut::<RemoteControl>();
    control.server = Some(remote);
    control.state = ServerState::Running;
    theme_changed(cx);
    push_panels(cx);
    let task = cx.spawn(async move |cx| {
        while let Ok(request) = requests.recv().await {
            cx.update(|cx| on_request(request, cx));
        }
    });
    cx.global_mut::<Glue>().requests = Some(task);
    if let Some(sidecar) = host::current(cx) {
        tap(&sidecar, cx);
    }
}

fn stop(cx: &mut App) {
    let glue = cx.global_mut::<Glue>();
    glue.generation += 1;
    glue.applied = None;
    glue.requests = None;
    glue.tap = None;
    glue.pending.clear();
    let control = cx.global_mut::<RemoteControl>();
    if let Some(server) = control.server.take() {
        server.stop();
    }
    control.state = ServerState::Off;
    control.requests.clear();
}

/// The desktop theme changed: the phone follows it.
pub(crate) fn theme_changed(cx: &App) {
    if let Some(server) = server(cx) {
        let theme = crate::Theme::current(cx);
        server.set_theme(theme.skin.key(), theme.mode.key());
    }
}

// ---- Settings API -----------------------------------------------------------------------------

pub(crate) fn state(cx: &App) -> ServerState {
    cx.try_global::<RemoteControl>()
        .map(|c| c.state.clone())
        .unwrap_or_default()
}

/// The addresses the server listens on, Tailscale first; empty while off.
pub(crate) fn addresses(cx: &App) -> Vec<ServedAddress> {
    server(cx).map(|s| s.addresses()).unwrap_or_default()
}

/// Why Tailscale peers cannot be checked right now (they are refused meanwhile).
pub(crate) fn tailscale_problem(cx: &App) -> Option<String> {
    server(cx)?.tailscale_problem()
}

/// Whether phones lock after 15 minutes without use.
pub(crate) fn has_pin(cx: &App) -> bool {
    server(cx).is_some_and(|s| s.has_pin())
}

/// Sets or clears the phone lock PIN. Errors are shown under the field.
pub(crate) fn set_pin(cx: &App, pin: Option<&str>) -> Result<(), &'static str> {
    server(cx)
        .ok_or("Turn Remote control on first.")?
        .set_pin(pin)
}

/// Bytes sent to phones since the server started or the last reset. None while the server is off.
pub(crate) fn traffic(cx: &App) -> Option<TrafficReport> {
    Some(server(cx)?.traffic())
}

pub(crate) fn reset_traffic(cx: &App) {
    if let Some(s) = server(cx) {
        s.reset_traffic();
    }
}

/// Why Tailscale is served over plain HTTP; None while HTTPS is served.
pub(crate) fn https_problem(cx: &App) -> Option<String> {
    server(cx)?.https_problem()
}

/// Makes a new 6-digit code (120 s; replaces the last one). None while the server is off.
pub(crate) fn begin_pairing(cx: &mut App) -> Option<PairingCode> {
    let code = server(cx)?.begin_pairing();
    notify_settings(cx);
    Some(code)
}

/// The live code, if any.
pub(crate) fn pairing_code(cx: &App) -> Option<PairingCode> {
    server(cx)?.pairing_code()
}

pub(crate) fn cancel_pairing(cx: &mut App) {
    if let Some(server) = server(cx) {
        server.cancel_pairing();
        notify_settings(cx);
    }
}

/// What the pairing QR holds: the page at `addr`, with the code in the fragment (it never leaves
/// the phone's browser).
pub(crate) fn pairing_url(addr: &ServedAddress, code: &str) -> String {
    format!("{}/#pair={code}", addr.url)
}

/// Phones waiting for "Allow this device?", oldest first.
pub(crate) fn pairing_requests(cx: &App) -> Vec<PairingRequest> {
    cx.try_global::<RemoteControl>()
        .map(|c| c.requests.clone())
        .unwrap_or_default()
}

/// The answer to "Allow this device?".
pub(crate) fn decide_pairing(pair_id: &str, allow: bool, cx: &mut App) {
    if let Some(server) = server(cx) {
        server.decide_pairing(pair_id, allow);
    }
    close_pairing(pair_id, cx);
}

/// Drops a request from Settings and its toasts.
fn close_pairing(pair_id: &str, cx: &mut App) {
    cx.global_mut::<RemoteControl>()
        .requests
        .retain(|r| r.pair_id != pair_id);
    let key = SharedString::from(pair_id.to_owned());
    each_window(cx, move |window, cx| {
        window.remove_notification1::<PairToast>(key.clone(), cx);
    });
}

/// Runs `f` in every open window.
fn each_window(cx: &mut App, f: impl Fn(&mut Window, &mut App)) {
    let handles: Vec<AnyWindowHandle> = cx
        .try_global::<super::OpenWorkspaces>()
        .map(|open| open.0.iter().map(|(handle, _)| *handle).collect())
        .unwrap_or_default();
    for handle in handles {
        _ = handle.update(cx, |_, window, cx| f(window, cx));
    }
}

/// "Allow this device?" as a toast in every window, so a request is seen with Settings closed.
fn show_pairing_toast(request: &PairingRequest, cx: &mut App) {
    let key = SharedString::from(request.pair_id.clone());
    let request = request.clone();
    each_window(cx, move |window, cx| {
        let request = request.clone();
        let note = Notification::new()
            .id1::<PairToast>(key.clone())
            .title("Pair a device?")
            .autohide(false)
            .content(move |_, _, cx| super::settings_remote::pairing_prompt(&request, cx));
        window.push_notification(note, cx);
    });
}

/// A desktop toast about something a phone did, so a phone driving chats is never unseen.
fn phone_toast(message: String, cx: &mut App) {
    each_window(cx, move |window, cx| {
        window.push_notification(Notification::warning(message.clone()).title("Remote"), cx);
    });
}

/// A folder's last name, for toasts.
fn folder_name(cwd: &str) -> String {
    Path::new(cwd)
        .file_name()
        .map_or_else(|| cwd.to_owned(), |n| n.to_string_lossy().into_owned())
}

/// A paired device's name; its id when it is gone.
fn device_name(device_id: &str, cx: &App) -> String {
    devices(cx)
        .into_iter()
        .find(|d| d.id == device_id)
        .map_or_else(|| device_id.to_owned(), |d| d.name)
}

/// Paired devices; empty while off.
pub(crate) fn devices(cx: &App) -> Vec<DeviceInfo> {
    server(cx).map(|s| s.devices()).unwrap_or_default()
}

/// Forgets a device and closes its connections. True when it existed.
/// Forgets a device's passkeys (a lost or reset phone keeps its pairing but unlocks with the PIN).
pub(crate) fn clear_passkeys(device_id: &str, cx: &App) {
    if let Some(server) = server(cx) {
        server.clear_passkeys(device_id);
    }
}

pub(crate) fn revoke(device_id: &str, cx: &mut App) -> bool {
    let Some(server) = server(cx) else {
        return false;
    };
    let revoked = server.revoke(device_id);
    notify_settings(cx);
    revoked
}

// ---- panes ------------------------------------------------------------------------------------

/// Adds a new Claude pane to the served list; it leaves when the chat is released.
pub(crate) fn register(chat: &Entity<ChatPanel>, cx: &mut App) {
    if !cx.has_global::<Glue>() {
        return;
    }
    let entity = chat.entity_id();
    let changed = cx.subscribe(chat, |_, event: &ChatPanelEvent, cx| {
        if *event == ChatPanelEvent::Changed {
            panel_changed(cx);
        }
    });
    let released = cx.observe_release(chat, move |_, cx| {
        cx.defer(move |cx| unregister(entity, cx));
    });
    let glue = cx.global_mut::<Glue>();
    glue.next_panel += 1;
    let n = glue.next_panel;
    let mut chat_id = new_chat_id(n);
    while glue.entries.iter().any(|e| e.chat_id == chat_id) {
        chat_id = new_chat_id(n);
    }
    glue.entries.push(Entry {
        id: format!("pane-{n}"),
        chat_id,
        entity,
        panel: chat.downgrade(),
        poke: false,
        _subs: [changed, released],
    });
    push_panels(cx);
}

fn unregister(entity: EntityId, cx: &mut App) {
    cx.global_mut::<Glue>()
        .entries
        .retain(|e| e.entity != entity);
    push_panels(cx);
}

/// `c-` and 12 lowercase hex characters, from the std hasher's random keys.
fn new_chat_id(n: u64) -> String {
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(n);
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    h.write_u128(nanos);
    format!("c-{:012x}", h.finish() & 0xffff_ffff_ffff)
}

/// Title, state or session of a pane moved.
fn panel_changed(cx: &mut App) {
    if server(cx).is_none() {
        return;
    }
    push_panels(cx);
    flush_pending(cx);
}

fn panels(cx: &App) -> Vec<Panel> {
    cx.global::<Glue>()
        .entries
        .iter()
        .filter_map(|e| Some(panel_of(e, e.panel.upgrade()?.read(cx))))
        .collect()
}

fn panel_of(entry: &Entry, chat: &ChatPanel) -> Panel {
    Panel {
        id: entry.id.clone(),
        chat_id: entry.chat_id.clone(),
        cwd: chat.cwd().display().to_string(),
        title: chat.title().map(str::to_owned),
        session_id: chat.session_id().map(str::to_owned),
        status: chat.remote_status(),
    }
}

/// Sends the pane list; the server pushes `remotePanels` only when it changed.
fn push_panels(cx: &mut App) {
    if let Some(server) = server(cx) {
        server.set_panels(panels(cx));
    }
}

struct Found {
    id: String,
    chat_id: String,
    chat: Entity<ChatPanel>,
}

fn find_panel(panel_id: &str, cx: &App) -> Option<Found> {
    let entry = cx
        .global::<Glue>()
        .entries
        .iter()
        .find(|e| e.id == panel_id)?;
    Some(Found {
        id: entry.id.clone(),
        chat_id: entry.chat_id.clone(),
        chat: entry.panel.upgrade()?,
    })
}

// ---- chat events ------------------------------------------------------------------------------

/// A sidecar started: while the server runs, its chat events are forwarded.
pub(crate) fn sidecar_started(sidecar: &Sidecar, cx: &mut App) {
    if server(cx).is_some() {
        tap(sidecar, cx);
    }
}

fn tap(sidecar: &Sidecar, cx: &mut App) {
    let events = sidecar.tap_raw();
    let task = cx.spawn(async move |cx| {
        while let Ok(first) = events.recv().await {
            let mut batch = vec![first];
            while let Ok(more) = events.try_recv() {
                batch.push(more);
            }
            cx.update(|cx| {
                for raw in batch {
                    on_raw(raw, cx);
                }
            });
        }
    });
    // Replacing the old task drops its receiver, which ends that tap.
    cx.global_mut::<Glue>().tap = Some(task);
}

fn on_raw(raw: RawEvent, cx: &mut App) {
    let Some(server) = server(cx) else {
        return;
    };
    match panel_of_chat(&raw.chat_id, cx) {
        Some(panel_id) => {
            flush_pending_for(&raw.chat_id, &panel_id, &server, cx);
            publish(&server, &panel_id, raw.event, cx);
        }
        None => {
            let pending = &mut cx.global_mut::<Glue>().pending;
            match pending.iter_mut().find(|(id, _)| *id == raw.chat_id) {
                Some((_, events)) => {
                    if events.len() < PENDING_EVENTS {
                        events.push(raw.event);
                    }
                }
                None => {
                    if pending.len() >= PENDING_CHATS {
                        pending.pop_front();
                    }
                    pending.push_back((raw.chat_id, vec![raw.event]));
                }
            }
        }
    }
}

/// The pane whose running chat has the sidecar id `sidecar_chat`.
fn panel_of_chat(sidecar_chat: &str, cx: &App) -> Option<String> {
    cx.global::<Glue>()
        .entries
        .iter()
        .find(|e| {
            e.panel
                .upgrade()
                .is_some_and(|p| p.read(cx).sidecar_chat_id() == Some(sidecar_chat))
        })
        .map(|e| e.id.clone())
}

fn flush_pending(cx: &mut App) {
    let Some(server) = server(cx) else {
        return;
    };
    let chats: Vec<String> = cx
        .global::<Glue>()
        .pending
        .iter()
        .map(|(id, _)| id.clone())
        .collect();
    for chat in chats {
        if let Some(panel_id) = panel_of_chat(&chat, cx) {
            flush_pending_for(&chat, &panel_id, &server, cx);
        }
    }
}

fn flush_pending_for(sidecar_chat: &str, panel_id: &str, server: &Remote, cx: &mut App) {
    let pending = &mut cx.global_mut::<Glue>().pending;
    let Some(i) = pending.iter().position(|(id, _)| id == sidecar_chat) else {
        return;
    };
    let events = pending.remove(i).map(|(_, e)| e).unwrap_or_default();
    for event in events {
        publish(server, panel_id, event, cx);
    }
}

fn publish(server: &Remote, panel_id: &str, event: Value, cx: &mut App) {
    let state = event.get("kind").and_then(Value::as_str) == Some("state");
    server.publish(panel_id, event);
    if state
        && let Some(entry) = cx
            .global_mut::<Glue>()
            .entries
            .iter_mut()
            .find(|e| e.id == panel_id && e.poke)
    {
        entry.poke = false;
        server.resync(panel_id);
    }
}

/// The desktop user sent a message in this chat: paired phones reload its transcript.
pub(crate) fn desktop_sent(chat: EntityId, cx: &mut App) {
    let Some(server) = server(cx) else {
        return;
    };
    let Some(entry) = cx
        .global_mut::<Glue>()
        .entries
        .iter_mut()
        .find(|e| e.entity == chat)
    else {
        return;
    };
    entry.poke = true;
    server.resync(&entry.id);
}

// ---- phone requests ---------------------------------------------------------------------------

fn on_request(request: Request, cx: &mut App) {
    match request {
        Request::PairingAsked {
            pair_id,
            name,
            ip,
            tailscale,
            word,
        } => {
            let request = PairingRequest {
                pair_id,
                name,
                ip,
                tailscale: tailscale.map(|p| *p),
                word,
                asked: Instant::now(),
            };
            let requests = &mut cx.global_mut::<RemoteControl>().requests;
            requests.retain(|r| r.pair_id != request.pair_id);
            let dropped = (requests.len() >= MAX_PAIRING_REQUESTS).then(|| requests.remove(0));
            requests.push(request.clone());
            if let Some(old) = dropped {
                close_pairing(&old.pair_id, cx);
            }
            show_pairing_toast(&request, cx);
        }
        Request::PairingClosed { pair_id } => close_pairing(&pair_id, cx),
        Request::Changed => notify_settings(cx),
        Request::Action {
            device_id,
            panel_id,
            name,
            args,
            reply,
        } => {
            tracing::debug!(device = %device_id, %name, "remote action");
            let device = device_name(&device_id, cx);
            run_action(panel_id.as_deref(), &name, &args, &device, reply, cx);
        }
    }
}

/// What a pane-bound call checks against: the pane as it is now.
#[derive(Debug, Clone)]
struct Facts {
    chat_id: String,
    cwd: String,
    session_id: Option<String>,
}

/// One phone call on a pane, with its arguments checked.
#[derive(Debug)]
enum Command {
    Send {
        text: String,
        images: Vec<Image>,
    },
    Interrupt,
    Answer {
        prompt_id: String,
        answer: PromptAnswer,
    },
    Configure(Config),
    /// Close the desktop tab (its Claude process ends).
    ClosePanel,
    /// The folder's past sessions.
    Sessions,
    /// New chat (None) or resume a session of the folder.
    Switch(Option<String>),
    /// The folder's open board plans.
    Plans,
    /// More card titles of one column of an open plan.
    PlanCards {
        plan_id: String,
        column: String,
        offset: usize,
    },
    /// A sidecar call on the pane's running chat: its name and the arguments after the chat id.
    Sidecar {
        name: &'static str,
        args: Vec<Value>,
    },
    FindFiles(String),
    Page {
        session_id: String,
        limit: usize,
        before: Option<u64>,
        agent: Option<String>,
    },
    Block {
        session_id: String,
        block: transcript::Ref,
        agent: Option<String>,
    },
}

fn run_action(
    panel_id: Option<&str>,
    name: &str,
    args: &[Value],
    device: &str,
    reply: ActionReply,
    cx: &mut App,
) {
    match name {
        "remoteFolders" => return folders(args, reply, cx),
        "remoteOpenPanel" => return open_panel(args, reply, cx),
        "chatModelsCached" => {
            let models = cx.global::<Glue>().models.clone();
            return reply.send(Ok(models.unwrap_or_else(|| json!([]))));
        }
        _ => {}
    }
    let Some(found) = panel_id.and_then(|id| find_panel(id, cx)) else {
        return reply.send(Err(ActionError::unknown_chat()));
    };
    let facts = {
        let chat = found.chat.read(cx);
        Facts {
            chat_id: found.chat_id.clone(),
            cwd: chat.cwd().display().to_string(),
            session_id: chat.session_id().map(str::to_owned),
        }
    };
    match parse_command(name, args, &facts) {
        Ok(command) => run_command(command, &found, facts, device, reply, cx),
        Err(err) => {
            tracing::debug!(panel = %found.id, %name, %err, "remote action refused");
            reply.send(Err(err));
        }
    }
}

fn run_command(
    command: Command,
    found: &Found,
    facts: Facts,
    device: &str,
    reply: ActionReply,
    cx: &mut App,
) {
    let chat = found.chat.clone();
    let done = |r: Result<(), String>| r.map(|()| Value::Null).map_err(ActionError::failed);
    match command {
        Command::Send { text, images } => {
            let device = device.to_owned();
            let sent = chat.update(cx, |c, cx| c.remote_send(text, images, device, cx));
            reply.send(done(sent));
        }
        Command::Interrupt => {
            chat.update(cx, |c, cx| c.remote_interrupt(cx));
            reply.send(Ok(Value::Null));
        }
        Command::Answer { prompt_id, answer } => {
            let answered = chat.update(cx, |c, cx| c.remote_answer(&prompt_id, answer, cx));
            if answered.is_ok() {
                let folder = folder_name(&facts.cwd);
                phone_toast(
                    format!(
                        "\u{201c}{device}\u{201d} answered a prompt in the Claude tab at {folder}."
                    ),
                    cx,
                );
            }
            reply.send(done(answered));
        }
        Command::Configure(config) => {
            chat.update(cx, |c, cx| c.remote_configure(config, cx));
            reply.send(Ok(Value::Null));
        }
        Command::ClosePanel => {
            let id = chat.entity_id();
            let open: Vec<(AnyWindowHandle, WeakEntity<Workspace>)> = cx
                .try_global::<super::OpenWorkspaces>()
                .map(|o| o.0.clone())
                .unwrap_or_default();
            let closed = open.into_iter().any(|(handle, ws)| {
                let Some(ws) = ws.upgrade() else {
                    return false;
                };
                handle
                    .update(cx, |_, window, cx| {
                        ws.update(cx, |ws, cx| ws.close_remote_chat(id, window, cx))
                    })
                    .unwrap_or(false)
            });
            if closed {
                phone_toast(
                    format!(
                        "\u{201c}{device}\u{201d} closed the Claude tab at {}.",
                        folder_name(&facts.cwd)
                    ),
                    cx,
                );
                reply.send(Ok(Value::Null));
            } else {
                reply.send(Err(ActionError::failed("The tab was not found.")));
            }
        }
        Command::Sessions => {
            let (cwd, current) = chat.read(cx).remote_session_facts();
            let read = cx
                .background_executor()
                .spawn(async move { transcript::recent_sessions(&cwd, MAX_SESSIONS) });
            cx.spawn(async move |_| {
                let list: Vec<Value> = read
                    .await
                    .into_iter()
                    .map(|(id, at, title)| {
                        json!({"sessionId": id, "at": at, "title": title, "current": Some(&id) == current.as_ref()})
                    })
                    .collect();
                reply.send(Ok(json!(list)));
            })
            .detach();
        }
        Command::Switch(resume) => {
            let (cwd, _) = chat.read(cx).remote_session_facts();
            let device = device.to_owned();
            let folder = folder_name(&facts.cwd);
            // Only a session of this folder may be resumed: the id is looked up in the folder's own list.
            let known = {
                let resume = resume.clone();
                cx.background_executor().spawn(async move {
                    resume.is_none_or(|id| {
                        transcript::recent_sessions(&cwd, MAX_SESSIONS)
                            .iter()
                            .any(|(s, _, _)| *s == id)
                    })
                })
            };
            cx.spawn(async move |cx| {
                if !known.await {
                    return reply.send(Err(ActionError::bad_request(
                        "sessionId is not a session of this folder",
                    )));
                }
                let what = if resume.is_some() {
                    "resumed a session"
                } else {
                    "started a new chat"
                };
                cx.update(|cx| {
                    chat.update(cx, |c, cx| c.remote_switch(resume, cx));
                    phone_toast(
                        format!("\u{201c}{device}\u{201d} {what} in the Claude tab at {folder}."),
                        cx,
                    );
                });
                reply.send(Ok(Value::Null));
            })
            .detach();
        }
        Command::Plans => {
            reply.send(Ok(json!(chat.read(cx).remote_plans())));
        }
        Command::PlanCards {
            plan_id,
            column,
            offset,
        } => {
            let cards = chat.read(cx).remote_plan_cards(&plan_id, &column, offset);
            reply.send(cards.map(|c| json!(c)).ok_or_else(|| {
                ActionError::bad_request("this plan is not open on the folder's board")
            }));
        }
        Command::Sidecar { name, args } => sidecar_call(name, args, &chat, reply, cx),
        Command::FindFiles(query) => {
            let found = chat.update(cx, |c, cx| c.remote_find_files(query, cx));
            cx.spawn(async move |_| reply.send(Ok(json!(found.await))))
                .detach();
        }
        Command::Page {
            session_id,
            limit,
            before,
            agent,
        } => {
            let read = cx.background_executor().spawn(async move {
                read_page(&facts.cwd, &session_id, limit, before, agent.as_deref())
            });
            cx.spawn(async move |_| reply.send(Ok(read.await))).detach();
        }
        Command::Block {
            session_id,
            block,
            agent,
        } => {
            let read = cx.background_executor().spawn(async move {
                read_block(&facts.cwd, &session_id, &block, agent.as_deref())
            });
            cx.spawn(async move |_| reply.send(Ok(read.await))).detach();
        }
    }
}

/// Calls the sidecar for the pane's running chat. A pane that is not running answers what an
/// empty chat would, or `failed` for calls that need a running chat.
fn sidecar_call(
    name: &'static str,
    args: Vec<Value>,
    chat: &Entity<ChatPanel>,
    reply: ActionReply,
    cx: &mut App,
) {
    let Some((sidecar, chat_id)) = chat.read(cx).running_chat() else {
        return reply.send(idle_answer(name, cx.global::<Glue>().models.clone()));
    };
    let mut all = vec![Value::String(chat_id)];
    all.extend(args);
    cx.spawn(async move |cx| {
        let result = sidecar.call::<Value>(name, Value::Array(all)).await;
        if name == "chatModels"
            && let Ok(models) = &result
            && models.is_array()
        {
            let models = models.clone();
            cx.update(|cx| cx.global_mut::<Glue>().models = Some(models));
        }
        reply.send(result.map_err(|err| host_error(&err)));
    })
    .detach();
}

/// The answer of a sidecar call on a pane whose chat never started (or was closed).
fn idle_answer(name: &str, models: Option<Value>) -> Result<Value, ActionError> {
    match name {
        "chatCommands" | "chatMcpStatus" => Ok(json!([])),
        "chatModels" => Ok(models.unwrap_or_else(|| json!([]))),
        "chatUsage" => Ok(Value::Null),
        _ => Err(ActionError::failed("The chat is not running.")),
    }
}

fn host_error(err: &HostError) -> ActionError {
    ActionError::new(err.code(), err.to_string())
}

// ---- checks -----------------------------------------------------------------------------------

fn bad<T>(message: impl Into<String>) -> Result<T, ActionError> {
    Err(ActionError::bad_request(message))
}

fn js_len(s: &str) -> usize {
    s.encode_utf16().count()
}

fn is_safe_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// `<prefix>[a-z0-9]{6,32}`.
fn is_short_id(s: &str, prefix: &str) -> bool {
    s.strip_prefix(prefix).is_some_and(|rest| {
        (6..=32).contains(&rest.len())
            && rest
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    })
}

fn is_model(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter().all(|c| {
            c.is_ascii_lowercase()
                || c.is_ascii_digit()
                || matches!(c, b'.' | b'_' | b'-' | b'[' | b']')
        })
}

fn unknown_key(o: &Map<String, Value>, allowed: &[&str], what: &str) -> Result<(), ActionError> {
    if o.keys().any(|k| !allowed.contains(&k.as_str())) {
        return bad(format!("{what} has an unknown field"));
    }
    Ok(())
}

fn opt_str<'a>(o: &'a Map<String, Value>, key: &str) -> Result<Option<&'a str>, ActionError> {
    match o.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => bad(format!("{key} must be text")),
    }
}

fn decision(s: &str) -> Option<Decision> {
    Some(match s {
        "allow-once" => Decision::AllowOnce,
        "allow-session" => Decision::AllowSession,
        "deny" => Decision::Deny,
        "plan-auto-edits" => Decision::PlanAutoEdits,
        "plan-manual" => Decision::PlanManual,
        "answer" => Decision::Answer,
        _ => return None,
    })
}

/// Checks a pane-bound call and that it names this pane: its chat id, its folder or its current
/// session. The server checked the shapes already; this repeats the checks the pane relies on.
fn parse_command(name: &str, args: &[Value], facts: &Facts) -> Result<Command, ActionError> {
    let arg = |i: usize| args.get(i).unwrap_or(&Value::Null);
    let owner = arg(0).as_str();
    match name {
        "chatSend" | "chatInterrupt" | "chatAnswerPrompt" | "chatConfigure" | "chatModels"
        | "chatCommands" | "chatUsage" | "chatStopTask" | "chatBackgroundTask"
        | "chatMcpStatus" | "remoteClosePanel" | "chatSessions" | "chatSwitch" | "chatPlans"
        | "chatPlanCards" => {
            if owner != Some(facts.chat_id.as_str()) {
                return Err(ActionError::unknown_chat());
            }
        }
        "chatFindFiles" => {
            if owner != Some(facts.cwd.as_str()) {
                return Err(ActionError::unknown_chat());
            }
        }
        "getTranscriptPage" | "getTranscriptBlock" => {
            if owner.is_none() || owner != facts.session_id.as_deref() {
                return Err(ActionError::new(
                    "unknown-chat",
                    "no open pane runs this session",
                ));
            }
        }
        _ => return Err(ActionError::not_allowed(name)),
    }
    let sidecar = |name: &'static str, args: Vec<Value>| Ok(Command::Sidecar { name, args });
    match name {
        "chatSend" => parse_input(arg(1)),
        "chatInterrupt" => Ok(Command::Interrupt),
        "chatAnswerPrompt" => {
            let Some(prompt_id) = arg(1).as_str().filter(|s| is_short_id(s, "p-")) else {
                return bad("promptId must be a prompt id");
            };
            Ok(Command::Answer {
                prompt_id: prompt_id.to_owned(),
                answer: parse_answer(arg(2))?,
            })
        }
        "chatConfigure" => parse_config(arg(1)).map(Command::Configure),
        "remoteClosePanel" => Ok(Command::ClosePanel),
        "chatSessions" => Ok(Command::Sessions),
        "chatPlans" => Ok(Command::Plans),
        "chatPlanCards" => {
            let (Some(plan_id), Some(column), Some(offset)) = (
                arg(1).as_str().filter(|s| is_short_id(s, "p-")),
                arg(2).as_str(),
                arg(3).as_u64().and_then(|n| usize::try_from(n).ok()),
            ) else {
                return bad("chatPlanCards takes a plan id, a column and an offset");
            };
            Ok(Command::PlanCards {
                plan_id: plan_id.to_owned(),
                column: column.to_owned(),
                offset,
            })
        }
        "chatSwitch" => match arg(1) {
            Value::Null => Ok(Command::Switch(None)),
            Value::String(id) if is_safe_id(id) => Ok(Command::Switch(Some(id.clone()))),
            _ => bad("sessionId must be a session id"),
        },
        "chatModels" => sidecar("chatModels", vec![]),
        "chatCommands" => sidecar("chatCommands", vec![]),
        "chatUsage" => sidecar("chatUsage", vec![]),
        "chatMcpStatus" => sidecar("chatMcpStatus", vec![]),
        "chatStopTask" => match arg(1).as_str().filter(|s| is_safe_id(s)) {
            Some(task) => sidecar("chatStopTask", vec![json!(task)]),
            None => bad("taskId must be a task id"),
        },
        "chatBackgroundTask" => match arg(1) {
            Value::Null => sidecar("chatBackgroundTask", vec![]),
            Value::String(id) if is_safe_id(id) => sidecar("chatBackgroundTask", vec![json!(id)]),
            _ => bad("toolUseId must be a task id"),
        },
        "chatFindFiles" => match arg(1).as_str() {
            Some(q) if js_len(q) <= MAX_FILE_QUERY && !q.chars().any(char::is_control) => {
                Ok(Command::FindFiles(q.to_owned()))
            }
            _ => bad("query must be short text"),
        },
        "getTranscriptPage" => {
            let Some(o) = arg(1).as_object() else {
                return bad("request must be an object");
            };
            unknown_key(o, &["limit", "before", "agentId"], "request")?;
            let limit = o
                .get("limit")
                .and_then(Value::as_u64)
                .filter(|n| (1..=MAX_TRANSCRIPT_PAGE).contains(n));
            let Some(limit) = limit else {
                return bad(format!("limit must be 1 to {MAX_TRANSCRIPT_PAGE}"));
            };
            let before = match o.get("before") {
                None | Some(Value::Null) => None,
                Some(v) => match v.as_u64() {
                    Some(n) => Some(n),
                    None => return bad("before must be a byte offset"),
                },
            };
            Ok(Command::Page {
                session_id: facts.session_id.clone().unwrap_or_default(),
                limit: usize::try_from(limit).unwrap_or(1),
                before,
                agent: agent_id(o.get("agentId").unwrap_or(&Value::Null))?,
            })
        }
        "getTranscriptBlock" => {
            let Ok(block) = serde_json::from_value::<transcript::Ref>(arg(1).clone()) else {
                return bad("ref must be a transcript ref");
            };
            Ok(Command::Block {
                session_id: facts.session_id.clone().unwrap_or_default(),
                block,
                agent: agent_id(arg(2))?,
            })
        }
        _ => Err(ActionError::not_allowed(name)),
    }
}

fn agent_id(v: &Value) -> Result<Option<String>, ActionError> {
    match v {
        Value::Null => Ok(None),
        Value::String(s) if is_safe_id(s) => Ok(Some(s.clone())),
        _ => bad("agentId has an invalid format"),
    }
}

fn parse_input(v: &Value) -> Result<Command, ActionError> {
    let Some(o) = v.as_object() else {
        return bad("input must be an object");
    };
    unknown_key(o, &["text", "images"], "input")?;
    let Some(text) = o
        .get("text")
        .and_then(Value::as_str)
        .filter(|t| js_len(t) <= MAX_INPUT_TEXT)
    else {
        return bad(format!(
            "text must be a string of at most {MAX_INPUT_TEXT} characters"
        ));
    };
    let mut images = Vec::new();
    match o.get("images") {
        None | Some(Value::Null) => {}
        Some(Value::Array(list)) if list.len() <= MAX_INPUT_IMAGES => {
            for img in list {
                let media = img.get("mediaType").and_then(Value::as_str);
                let data = img.get("data").and_then(Value::as_str);
                match (media, data) {
                    (Some(m), Some(d))
                        if IMAGE_TYPES.contains(&m)
                            && !d.is_empty()
                            && d.len() <= MAX_IMAGE_BASE64
                            && d.bytes().all(|b| {
                                b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=')
                            }) =>
                    {
                        images.push(Image {
                            media_type: m.to_owned(),
                            data: d.to_owned(),
                        });
                    }
                    _ => return bad("each image must be {mediaType, data} within the limits"),
                }
            }
        }
        Some(_) => {
            return bad(format!(
                "images must be a list of at most {MAX_INPUT_IMAGES}"
            ));
        }
    }
    if text.trim().is_empty() && images.is_empty() {
        return bad("input is empty");
    }
    Ok(Command::Send {
        text: text.to_owned(),
        images,
    })
}

fn parse_answer(v: &Value) -> Result<PromptAnswer, ActionError> {
    let Some(o) = v.as_object() else {
        return bad("answer must be an object");
    };
    unknown_key(o, &["decision", "message", "answers"], "answer")?;
    let Some(decision) = o.get("decision").and_then(Value::as_str).and_then(decision) else {
        return bad("decision is not known");
    };
    let message = opt_str(o, "message")?;
    if message.is_some_and(|m| js_len(m) > MAX_ANSWER_TEXT) {
        return bad("message is too long");
    }
    let answers = match o.get("answers") {
        None | Some(Value::Null) => None,
        Some(Value::Object(map)) if map.len() <= MAX_ANSWERS => {
            let mut out = BTreeMap::new();
            for (q, a) in map {
                match a.as_str() {
                    Some(a) if js_len(q) <= MAX_ANSWER_TEXT && js_len(a) <= MAX_ANSWER_TEXT => {
                        out.insert(q.clone(), a.to_owned());
                    }
                    _ => return bad("each answer must be short text"),
                }
            }
            Some(out)
        }
        Some(_) => return bad(format!("answers must be at most {MAX_ANSWERS} texts")),
    };
    if decision == Decision::Answer && answers.is_none() {
        return bad("an answer needs answers");
    }
    Ok(PromptAnswer {
        decision,
        message: message.map(str::to_owned),
        answers,
    })
}

/// Model, effort and mode; never bypass-permissions.
fn parse_config(v: &Value) -> Result<Config, ActionError> {
    let Some(o) = v.as_object() else {
        return bad("config must be an object");
    };
    unknown_key(o, &["model", "effort", "mode"], "config")?;
    let model = opt_str(o, "model")?;
    if model.is_some_and(|m| !is_model(m)) {
        return bad("model must be a model alias or id");
    }
    let effort = opt_str(o, "effort")?;
    if effort.is_some_and(|e| !EFFORTS.contains(&e)) {
        return bad("effort is not known");
    }
    let mode = match opt_str(o, "mode")? {
        None => None,
        Some(m) => match phone_mode(m) {
            Some(mode) => Some(mode),
            None => return bad("mode must be default, acceptEdits, plan or auto"),
        },
    };
    if model.is_none() && effort.is_none() && mode.is_none() {
        return bad("config must change model, effort or mode");
    }
    Ok(Config {
        model: model.map(str::to_owned),
        effort: effort.map(str::to_owned),
        mode,
    })
}

/// An absolute local folder path: no UNC or device paths (opening one makes Windows contact
/// another host), no `.` / `..` parts and, on Windows, no `:` after the drive.
fn check_local_dir(s: &str) -> Result<PathBuf, ActionError> {
    if s.is_empty() || js_len(s) > PATH_MAX || s.chars().any(char::is_control) {
        return bad("the folder must be a path");
    }
    if s.starts_with("\\\\") || s.starts_with("//") || s.starts_with("\\/") || s.starts_with("/\\")
    {
        return bad("the folder must be a local path");
    }
    let absolute = if cfg!(windows) {
        let b = s.as_bytes();
        b.len() >= 3
            && b[0].is_ascii_alphabetic()
            && b[1] == b':'
            && (b[2] == b'\\' || b[2] == b'/')
            && !s[2..].contains(':')
    } else {
        s.starts_with('/')
    };
    if !absolute {
        return bad("the folder must be an absolute path");
    }
    if s.split(['/', '\\']).any(|part| part == "." || part == "..") {
        return bad("the folder must not contain . or ..");
    }
    Ok(PathBuf::from(s))
}

// ---- folders ----------------------------------------------------------------------------------

/// `remoteFolders`: the trusted and open folders, or the subfolders of a trusted one.
fn folders(args: &[Value], reply: ActionReply, cx: &mut App) {
    let path = match args.first() {
        None | Some(Value::Null) => None,
        Some(v) => match v.as_str().map(check_local_dir) {
            Some(Ok(path)) => Some(path),
            Some(Err(err)) => return reply.send(Err(err)),
            None => return reply.send(bad("path must be a folder path")),
        },
    };
    let maomi = settings::config(cx).claude.trusted_folders;
    let open: Vec<PathBuf> = cx
        .global::<Glue>()
        .entries
        .iter()
        .filter_map(|e| Some(e.panel.upgrade()?.read(cx).cwd().to_owned()))
        .collect();
    let read = cx.background_executor().spawn(async move {
        match path {
            None => Ok(folder_roots(&maomi, &open)),
            Some(path) => browse(&path, &maomi),
        }
    });
    cx.spawn(async move |_| reply.send(read.await)).detach();
}

/// Folders Claude Code trusts (`projects[folder].hasTrustDialogAccepted` in `~/.claude.json`).
fn claude_trusted(claude: &Value) -> Vec<PathBuf> {
    claude
        .get("projects")
        .and_then(Value::as_object)
        .map(|projects| {
            projects
                .iter()
                .filter(|(_, p)| {
                    p.get("hasTrustDialogAccepted").and_then(Value::as_bool) == Some(true)
                })
                .map(|(folder, _)| native(folder))
                .collect()
        })
        .unwrap_or_default()
}

/// Claude Code writes `/`; Windows shows `\`.
fn native(path: &str) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(path.replace('/', "\\"))
    } else {
        PathBuf::from(path)
    }
}

fn folder_key(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let text = text.trim_end_matches('/');
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text.to_owned()
    }
}

/// Only paths the phone may send back, checked before the disk is touched.
fn usable(path: &Path) -> bool {
    check_local_dir(&path.display().to_string()).is_ok() && path.is_dir()
}

fn folder_roots(maomi: &[PathBuf], open: &[PathBuf]) -> Value {
    let claude = trust::claude_json_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|text| serde_json::from_str::<Value>(&text).ok());
    let mut trusted: Vec<PathBuf> = maomi.to_vec();
    trusted.extend(claude.as_ref().map(claude_trusted).unwrap_or_default());
    let mut seen = HashSet::new();
    let mut roots = Vec::new();
    for path in &trusted {
        // Drive roots and the home folder trust nothing for the phone, so they are not offered.
        if usable(path) && trust::is_trusted_remote(path, maomi) && seen.insert(folder_key(path)) {
            roots.push(root_json(path, "trusted"));
        }
    }
    for path in open {
        if !seen.contains(&folder_key(path)) && usable(path) && real_trusted(path, maomi).is_ok() {
            seen.insert(folder_key(path));
            roots.push(root_json(path, "open"));
        }
    }
    json!({ "roots": roots })
}

fn root_json(path: &Path, kind: &str) -> Value {
    let label = path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    json!({ "path": path.display().to_string(), "label": label, "kind": kind })
}

/// The subfolders of a trusted folder, and its parent when that is trusted too.
fn browse(path: &Path, maomi: &[PathBuf]) -> Result<Value, ActionError> {
    real_trusted(path, maomi)?;
    let mut out = json!({ "path": path.display().to_string(), "dirs": list_dirs(path) });
    if let Some(parent) = path
        .parent()
        .filter(|p| usable(p) && real_trusted(p, maomi).is_ok())
    {
        out["parent"] = json!(parent.display().to_string());
    }
    Ok(out)
}

/// `path` is a folder the phone may use: trusted (see [`trust::is_trusted_remote`]) both as written and where it
/// really is. A link or junction inside a trusted folder can point anywhere, including `\\host\share`, which
/// would make Windows contact another host.
fn real_trusted(path: &Path, maomi: &[PathBuf]) -> Result<(), ActionError> {
    if !trust::is_trusted_remote(path, maomi) {
        return Err(ActionError::untrusted());
    }
    let real = std::fs::canonicalize(path)
        .ok()
        .filter(|p| p.is_dir())
        .ok_or_else(|| ActionError::failed("The folder was not found."))?;
    let real = local_path(real).ok_or_else(ActionError::untrusted)?;
    if !trust::is_trusted_remote(&real, maomi) {
        return Err(ActionError::untrusted());
    }
    Ok(())
}

/// A canonical path as a plain local path: Windows' `\\?\` prefix dropped; None for a network path.
fn local_path(real: PathBuf) -> Option<PathBuf> {
    if !cfg!(windows) {
        return Some(real);
    }
    let text = real.to_string_lossy();
    if text.starts_with(r"\\?\UNC\") {
        return None;
    }
    let plain = text.strip_prefix(r"\\?\").unwrap_or(&text);
    (!plain.starts_with(r"\\")).then(|| PathBuf::from(plain))
}

/// Folder names, hidden ones and links left out, sorted, at most [`MAX_DIRS`].
fn list_dirs(path: &Path) -> Vec<String> {
    let Ok(read) = std::fs::read_dir(path) else {
        return Vec::new();
    };
    let mut names: Vec<String> = read
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()) && !is_hidden(e))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| !n.starts_with('.'))
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    names.truncate(MAX_DIRS);
    names
}

#[cfg(windows)]
fn is_hidden(entry: &std::fs::DirEntry) -> bool {
    use std::os::windows::fs::MetadataExt as _;
    const HIDDEN_OR_SYSTEM: u32 = 0x2 | 0x4;
    entry
        .metadata()
        .is_ok_and(|m| m.file_attributes() & HIDDEN_OR_SYSTEM != 0)
}

#[cfg(not(windows))]
fn is_hidden(_: &std::fs::DirEntry) -> bool {
    false
}

// ---- open a pane ------------------------------------------------------------------------------

/// `remoteOpenPanel`: a Claude tab at a trusted, existing folder in the focused window.
fn open_panel(args: &[Value], reply: ActionReply, cx: &mut App) {
    let cwd = match args.first().and_then(Value::as_str).map(check_local_dir) {
        Some(Ok(cwd)) => cwd,
        Some(Err(err)) => return reply.send(Err(err)),
        None => return reply.send(bad("cwd must be a folder path")),
    };
    let maomi = settings::config(cx).claude.trusted_folders;
    let check = cx.background_executor().spawn({
        let cwd = cwd.clone();
        async move { real_trusted(&cwd, &maomi) }
    });
    cx.spawn(async move |cx| {
        let allowed = check.await;
        cx.update(|cx| match allowed {
            Ok(()) => reply.send(open_in_window(cwd, cx)),
            Err(err) => reply.send(Err(err)),
        });
    })
    .detach();
}

fn open_in_window(cwd: PathBuf, cx: &mut App) -> Result<Value, ActionError> {
    let (window, workspace) =
        focused_workspace(cx).ok_or_else(|| ActionError::failed("No window is open."))?;
    let chat = window
        .update(cx, |_, window, cx| {
            workspace.update(cx, |ws, cx| ws.open_remote_chat(cwd, window, cx))
        })
        .ok()
        .flatten()
        .ok_or_else(|| ActionError::failed("The tab did not open."))?;
    let entity = chat.entity_id();
    let glue = cx.global::<Glue>();
    let entry = glue
        .entries
        .iter()
        .find(|e| e.entity == entity)
        .ok_or_else(|| ActionError::failed("The tab did not open."))?;
    let panel = panel_of(entry, chat.read(cx));
    serde_json::to_value(panel).map_err(|err| ActionError::failed(err.to_string()))
}

/// The active window's workspace, else the newest open one.
fn focused_workspace(cx: &App) -> Option<(AnyWindowHandle, Entity<Workspace>)> {
    let open = cx.try_global::<super::OpenWorkspaces>()?;
    let live: Vec<(AnyWindowHandle, Entity<Workspace>)> = open
        .0
        .iter()
        .filter_map(|(handle, ws)| Some((*handle, ws.upgrade()?)))
        .collect();
    let active = cx.active_window();
    live.iter()
        .find(|(handle, _)| Some(*handle) == active)
        .or(live.last())
        .cloned()
}

// ---- transcripts ------------------------------------------------------------------------------

/// The session's transcript, or a subagent's own file; the agent id is passed on for subagent lines
/// kept inline in the main file.
fn transcript_file<'a>(
    cwd: &str,
    session_id: &str,
    agent: Option<&'a str>,
) -> (Option<PathBuf>, Option<&'a str>) {
    if let Some(agent) = agent
        && let Some(file) = transcript::subagent_path(cwd, session_id, agent)
    {
        return (Some(file), None);
    }
    (transcript::transcript_path(cwd, session_id), agent)
}

/// A `TranscriptPage`, or null when the file is missing.
fn read_page(
    cwd: &str,
    session_id: &str,
    limit: usize,
    before: Option<u64>,
    agent: Option<&str>,
) -> Value {
    match transcript_file(cwd, session_id, agent) {
        (Some(file), inline) if file.is_file() => {
            let page = transcript::read_page(&file, before, limit, inline);
            serde_json::to_value(&page).unwrap_or(Value::Null)
        }
        _ => Value::Null,
    }
}

fn read_block(cwd: &str, session_id: &str, block: &transcript::Ref, agent: Option<&str>) -> Value {
    let result = match transcript_file(cwd, session_id, agent) {
        (Some(file), _) if file.is_file() => transcript::read_block(&file, block),
        _ => Err("The transcript was not found.".to_owned()),
    };
    transcript::block_json(&result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> Facts {
        Facts {
            chat_id: "c-0123456789ab".into(),
            cwd: if cfg!(windows) {
                "C:\\work\\app".into()
            } else {
                "/work/app".into()
            },
            session_id: Some("sess-1".into()),
        }
    }

    fn code(name: &str, args: Value) -> String {
        let args = args.as_array().cloned().unwrap_or_default();
        parse_command(name, &args, &facts()).unwrap_err().code
    }

    fn ok(name: &str, args: Value) -> Command {
        let args = args.as_array().cloned().unwrap_or_default();
        parse_command(name, &args, &facts()).unwrap()
    }

    const CHAT: &str = "c-0123456789ab";

    #[test]
    fn chat_ids_are_unique_and_well_formed() {
        let a = new_chat_id(1);
        let b = new_chat_id(1);
        assert_ne!(a, b);
        for id in [a, b] {
            assert_eq!(id.len(), 14);
            assert!(
                id[2..]
                    .bytes()
                    .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
            );
        }
    }

    #[test]
    fn calls_only_touch_their_own_pane() {
        assert_eq!(
            code("chatInterrupt", json!(["c-ffffffffffff"])),
            "unknown-chat"
        );
        assert_eq!(
            code("chatSend", json!([42, {"text": "hi"}])),
            "unknown-chat"
        );
        assert_eq!(
            code("chatFindFiles", json!(["/elsewhere", "x"])),
            "unknown-chat"
        );
        assert_eq!(
            code("getTranscriptPage", json!(["sess-2", {"limit": 5}])),
            "unknown-chat"
        );
        assert!(matches!(
            ok("chatInterrupt", json!([CHAT])),
            Command::Interrupt
        ));
        let cwd = facts().cwd;
        assert!(matches!(
            ok("chatFindFiles", json!([cwd, "src"])),
            Command::FindFiles(q) if q == "src"
        ));
    }

    #[test]
    fn a_pane_without_a_session_serves_no_transcript() {
        let mut f = facts();
        f.session_id = None;
        let args = vec![json!("sess-1"), json!({"limit": 5})];
        assert_eq!(
            parse_command("getTranscriptPage", &args, &f)
                .unwrap_err()
                .code,
            "unknown-chat"
        );
    }

    #[test]
    fn names_outside_the_table_are_refused() {
        for name in [
            "chatMcpReconnect",
            "chatMcpToggle",
            "remotePanels",
            "sdkInstall",
            "",
        ] {
            assert_eq!(code(name, json!([CHAT])), "not-allowed", "{name}");
        }
    }

    #[test]
    fn configure_never_bypasses_permissions() {
        assert_eq!(
            code(
                "chatConfigure",
                json!([CHAT, {"mode": "bypassPermissions"}])
            ),
            "bad-request"
        );
        assert_eq!(code("chatConfigure", json!([CHAT, {}])), "bad-request");
        assert_eq!(
            code("chatConfigure", json!([CHAT, {"model": "Opus"}])),
            "bad-request"
        );
        assert_eq!(
            code("chatConfigure", json!([CHAT, {"x": 1}])),
            "bad-request"
        );
        let Command::Configure(c) = ok(
            "chatConfigure",
            json!([CHAT, {"mode": "plan", "effort": "high"}]),
        ) else {
            panic!("not a configure");
        };
        assert_eq!(c.mode, Some(maomi_chat::protocol::Mode::Plan));
        assert_eq!(c.effort.as_deref(), Some("high"));
        assert_eq!(c.model, None);
    }

    #[test]
    fn send_checks_input() {
        assert!(matches!(
            ok("chatSend", json!([CHAT, {"text": "hi"}])),
            Command::Send { text, images } if text == "hi" && images.is_empty()
        ));
        assert_eq!(
            code("chatSend", json!([CHAT, {"text": " "}])),
            "bad-request"
        );
        assert_eq!(
            code("chatSend", json!([CHAT, {"text": "x".repeat(100_001)}])),
            "bad-request"
        );
        let svg = json!({"mediaType": "image/svg+xml", "data": "aGk="});
        assert_eq!(
            code("chatSend", json!([CHAT, {"text": "x", "images": [svg]}])),
            "bad-request"
        );
        let png = json!({"mediaType": "image/png", "data": "aGk="});
        assert!(matches!(
            ok("chatSend", json!([CHAT, {"text": "", "images": [png]}])),
            Command::Send { images, .. } if images.len() == 1
        ));
    }

    #[test]
    fn answers_map_to_decisions() {
        let Command::Answer { prompt_id, answer } = ok(
            "chatAnswerPrompt",
            json!([CHAT, "p-abc123", {"decision": "deny", "message": "no"}]),
        ) else {
            panic!("not an answer");
        };
        assert_eq!(prompt_id, "p-abc123");
        assert_eq!(answer.decision, Decision::Deny);
        assert_eq!(answer.message.as_deref(), Some("no"));
        assert_eq!(
            code(
                "chatAnswerPrompt",
                json!([CHAT, "p-abc123", {"decision": "answer"}])
            ),
            "bad-request"
        );
        assert_eq!(
            code("chatAnswerPrompt", json!([CHAT, "x", {"decision": "deny"}])),
            "bad-request"
        );
        assert_eq!(
            code(
                "chatAnswerPrompt",
                json!([CHAT, "p-abc123", {"decision": "yolo"}])
            ),
            "bad-request"
        );
    }

    #[test]
    fn sidecar_calls_and_tasks() {
        assert!(matches!(
            ok("chatStopTask", json!([CHAT, "toolu_01"])),
            Command::Sidecar { name: "chatStopTask", args } if args == vec![json!("toolu_01")]
        ));
        assert_eq!(code("chatStopTask", json!([CHAT, "a/b"])), "bad-request");
        assert!(matches!(
            ok("chatBackgroundTask", json!([CHAT])),
            Command::Sidecar { name: "chatBackgroundTask", args } if args.is_empty()
        ));
        assert!(matches!(
            ok("chatModels", json!([CHAT])),
            Command::Sidecar {
                name: "chatModels",
                ..
            }
        ));
    }

    #[test]
    fn idle_panes_answer_empty_lists() {
        assert_eq!(idle_answer("chatCommands", None), Ok(json!([])));
        assert_eq!(idle_answer("chatMcpStatus", None), Ok(json!([])));
        assert_eq!(idle_answer("chatModels", Some(json!([1]))), Ok(json!([1])));
        assert_eq!(idle_answer("chatUsage", None), Ok(Value::Null));
        assert_eq!(
            idle_answer("chatStopTask", None).unwrap_err().code,
            "failed"
        );
    }

    #[test]
    fn transcript_requests() {
        assert!(matches!(
            ok(
                "getTranscriptPage",
                json!(["sess-1", {"limit": 50, "before": 10}])
            ),
            Command::Page {
                limit: 50,
                before: Some(10),
                agent: None,
                ..
            }
        ));
        assert_eq!(
            code("getTranscriptPage", json!(["sess-1", {"limit": 501}])),
            "bad-request"
        );
        assert_eq!(
            code(
                "getTranscriptPage",
                json!(["sess-1", {"limit": 5, "agentId": "../a"}])
            ),
            "bad-request"
        );
        let r = json!({"offset": 10, "block": -1, "part": "content"});
        assert!(matches!(
            ok("getTranscriptBlock", json!(["sess-1", r, "agent-1"])),
            Command::Block { agent: Some(a), .. } if a == "agent-1"
        ));
        let r = json!({"offset": 0, "block": 0, "part": "file"});
        assert_eq!(
            code("getTranscriptBlock", json!(["sess-1", r])),
            "bad-request"
        );
    }

    #[test]
    fn folder_paths_are_local_and_absolute() {
        for bad_path in [
            "",
            "relative",
            "\\\\server\\share",
            "//server/share",
            "/\\x",
        ] {
            assert!(check_local_dir(bad_path).is_err(), "{bad_path}");
        }
        if cfg!(windows) {
            assert!(check_local_dir("C:\\Users").is_ok());
            assert!(check_local_dir("C:/Users/me").is_ok());
            assert!(check_local_dir("C:\\a\\..\\b").is_err());
            assert!(check_local_dir("C:\\a:stream").is_err());
            assert!(check_local_dir("\\\\?\\C:\\a").is_err());
            assert!(check_local_dir("/home").is_err());
        } else {
            assert!(check_local_dir("/home").is_ok());
            assert!(check_local_dir("/a/./b").is_err());
        }
    }

    #[cfg(windows)]
    #[test]
    fn canonical_network_paths_are_refused() {
        assert_eq!(
            local_path(PathBuf::from(r"\\?\C:\Work\repo")),
            Some(PathBuf::from(r"C:\Work\repo"))
        );
        assert_eq!(local_path(PathBuf::from(r"\\?\UNC\host\share\x")), None);
        assert_eq!(local_path(PathBuf::from(r"\\host\share")), None);
    }

    #[test]
    fn trusted_folders_come_from_claude_json() {
        let claude = json!({"projects": {
            "f:/Work/Trusted": {"hasTrustDialogAccepted": true},
            "f:/Work/Seen": {"hasTrustDialogAccepted": false},
            "f:/Work/Other": {},
        }});
        assert_eq!(claude_trusted(&claude), vec![native("f:/Work/Trusted")]);
        assert!(claude_trusted(&json!({})).is_empty());
    }

    #[test]
    fn pairing_url_keeps_the_code_in_the_fragment() {
        let addr = ServedAddress {
            addr: "100.64.1.2:7317".parse().unwrap(),
            kind: AddressKind::Tailscale,
            url: "https://pc.tail.ts.net:7317".into(),
        };
        assert_eq!(
            pairing_url(&addr, "123456"),
            "https://pc.tail.ts.net:7317/#pair=123456"
        );
    }
}
