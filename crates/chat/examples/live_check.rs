//! Runs one short real chat through the sidecar and reports, after every event, which finished
//! blocks the transcript does not have yet, and whether the Claude panel shows them anyway.
//! Usage: `live_check <data dir with sdk/> <claude.exe> <empty cwd>`.
use maomi_chat::host::{Sidecar, SidecarOptions, find_node};
use maomi_chat::protocol::{Block, Event, Mode};
use maomi_chat::state::ChatSession;
use maomi_chat::timeline;
use maomi_chat::transcript::{self, Entry, Kind};
use std::time::Instant;

fn has(entries: &[Entry], label: &str) -> bool {
    entries.iter().any(|e| match &e.kind {
        Kind::Assistant { text, .. } => text.contains(label.trim()),
        Kind::Tool(t) => t.id == *label,
        _ => false,
    })
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let sidecar = Sidecar::start(&SidecarOptions {
        node: find_node(None).expect("node"),
        data_dir: a[1].clone().into(),
        claude: Some(a[2].clone().into()),
    })
    .expect("sidecar");
    futures_lite::future::block_on(async {
        let start =
            serde_json::json!([{"cwd": a[3], "model": "sonnet", "effort": "low", "mode": "auto"}]);
        let v: serde_json::Value = sidecar.call("chatStart", start).await.expect("start");
        let id = v["chatId"].as_str().expect("id").to_owned();
        let events = sidecar.subscribe(&id);
        let text = "Write one sentence saying ALPHA, then run the Bash command `sleep 4; echo hi`, then write one sentence saying BETA, then use Write to create poem.txt with a 40 line poem, then write one sentence saying OMEGA.";
        _ = sidecar
            .call::<serde_json::Value>("chatSend", serde_json::json!([id, {"text": text}]))
            .await;
        let (t0, mut sid) = (Instant::now(), String::new());
        // Finished blocks: (label, when the event came, seen in the transcript).
        let mut blocks: Vec<(String, Instant, bool)> = Vec::new();
        let mut session = ChatSession::starting(a[3].clone(), None, Mode::Auto, 0);
        session.chat_id = Some(id.clone());
        while let Ok(msg) = events.recv().await {
            session.apply(&msg, t0.elapsed().as_millis() as u64);
            let mut name = "";
            match &msg.event {
                Event::Init { session_id, .. } => sid.clone_from(session_id),
                Event::Assistant { blocks: b, .. } => {
                    name = "assistant";
                    for b in b {
                        match b {
                            Block::Text { text } => {
                                blocks.push((text.clone(), Instant::now(), false))
                            }
                            Block::ToolUse { id, .. } => {
                                blocks.push((id.clone(), Instant::now(), false))
                            }
                            Block::Thinking { .. } => {}
                        }
                    }
                }
                Event::ToolResult { .. } => name = "toolResult",
                Event::TurnEnd { .. } => name = "turnEnd",
                Event::State { state, .. } => {
                    name = if format!("{state:?}") == "Idle" {
                        "idle"
                    } else {
                        ""
                    }
                }
                _ => {}
            }
            if name.is_empty() || sid.is_empty() {
                continue;
            }
            let saved = transcript::transcript_path(&a[3], &sid)
                .map(|f| transcript::read_page(&f, None, 50, None).entries)
                .unwrap_or_default();
            session.drop_saved(&saved);
            let mut panel = saved.clone();
            timeline::show_unsaved(&mut panel, &session.unsaved);
            for (label, at, seen) in blocks.iter_mut().filter(|b| !b.2) {
                *seen = has(&saved, label);
                let short: String = label.chars().take(40).collect();
                println!(
                    "{:>6} ms {name:<10} saved {:<5} panel {:<5} {:>5} ms after it finished: {short}",
                    t0.elapsed().as_millis(),
                    *seen,
                    has(&panel, label),
                    at.elapsed().as_millis()
                );
            }
            if name == "turnEnd" {
                break;
            }
        }
        _ = sidecar
            .call::<serde_json::Value>("chatClose", serde_json::json!([id]))
            .await;
    });
}
