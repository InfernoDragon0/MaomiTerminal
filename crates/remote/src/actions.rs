//! The served actions and the checks of their arguments.
//!
//! Limits and patterns follow the sidecar's validators (`crates/chat/sidecar/src/chatTypes.ts`) and AgentSummary's
//! transcript validators, so a call that passes here also passes there. String lengths count UTF-16 code units,
//! as JavaScript's `.length` does.

use serde_json::{Map, Value};

use crate::types::{ActionError, Panel};

const MAX_INPUT_TEXT: usize = 100_000;
const MAX_INPUT_IMAGES: usize = 8;
const MAX_IMAGE_BASE64: usize = 4_000_000;
const MODEL_MAX: usize = 64;
const PATH_MAX: usize = 4096;
const MAX_FILE_QUERY: usize = 200;
const MAX_TASK_ID: usize = 128;
const MAX_ANSWER_TEXT: usize = 2000;
const MAX_ANSWERS: usize = 8;
const MAX_TRANSCRIPT_PAGE: u64 = 500;
const MAX_TRANSCRIPT_UUID: usize = 128;
const MAX_SAFE_INTEGER: i64 = (1 << 53) - 1;

const EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];
const MODES: &[&str] = &["default", "acceptEdits", "plan", "auto"];
const IMAGE_TYPES: &[&str] = &["image/png", "image/jpeg", "image/gif", "image/webp"];
const DECISIONS: &[&str] = &[
    "allow-once",
    "allow-session",
    "deny",
    "plan-auto-edits",
    "plan-manual",
    "answer",
];

/// Every served action with its argument count range. Anything else answers `not-allowed`.
pub const ACTIONS: &[(&str, usize, usize)] = &[
    ("remotePanels", 0, 0),
    ("remoteFolders", 0, 1),
    ("remoteOpenPanel", 1, 1),
    ("chatStart", 1, 1),
    ("chatClose", 1, 1),
    ("chatSend", 2, 2),
    ("chatInterrupt", 1, 1),
    ("chatAnswerPrompt", 3, 3),
    ("chatConfigure", 2, 2),
    ("chatModels", 1, 1),
    ("chatModelsCached", 0, 0),
    ("chatCommands", 1, 1),
    ("chatUsage", 1, 1),
    ("chatStopTask", 2, 2),
    ("chatBackgroundTask", 1, 2),
    ("chatMcpStatus", 1, 1),
    ("chatFindFiles", 2, 2),
    ("getTranscriptPage", 2, 2),
    ("getTranscriptBlock", 2, 3),
    ("remoteClosePanel", 1, 1),
    ("chatSessions", 1, 1),
    ("chatSwitch", 1, 2),
    ("chatPlans", 1, 1),
    ("chatPlanCards", 4, 4),
];

/// What the server does with a checked call.
#[derive(Debug, PartialEq)]
pub enum Checked {
    /// `remotePanels`: answered by the server.
    Panels,
    /// `chatStart`: the server subscribes the socket and replays.
    ChatStart { panel_id: String },
    /// `chatClose`: the server unsubscribes the socket.
    ChatClose { panel_id: String },
    /// Passed to the glue with normalised arguments.
    App {
        panel_id: Option<String>,
        args: Vec<Value>,
    },
}

type R<T> = Result<T, ActionError>;

fn bad<T>(message: impl Into<String>) -> R<T> {
    Err(ActionError::bad_request(message))
}

