//! The chat timeline as rows (ported from AgentSummary `chatTimeline.ts`): merging transcript
//! pages, re-pairing tool calls with results across pages, and turning entries into rows
//! (gap dividers, "you" bubbles, turns with runs of work folded into one block, compactions).

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::format;
use crate::state::LocalMessage;
use crate::transcript::{Entry, Kind, NoticeLevel, NoticeSource, Tool, ToolStatus};

/// A pause longer than this gets a "12 min later" divider.
pub const GAP_MS: u64 = 10 * 60_000;

fn tool_of(e: &Entry) -> Option<&Tool> {
    match &e.kind {
        Kind::Tool(t) => Some(t.as_ref()),
        _ => None,
    }
}

/// Drops duplicates (same key, or the same tool call on two pages) keeping the first position;
/// a call with its result beats a pending copy, else the newer copy wins.
pub fn normalize(list: Vec<Entry>) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::with_capacity(list.len());
    let mut by_key: HashMap<String, usize> = HashMap::new();
    let mut by_tool: HashMap<String, usize> = HashMap::new();
    for e in list {
        let at = by_key
            .get(&e.meta.key)
            .or_else(|| tool_of(&e).and_then(|t| by_tool.get(&t.id)))
            .copied();
        if let Some(at) = at {
            let keep_old = matches!(
                (tool_of(&out[at]), tool_of(&e)),
                (Some(old), Some(new)) if old.status != ToolStatus::Pending && new.status == ToolStatus::Pending
            );
            by_key.insert(e.meta.key.clone(), at);
            if !keep_old {
                out[at] = e;
            }
            continue;
        }
        by_key.insert(e.meta.key.clone(), out.len());
        if let Some(t) = tool_of(&e) {
            by_tool.insert(t.id.clone(), out.len());
        }
        out.push(e);
    }
    out
}

/// An older page joins in front of what is shown.
pub fn prepend_older(current: Vec<Entry>, older: Vec<Entry>) -> Vec<Entry> {
    let mut all = older;
    all.extend(current);
    normalize(all)
}

/// A fresh newest page replaces the shown tail from the first entry they share. `reset`:
/// nothing overlaps, so the caller takes the page's cursor as the new "load earlier" cursor.
pub fn merge_newest(current: Vec<Entry>, page: Vec<Entry>) -> (Vec<Entry>, bool) {
    if page.is_empty() {
        return (current, false);
    }
    let keys: HashSet<&str> = page.iter().map(|e| e.meta.key.as_str()).collect();
    let tools: HashSet<&str> = page
        .iter()
        .filter_map(tool_of)
        .map(|t| t.id.as_str())
        .collect();
    let at = current.iter().position(|e| {
        keys.contains(e.meta.key.as_str())
            || tool_of(e).is_some_and(|t| tools.contains(t.id.as_str()))
    });
    match at {
        None | Some(0) => (normalize(page), true),
        Some(at) => {
            let mut all: Vec<Entry> = current.into_iter().take(at).collect();
            all.extend(page);
            (normalize(all), false)
        }
    }
}

/// `entries` ending with `unsaved` (see [`crate::state::ChatSession::unsaved`]) in place of the
/// unsaved blocks shown before.
pub fn show_unsaved(entries: &mut Vec<Entry>, unsaved: &[Entry]) {
    entries.retain(|e| !e.is_live());
    entries.extend_from_slice(unsaved);
}

/// Ids of the calls still running: the pending calls at the end of the timeline.
pub fn live_tool_ids(entries: &[Entry], running: bool) -> HashSet<String> {
    let mut out = HashSet::new();
    if !running {
        return out;
    }
    for e in entries.iter().rev() {
        if matches!(e.kind, Kind::Thinking { .. }) {
            continue;
        }
        let Some(t) = tool_of(e) else { break };
        if t.status == ToolStatus::Pending {
            out.insert(t.id.clone());
        }
    }
    out
}

/// The mockup page a maomi-board call saved, changed or showed.
pub fn board_mockup_id(name: &str, input: &str) -> Option<String> {
    let op = name.rsplit_once("maomi-board__").map(|(_, op)| op)?;
    let a: Value = serde_json::from_str(input).unwrap_or(Value::Null);
    let (op, args) = if op == "board" {
        (
            a.get("op").and_then(Value::as_str).unwrap_or("").to_owned(),
            a.get("args").cloned().unwrap_or(Value::Null),
        )
    } else {
        (op.to_owned(), a)
    };
    let key = match op.as_str() {
        "mockup_save" | "mockup_patch" | "mockup_studio" => "id",
        "show" => "mockup",
        _ => return None,
    };
    let id = args.get(key).and_then(Value::as_str)?;
    let ok = !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    ok.then(|| id.to_owned())
}

