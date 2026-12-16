//! One WebSocket: reads `ready` / `action` frames, writes the socket's queue, pings, and times out.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use hyper::upgrade::Upgraded;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::time::Instant;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

use crate::actions::{self, Checked};
use crate::devices::unix_now;
use crate::hub::{CLOSE_GOING_AWAY, CLOSE_LOCKED, Outbox, try_acquire};
use crate::server::Shared;
use crate::types::ActionError;
use crate::{ActionReply, Request};

const PING_EVERY: Duration = Duration::from_secs(30);
const SILENT_LIMIT: Duration = Duration::from_secs(90);
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
/// Actions of one socket waiting for the app at once.
pub const MAX_IN_FLIGHT: usize = 8;
/// An action the app has not answered in this time fails.
pub const ACTION_TIMEOUT: Duration = Duration::from_secs(120);
const REQUEST_ID_MAX: usize = 128;

type Ws = WebSocketStream<TokioIo<Upgraded>>;

pub struct Session {
    pub shared: Arc<Shared>,
    pub socket_id: u64,
    pub device_id: String,
    pub name: String,
    pub outbox: Arc<Outbox>,
    pub in_flight: Arc<AtomicUsize>,
}

impl Session {
    pub async fn run(self, ws: Ws) {
        let (mut sink, mut stream) = ws.split();
        let mut shutdown = self.shared.shutdown.subscribe();
        let mut ping = tokio::time::interval_at(Instant::now() + PING_EVERY, PING_EVERY);
        let mut last_heard = Instant::now();
        loop {
            tokio::select! {
                msg = stream.next() => {
                    let Some(Ok(msg)) = msg else { break };
                    last_heard = Instant::now();
                    self.outbox.traffic.received(msg.len());
                    match msg {
                        Message::Text(text) => self.frame(text.as_str()),
                        Message::Close(_) => break,
                        // Binary frames are not part of the protocol; pings are answered by tungstenite.
                        _ => {}
                    }
                }
                _ = self.outbox.notify.notified() => {
                    let (frames, close) = self.outbox.take();
                    let write = async {
                        for f in frames {
                            sink.feed(Message::text(f.as_ref())).await?;
                        }
                        if let Some((code, reason)) = close {
                            let frame = CloseFrame { code: CloseCode::from(code), reason: reason.into() };
                            sink.send(Message::Close(Some(frame))).await?;
                        } else {
                            sink.flush().await?;
                        }
                        Ok::<_, tokio_tungstenite::tungstenite::Error>(())
                    };
                    let ok = matches!(tokio::time::timeout(WRITE_TIMEOUT, write).await, Ok(Ok(())));
                    if !ok || close.is_some() {
                        break;
                    }
                }
                _ = ping.tick() => {
                    if last_heard.elapsed() >= SILENT_LIMIT {
                        break;
                    }
                    let sent = tokio::time::timeout(WRITE_TIMEOUT, sink.send(Message::Ping(Default::default()))).await;
                    if !matches!(sent, Ok(Ok(()))) {
                        break;
                    }
                }
                _ = async { _ = shutdown.wait_for(|stop| *stop).await; } => {
                    let frame = CloseFrame { code: CloseCode::from(CLOSE_GOING_AWAY), reason: "server stopped".into() };
                    _ = tokio::time::timeout(Duration::from_secs(1), sink.send(Message::Close(Some(frame)))).await;
                    break;
                }
            }
        }
    }