/// Checks one call. `panels` is the current pane list (chat ids, folders and session ids are looked up in it).
pub fn check(name: &str, args: &Value, panels: &[Panel]) -> R<Checked> {
    let Some(&(_, min, max)) = ACTIONS.iter().find(|(n, ..)| *n == name) else {
        return Err(ActionError::not_allowed(name));
    };
    let Some(args) = args.as_array() else {
        return bad("args must be an array");
    };
    // JSON turns an absent trailing optional into null; it does not count as an argument.
    let mut a: Vec<Value> = args.clone();
    while a.last().is_some_and(Value::is_null) {
        a.pop();
    }
    if a.len() < min || a.len() > max {
        return bad(format!("{name} takes {min} to {max} arguments"));
    }
    let app = |panel_id: Option<String>, args: Vec<Value>| Ok(Checked::App { panel_id, args });

    match name {
        "remotePanels" => Ok(Checked::Panels),
        "remoteFolders" => match a.first() {
            None => app(None, vec![]),
            Some(p) => app(None, vec![Value::String(abs_path(p, "path")?)]),
        },
        "remoteOpenPanel" => app(None, vec![Value::String(abs_path(&a[0], "cwd")?)]),
        "chatStart" => {
            let Some(req) = a[0].as_object() else {
                return bad("request must be an object");
            };
            let Some(id) = req.get("panel").and_then(Value::as_str) else {
                return bad("request.panel must be a panel id");
            };
            match panels.iter().find(|p| p.id == id) {
                Some(p) => Ok(Checked::ChatStart {
                    panel_id: p.id.clone(),
                }),
                None => Err(ActionError::unknown_chat()),
            }
        }
        "chatClose" => Ok(Checked::ChatClose {
            panel_id: chat(&a[0], panels)?,
        }),
        "chatSend" => {
            let panel = chat(&a[0], panels)?;
            chat_input(&a[1])?;
            app(Some(panel), a)
        }
        "chatAnswerPrompt" => {
            let panel = chat(&a[0], panels)?;
            prompt_id(&a[1])?;
            prompt_answer(&a[2])?;
            app(Some(panel), a)
        }
        "chatConfigure" => {
            let panel = chat(&a[0], panels)?;
            chat_config(&a[1])?;
            app(Some(panel), a)
        }
        // `chatSwitch`'s session id is checked against the folder's own sessions by the app.
        "chatSwitch" => {
            let panel = chat(&a[0], panels)?;
            if let Some(v) = a.get(1) {
                session_id(v, "sessionId")?;
            }
            app(Some(panel), a)
        }
        "chatInterrupt" | "chatModels" | "chatCommands" | "chatUsage" | "chatMcpStatus"
        | "remoteClosePanel" | "chatSessions" | "chatPlans" => {
            let panel = chat(&a[0], panels)?;
            app(Some(panel), a)
        }
        // The app checks that the plan is one `chatPlans` lists.
        "chatPlanCards" => {
            let panel = chat(&a[0], panels)?;
            plan_id(&a[1])?;
            board_column(&a[2])?;
            card_offset(&a[3])?;
            app(Some(panel), a)
        }
        "chatModelsCached" => app(None, a),
        "chatStopTask" => {
            let panel = chat(&a[0], panels)?;
            task_id(&a[1], "taskId")?;
            app(Some(panel), a)
        }
        "chatBackgroundTask" => {
            let panel = chat(&a[0], panels)?;
            if let Some(v) = a.get(1) {
                task_id(v, "toolUseId")?;
            }
            app(Some(panel), a)
        }
        "chatFindFiles" => {
            let Some(cwd) = a[0].as_str() else {
                return bad("cwd must be a folder path");
            };
            let Some(panel) = panels.iter().find(|p| p.cwd == cwd) else {
                return Err(ActionError::unknown_chat());
            };
            let panel = panel.id.clone();
            file_query(&a[1])?;
            app(Some(panel), a)
        }
        "getTranscriptPage" => {
            let panel = open_session(&a[0], panels)?;
            let req = transcript_page_request(&a[1])?;
            app(Some(panel), vec![a[0].clone(), req])
        }
        "getTranscriptBlock" => {
            let panel = open_session(&a[0], panels)?;
            let mut out = vec![a[0].clone(), transcript_ref(&a[1])?];
            if let Some(agent) = a.get(2) {
                session_id(agent, "agentId")?;
                out.push(agent.clone());
            }
            app(Some(panel), out)
        }
        _ => Err(ActionError::not_allowed(name)),
    }
}

fn js_len(s: &str) -> usize {
    s.encode_utf16().count()
}

fn has_control(s: &str) -> bool {
    s.chars().any(|c| (c as u32) < 0x20)
}

fn is_record(v: &Value) -> Option<&Map<String, Value>> {
    v.as_object()
}

