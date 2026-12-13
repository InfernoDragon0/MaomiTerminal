//! The chat sidecar process: Node running [`crate::SIDECAR_JS`]. One sidecar serves every
//! Claude tab of the app. Requests get replies by id; chat events go to the chat that
//! subscribed to them (events that arrive before the subscription are kept for it).

use std::collections::HashMap;
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use async_channel::{Receiver, Sender};
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::protocol::{EventMessage, RawEvent};

/// The script's file name in the data folder.
const SCRIPT_NAME: &str = "maomi-chat-host.mjs";
/// Events kept per chat id nobody subscribed to yet (the start reply races its first events).
const MAX_EARLY_EVENTS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HostError {
    /// Node.js was not found: the chat asks the user to install it.
    #[error("Node.js is not installed")]
    NoNode,
    #[error("the chat host stopped")]
    Stopped,
    #[error("{message}")]
    Io { message: String },
    /// The sidecar refused or failed a request; `code` is its error code (`no-cli`,
    /// `sdk-missing`, `unknown-chat`, …).
    #[error("{message}")]
    Request { code: String, message: String },
}

impl HostError {
    pub fn code(&self) -> &str {
        match self {
            HostError::NoNode => "no-node",
            HostError::Stopped => "stopped",
            HostError::Io { .. } => "io",
            HostError::Request { code, .. } => code,
        }
    }

    fn io(err: impl std::fmt::Display) -> Self {
        HostError::Io {
            message: err.to_string(),
        }
    }
}

/// Where the sidecar runs.
#[derive(Debug, Clone)]
pub struct SidecarOptions {
    pub node: PathBuf,
    /// The app's data folder; the script and the SDK install go here.
    pub data_dir: PathBuf,
    /// The user's `claude`; None = chats fail with `no-cli`.
    pub claude: Option<PathBuf>,
}

type Reply = Result<Value, HostError>;

struct Inner {
    stdin: Mutex<ChildStdin>,
    child: Mutex<Child>,
    next_id: AtomicU64,
    alive: AtomicBool,
    pending: Mutex<HashMap<u64, Sender<Reply>>>,
    chats: Mutex<Routes>,
    taps: Mutex<Taps>,
}

/// Receivers of [`Sidecar::tap_raw`].
#[derive(Default)]
struct Taps(Vec<Sender<RawEvent>>);

impl Taps {
    /// Hands a `chatEvent` line to every tap; taps whose receiver is gone are dropped.
    fn publish(&mut self, line: &Value) {
        if self.0.is_empty() {
            return;
        }
        let Some(raw) = RawEvent::from_line(line) else {
            return;
        };
        self.0.retain(|tx| tx.try_send(raw.clone()).is_ok());
    }
}

#[derive(Default)]
struct Routes {
    subscribed: HashMap<String, Sender<EventMessage>>,
    early: HashMap<String, Vec<EventMessage>>,
}

/// A running sidecar; dropping the last clone ends it (and every chat in it).
#[derive(Clone)]
pub struct Sidecar {
    inner: Arc<Inner>,
}

