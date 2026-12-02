//! What an opened tool row shows for the call's input (ported from AgentSummary
//! `chatToolView.ts`): a shell call's command, a red / green diff of an edit, a write's content,
//! the few fields of a read or search, else pretty-printed JSON. The row keeps a raw JSON toggle.

use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sign {
    Removed,
    Added,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub sign: Sign,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputView {
    Code(String),
    Diff {
        path: String,
        hunks: Vec<Vec<DiffLine>>,
    },
    Fields(Vec<(String, String)>),
    Json(String),
}

/// Diff lines shown before "N more lines (Raw shows all)".
pub const MAX_DIFF_LINES: usize = 300;

fn diff_hunk(old: &str, new: &str) -> Vec<DiffLine> {
    let lines = |t: &str, sign: Sign| -> Vec<DiffLine> {
        if t.is_empty() {
            return Vec::new();
        }
        t.replace("\r\n", "\n")
            .split('\n')
            .map(|text| DiffLine {
                sign,
                text: text.to_owned(),
            })
            .collect()
    };
    let mut out = lines(old, Sign::Removed);
    out.extend(lines(new, Sign::Added));
    out
}

/// Input JSON, indented when it parses.
pub fn pretty(json: &str) -> String {
    serde_json::from_str::<Value>(json)
        .ok()
        .and_then(|v| serde_json::to_string_pretty(&v).ok())
        .unwrap_or_else(|| json.to_owned())
}

fn scalar(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// The view of `name`'s input JSON (as a transcript block read returns it).
pub fn input_view(name: &str, json: &str) -> InputView {
    let Ok(Value::Object(a)) = serde_json::from_str::<Value>(json) else {
        return InputView::Json(json.to_owned());
    };
    let s = |k: &str| a.get(k).and_then(Value::as_str);
    match name {
        "Bash" | "PowerShell" => {
            if let Some(c) = s("command").filter(|c| !c.is_empty()) {
                return InputView::Code(c.to_owned());
            }
        }
        "Edit" => {
            if let (Some(old), Some(new)) = (s("old_string"), s("new_string")) {
                return InputView::Diff {
                    path: s("file_path").unwrap_or("").to_owned(),
                    hunks: vec![diff_hunk(old, new)],
                };
            }
        }
        "MultiEdit" => {
            if let Some(edits) = a.get("edits").and_then(Value::as_array) {
                return InputView::Diff {
                    path: s("file_path").unwrap_or("").to_owned(),
                    hunks: edits
                        .iter()
                        .filter(|e| e.is_object())
                        .map(|e| {
                            let f = |k: &str| e.get(k).and_then(Value::as_str).unwrap_or("");
                            diff_hunk(f("old_string"), f("new_string"))
                        })
                        .collect(),
                };
            }
        }
        "Write" => {
            if let Some(content) = s("content") {
                return InputView::Diff {
                    path: s("file_path").unwrap_or("").to_owned(),
                    hunks: vec![diff_hunk("", content)],
                };
            }
        }
        "Read" | "Grep" | "Glob" | "WebFetch" | "WebSearch" => {
            let rows: Vec<(String, String)> = a
                .iter()
                .filter_map(|(k, v)| Some((k.replace('_', " "), scalar(v)?)))
                .collect();
            if !rows.is_empty() {
                return InputView::Fields(rows);
            }
        }
        _ => {}
    }
    InputView::Json(pretty(json))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn views() {
        assert_eq!(
            input_view("Bash", r#"{"command":"cargo test"}"#),
            InputView::Code("cargo test".into())
        );
        let InputView::Diff { hunks, .. } = input_view(
            "Edit",
            r#"{"file_path":"a.rs","old_string":"x","new_string":"y\nz"}"#,
        ) else {
            panic!()
        };
        assert_eq!(hunks[0].len(), 3);
        assert_eq!(hunks[0][0].sign, Sign::Removed);
        assert!(matches!(
            input_view("Grep", r#"{"pattern":"Limit","-n":true}"#),
            InputView::Fields(rows) if rows.len() == 2
        ));
        assert!(matches!(input_view("Other", "{bad"), InputView::Json(t) if t == "{bad"));
    }
}