fn unknown_key(v: &Map<String, Value>, allowed: &[&str], what: &str) -> R<()> {
    match v.keys().find(|k| !allowed.contains(&k.as_str())) {
        Some(k) => bad(format!(
            "{what} has an unknown field \"{}\"",
            k.chars().take(40).collect::<String>()
        )),
        None => Ok(()),
    }
}

/// A `Panel.chatId` of an open pane; returns the pane id.
fn chat(v: &Value, panels: &[Panel]) -> R<String> {
    let Some(id) = v.as_str().filter(|s| is_chat_id(s)) else {
        return bad("chatId must be a chat id");
    };
    panels
        .iter()
        .find(|p| p.chat_id == id)
        .map(|p| p.id.clone())
        .ok_or_else(ActionError::unknown_chat)
}

/// `c-[a-z0-9]{6,32}`.
pub fn is_chat_id(s: &str) -> bool {
    s.strip_prefix("c-").is_some_and(|rest| {
        (6..=32).contains(&rest.len())
            && rest
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    })
}

/// `[A-Za-z0-9][A-Za-z0-9_-]{0,127}`.
pub fn is_session_id(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 128
        && b[0].is_ascii_alphanumeric()
        && b.iter()
            .all(|c| c.is_ascii_alphanumeric() || *c == b'_' || *c == b'-')
}

fn session_id(v: &Value, what: &str) -> R<String> {
    match v.as_str() {
        Some(s) if is_session_id(s) => Ok(s.to_owned()),
        _ => bad(format!("{what} has an invalid format")),
    }
}

/// A session id that is the current session of an open pane; returns the pane id.
fn open_session(v: &Value, panels: &[Panel]) -> R<String> {
    let id = session_id(v, "sessionId")?;
    panels
        .iter()
        .find(|p| p.session_id.as_deref() == Some(id.as_str()))
        .map(|p| p.id.clone())
        .ok_or_else(|| ActionError::new("unknown-chat", "no open pane runs this session"))
}

/// An absolute local folder path. Refuses UNC and device paths (opening one makes Windows contact another host
/// and can send the user's credentials), `.` / `..` parts and, on Windows, `:` after the drive (alternate data
/// streams). The glue still checks that the folder exists and is trusted.
fn abs_path(v: &Value, what: &str) -> R<String> {
    let Some(s) = v.as_str() else {
        return bad(format!("{what} must be a folder path"));
    };
    if s.is_empty() || js_len(s) > PATH_MAX || has_control(s) || s.contains('\u{7f}') {
        return bad(format!("{what} must be a folder path"));
    }
    if s.starts_with("\\\\") || s.starts_with("//") || s.starts_with("\\/") || s.starts_with("/\\")
    {
        return bad(format!("{what} must be a local path"));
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
        return bad(format!("{what} must be an absolute path"));
    }
    if s.split(['/', '\\']).any(|part| part == ".." || part == ".") {
        return bad(format!("{what} must not contain . or .."));
    }
    Ok(s.to_owned())
}

fn file_query(v: &Value) -> R<()> {
    match v.as_str() {
        Some(s) if js_len(s) <= MAX_FILE_QUERY && !has_control(s) => Ok(()),
        _ => bad(format!(
            "query must be text of at most {MAX_FILE_QUERY} characters"
        )),
    }
}

fn task_id(v: &Value, what: &str) -> R<()> {
    match v.as_str() {
        Some(s)
            if !s.is_empty()
                && s.len() <= MAX_TASK_ID
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') =>
        {
            Ok(())
        }
        _ => bad(format!("{what} must be a task id")),
    }
}

/// `p-[a-z0-9]{6,32}`.
fn prompt_id(v: &Value) -> R<()> {
    let ok = v
        .as_str()
        .and_then(|s| s.strip_prefix("p-"))
        .is_some_and(|rest| {
            (6..=32).contains(&rest.len())
                && rest
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        });
    if ok {
        Ok(())
    } else {
        bad("promptId must be a prompt id")
    }
}

