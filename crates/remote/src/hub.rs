//! Panes, their replay buffers, and the open sockets with their outgoing queues.
//!
//! Everything here runs under the server's state lock. Producers only push to bounded per-socket queues and
//! never wait: a socket whose queue is full is closed instead of buffering more.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::traffic::Traffic;
use crate::types::{Panel, Theme};

/// Turn events kept per pane before the buffer is dropped and marked overflowed.
pub const REPLAY_MAX_BYTES: usize = 4 * 1024 * 1024;
/// Open prompts and rate-limit windows kept per pane (the sidecar has far fewer).
const MAX_PROMPTS: usize = 64;
const MAX_WINDOWS: usize = 16;
/// Queued frames per socket. Past either limit the socket is closed.
const OUTBOX_MAX_FRAMES: usize = 4096;
const OUTBOX_MAX_BYTES: usize = 24 * 1024 * 1024;
/// Close codes.
pub const CLOSE_REVOKED: u16 = 4401;
/// Another socket took over: one phone page drives the desktop at a time, the newest one.
pub const CLOSE_REPLACED: u16 = 4409;
/// The device went idle with a PIN set: it must unlock (`POST /api/unlock`) before it connects again.
pub const CLOSE_LOCKED: u16 = 4423;
pub const CLOSE_TOO_SLOW: u16 = 1013;
pub const CLOSE_GOING_AWAY: u16 = 1001;

/// One socket's outgoing queue. `push` never blocks.
#[derive(Debug, Default)]
pub struct Outbox {
    inner: Mutex<OutboxInner>,
    pub notify: Notify,
    /// Where queued bytes are counted.
    pub traffic: Arc<Traffic>,
}

#[derive(Debug, Default)]
struct OutboxInner {
    frames: VecDeque<Arc<str>>,
    bytes: usize,
    close: Option<(u16, &'static str)>,
}

impl Outbox {
    fn lock(&self) -> std::sync::MutexGuard<'_, OutboxInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Queues one text frame, counted under `label`; closes the socket instead when the queue is full.
    pub fn push(&self, label: &str, frame: Arc<str>) {
        let mut inner = self.lock();
        if inner.close.is_some() {
            return;
        }
        self.traffic.sent(label, frame.len());
        if inner.frames.len() >= OUTBOX_MAX_FRAMES || inner.bytes + frame.len() > OUTBOX_MAX_BYTES {
            tracing::info!("remote: closing a socket that does not keep up");
            inner.frames.clear();
            inner.bytes = 0;
            inner.close = Some((CLOSE_TOO_SLOW, "too slow"));
        } else {
            inner.bytes += frame.len();
            inner.frames.push_back(frame);
        }
        drop(inner);
        self.notify.notify_one();
    }

    pub fn push_value(&self, label: &str, v: &Value) {
        self.push(label, Arc::from(v.to_string()));
    }

    /// Asks the socket to close with `code`; queued frames are dropped.
    pub fn close(&self, code: u16, reason: &'static str) {
        let mut inner = self.lock();
        if inner.close.is_none() {
            inner.frames.clear();
            inner.bytes = 0;
            inner.close = Some((code, reason));
        }
        drop(inner);
        self.notify.notify_one();
    }

    /// Takes the queued frames, and the close request when there is one.
    pub fn take(&self) -> (Vec<Arc<str>>, Option<(u16, &'static str)>) {
        let mut inner = self.lock();
        inner.bytes = 0;
        (inner.frames.drain(..).collect(), inner.close)
    }

    #[cfg(test)]
    pub fn drain_values(&self) -> Vec<Value> {
        self.take()
            .0
            .iter()
            .map(|f| serde_json::from_str(f).unwrap())
            .collect()
    }

    #[cfg(test)]
    pub fn closed(&self) -> Option<u16> {
        self.lock().close.map(|(c, _)| c)
    }
}

#[derive(Debug)]
pub struct SocketEntry {
    pub device_id: String,
    pub outbox: Arc<Outbox>,
    /// Sent `ready` and got `init`: receives `remotePanels` and `theme` pushes.
    pub ready: bool,
}

#[derive(Debug, Clone)]
struct Frame {
    seq: u64,
    text: Arc<str>,
}

/// The replay buffer of one pane, plus its subscribers.
#[derive(Debug, Default)]
struct Pane {
    /// Newest `init`, `config`, `usage`, `tasks`, `state`, by kind.
    sticky: HashMap<&'static str, Frame>,
    /// Newest `rateLimit` per window.
    windows: Vec<(String, Frame)>,
    /// `prompt` events without a `promptDone`, by prompt id.
    prompts: Vec<(String, Frame)>,
    turn: Vec<Frame>,
    turn_bytes: usize,
    overflowed: bool,
    idle: bool,
    subscribers: BTreeSet<u64>,
}

impl Pane {
    fn clear_turn(&mut self) {
        self.turn.clear();
        self.turn_bytes = 0;
        self.overflowed = false;
    }