/// Calls shown on their own row, never folded into a tool group or "Worked": a mockup the
/// call saved or showed, and a handoff (`end_session`, drawn as the Daydream card).
fn stands_alone(name: &str, input: &str) -> bool {
    board_mockup_id(name, input).is_some() || crate::board::handoff_call(name, input).is_some()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnItem {
    Thinking {
        entry: usize,
        secs: u64,
    },
    Reply {
        entry: usize,
    },
    Tool {
        entry: usize,
    },
    /// Consecutive plain tool calls.
    Tools {
        entries: Vec<usize>,
    },
    Question {
        entry: usize,
    },
    Subagent {
        entry: usize,
    },
    Notice {
        entry: usize,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    /// Typed in this chat (or a terminal before it).
    Chat,
    Queued,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    Gap {
        key: String,
        label: String,
    },
    /// A prompt: from the transcript (`entry`), or sent here and not in the transcript yet.
    You {
        key: String,
        at: u64,
        text: String,
        via: Via,
        entry: Option<usize>,
        /// The paired phone that sent it, while this app run remembers (see [`LocalMessage::from`]).
        from: Option<String>,
    },
    /// Claude's side between two prompts. The cycle's last turn carries its output tokens;
    /// `open` when no prompt follows yet.
    Turn {
        key: String,
        at: u64,
        items: Vec<TurnItem>,
        tokens: Option<u64>,
        open: bool,
        model: Option<String>,
        effort: Option<String>,
    },
    Compaction {
        key: String,
        entry: usize,
    },
}

fn squash(t: &str) -> String {
    t.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The transcript prompt a locally sent message became.
fn matches_local(e: &Entry, m: &LocalMessage) -> bool {
    let Kind::User { text, .. } = &e.kind else {
        return false;
    };
    if e.meta.at + 5_000 < m.at {
        return false;
    }
    let want: String = squash(&m.text).chars().take(200).collect();
    !want.is_empty() && squash(text).contains(&want)
}

fn thinking_secs(entries: &[Entry], i: usize) -> u64 {
    match (entries.get(i), entries.get(i + 1)) {
        (Some(e), Some(next)) if e.meta.at > 0 && next.meta.at > e.meta.at => {
            (next.meta.at - e.meta.at + 500) / 1000
        }
        _ => 0,
    }
}

/// Divider text: the day at the top and across midnight, else how long the pause was.
pub fn gap_label(prev: u64, at: u64, now: u64) -> String {
    let same_day = prev > 0 && format::day_label(prev, now) == format::day_label(at, now);
    if !same_day {
        return format!("{} · {}", format::day_label(at, now), format::hm(at));
    }
    let min = (at.saturating_sub(prev) + 30_000) / 60_000;
    let span = if min < 60 {
        format!("{min} min")
    } else if min.is_multiple_of(60) {
        format!("{} h", min / 60)
    } else {
        format!("{} h {} min", min / 60, min % 60)
    };
    format!("{span} later · {}", format::hm(at))
}

/// Builds the rows of a timeline (oldest first). Indexes in rows point into `entries`.
pub fn build(entries: &[Entry], local: &[LocalMessage], gaps: bool, now: u64) -> Vec<Row> {
    let mut matched: HashSet<usize> = HashSet::new();
    // Transcript prompts that came from a phone keep its name.
    let mut phone: HashMap<usize, String> = HashMap::new();
    let mut loose: Vec<&LocalMessage> = Vec::new();
    for m in local.iter().filter(|m| !m.queued) {
        match (0..entries.len()).find(|&i| !matched.contains(&i) && matches_local(&entries[i], m)) {
            Some(i) => {
                matched.insert(i);
                if let Some(from) = &m.from {
                    phone.insert(i, from.clone());
                }
            }
            None => loose.push(m),
        }
    }
    enum Item<'a> {
        E(usize),
        M(&'a LocalMessage),
    }
    let mut items: Vec<Item> = (0..entries.len()).map(Item::E).collect();
    for m in loose {
        let at = items
            .iter()
            .position(|x| match x {
                Item::E(i) => entries[*i].meta.at > m.at,
                Item::M(o) => o.at > m.at,
            })
            .unwrap_or(items.len());
        items.insert(at, Item::M(m));
    }

    let mut rows: Vec<Row> = Vec::new();
    let mut turn: Option<usize> = None; // index into rows of the open turn
    let mut cycle_turn: Option<usize> = None;
    let mut cycle_tokens: u64 = 0;
    let mut prev_at: u64 = 0;
    let close_cycle =
        |rows: &mut Vec<Row>, cycle_turn: &mut Option<usize>, tokens: &mut u64, open: bool| {
            if let Some(Row::Turn {
                tokens: t, open: o, ..
            }) = cycle_turn.and_then(|i| rows.get_mut(i))
                && *tokens > 0
            {
                *t = Some(*tokens);
                *o = open;
            }
            *cycle_turn = None;
            *tokens = 0;
        };
    for item in items {
        let (at, key) = match &item {
            Item::E(i) => (entries[*i].meta.at, entries[*i].meta.key.clone()),
            Item::M(m) => (m.at, format!("l{}", m.at)),
        };
        if gaps && at > 0 {
            if prev_at == 0 || at - prev_at.min(at) > GAP_MS {
                rows.push(Row::Gap {
                    key: format!("gap:{key}"),
                    label: gap_label(prev_at, at, now),
                });
                turn = None;
            }
            prev_at = at;
        }
        let i = match item {
            Item::M(m) => {
                turn = None;
                close_cycle(&mut rows, &mut cycle_turn, &mut cycle_tokens, false);
                rows.push(Row::You {
                    key: format!("l:{}", m.at),
                    at: m.at,
                    text: m.text.clone(),
                    via: Via::Chat,
                    entry: None,
                    from: m.from.clone(),
                });
                continue;
            }
            Item::E(i) => i,
        };
        let e = &entries[i];
        match &e.kind {
            Kind::User { text, .. } => {
                turn = None;
                close_cycle(&mut rows, &mut cycle_turn, &mut cycle_tokens, false);
                rows.push(Row::You {
                    key: e.meta.key.clone(),
                    at: e.meta.at,
                    text: text.clone(),
                    via: Via::Chat,
                    entry: Some(i),
                    from: phone.get(&i).cloned(),
                });
                continue;
            }
            Kind::Compaction { .. } => {
                turn = None;
                close_cycle(&mut rows, &mut cycle_turn, &mut cycle_tokens, false);
                rows.push(Row::Compaction {
                    key: e.meta.key.clone(),
                    entry: i,
                });
                continue;
            }
            _ => {}
        }
        let t = match turn {
            Some(t) => t,
            None => {
                rows.push(Row::Turn {
                    key: format!("t:{}", e.meta.key),
                    at: e.meta.at,
                    items: Vec::new(),
                    tokens: None,
                    open: false,
                    model: None,
                    effort: None,
                });
                turn = Some(rows.len() - 1);
                rows.len() - 1
            }
        };
        cycle_turn = Some(t);
        cycle_tokens += e.meta.output_tokens.unwrap_or(0);
        let Row::Turn {
            items,
            model,
            effort,
            ..
        } = &mut rows[t]
        else {
            continue;
        };
        if model.is_none() && e.meta.model.is_some() {
            model.clone_from(&e.meta.model);
            effort.clone_from(&e.meta.effort);
        }
        match &e.kind {
            Kind::Tool(tool) if tool.subagent.is_some() => {
                items.push(TurnItem::Subagent { entry: i })
            }
            Kind::Tool(tool) if !tool.questions.is_empty() => {
                items.push(TurnItem::Question { entry: i })
            }
            Kind::Tool(tool) => {
                let mockup = stands_alone(&tool.name, &tool.input);
                let last_plain = |idx: usize| {
                    tool_of(&entries[idx]).is_some_and(|t| !stands_alone(&t.name, &t.input))
                };
                match items.last_mut() {
                    _ if mockup => items.push(TurnItem::Tool { entry: i }),
                    Some(TurnItem::Tools { entries: group }) => group.push(i),
                    Some(last @ TurnItem::Tool { .. }) => {
                        let TurnItem::Tool { entry: prev } = *last else {
                            unreachable!()
                        };
                        if last_plain(prev) {
                            *last = TurnItem::Tools {
                                entries: vec![prev, i],
                            };
                        } else {
                            items.push(TurnItem::Tool { entry: i });
                        }
                    }
                    _ => items.push(TurnItem::Tool { entry: i }),
                }
            }
            Kind::Thinking { .. } => items.push(TurnItem::Thinking {
                entry: i,
                secs: thinking_secs(entries, i),
            }),
            Kind::Assistant { .. } => {
                items.push(TurnItem::Reply { entry: i });
                turn = None; // a reply closes the turn
            }
            Kind::Notice { .. } => items.push(TurnItem::Notice { entry: i }),
            Kind::User { .. } | Kind::Compaction { .. } => {}
        }
    }
    close_cycle(&mut rows, &mut cycle_turn, &mut cycle_tokens, true);
    for m in local.iter().filter(|m| m.queued) {
        rows.push(Row::You {
            key: format!("q:{}", m.at),
            at: m.at,
            text: m.text.clone(),
            via: Via::Queued,
            entry: None,
            from: m.from.clone(),
        });
    }
    rows
}

/// A turn's items in display blocks: each run of 2+ empty thoughts / tool calls / quiet hook
/// notes becomes one `Work` block ("Worked · 3 thoughts · 6 tools", closed by default).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnBlock {
    Item(TurnItem),
    Work {
        key: String,
        items: Vec<TurnItem>,
        thoughts: usize,
        tools: Vec<usize>,
        hooks: usize,
    },
}

/// Plain hook notes fold with the work; a hook that stopped a call and Maomi tips stand alone.
pub fn is_quiet_hook_note(source: NoticeSource, level: NoticeLevel, text: &str) -> bool {
    source == NoticeSource::Hook
        && level == NoticeLevel::Info
        && !text
            .split_once("hook:")
            .is_some_and(|(_, rest)| rest.trim_start().to_ascii_lowercase().starts_with("maomi:"))
}

fn is_work(entries: &[Entry], it: &TurnItem) -> bool {
    match it {
        TurnItem::Thinking { entry, .. } => {
            matches!(entries[*entry].kind, Kind::Thinking { empty: true, .. })
        }
        TurnItem::Tool { entry } => {
            tool_of(&entries[*entry]).is_some_and(|t| !stands_alone(&t.name, &t.input))
        }
        TurnItem::Tools { .. } => true,
        TurnItem::Notice { entry } => match &entries[*entry].kind {
            Kind::Notice {
                source,
                level,
                text,
                ..
            } => is_quiet_hook_note(*source, *level, text),
            _ => false,
        },
        _ => false,
    }
}

pub fn turn_blocks(entries: &[Entry], items: &[TurnItem]) -> Vec<TurnBlock> {
    let mut out = Vec::new();
    let mut run: Vec<TurnItem> = Vec::new();
    let flush = |run: &mut Vec<TurnItem>, out: &mut Vec<TurnBlock>| {
        if run.len() >= 2 {
            let tools = run
                .iter()
                .flat_map(|it| match it {
                    TurnItem::Tool { entry } => vec![*entry],
                    TurnItem::Tools { entries } => entries.clone(),
                    _ => Vec::new(),
                })
                .collect();
            let thoughts = run
                .iter()
                .filter(|it| matches!(it, TurnItem::Thinking { .. }))
                .count();
            let hooks = run
                .iter()
                .filter(|it| matches!(it, TurnItem::Notice { .. }))
                .count();
            let key = format!("w:{}", first_key(entries, &run[0]));
            out.push(TurnBlock::Work {
                key,
                items: std::mem::take(run),
                thoughts,
                tools,
                hooks,
            });
        } else {
            out.extend(run.drain(..).map(TurnBlock::Item));
        }
    };
    for it in items {
        if is_work(entries, it) {
            run.push(it.clone());
            continue;
        }
        flush(&mut run, &mut out);
        out.push(TurnBlock::Item(it.clone()));
    }
    flush(&mut run, &mut out);
    out
}

/// The entry key of an item's first entry.
pub fn first_key(entries: &[Entry], it: &TurnItem) -> String {
    let i = match it {
        TurnItem::Tools { entries: e } => e[0],
        TurnItem::Thinking { entry, .. }
        | TurnItem::Reply { entry }
        | TurnItem::Tool { entry }
        | TurnItem::Question { entry }
        | TurnItem::Subagent { entry }
        | TurnItem::Notice { entry } => *entry,
    };
    entries[i].meta.key.clone()
}

/// `3 thoughts · 6 tools · 1 hook note`.
pub fn work_summary(thoughts: usize, tools: usize, hooks: usize) -> String {
    let plural =
        |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    let mut parts = Vec::new();
    if thoughts > 0 {
        parts.push(plural(thoughts, "thought", "thoughts"));
    }
    if tools > 0 {
        parts.push(plural(tools, "tool", "tools"));
    }
    if hooks > 0 {
        parts.push(plural(hooks, "hook note", "hook notes"));
    }
    parts.join(" · ")
}

/// `512 B`, `214 KB`, `3.2 MB`.
pub fn format_bytes(n: u64) -> String {
    if n < 1024 {
        format!("{n} B")
    } else if n < 1024 * 1024 {
        format!("{} KB", (n + 512) / 1024)
    } else {
        format!("{:.1} MB", n as f64 / (1024.0 * 1024.0))
    }
}

/// Long enough that the box clips it behind "Show more".
pub fn needs_clip(text: &str) -> bool {
    text.len() > 600 || text.lines().count() > 6
}

/// An async subagent call returns only a launch notice, not the subagent's answer.
pub fn is_launch_ack(text: &str) -> bool {
    let t = text.trim_start().to_ascii_lowercase();
    t.starts_with("agent launched")
        || t.starts_with("async agent launched")
        || t.starts_with("agent was launched")
        || t.contains("running in the background")
}

/// Whether `label` is (one of) the answer(s) the user picked.
pub fn is_picked(answer: Option<&str>, label: &str, multi: bool) -> bool {
    match answer {
        Some(a) => a == label || (multi && a.split(", ").any(|x| x == label)),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::{Meta, Part, Ref};

    fn meta(key: &str, at: u64) -> Meta {
        Meta {
            key: key.into(),
            at,
            ..Meta::default()
        }
    }

    fn r() -> Ref {
        Ref {
            offset: 0,
            block: 0,
            part: Part::Input,
            uuid: None,
        }
    }

    fn tool(key: &str, id: &str, at: u64, status: ToolStatus) -> Entry {
        Entry {
            meta: meta(key, at),
            kind: Kind::Tool(Box::new(Tool {
                id: id.into(),
                name: "Read".into(),
                status,
                result: None,
                input_ref: r(),
                input: "a.rs".into(),
                description: None,
                path: None,
                added: None,
                removed: None,
                lines: None,
                hits: None,
                questions: Vec::new(),
                subagent: None,
            })),
        }
    }

    fn user(key: &str, at: u64, text: &str) -> Entry {
        Entry {
            meta: meta(key, at),
            kind: Kind::User {
                text: text.into(),
                truncated: false,
                images: Vec::new(),
                r#ref: None,
            },
        }
    }

    fn reply(key: &str, at: u64) -> Entry {
        let mut m = meta(key, at);
        m.output_tokens = Some(100);
        m.model = Some("claude-opus-5-5".into());
        m.effort = Some("high".into());
        Entry {
            meta: m,
            kind: Kind::Assistant {
                text: "done".into(),
                truncated: false,
                refs: Vec::new(),
            },
        }
    }

    #[test]
    fn tool_copies_keep_their_result() {
        let list = vec![
            tool("k1", "t1", 1, ToolStatus::Ok),
            tool("k1", "t1", 1, ToolStatus::Pending),
        ];
        let out = normalize(list);
        assert_eq!(out.len(), 1);
        assert_eq!(tool_of(&out[0]).unwrap().status, ToolStatus::Ok);
    }

    #[test]
    fn rows_group_tools_and_stamp_tokens() {
        let entries = vec![
            user("u1", 1_000, "hi"),
            tool("a", "t1", 2_000, ToolStatus::Ok),
            tool("b", "t2", 3_000, ToolStatus::Ok),
            reply("c", 4_000),
        ];
        let rows = build(&entries, &[], false, 10_000);
        assert_eq!(rows.len(), 2);
        let Row::Turn {
            items,
            tokens,
            open,
            model,
            ..
        } = &rows[1]
        else {
            panic!()
        };
        assert_eq!(
            items[0],
            TurnItem::Tools {
                entries: vec![1, 2]
            }
        );
        assert_eq!(*tokens, Some(100));
        assert!(*open);
        assert_eq!(model.as_deref(), Some("claude-opus-5-5"));
        // One "Used 2 tools" group alone is not a Worked fold; a thought before it makes one.
        let blocks = turn_blocks(&entries, items);
        assert!(matches!(
            &blocks[0],
            TurnBlock::Item(TurnItem::Tools { .. })
        ));
        let with_thought = [TurnItem::Tool { entry: 1 }, items[0].clone()];
        let blocks = turn_blocks(&entries, &with_thought);
        assert!(matches!(&blocks[0], TurnBlock::Work { tools, .. } if tools.len() == 3));
    }

    #[test]
    fn local_messages_match_or_stand_alone_and_queued_come_last() {
        let entries = vec![user("u1", 10_000, "Add the strip")];
        let local = vec![
            LocalMessage {
                at: 9_000,
                text: "Add the strip".into(),
                queued: false,
                from: Some("iPhone".into()),
            },
            LocalMessage {
                at: 20_000,
                text: "not yet in the transcript".into(),
                queued: false,
                from: None,
            },
            LocalMessage {
                at: 30_000,
                text: "queued".into(),
                queued: true,
                from: None,
            },
        ];
        let rows = build(&entries, &local, false, 40_000);
        assert_eq!(rows.len(), 3);
        // The phone's message keeps its mark once the transcript has it.
        assert!(matches!(
            &rows[0],
            Row::You { entry: Some(0), from: Some(f), .. } if f == "iPhone"
        ));
        assert!(matches!(
            &rows[1],
            Row::You {
                entry: None,
                via: Via::Chat,
                ..
            }
        ));
        assert!(matches!(
            &rows[2],
            Row::You {
                via: Via::Queued,
                ..
            }
        ));
    }

    #[test]
    fn gaps_and_labels() {
        let entries = vec![user("u1", 1_000, "a"), user("u2", 1_000 + 12 * 60_000, "b")];
        let rows = build(&entries, &[], true, 2_000_000);
        let gaps: Vec<&Row> = rows
            .iter()
            .filter(|r| matches!(r, Row::Gap { .. }))
            .collect();
        assert_eq!(gaps.len(), 2);
        let Row::Gap { label, .. } = gaps[1] else {
            panic!()
        };
        assert!(label.starts_with("12 min later"));
        assert_eq!(work_summary(3, 6, 1), "3 thoughts · 6 tools · 1 hook note");
        assert_eq!(format_bytes(219_136), "214 KB");
    }

    #[test]
    fn handoff_calls_stay_out_of_tool_groups() {
        let mut handoff = tool("k3", "t3", 4, ToolStatus::Ok);
        if let Kind::Tool(t) = &mut handoff.kind {
            t.name = "mcp__maomi-board__end_session".into();
            t.input = r#"{"plan":"p-1","done":["[added] x"]}"#.into();
        }
        let entries = vec![
            user("u", 1, "go"),
            tool("k1", "t1", 2, ToolStatus::Ok),
            tool("k2", "t2", 3, ToolStatus::Ok),
            handoff,
            tool("k4", "t4", 5, ToolStatus::Ok),
        ];
        let rows = build(&entries, &[], false, 10);
        let Some(Row::Turn { items, .. }) = rows.last() else {
            panic!("no turn");
        };
        assert_eq!(
            items,
            &vec![
                TurnItem::Tools {
                    entries: vec![1, 2]
                },
                TurnItem::Tool { entry: 3 },
                TurnItem::Tool { entry: 4 },
            ]
        );
        let blocks = turn_blocks(&entries, items);
        assert!(blocks.contains(&TurnBlock::Item(TurnItem::Tool { entry: 3 })));
    }

    #[test]
    fn mockup_calls_and_merges() {
        assert_eq!(
            board_mockup_id(
                "mcp__maomi-board__board",
                r#"{"op":"mockup_save","args":{"id":"claude-tab"}}"#
            )
            .as_deref(),
            Some("claude-tab")
        );
        assert!(board_mockup_id("mcp__maomi-board__board", r#"{"op":"search"}"#).is_none());
        let current = vec![user("u1", 1, "a"), tool("k", "t1", 2, ToolStatus::Pending)];
        let page = vec![tool("k", "t1", 2, ToolStatus::Ok), reply("r", 3)];
        let (merged, reset) = merge_newest(current, page);
        assert!(!reset);
        assert_eq!(merged.len(), 3);
        assert!(live_tool_ids(&merged, true).is_empty());
        assert!(is_picked(Some("A, B"), "B", true));
    }
}