/// `p-[a-z0-9]{12}`, a board plan id.
fn plan_id(v: &Value) -> R<()> {
    match v.as_str().and_then(|s| s.strip_prefix("p-")) {
        Some(rest)
            if rest.len() == 12
                && rest
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()) =>
        {
            Ok(())
        }
        _ => bad("planId must be a plan id"),
    }
}

/// Board columns `chatPlans` names.
pub const BOARD_COLUMNS: [&str; 5] = ["backlog", "in-progress", "review", "blocked", "done"];

fn board_column(v: &Value) -> R<()> {
    match v.as_str() {
        Some(s) if BOARD_COLUMNS.contains(&s) => Ok(()),
        _ => bad("column must be a board column"),
    }
}

/// Highest card offset `chatPlanCards` takes; far past any real board.
pub const MAX_CARD_OFFSET: u64 = 100_000;

fn card_offset(v: &Value) -> R<()> {
    match v.as_u64() {
        Some(n) if n <= MAX_CARD_OFFSET => Ok(()),
        _ => bad("offset must be a card count"),
    }
}

fn prompt_answer(v: &Value) -> R<()> {
    let Some(o) = is_record(v) else {
        return bad("answer must be an object");
    };
    unknown_key(o, &["decision", "message", "answers"], "answer")?;
    let decision = o.get("decision").and_then(Value::as_str);
    if !decision.is_some_and(|d| DECISIONS.contains(&d)) {
        return bad(format!("decision must be one of {}", DECISIONS.join(", ")));
    }
    if let Some(m) = o.get("message")
        && !m.as_str().is_some_and(|s| js_len(s) <= MAX_ANSWER_TEXT)
    {
        return bad(format!(
            "message must be text of at most {MAX_ANSWER_TEXT} characters"
        ));
    }
    let mut has_answers = false;
    if let Some(answers) = o.get("answers") {
        let Some(map) = answers.as_object() else {
            return bad("answers must be an object");
        };
        if map.len() > MAX_ANSWERS {
            return bad(format!("at most {MAX_ANSWERS} answers"));
        }
        for (q, a) in map {
            if js_len(q) > MAX_ANSWER_TEXT
                || !a.as_str().is_some_and(|a| js_len(a) <= MAX_ANSWER_TEXT)
            {
                return bad("each answer must be text");
            }
        }
        has_answers = true;
    }
    if decision == Some("answer") && !has_answers {
        return bad("an answer needs answers");
    }
    Ok(())
}

fn is_model(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= MODEL_MAX
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter().all(|c| {
            c.is_ascii_lowercase()
                || c.is_ascii_digit()
                || matches!(c, b'.' | b'_' | b'-' | b'[' | b']')
        })
}

fn chat_config(v: &Value) -> R<()> {
    let Some(o) = is_record(v) else {
        return bad("config must be an object");
    };
    unknown_key(o, &["model", "effort", "mode"], "config")?;
    if o.is_empty() {
        return bad("config must change model, effort or mode");
    }
    if let Some(m) = o.get("model")
        && !m.as_str().is_some_and(is_model)
    {
        return bad("model must be a model alias or id");
    }
    if let Some(e) = o.get("effort")
        && !e.as_str().is_some_and(|e| EFFORTS.contains(&e))
    {
        return bad(format!("effort must be one of {}", EFFORTS.join(", ")));
    }
    if let Some(m) = o.get("mode")
        && !m.as_str().is_some_and(|m| MODES.contains(&m))
    {
        return bad(format!("mode must be one of {}", MODES.join(", ")));
    }
    Ok(())
}

fn is_base64(s: &str) -> bool {
    let body = s.trim_end_matches('=');
    s.len() - body.len() <= 2
        && !body.is_empty()
        && body
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
}