    fn buffer(&mut self, event: &Value, frame: Frame) {
        let kind = event.get("kind").and_then(Value::as_str).unwrap_or("");
        match kind {
            "init" | "config" | "usage" | "tasks" => {
                let key = match kind {
                    "init" => "init",
                    "config" => "config",
                    "usage" => "usage",
                    _ => "tasks",
                };
                self.sticky.insert(key, frame);
            }
            "state" => {
                self.sticky.insert("state", frame);
                let idle = event.get("state").and_then(Value::as_str) == Some("idle");
                if idle {
                    // The transcript file now holds the turn.
                    self.clear_turn();
                }
                self.idle = idle;
            }
            "rateLimit" => {
                let window = event
                    .get("window")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                self.windows.retain(|(w, _)| *w != window);
                if self.windows.len() >= MAX_WINDOWS {
                    self.windows.remove(0);
                }
                self.windows.push((window, frame));
            }
            "prompt" => {
                let id = event
                    .pointer("/prompt/id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                self.prompts.retain(|(p, _)| *p != id);
                if self.prompts.len() >= MAX_PROMPTS {
                    self.prompts.remove(0);
                }
                self.prompts.push((id, frame));
            }
            "promptDone" => {
                // Ends a sticky prompt; a page that never saw the prompt does not need this event.
                let id = event.get("id").and_then(Value::as_str).unwrap_or("");
                self.prompts.retain(|(p, _)| p != id);
            }
            _ => {
                if self.idle || self.overflowed {
                    return;
                }
                self.turn_bytes += frame.text.len();
                self.turn.push(frame);
                if self.turn_bytes > REPLAY_MAX_BYTES {
                    self.turn.clear();
                    self.turn_bytes = 0;
                    self.overflowed = true;
                }
            }
        }
    }

    /// Sticky events oldest first, then turn events (or one `chatResync`).
    fn replay(&self, chat_id: &str) -> Vec<Arc<str>> {
        let mut sticky: Vec<&Frame> = self
            .sticky
            .values()
            .chain(self.windows.iter().map(|(_, f)| f))
            .chain(self.prompts.iter().map(|(_, f)| f))
            .collect();
        sticky.sort_by_key(|f| f.seq);
        let mut out: Vec<Arc<str>> = sticky.into_iter().map(|f| f.text.clone()).collect();
        if self.overflowed {
            out.push(resync_frame(chat_id));
        } else {
            out.extend(self.turn.iter().map(|f| f.text.clone()));
        }
        out
    }
}

fn resync_frame(chat_id: &str) -> Arc<str> {
    Arc::from(json!({"type": "chatResync", "chatId": chat_id}).to_string())
}

#[derive(Debug, Default)]
pub struct Hub {
    pub panels: Vec<Panel>,
    panes: HashMap<String, Pane>,
    /// Per pane id, for the life of the app: a restarted chat keeps counting up.
    seqs: HashMap<String, u64>,
    pub sockets: HashMap<u64, SocketEntry>,
    next_socket: u64,
    pub theme: Theme,
    /// Shared with every socket's outbox.
    pub traffic: Arc<Traffic>,
}

impl Hub {
    pub fn new(traffic: Arc<Traffic>) -> Self {
        Self {
            traffic,
            ..Self::default()
        }
    }

    pub fn add_socket(&mut self, device_id: &str) -> (u64, Arc<Outbox>, Arc<AtomicUsize>) {
        self.next_socket += 1;
        let id = self.next_socket;
        let outbox = Arc::new(Outbox {
            traffic: self.traffic.clone(),
            ..Outbox::default()
        });
        self.sockets.insert(
            id,
            SocketEntry {
                device_id: device_id.to_owned(),
                outbox: outbox.clone(),
                ready: false,
            },
        );
        (id, outbox, Arc::new(AtomicUsize::new(0)))
    }

    pub fn remove_socket(&mut self, id: u64) {
        self.sockets.remove(&id);
        for pane in self.panes.values_mut() {
            pane.subscribers.remove(&id);
        }
    }