impl Sidecar {
    /// Writes the script to the data folder and starts Node on it.
    pub fn start(options: &SidecarOptions) -> Result<Self, HostError> {
        std::fs::create_dir_all(&options.data_dir).map_err(HostError::io)?;
        let script = options.data_dir.join(SCRIPT_NAME);
        // Rewritten only when it differs, so a second window does not race the first.
        if std::fs::read_to_string(&script).ok().as_deref() != Some(crate::SIDECAR_JS) {
            write_atomic(&script, crate::SIDECAR_JS).map_err(HostError::io)?;
        }
        let mut cmd = Command::new(&options.node);
        cmd.arg(&script)
            .current_dir(&options.data_dir)
            .env("MAOMI_CHAT_DATA", &options.data_dir)
            .env(
                "MAOMI_CLAUDE",
                options.claude.as_deref().unwrap_or(Path::new("")),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd.spawn().map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                HostError::NoNode
            } else {
                HostError::io(err)
            }
        })?;
        let stdin = child.stdin.take().ok_or(HostError::Stopped)?;
        let stdout = child.stdout.take().ok_or(HostError::Stopped)?;
        let inner = Arc::new(Inner {
            stdin: Mutex::new(stdin),
            child: Mutex::new(child),
            next_id: AtomicU64::new(1),
            alive: AtomicBool::new(true),
            pending: Mutex::new(HashMap::new()),
            chats: Mutex::new(Routes::default()),
            taps: Mutex::new(Taps::default()),
        });
        let reader = Arc::downgrade(&inner);
        std::thread::Builder::new()
            .name("maomi-chat-sidecar".into())
            .spawn(move || {
                for line in BufReader::new(stdout).lines() {
                    let Ok(line) = line else { break };
                    let Some(inner) = reader.upgrade() else {
                        return;
                    };
                    inner.on_line(&line);
                }
                if let Some(inner) = reader.upgrade() {
                    inner.on_exit();
                }
            })
            .map_err(HostError::io)?;
        Ok(Self { inner })
    }

    pub fn is_alive(&self) -> bool {
        self.inner.alive.load(Ordering::Relaxed)
    }

    /// Sends request `name` and waits for its reply.
    pub async fn call<T: DeserializeOwned>(&self, name: &str, args: Value) -> Result<T, HostError> {
        let (tx, rx) = async_channel::bounded(1);
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        if !self.is_alive() {
            return Err(HostError::Stopped);
        }
        lock(&self.inner.pending).insert(id, tx);
        let line = serde_json::json!({ "id": id, "name": name, "args": args });
        let sent = {
            let mut stdin = lock(&self.inner.stdin);
            writeln!(stdin, "{line}").and_then(|()| stdin.flush())
        };
        if sent.is_err() {
            lock(&self.inner.pending).remove(&id);
            return Err(HostError::Stopped);
        }
        let value = rx.recv().await.map_err(|_| HostError::Stopped)??;
        serde_json::from_value(value).map_err(HostError::io)
    }

    /// The events of `chat_id`, including any that arrived before this call.
    pub fn subscribe(&self, chat_id: &str) -> Receiver<EventMessage> {
        let (tx, rx) = async_channel::unbounded();
        let mut routes = lock(&self.inner.chats);
        for event in routes.early.remove(chat_id).unwrap_or_default() {
            _ = tx.try_send(event);
        }
        routes.subscribed.insert(chat_id.to_owned(), tx);
        rx
    }

    /// Every `chatEvent` of every chat as raw JSON, from now on. Independent of
    /// [`Sidecar::subscribe`]: the typed streams are unchanged. The channel is unbounded and
    /// ends when the sidecar exits; drop the receiver to stop the tap.
    pub fn tap_raw(&self) -> Receiver<RawEvent> {
        let (tx, rx) = async_channel::unbounded();
        lock(&self.inner.taps).0.push(tx);
        rx
    }

    /// Stops routing `chat_id`'s events (its tab closed).
    pub fn forget(&self, chat_id: &str) {
        let mut routes = lock(&self.inner.chats);
        routes.subscribed.remove(chat_id);
        routes.early.remove(chat_id);
    }
}