fn chat_input(v: &Value) -> R<()> {
    let Some(o) = is_record(v) else {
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
    let mut images = 0;
    if let Some(list) = o.get("images") {
        let Some(list) = list.as_array().filter(|l| l.len() <= MAX_INPUT_IMAGES) else {
            return bad(format!(
                "images must be a list of at most {MAX_INPUT_IMAGES}"
            ));
        };
        for img in list {
            let Some(img) = is_record(img) else {
                return bad("each image must be {mediaType, data}");
            };
            unknown_key(img, &["mediaType", "data"], "image")?;
            if !img
                .get("mediaType")
                .and_then(Value::as_str)
                .is_some_and(|t| IMAGE_TYPES.contains(&t))
            {
                return bad(format!(
                    "image mediaType must be one of {}",
                    IMAGE_TYPES.join(", ")
                ));
            }
            let data_ok = img
                .get("data")
                .and_then(Value::as_str)
                .is_some_and(|d| d.len() <= MAX_IMAGE_BASE64 && is_base64(d));
            if !data_ok {
                return bad("image data must be base64 within the size limit");
            }
        }
        images = list.len();
    }
    if text.trim().is_empty() && images == 0 {
        return bad("input is empty");
    }
    Ok(())
}

/// A JSON number that is an integer in `min..=2^53-1`, like JavaScript's `Number.isSafeInteger`.
fn safe_int(v: &Value, what: &str, min: i64) -> R<i64> {
    let n = if let Some(i) = v.as_i64() {
        Some(i)
    } else {
        v.as_f64()
            .filter(|f| f.fract() == 0.0 && f.abs() <= MAX_SAFE_INTEGER as f64)
            .map(|f| f as i64)
    };
    match n {
        Some(n) if n >= min && n <= MAX_SAFE_INTEGER => Ok(n),
        _ => bad(format!("{what} must be an integer of at least {min}")),
    }
}

/// `{"limit","before"?,"agentId"?}`; absent or null optionals are left out of the result.
fn transcript_page_request(v: &Value) -> R<Value> {
    let Some(o) = is_record(v) else {
        return bad("request must be an object");
    };
    unknown_key(o, &["limit", "before", "agentId"], "request")?;
    let limit = safe_int(o.get("limit").unwrap_or(&Value::Null), "limit", 1)?;
    if limit as u64 > MAX_TRANSCRIPT_PAGE {
        return bad(format!("limit must be at most {MAX_TRANSCRIPT_PAGE}"));
    }
    let mut out = Map::new();
    out.insert("limit".into(), limit.into());
    if let Some(b) = o.get("before").filter(|b| !b.is_null()) {
        out.insert("before".into(), safe_int(b, "before", 0)?.into());
    }
    if let Some(a) = o.get("agentId").filter(|a| !a.is_null()) {
        out.insert("agentId".into(), session_id(a, "agentId")?.into());
    }
    Ok(Value::Object(out))
}

/// `{"offset","block","part","uuid"?}`.
fn transcript_ref(v: &Value) -> R<Value> {
    let Some(o) = is_record(v) else {
        return bad("ref must be an object");
    };
    unknown_key(o, &["offset", "block", "part", "uuid"], "ref")?;
    let part = o.get("part").and_then(Value::as_str);
    let Some(part) = part.filter(|p| matches!(*p, "content" | "input" | "prompt")) else {
        return bad("part must be content, input or prompt");
    };
    let mut out = Map::new();
    out.insert(
        "offset".into(),
        safe_int(o.get("offset").unwrap_or(&Value::Null), "offset", 0)?.into(),
    );
    // -1: every text block of a user line.
    out.insert(
        "block".into(),
        safe_int(o.get("block").unwrap_or(&Value::Null), "block", -1)?.into(),
    );
    out.insert("part".into(), part.into());
    if let Some(u) = o.get("uuid").filter(|u| !u.is_null()) {
        match u.as_str() {
            Some(s) if js_len(s) <= MAX_TRANSCRIPT_UUID && !has_control(s) => {
                out.insert("uuid".into(), s.into());
            }
            _ => {
                return bad(format!(
                    "uuid must be text of at most {MAX_TRANSCRIPT_UUID} characters"
                ));
            }
        }
    }
    Ok(Value::Object(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::PanelStatus;
    use serde_json::json;

    fn panels() -> Vec<Panel> {
        vec![Panel {
            id: "pane-1".into(),
            chat_id: "c-0123456789ab".into(),
            cwd: if cfg!(windows) {
                "C:\\work\\app".into()
            } else {
                "/work/app".into()
            },
            title: None,
            session_id: Some("sess-1".into()),
            status: PanelStatus::Idle,
        }]
    }

    fn err(name: &str, args: Value) -> String {
        check(name, &args, &panels()).unwrap_err().code
    }

    fn ok(name: &str, args: Value) -> Checked {
        check(name, &args, &panels()).unwrap()
    }

    const CHAT: &str = "c-0123456789ab";

    #[test]
    fn names_outside_the_table_are_not_allowed() {
        for name in [
            "setSetting",
            "chatMcpReconnect",
            "chatMcpToggle",
            "runCommand",
            "",
            "__proto__",
        ] {
            assert_eq!(err(name, json!([])), "not-allowed", "{name}");
        }
    }

    #[test]
    fn arity_and_shape() {
        assert_eq!(err("remotePanels", json!([1])), "bad-request");
        assert_eq!(err("chatSend", json!({})), "bad-request");
        assert_eq!(err("chatSend", json!([CHAT])), "bad-request");
        assert_eq!(err("chatInterrupt", json!([CHAT, 1])), "bad-request");
        // Trailing nulls are absent optionals.
        assert!(matches!(
            ok("chatBackgroundTask", json!([CHAT, null])),
            Checked::App { .. }
        ));
        assert!(matches!(ok("remotePanels", json!([null])), Checked::Panels));
    }

    #[test]
    fn chat_ids() {
        assert_eq!(err("chatInterrupt", json!(["c-UPPER123"])), "bad-request");
        assert_eq!(err("chatInterrupt", json!([42])), "bad-request");
        assert_eq!(
            err("chatInterrupt", json!(["c-ffffffffffff"])),
            "unknown-chat"
        );
        assert_eq!(
            ok("chatInterrupt", json!([CHAT])),
            Checked::App {
                panel_id: Some("pane-1".into()),
                args: vec![json!(CHAT)]
            }
        );
        assert_eq!(
            ok("chatClose", json!([CHAT])),
            Checked::ChatClose {
                panel_id: "pane-1".into()
            }
        );
    }

    #[test]
    fn tab_session_and_plan_calls_name_a_pane() {
        for name in [
            "remoteClosePanel",
            "chatSessions",
            "chatPlans",
            "chatSwitch",
        ] {
            assert!(
                matches!(
                    ok(name, json!([CHAT])),
                    Checked::App {
                        panel_id: Some(_),
                        ..
                    }
                ),
                "{name}"
            );
            assert_eq!(
                err(name, json!(["c-ffffffffffff"])),
                "unknown-chat",
                "{name}"
            );
        }
        assert!(matches!(
            ok(
                "chatSwitch",
                json!([CHAT, "0b4c1d2e-aaaa-bbbb-cccc-0123456789ab"])
            ),
            Checked::App { .. }
        ));
        assert_eq!(err("chatSwitch", json!([CHAT, "../x"])), "bad-request");
        assert_eq!(err("remoteClosePanel", json!([CHAT, 1])), "bad-request");
    }

    #[test]
    fn plan_cards_check_every_argument() {
        const PLAN: &str = "p-abcdef012345";
        assert!(matches!(
            ok("chatPlanCards", json!([CHAT, PLAN, "done", 50])),
            Checked::App {
                panel_id: Some(_),
                ..
            }
        ));
        for args in [
            json!([CHAT, "p-short", "done", 0]),
            json!([CHAT, "../p-abcdef012345", "done", 0]),
            json!([CHAT, PLAN, "notes", 0]),
            json!([CHAT, PLAN, "done", -1]),
            json!([CHAT, PLAN, "done", 1.5]),
            json!([CHAT, PLAN, "done", MAX_CARD_OFFSET + 1]),
            json!([CHAT, PLAN, "done"]),
        ] {
            assert_eq!(err("chatPlanCards", args.clone()), "bad-request", "{args}");
        }
        assert_eq!(
            err("chatPlanCards", json!(["c-ffffffffffff", PLAN, "done", 0])),
            "unknown-chat"
        );
    }

    #[test]
    fn chat_start_names_a_pane() {
        assert_eq!(
            ok("chatStart", json!([{"panel": "pane-1", "cwd": "ignored"}])),
            Checked::ChatStart {
                panel_id: "pane-1".into()
            }
        );
        assert_eq!(
            err("chatStart", json!([{"panel": "pane-2"}])),
            "unknown-chat"
        );
        assert_eq!(err("chatStart", json!([{"panel": 1}])), "bad-request");
        assert_eq!(err("chatStart", json!(["pane-1"])), "bad-request");
    }

    #[test]
    fn chat_send_input() {
        assert!(matches!(
            ok("chatSend", json!([CHAT, {"text": "hi"}])),
            Checked::App { .. }
        ));
        assert_eq!(
            err("chatSend", json!([CHAT, {"text": "  "}])),
            "bad-request"
        );
        assert_eq!(
            err("chatSend", json!([CHAT, {"text": "hi", "extra": 1}])),
            "bad-request"
        );
        assert_eq!(
            err("chatSend", json!([CHAT, {"text": "x".repeat(100_001)}])),
            "bad-request"
        );
        let img = json!({"mediaType": "image/png", "data": "aGVsbG8="});
        assert!(matches!(
            ok("chatSend", json!([CHAT, {"text": "", "images": [img]}])),
            Checked::App { .. }
        ));
        let svg = json!({"mediaType": "image/svg+xml", "data": "aGVsbG8="});
        assert_eq!(
            err("chatSend", json!([CHAT, {"text": "x", "images": [svg]}])),
            "bad-request"
        );
        let not64 = json!({"mediaType": "image/png", "data": "a b"});
        assert_eq!(
            err("chatSend", json!([CHAT, {"text": "x", "images": [not64]}])),
            "bad-request"
        );
        let nine: Vec<Value> = (0..9).map(|_| img.clone()).collect();
        assert_eq!(
            err("chatSend", json!([CHAT, {"text": "x", "images": nine}])),
            "bad-request"
        );
    }

    #[test]
    fn prompt_answers() {
        let good = json!([CHAT, "p-abc123", {"decision": "deny", "message": "no"}]);
        assert!(matches!(ok("chatAnswerPrompt", good), Checked::App { .. }));
        assert_eq!(
            err(
                "chatAnswerPrompt",
                json!([CHAT, "p-ABC123", {"decision": "deny"}])
            ),
            "bad-request"
        );
        assert_eq!(
            err(
                "chatAnswerPrompt",
                json!([CHAT, "p-abc123", {"decision": "yolo"}])
            ),
            "bad-request"
        );
        assert_eq!(
            err(
                "chatAnswerPrompt",
                json!([CHAT, "p-abc123", {"decision": "answer"}])
            ),
            "bad-request"
        );
        let answers = json!({"decision": "answer", "answers": {"Q?": "A"}});
        assert!(matches!(
            ok("chatAnswerPrompt", json!([CHAT, "p-abc123", answers])),
            Checked::App { .. }
        ));
        let bad_answer = json!({"decision": "answer", "answers": {"Q?": 1}});
        assert_eq!(
            err("chatAnswerPrompt", json!([CHAT, "p-abc123", bad_answer])),
            "bad-request"
        );
    }

    #[test]
    fn configure() {
        assert!(matches!(
            ok("chatConfigure", json!([CHAT, {"mode": "plan"}])),
            Checked::App { .. }
        ));
        assert!(matches!(
            ok(
                "chatConfigure",
                json!([CHAT, {"model": "claude-opus-5-5[1m]"}])
            ),
            Checked::App { .. }
        ));
        assert_eq!(
            err(
                "chatConfigure",
                json!([CHAT, {"mode": "bypassPermissions"}])
            ),
            "bad-request"
        );
        assert_eq!(err("chatConfigure", json!([CHAT, {}])), "bad-request");
        assert_eq!(
            err("chatConfigure", json!([CHAT, {"model": "Opus"}])),
            "bad-request"
        );
        assert_eq!(
            err("chatConfigure", json!([CHAT, {"effort": "huge"}])),
            "bad-request"
        );
    }

    #[test]
    fn tasks_and_files() {
        assert!(matches!(
            ok("chatStopTask", json!([CHAT, "toolu_01-x"])),
            Checked::App { .. }
        ));
        assert_eq!(err("chatStopTask", json!([CHAT, "a/b"])), "bad-request");
        assert_eq!(
            err("chatStopTask", json!([CHAT, "x".repeat(129)])),
            "bad-request"
        );
        let cwd = panels()[0].cwd.clone();
        assert!(matches!(
            ok("chatFindFiles", json!([cwd, "src"])),
            Checked::App { .. }
        ));
        assert_eq!(
            err("chatFindFiles", json!(["/elsewhere", "src"])),
            "unknown-chat"
        );
        assert_eq!(err("chatFindFiles", json!([cwd, "a\nb"])), "bad-request");
        assert_eq!(
            err("chatFindFiles", json!([cwd, "x".repeat(201)])),
            "bad-request"
        );
    }

    #[test]
    fn transcripts_need_an_open_session() {
        let page = ok(
            "getTranscriptPage",
            json!(["sess-1", {"limit": 50, "before": null}]),
        );
        assert_eq!(
            page,
            Checked::App {
                panel_id: Some("pane-1".into()),
                args: vec![json!("sess-1"), json!({"limit": 50})]
            }
        );
        assert_eq!(
            err("getTranscriptPage", json!(["sess-2", {"limit": 50}])),
            "unknown-chat"
        );
        assert_eq!(
            err("getTranscriptPage", json!(["../x", {"limit": 50}])),
            "bad-request"
        );
        assert_eq!(
            err("getTranscriptPage", json!(["sess-1", {"limit": 501}])),
            "bad-request"
        );
        assert_eq!(
            err("getTranscriptPage", json!(["sess-1", {"limit": 1.5}])),
            "bad-request"
        );
        assert_eq!(
            err("getTranscriptPage", json!(["sess-1", {"limit": 5, "x": 1}])),
            "bad-request"
        );
        assert_eq!(
            err(
                "getTranscriptPage",
                json!(["sess-1", {"limit": 5, "agentId": "../a"}])
            ),
            "bad-request"
        );
        let r = json!({"offset": 10, "block": -1, "part": "content"});
        assert!(matches!(
            ok("getTranscriptBlock", json!(["sess-1", r, "agent-1"])),
            Checked::App { .. }
        ));
        let r = json!({"offset": -1, "block": 0, "part": "content"});
        assert_eq!(
            err("getTranscriptBlock", json!(["sess-1", r])),
            "bad-request"
        );
        let r = json!({"offset": 0, "block": 0, "part": "file"});
        assert_eq!(
            err("getTranscriptBlock", json!(["sess-1", r])),
            "bad-request"
        );
    }

    #[test]
    fn folder_paths() {
        assert!(matches!(
            ok("remoteFolders", json!([])),
            Checked::App { .. }
        ));
        assert_eq!(
            err("remoteFolders", json!(["relative/path"])),
            "bad-request"
        );
        assert_eq!(
            err("remoteFolders", json!(["\\\\server\\share"])),
            "bad-request"
        );
        assert_eq!(
            err("remoteFolders", json!(["//server/share"])),
            "bad-request"
        );
        assert_eq!(err("remoteOpenPanel", json!([7])), "bad-request");
        if cfg!(windows) {
            assert!(matches!(
                ok("remoteFolders", json!(["C:\\Users"])),
                Checked::App { .. }
            ));
            assert_eq!(err("remoteFolders", json!(["C:\\a\\..\\b"])), "bad-request");
            assert_eq!(err("remoteFolders", json!(["C:\\a:stream"])), "bad-request");
            assert_eq!(err("remoteFolders", json!(["\\\\?\\C:\\a"])), "bad-request");
        } else {
            assert!(matches!(
                ok("remoteFolders", json!(["/home"])),
                Checked::App { .. }
            ));
            assert_eq!(err("remoteFolders", json!(["/a/../b"])), "bad-request");
        }
    }
}