    pub fn device_sockets(&self, device_id: &str) -> usize {
        self.sockets
            .values()
            .filter(|s| s.device_id == device_id)
            .count()
    }

    /// Closes every socket of `device_id` with `code`.
    pub fn close_device(&self, device_id: &str, code: u16, reason: &'static str) {
        for s in self.sockets.values().filter(|s| s.device_id == device_id) {
            s.outbox.close(code, reason);
        }
    }

    pub fn close_all(&self, code: u16, reason: &'static str) {
        for s in self.sockets.values() {
            s.outbox.close(code, reason);
        }
    }

    fn panels_value(&self) -> Value {
        serde_json::to_value(&self.panels).unwrap_or(Value::Array(vec![]))
    }

    pub fn panels_json(&self) -> Value {
        self.panels_value()
    }

    /// Marks the socket ready and queues `init`.
    pub fn ready(&mut self, socket: u64, device: Value, version: &str) {
        let panels = self.panels_value();
        let theme = serde_json::to_value(&self.theme).unwrap_or(Value::Null);
        let Some(s) = self.sockets.get_mut(&socket) else {
            return;
        };
        s.ready = true;
        s.outbox.push_value(
            "connect (init)",
            &json!({
                "type": "init",
                "protocolVersion": 1,
                "host": {"kind": "remote", "version": version, "capabilities": []},
                "theme": theme,
                "remote": {"device": device, "panels": panels},
            }),
        );
    }

    /// Replaces the pane list. Pushes `remotePanels` when it changed; drops buffers and subscriptions of panes
    /// that left. Returns true when it changed.
    pub fn set_panels(&mut self, panels: Vec<Panel>) -> bool {
        if panels == self.panels {
            return false;
        }
        self.panes
            .retain(|id, _| panels.iter().any(|p| p.id == *id));
        for p in &panels {
            self.panes.entry(p.id.clone()).or_default();
        }
        self.panels = panels;
        let frame: Arc<str> =
            Arc::from(json!({"type": "remotePanels", "panels": self.panels_value()}).to_string());
        for s in self.sockets.values().filter(|s| s.ready) {
            s.outbox.push("pane list", frame.clone());
        }
        true
    }

    pub fn set_theme(&mut self, theme: Theme) {
        if theme == self.theme {
            return;
        }
        self.theme = theme;
        let frame: Arc<str> = Arc::from(json!({"type": "theme", "theme": &self.theme}).to_string());
        for s in self.sockets.values().filter(|s| s.ready) {
            s.outbox.push("theme", frame.clone());
        }
    }

    /// Numbers, buffers and sends one chat event of `panel_id`. Events of unknown panes are dropped.
    pub fn publish(&mut self, panel_id: &str, event: Value) {
        let Some(chat_id) = self
            .panels
            .iter()
            .find(|p| p.id == panel_id)
            .map(|p| p.chat_id.clone())
        else {
            tracing::debug!("remote: event for an unknown pane dropped");
            return;
        };
        let seq = self.seqs.entry(panel_id.to_owned()).or_insert(0);
        *seq += 1;
        let seq = *seq;
        let text: Arc<str> = Arc::from(
            json!({"type": "chatEvent", "chatId": chat_id, "seq": seq, "event": &event})
                .to_string(),
        );
        let label = format!(
            "chat event: {}",
            event.get("kind").and_then(Value::as_str).unwrap_or("?")
        );
        let pane = self.panes.entry(panel_id.to_owned()).or_default();
        pane.buffer(
            &event,
            Frame {
                seq,
                text: text.clone(),
            },
        );
        for id in &pane.subscribers {
            if let Some(s) = self.sockets.get(id) {
                s.outbox.push(&label, text.clone());
            }
        }
    }

    /// Pushes `chatResync` to the subscribers of `panel_id`.
    pub fn resync(&self, panel_id: &str) {
        let (Some(panel), Some(pane)) = (
            self.panels.iter().find(|p| p.id == panel_id),
            self.panes.get(panel_id),
        ) else {
            return;
        };
        let frame = resync_frame(&panel.chat_id);
        for id in &pane.subscribers {
            if let Some(s) = self.sockets.get(id) {
                s.outbox.push("resync", frame.clone());
            }
        }
    }