    fn frame(&self, text: &str) {
        let Ok(Value::Object(v)) = serde_json::from_str::<Value>(text) else {
            return;
        };
        // A device that went idle is shut out. Only `active` (the user touched the page) restarts the idle time:
        // the page sends other frames by itself (transcript pages, resyncs), which would keep it unlocked forever.
        {
            let mut state = self.shared.lock();
            let now = std::time::Instant::now();
            if state
                .locks
                .is_locked(&self.device_id, state.devices.pin().is_some(), now)
            {
                drop(state);
                self.outbox.close(CLOSE_LOCKED, "locked");
                return;
            }
            if v.get("type").and_then(Value::as_str) == Some("active") {
                state.locks.touch(&self.device_id, now);
            }
        }
        match v.get("type").and_then(Value::as_str) {
            Some("ready") => {
                let mut state = self.shared.lock();
                // A revoked device's queued frames are ignored; its socket is closing.
                if state.devices.get(&self.device_id).is_none() {
                    return;
                }
                state.devices.touch(&self.device_id, unix_now());
                let device = json!({"id": self.device_id, "name": self.name});
                let version = self.shared.config.app_version.clone();
                state.hub.ready(self.socket_id, device, &version);
            }
            Some("action") => {
                let Some(request_id) = v
                    .get("requestId")
                    .and_then(Value::as_str)
                    .filter(|r| !r.is_empty() && r.len() <= REQUEST_ID_MAX)
                else {
                    return;
                };
                let action = v.get("action");
                let name = action.and_then(|a| a.get("name")).and_then(Value::as_str);
                let args = action.and_then(|a| a.get("args"));
                match (name, args) {
                    (Some(name), Some(args)) => self.action(request_id, name, args),
                    _ => self.answer(
                        "action: ?",
                        request_id,
                        Err(ActionError::bad_request("action must be {name, args}")),
                    ),
                }
            }
            _ => {}
        }
    }

    fn answer(&self, label: &str, request_id: &str, result: Result<Value, ActionError>) {
        self.outbox
            .push_value(label, &result_frame(request_id, result));
    }

    fn action(&self, request_id: &str, name: &str, args: &Value) {
        let mut state = self.shared.lock();
        if state.devices.get(&self.device_id).is_none() {
            return;
        }
        state.devices.touch(&self.device_id, unix_now());
        let label = format!("action: {name}");
        let checked = match actions::check(name, args, &state.hub.panels) {
            Ok(c) => c,
            Err(e) => return self.answer(&label, request_id, Err(e)),
        };
        let (panel_id, args) = match checked {
            Checked::Panels => {
                let panels = state.hub.panels_json();
                return self.answer(&label, request_id, Ok(panels));
            }
            Checked::ChatStart { panel_id } => {
                return state.hub.subscribe(self.socket_id, &panel_id, request_id);
            }
            Checked::ChatClose { panel_id } => {
                state.hub.unsubscribe(self.socket_id, &panel_id);
                return self.answer(&label, request_id, Ok(Value::Null));
            }
            Checked::App { panel_id, args } => (panel_id, args),
        };
        drop(state);

        if !try_acquire(&self.in_flight, MAX_IN_FLIGHT) {
            return self.answer(
                &label,
                request_id,
                Err(ActionError::failed("too many calls at once")),
            );
        }
        let (tx, rx) = tokio::sync::oneshot::channel();
        let request = Request::Action {
            device_id: self.device_id.clone(),
            panel_id,
            name: name.to_owned(),
            args,
            reply: ActionReply(tx),
        };
        if self.shared.notify(request).is_err() {
            self.in_flight.fetch_sub(1, Ordering::AcqRel);
            return self.answer(
                &label,
                request_id,
                Err(ActionError::failed("the app is busy")),
            );
        }
        let outbox = self.outbox.clone();
        let in_flight = self.in_flight.clone();
        let request_id = request_id.to_owned();
        tokio::spawn(async move {
            let result = match tokio::time::timeout(ACTION_TIMEOUT, rx).await {
                Ok(Ok(result)) => result,
                Ok(Err(_)) => Err(ActionError::failed("the app dropped the call")),
                Err(_) => Err(ActionError::failed("the app did not answer in time")),
            };
            in_flight.fetch_sub(1, Ordering::AcqRel);
            outbox.push_value(&label, &result_frame(&request_id, result));
        });
    }
}

fn result_frame(request_id: &str, result: Result<Value, ActionError>) -> Value {
    match result {
        Ok(result) => {
            json!({"type": "actionResult", "requestId": request_id, "ok": true, "result": result})
        }
        Err(e) => json!({
            "type": "actionResult", "requestId": request_id, "ok": false,
            "error": {"code": e.code, "message": e.message},
        }),
    }
}