impl Inner {
    fn on_line(&self, line: &str) {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            tracing::warn!("chat sidecar wrote a line that is not JSON");
            return;
        };
        match value.get("type").and_then(Value::as_str) {
            Some("reply") => {
                let Some(id) = value.get("id").and_then(Value::as_u64) else {
                    return;
                };
                let Some(tx) = lock(&self.pending).remove(&id) else {
                    return;
                };
                let reply = if value.get("ok").and_then(Value::as_bool) == Some(true) {
                    Ok(value.get("result").cloned().unwrap_or(Value::Null))
                } else {
                    let error = value.get("error");
                    let field = |k: &str| {
                        error
                            .and_then(|e| e.get(k))
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned()
                    };
                    Err(HostError::Request {
                        code: field("code"),
                        message: field("message"),
                    })
                };
                _ = tx.try_send(reply);
            }
            Some("chatEvent") => {
                lock(&self.taps).publish(&value);
                match serde_json::from_value::<EventMessage>(value) {
                    Ok(event) => self.route(event),
                    Err(err) => tracing::warn!(%err, "chat event did not parse"),
                }
            }
            Some("log") => {
                let message = value.get("message").and_then(Value::as_str).unwrap_or("");
                if value.get("level").and_then(Value::as_str) == Some("warn") {
                    tracing::warn!(target: "maomi_chat::sidecar", "{message}");
                } else {
                    tracing::debug!(target: "maomi_chat::sidecar", "{message}");
                }
            }
            Some("ready") => tracing::debug!("chat sidecar ready"),
            _ => {}
        }
    }

    fn route(&self, event: EventMessage) {
        let mut routes = lock(&self.chats);
        if let Some(tx) = routes.subscribed.get(&event.chat_id) {
            if tx.try_send(event).is_err() {
                // The chat's view went away without forgetting it.
                tracing::debug!("chat events dropped: receiver closed");
            }
            return;
        }
        let early = routes.early.entry(event.chat_id.clone()).or_default();
        if early.len() < MAX_EARLY_EVENTS {
            early.push(event);
        }
    }

    fn on_exit(&self) {
        self.alive.store(false, Ordering::Relaxed);
        for (_, tx) in lock(&self.pending).drain() {
            _ = tx.try_send(Err(HostError::Stopped));
        }
        // Closing the senders ends each chat's event stream.
        lock(&self.chats).subscribed.clear();
        lock(&self.taps).0.clear();
        tracing::warn!("chat sidecar exited");
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        // Closing stdin ends the chats gracefully; kill makes sure the process goes.
        if let Ok(mut child) = self.child.lock() {
            _ = child.kill();
            _ = child.wait();
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

/// `node` on `PATH` (or the configured one when it exists).
pub fn find_node(configured: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = configured.filter(|p| p.is_file()) {
        return Some(path.to_owned());
    }
    find_on_path(if cfg!(windows) { "node.exe" } else { "node" })
}

/// The user's `claude`: on `PATH`, then the native installer's and npm's usual places.
/// `.cmd` shims are skipped: the SDK starts the executable directly.
pub fn find_claude(configured: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = configured.filter(|p| p.is_file()) {
        return Some(path.to_owned());
    }
    let exe = if cfg!(windows) {
        "claude.exe"
    } else {
        "claude"
    };
    if let Some(path) = find_on_path(exe) {
        return Some(path);
    }
    let home = std::env::home_dir()?;
    let mut candidates = vec![
        home.join(".local").join("bin").join(exe),
        home.join(".claude").join("local").join(exe),
    ];
    if let Some(appdata) = std::env::var_os("APPDATA") {
        // npm's global install: the SDK runs cli.js with Node.
        candidates.push(
            PathBuf::from(appdata)
                .join("npm")
                .join("node_modules")
                .join("@anthropic-ai")
                .join("claude-code")
                .join("cli.js"),
        );
    }
    candidates.into_iter().find(|p| p.is_file())
}

fn find_on_path(file: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(file))
        .find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::Event;

    #[test]
    fn early_events_are_kept_until_subscribed() {
        let mut routes = Routes::default();
        let event = EventMessage {
            chat_id: "c-1".into(),
            seq: 1,
            event: Event::Unknown,
        };
        routes
            .early
            .entry("c-1".into())
            .or_default()
            .push(event.clone());
        let (tx, rx) = async_channel::unbounded();
        for e in routes.early.remove("c-1").unwrap_or_default() {
            tx.try_send(e).unwrap();
        }
        assert_eq!(rx.try_recv().unwrap(), event);
    }

    #[test]
    fn raw_tap_gets_the_full_event_and_typed_parsing_is_unchanged() {
        let line = serde_json::json!({
            "type": "chatEvent", "chatId": "c-9", "seq": 4,
            "event": {"kind": "state", "state": "logged-out", "futureField": {"x": 1}}
        });
        let mut taps = Taps::default();
        let (tx, rx) = async_channel::unbounded();
        let (gone_tx, gone_rx) = async_channel::unbounded();
        taps.0.push(tx);
        taps.0.push(gone_tx);
        drop(gone_rx);
        taps.publish(&line);
        assert_eq!(taps.0.len(), 1, "a tap without receiver is dropped");
        let raw = rx.try_recv().unwrap();
        assert_eq!((raw.chat_id.as_str(), raw.seq), ("c-9", 4));
        assert_eq!(raw.event, line["event"]);
        // A line without the fields is ignored.
        taps.publish(&serde_json::json!({"type": "chatEvent"}));
        assert!(rx.try_recv().is_err());
        // The typed message still parses from the same line.
        let typed: EventMessage = serde_json::from_value(line).unwrap();
        assert_eq!(typed.seq, 4);
    }

    /// Starts the real sidecar when Node is installed (skipped otherwise) and checks a reply.
    #[test]
    fn real_sidecar_answers_sdk_status() {
        let Some(node) = find_node(None) else {
            return;
        };
        let data_dir = std::env::temp_dir().join(format!("maomi-chat-test-{}", std::process::id()));
        let sidecar = Sidecar::start(&SidecarOptions {
            node,
            data_dir: data_dir.clone(),
            claude: None,
        })
        .unwrap();
        let status: crate::protocol::SdkStatus =
            futures_lite_block_on(sidecar.call("sdkStatus", serde_json::json!([]))).unwrap();
        assert_eq!(status.status, "missing");
        let err = futures_lite_block_on(
            sidecar.call::<Value>("chatStart", serde_json::json!([{ "cwd": data_dir }])),
        )
        .unwrap_err();
        assert_eq!(err.code(), "no-cli");
        drop(sidecar);
        _ = std::fs::remove_dir_all(&data_dir);
    }

    /// A tiny executor for the test: polls until ready, sleeping between polls.
    fn futures_lite_block_on<F: std::future::Future>(f: F) -> F::Output {
        use std::task::{Context, Poll, Waker};
        let mut cx = Context::from_waker(Waker::noop());
        let mut f = std::pin::pin!(f);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            if let Poll::Ready(out) = f.as_mut().poll(&mut cx) {
                return out;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "sidecar did not answer"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}