    /// `chatStart`: queues the result, then the replay, and subscribes the socket. Live events follow because
    /// `publish` runs under the same lock.
    pub fn subscribe(&mut self, socket: u64, panel_id: &str, request_id: &str) {
        let Some(chat_id) = self
            .panels
            .iter()
            .find(|p| p.id == panel_id)
            .map(|p| p.chat_id.clone())
        else {
            return;
        };
        let Some(s) = self.sockets.get(&socket) else {
            return;
        };
        let outbox = s.outbox.clone();
        let pane = self.panes.entry(panel_id.to_owned()).or_default();
        outbox.push_value("chat open (replay)", &json!({
            "type": "actionResult", "requestId": request_id, "ok": true, "result": {"chatId": chat_id},
        }));
        for frame in pane.replay(&chat_id) {
            outbox.push("chat open (replay)", frame);
        }
        pane.subscribers.insert(socket);
    }

    pub fn unsubscribe(&mut self, socket: u64, panel_id: &str) {
        if let Some(pane) = self.panes.get_mut(panel_id) {
            pane.subscribers.remove(&socket);
        }
    }
}

/// Takes one in-flight slot when fewer than `max` are taken.
pub fn try_acquire(counter: &AtomicUsize, max: usize) -> bool {
    counter
        .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            (n < max).then_some(n + 1)
        })
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::PanelStatus;

    fn panel(id: &str, chat: &str) -> Panel {
        Panel {
            id: id.into(),
            chat_id: chat.into(),
            cwd: "/w".into(),
            title: None,
            session_id: None,
            status: PanelStatus::Idle,
        }
    }

    fn hub_with_socket() -> (Hub, u64, Arc<Outbox>) {
        let mut hub = Hub::default();
        hub.set_panels(vec![panel("p1", "c-000000000001")]);
        let (id, outbox, _) = hub.add_socket("d-1");
        hub.ready(id, json!({"id": "d-1", "name": "x"}), "0.0.0");
        outbox.take();
        (hub, id, outbox)
    }

    fn kinds(values: &[Value]) -> Vec<String> {
        values
            .iter()
            .map(|v| match v["type"].as_str().unwrap() {
                "chatEvent" => v["event"]["kind"].as_str().unwrap().to_owned(),
                other => other.to_owned(),
            })
            .collect()
    }

    fn seqs(values: &[Value]) -> Vec<u64> {
        values.iter().filter_map(|v| v["seq"].as_u64()).collect()
    }

    #[test]
    fn replay_sticky_then_turn_then_live() {
        let (mut hub, sock, outbox) = hub_with_socket();
        hub.publish("p1", json!({"kind": "init", "sessionId": "s"}));
        hub.publish("p1", json!({"kind": "state", "state": "idle"}));
        hub.publish("p1", json!({"kind": "state", "state": "working"}));
        hub.publish("p1", json!({"kind": "textDelta", "text": "a"}));
        hub.publish(
            "p1",
            json!({"kind": "prompt", "prompt": {"id": "p-aaaaaa"}}),
        );
        hub.publish(
            "p1",
            json!({"kind": "prompt", "prompt": {"id": "p-bbbbbb"}}),
        );
        hub.publish("p1", json!({"kind": "promptDone", "id": "p-aaaaaa"}));
        hub.publish("p1", json!({"kind": "assistant", "blocks": []}));
        hub.publish("p1", json!({"kind": "rateLimit", "window": "five_hour"}));
        hub.publish(
            "p1",
            json!({"kind": "rateLimit", "window": "five_hour", "status": "x"}),
        );
        // Not subscribed yet: nothing queued.
        assert!(outbox.take().0.is_empty());

        hub.subscribe(sock, "p1", "r1");
        hub.publish("p1", json!({"kind": "toolResult"}));
        let got = outbox.drain_values();
        assert_eq!(got[0]["type"], "actionResult");
        assert_eq!(got[0]["result"]["chatId"], "c-000000000001");
        // Sticky (init, newest state, open prompt, newest rate limit) by seq, then the turn, then live.
        assert_eq!(
            kinds(&got),
            [
                "actionResult",
                "init",
                "state",
                "prompt",
                "rateLimit",
                "textDelta",
                "assistant",
                "toolResult"
            ]
        );
        assert_eq!(got[3]["event"]["prompt"]["id"], "p-bbbbbb");
        assert_eq!(got[4]["event"]["status"], "x");
        assert_eq!(seqs(&got), [1, 3, 6, 10, 4, 8, 11]);
    }

    #[test]
    fn idle_clears_turn_events() {
        let (mut hub, sock, outbox) = hub_with_socket();
        hub.publish("p1", json!({"kind": "state", "state": "working"}));
        hub.publish("p1", json!({"kind": "textDelta"}));
        hub.publish("p1", json!({"kind": "turnEnd"}));
        hub.publish("p1", json!({"kind": "state", "state": "idle"}));
        // Events while idle are not turn events.
        hub.publish("p1", json!({"kind": "retry"}));
        hub.subscribe(sock, "p1", "r");
        assert_eq!(kinds(&outbox.drain_values()), ["actionResult", "state"]);
    }

    #[test]
    fn overflow_sends_one_resync_until_idle() {
        let (mut hub, sock, outbox) = hub_with_socket();
        hub.publish("p1", json!({"kind": "state", "state": "working"}));
        let big = "x".repeat(512 * 1024);
        for _ in 0..9 {
            hub.publish("p1", json!({"kind": "textDelta", "text": big}));
        }
        hub.publish("p1", json!({"kind": "textDelta", "text": "after"}));
        hub.subscribe(sock, "p1", "r");
        let got = outbox.drain_values();
        assert_eq!(kinds(&got), ["actionResult", "state", "chatResync"]);
        assert_eq!(got[2]["chatId"], "c-000000000001");

        hub.unsubscribe(sock, "p1");
        hub.publish("p1", json!({"kind": "state", "state": "idle"}));
        hub.publish("p1", json!({"kind": "state", "state": "working"}));
        hub.publish("p1", json!({"kind": "textDelta", "text": "new turn"}));
        assert!(
            outbox.take().0.is_empty(),
            "unsubscribed socket gets nothing"
        );
        hub.subscribe(sock, "p1", "r2");
        assert_eq!(
            kinds(&outbox.drain_values()),
            ["actionResult", "state", "textDelta"]
        );
    }

    #[test]
    fn seq_keeps_rising_across_a_chat_restart() {
        let (mut hub, sock, outbox) = hub_with_socket();
        hub.subscribe(sock, "p1", "r");
        outbox.take();
        hub.publish("p1", json!({"kind": "init"}));
        hub.publish("p1", json!({"kind": "state", "state": "idle"}));
        hub.publish("p1", json!({"kind": "state", "state": "closed"}));
        // The desktop restarts the chat: the sidecar starts over, the pane keeps counting.
        hub.publish("p1", json!({"kind": "state", "state": "starting"}));
        hub.publish("p1", json!({"kind": "init"}));
        let s = seqs(&outbox.drain_values());
        assert_eq!(s.len(), 5);
        assert!(s.windows(2).all(|w| w[0] < w[1]), "{s:?}");
    }

    #[test]
    fn set_panels_pushes_only_on_change() {
        let (mut hub, _sock, outbox) = hub_with_socket();
        assert!(!hub.set_panels(vec![panel("p1", "c-000000000001")]));
        assert!(outbox.take().0.is_empty());
        let mut changed = panel("p1", "c-000000000001");
        changed.status = PanelStatus::Working;
        assert!(hub.set_panels(vec![changed]));
        let got = outbox.drain_values();
        assert_eq!(kinds(&got), ["remotePanels"]);
        assert_eq!(got[0]["panels"][0]["status"], "working");
        assert_eq!(got[0]["panels"][0]["chatId"], "c-000000000001");
        assert!(got[0]["panels"][0].get("title").is_none());
    }

    #[test]
    fn panes_that_leave_lose_buffers_and_subscribers() {
        let (mut hub, sock, outbox) = hub_with_socket();
        hub.subscribe(sock, "p1", "r");
        hub.publish("p1", json!({"kind": "init"}));
        hub.set_panels(vec![]);
        outbox.take();
        hub.publish("p1", json!({"kind": "init"}));
        assert!(outbox.take().0.is_empty());
        hub.set_panels(vec![panel("p1", "c-000000000001")]);
        outbox.take();
        hub.subscribe(sock, "p1", "r");
        assert_eq!(kinds(&outbox.drain_values()), ["actionResult"]);
    }

    #[test]
    fn slow_socket_is_closed() {
        let outbox = Outbox::default();
        for _ in 0..OUTBOX_MAX_FRAMES {
            outbox.push("t", Arc::from("x"));
        }
        assert_eq!(outbox.closed(), None);
        outbox.push("t", Arc::from("x"));
        assert_eq!(outbox.closed(), Some(CLOSE_TOO_SLOW));
        assert!(outbox.take().0.is_empty());
    }

    #[test]
    fn in_flight_cap() {
        let n = AtomicUsize::new(0);
        assert!(try_acquire(&n, 2));
        assert!(try_acquire(&n, 2));
        assert!(!try_acquire(&n, 2));
    }
}
