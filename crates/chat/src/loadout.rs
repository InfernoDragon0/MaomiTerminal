//! What one Claude session used so far, for the "Used" dropdown (ported from AgentSummary
//! `sessionLoadout.ts` and `chatLoadout.ts`): calls per tool, instruction files loaded at
//! start, markdown read later, memories never read, skills (and skills listed but never
//! loaded), MCP servers and Maomi board cards. Only names, paths and ids are kept.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::BufRead as _;
use std::path::Path;

use serde_json::{Map, Value};

use crate::protocol::McpServer;

type Obj = Map<String, Value>;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CardUse {
    pub card: String,
    pub plan: Option<String>,
    pub claimed: bool,
    pub completed: bool,
    pub review: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Loadout {
    /// (name, count), busiest first.
    pub tools: Vec<(String, u32)>,
    /// (path, kind: User / Project / Local / AutoMem / Managed).
    pub instructions: Vec<(String, String)>,
    /// (path, count) of `.md` files read during the session.
    pub reads: Vec<(String, u32)>,
    pub memories_unread: Vec<String>,
    pub skills: Vec<(String, u32)>,
    pub skills_unused: Vec<String>,
    /// (server key as in tool names, calls).
    pub mcp_servers: Vec<(String, u32)>,
    pub cards: Vec<CardUse>,
    pub plans: Vec<String>,
}

fn path_key(p: &str) -> String {
    p.replace('\\', "/").to_lowercase()
}

/// `mcp__<server>__<tool>` → (server, tool); the server part may hold single underscores.
fn mcp_parts(name: &str) -> Option<(&str, &str)> {
    let rest = name.strip_prefix("mcp__")?;
    let i = rest.find("__")?;
    Some((&rest[..i], &rest[i + 2..])).filter(|(s, t)| !s.is_empty() && !t.is_empty())
}

fn is_board_server(server: &str) -> bool {
    server.ends_with("maomi-board") || server.ends_with("maomi_board")
}

enum Effect {
    Read(String),
    Skill(String),
    Plan(String),
    Cards(Vec<(String, String, String)>),
}

#[derive(Default)]
struct Builder {
    seen: HashSet<String>,
    tools: HashMap<String, u32>,
    mcp: HashMap<String, u32>,
    skills: HashMap<String, u32>,
    listed: HashSet<String>,
    instructions: BTreeMap<String, (String, String, String)>,
    reads: HashMap<String, (String, u32)>,
    cards: BTreeMap<String, CardUse>,
    plans: Vec<String>,
    pending: HashMap<String, Effect>,
    commands: Vec<String>,
}

impl Builder {
    fn push(&mut self, line: &str) {
        let Ok(Value::Object(e)) = serde_json::from_str::<Value>(line) else {
            return;
        };
        if e.get("isSidechain") == Some(&Value::Bool(true)) {
            return;
        }
        let ty = e.get("type").and_then(Value::as_str);
        if ty == Some("attachment")
            && let Some(a) = e.get("attachment").and_then(Value::as_object)
        {
            self.attachment(a);
        }
        let content = e.get("message").and_then(|m| m.get("content"));
        match (ty, content) {
            (Some("assistant"), Some(Value::Array(blocks))) => {
                for b in blocks {
                    if b.get("type").and_then(Value::as_str) == Some("tool_use")
                        && let Some(b) = b.as_object()
                    {
                        self.tool_use(b);
                    }
                }
            }
            (Some("user"), Some(Value::String(t))) => self.user_text(t),
            (Some("user"), Some(Value::Array(blocks))) => {
                for b in blocks {
                    match b.get("type").and_then(Value::as_str) {
                        Some("tool_result") => self.tool_result(b),
                        Some("text") => {
                            self.user_text(b.get("text").and_then(Value::as_str).unwrap_or(""))
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    fn attachment(&mut self, a: &Obj) {
        let s = |v: Option<&Value>| v.and_then(Value::as_str).unwrap_or("").to_owned();
        match a.get("type").and_then(Value::as_str) {
            Some("instructions") => {
                for f in a
                    .get("files")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let path = s(f.get("path"));
                    if path.is_empty() {
                        continue;
                    }
                    let kind = Some(s(f.get("type")))
                        .filter(|k| !k.is_empty())
                        .unwrap_or_else(|| "Other".into());
                    self.instructions
                        .insert(path_key(&path), (path, kind, s(f.get("content"))));
                }
            }
            Some("skill_listing") => {
                for line in s(a.get("content")).lines() {
                    // `- name: description`; plugin names hold a colon (`figma:figma-use`).
                    let Some(rest) = line.strip_prefix("- ") else {
                        continue;
                    };
                    if let Some(i) = rest.find(": ") {
                        let name = rest[..i].trim();
                        if !name.is_empty() && !name.contains(' ') {
                            self.listed.insert(name.to_owned());
                        }
                    }
                }
            }
            Some("deferred_tools_delta") => {
                for n in a
                    .get("addedNames")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    if let Some((server, _)) = n.as_str().and_then(mcp_parts) {
                        self.mcp.entry(server.to_owned()).or_insert(0);
                    }
                }
            }
            _ => {}
        }
    }

    fn user_text(&mut self, t: &str) {
        let mut rest = t;
        while let Some(i) = rest.find("<command-name>") {
            rest = &rest[i + "<command-name>".len()..];
            let Some(end) = rest.find("</command-name>") else {
                break;
            };
            let name = rest[..end].trim().trim_start_matches('/');
            if !name.is_empty() && !name.contains(char::is_whitespace) {
                self.commands.push(name.to_owned());
            }
        }
    }

    fn tool_use(&mut self, b: &Obj) {
        let id = b.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
        let name = b
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        if name.is_empty() || (!id.is_empty() && !self.seen.insert(id.clone())) {
            return;
        }
        *self.tools.entry(name.clone()).or_insert(0) += 1;
        let empty = Obj::new();
        let input = b.get("input").and_then(Value::as_object).unwrap_or(&empty);
        let mcp = mcp_parts(&name);
        if let Some((server, _)) = mcp {
            *self.mcp.entry(server.to_owned()).or_insert(0) += 1;
        }
        let Some(effect) = effect_of(&name, input, mcp) else {
            return;
        };
        if id.is_empty() {
            self.apply(effect);
        } else {
            self.pending.insert(id, effect);
        }
    }

    fn tool_result(&mut self, b: &Value) {
        let id = b.get("tool_use_id").and_then(Value::as_str).unwrap_or("");
        if let Some(effect) = self.pending.remove(id)
            && b.get("is_error") != Some(&Value::Bool(true))
        {
            self.apply(effect);
        }
    }

    fn apply(&mut self, effect: Effect) {
        match effect {
            Effect::Read(p) => {
                self.reads.entry(path_key(&p)).or_insert((p, 0)).1 += 1;
            }
            Effect::Skill(s) => *self.skills.entry(s).or_insert(0) += 1,
            Effect::Plan(p) => {
                if !self.plans.contains(&p) {
                    self.plans.push(p);
                }
            }
            Effect::Cards(list) => {
                for (op, plan, card) in list {
                    let row = self.cards.entry(card.clone()).or_insert_with(|| CardUse {
                        card,
                        plan: (!plan.is_empty()).then_some(plan),
                        ..CardUse::default()
                    });
                    match op.as_str() {
                        "claim" => row.claimed = true,
                        "complete_card" => row.completed = true,
                        "request_review" => row.review = true,
                        _ => {}
                    }
                }
            }
        }
    }

    fn result(mut self) -> Loadout {
        // Calls still without a result count: nothing says they failed.
        let pending: Vec<Effect> = self.pending.drain().map(|(_, e)| e).collect();
        for e in pending {
            self.apply(e);
        }
        for c in std::mem::take(&mut self.commands) {
            if self.listed.contains(&c) {
                *self.skills.entry(c).or_insert(0) += 1;
            }
        }
        let by_count = |m: &HashMap<String, u32>| {
            let mut v: Vec<(String, u32)> = m.iter().map(|(k, v)| (k.clone(), *v)).collect();
            v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            v
        };
        let loaded: HashSet<String> = self.instructions.keys().cloned().collect();
        let mut reads: Vec<(String, u32)> = self
            .reads
            .iter()
            .filter(|(k, _)| !loaded.contains(*k))
            .map(|(_, (p, n))| (p.clone(), *n))
            .collect();
        reads.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let read_keys: HashSet<&String> = self.reads.keys().chain(loaded.iter()).collect();
        let mut unread: BTreeMap<String, String> = BTreeMap::new();
        for (path, kind, content) in self.instructions.values() {
            if kind != "AutoMem" {
                continue;
            }
            let dir = Path::new(path).parent().unwrap_or(Path::new(""));
            for link in md_links(content) {
                if link.contains(':') {
                    continue;
                }
                let full = dir.join(&link).display().to_string();
                let k = path_key(&full);
                if !read_keys.contains(&k) {
                    unread.entry(k).or_insert(full);
                }
            }
        }
        let mut skills_unused: Vec<String> = self
            .listed
            .iter()
            .filter(|s| !self.skills.contains_key(*s))
            .cloned()
            .collect();
        skills_unused.sort();
        let mut memories_unread: Vec<String> = unread.into_values().collect();
        memories_unread.sort();
        Loadout {
            tools: by_count(&self.tools),
            instructions: self
                .instructions
                .values()
                .map(|(p, k, _)| (p.clone(), k.clone()))
                .collect(),
            reads,
            memories_unread,
            skills: by_count(&self.skills),
            skills_unused,
            mcp_servers: by_count(&self.mcp),
            cards: self.cards.into_values().collect(),
            plans: self.plans,
        }
    }
}

/// Markdown links to `.md` files: `](path.md)`.
fn md_links(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find("](") {
        rest = &rest[i + 2..];
        let Some(end) = rest.find(')') else { break };
        let link = &rest[..end];
        if link.to_ascii_lowercase().ends_with(".md") && !link.contains(char::is_whitespace) {
            out.push(link.to_owned());
        }
        rest = &rest[end..];
    }
    out
}

fn effect_of(name: &str, input: &Obj, mcp: Option<(&str, &str)>) -> Option<Effect> {
    let s = |k: &str| {
        input
            .get(k)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    };
    if name == "Read" {
        let p = s("file_path");
        return p
            .to_ascii_lowercase()
            .ends_with(".md")
            .then_some(Effect::Read(p));
    }
    if name == "Skill" {
        let skill = s("skill");
        return (!skill.is_empty()).then_some(Effect::Skill(skill));
    }
    let (server, tool) = mcp?;
    if !is_board_server(server) {
        return None;
    }
    let plan = s("plan");
    let card = |op: &str, plan: &str, card: &str| -> Option<(String, String, String)> {
        matches!(op, "claim" | "complete_card" | "request_review")
            .then(|| (op.to_owned(), plan.to_owned(), card.to_owned()))
            .filter(|_| !card.is_empty())
    };
    match tool {
        "open_plan" => (!plan.is_empty()).then_some(Effect::Plan(plan)),
        "board" => {
            let args = input.get("args");
            let a = |k: &str| {
                args.and_then(|a| a.get(k))
                    .and_then(Value::as_str)
                    .unwrap_or("")
            };
            let plan = if a("plan").is_empty() {
                plan.as_str()
            } else {
                a("plan")
            };
            card(&s("op"), plan, a("milestone")).map(|c| Effect::Cards(vec![c]))
        }
        "batch" => {
            let list: Vec<_> = input
                .get("changes")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|c| {
                    let f = |k: &str| c.get(k).and_then(Value::as_str).unwrap_or("");
                    card(f("op"), &plan, f("milestone"))
                })
                .collect();
            (!list.is_empty()).then_some(Effect::Cards(list))
        }
        op => card(op, &plan, &s("milestone")).map(|c| Effect::Cards(vec![c])),
    }
}

/// The loadout of transcript lines already in memory.
pub fn from_lines<'a>(lines: impl IntoIterator<Item = &'a str>) -> Loadout {
    let mut b = Builder::default();
    for line in lines {
        if !line.is_empty() {
            b.push(line);
        }
    }
    b.result()
}

/// The loadout of one transcript file, read line by line.
pub fn read(file: &Path) -> Loadout {
    let mut b = Builder::default();
    if let Ok(f) = std::fs::File::open(file) {
        for line in std::io::BufReader::new(f).lines().map_while(Result::ok) {
            if !line.is_empty() {
                b.push(&line);
            }
        }
    }
    b.result()
}

// ---- dropdown sections ----------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Row {
    pub name: String,
    /// Muted text after the name (`· global`).
    pub sub: Option<String>,
    /// Right column (`×3`, `user`, `8 calls`).
    pub meta: String,
    /// Full path or id for the tooltip.
    pub title: Option<String>,
    /// Opens this file.
    pub path: Option<String>,
    /// Opens this card (plan, card) or plan (plan, None).
    pub card: Option<(String, Option<String>)>,
    /// MCP status dot.
    pub status: Option<String>,
    pub done: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub label: Option<&'static str>,
    pub flagged: bool,
    pub rows: Vec<Row>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub id: &'static str,
    pub label: &'static str,
    pub count: u32,
    /// `9 tools · 47 calls`.
    pub summary: String,
    pub groups: Vec<Group>,
}

/// Claude Code's form of a server name in tool names (`claude.ai Figma` → `claude_ai_Figma`).
pub fn mcp_tool_key(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn plural(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

fn base_name(p: &str) -> String {
    p.rsplit(['/', '\\'])
        .find(|s| !s.is_empty())
        .unwrap_or(p)
        .to_owned()
}

fn parent_name(p: &str) -> String {
    let parts: Vec<&str> = p.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
    parts
        .len()
        .checked_sub(2)
        .map(|i| parts[i].to_owned())
        .unwrap_or_default()
}

fn is_memory(p: &str) -> bool {
    let k = path_key(p);
    k.rsplit_once('/')
        .is_some_and(|(dir, _)| dir.ends_with("/memory"))
}

/// The dropdown's sections; `titles` names board cards and plans by id when the board knows
/// them. Empty groups are dropped.
pub fn sections(
    l: &Loadout,
    live: Option<&[McpServer]>,
    titles: impl Fn(&str) -> Option<String>,
) -> Vec<Section> {
    let live_by_key: HashMap<String, &McpServer> = live
        .unwrap_or_default()
        .iter()
        .map(|s| (mcp_tool_key(&s.name), s))
        .collect();
    let tool_label = |name: &str| match mcp_parts(name) {
        Some((server, tool)) => {
            let shown = live_by_key.get(server).map_or(server, |s| s.name.as_str());
            format!("{shown} · {tool}")
        }
        None => name.to_owned(),
    };
    let calls: u32 = l.tools.iter().map(|t| t.1).sum();
    let tools = Section {
        id: "tools",
        label: "Tools",
        count: calls,
        summary: format!(
            "{} · {}",
            plural(l.tools.len(), "tool"),
            plural(calls as usize, "call")
        ),
        groups: vec![Group {
            label: None,
            flagged: false,
            rows: l
                .tools
                .iter()
                .map(|(name, n)| Row {
                    name: tool_label(name),
                    meta: format!("×{n}"),
                    title: Some(name.clone()),
                    ..Row::default()
                })
                .collect(),
        }],
    };
    let kind_label = |k: &str| match k {
        "User" => "user".to_owned(),
        "Project" => "project".to_owned(),
        "Local" => "local".to_owned(),
        "AutoMem" => "auto memory".to_owned(),
        "Managed" => "managed".to_owned(),
        other => other.to_lowercase(),
    };
    let md = Section {
        id: "md",
        label: "Instructions",
        count: (l.instructions.len() + l.reads.len()) as u32,
        summary: format!("{} loaded · {} read", l.instructions.len(), l.reads.len()),
        groups: vec![
            Group {
                label: Some("Loaded at start"),
                flagged: false,
                rows: l
                    .instructions
                    .iter()
                    .map(|(p, k)| Row {
                        name: base_name(p),
                        sub: Some(match k.as_str() {
                            "User" => "global".into(),
                            "AutoMem" => "memory index".into(),
                            _ => parent_name(p),
                        }),
                        meta: kind_label(k),
                        title: Some(p.clone()),
                        path: Some(p.clone()),
                        ..Row::default()
                    })
                    .collect(),
            },
            Group {
                label: Some("Read during the session"),
                flagged: false,
                rows: l
                    .reads
                    .iter()
                    .map(|(p, n)| Row {
                        name: base_name(p),
                        sub: is_memory(p).then(|| "memory".into()),
                        meta: format!("×{n}"),
                        title: Some(p.clone()),
                        path: Some(p.clone()),
                        ..Row::default()
                    })
                    .collect(),
            },
            Group {
                label: Some("Memories never read"),
                flagged: true,
                rows: l
                    .memories_unread
                    .iter()
                    .map(|p| Row {
                        name: base_name(p),
                        sub: Some("memory".into()),
                        meta: "listed in MEMORY.md".into(),
                        title: Some(p.clone()),
                        path: Some(p.clone()),
                        ..Row::default()
                    })
                    .collect(),
            },
        ],
    };
    let skills = Section {
        id: "skills",
        label: "Skills",
        count: l.skills.len() as u32,
        summary: l.skills.len().to_string(),
        groups: vec![
            Group {
                label: None,
                flagged: false,
                rows: l
                    .skills
                    .iter()
                    .map(|(s, n)| Row {
                        name: s.clone(),
                        meta: format!("×{n}"),
                        ..Row::default()
                    })
                    .collect(),
            },
            Group {
                label: Some("Listed, never loaded"),
                flagged: true,
                rows: l
                    .skills_unused
                    .iter()
                    .map(|s| Row {
                        name: s.clone(),
                        meta: "listed".into(),
                        ..Row::default()
                    })
                    .collect(),
            },
        ],
    };
    let called: HashSet<&str> = l.mcp_servers.iter().map(|s| s.0.as_str()).collect();
    let mut servers: Vec<Row> = l
        .mcp_servers
        .iter()
        .map(|(key, calls)| {
            let on = live_by_key.get(key);
            Row {
                name: on.map_or_else(|| key.clone(), |s| s.name.clone()),
                meta: if *calls > 0 {
                    plural(*calls as usize, "call")
                } else {
                    match on {
                        Some(s) if s.status != "connected" => s.status.clone(),
                        _ => "not used".into(),
                    }
                },
                status: on.map(|s| s.status.clone()),
                ..Row::default()
            }
        })
        .collect();
    for s in live.unwrap_or_default() {
        if !called.contains(mcp_tool_key(&s.name).as_str()) {
            servers.push(Row {
                name: s.name.clone(),
                meta: if s.status == "connected" {
                    "not used".into()
                } else {
                    s.status.clone()
                },
                status: Some(s.status.clone()),
                ..Row::default()
            });
        }
    }
    let connected = live
        .unwrap_or_default()
        .iter()
        .filter(|s| s.status == "connected")
        .count();
    let mcp = Section {
        id: "mcp",
        label: "MCP",
        count: servers.len() as u32,
        summary: if live.is_some() {
            format!("{connected} connected")
        } else {
            plural(servers.len(), "server")
        },
        groups: vec![Group {
            label: None,
            flagged: false,
            rows: servers,
        }],
    };
    let claimed = l.cards.iter().filter(|c| c.claimed).count();
    let completed = l.cards.iter().filter(|c| c.completed).count();
    let mut board_rows: Vec<Row> = l
        .cards
        .iter()
        .map(|c| {
            let title = titles(&c.card);
            Row {
                name: title.clone().unwrap_or_else(|| c.card.clone()),
                sub: title.map(|_| c.card.clone()),
                meta: if c.completed {
                    "✓ completed".into()
                } else if c.review {
                    "in review".into()
                } else {
                    "claimed".into()
                },
                done: c.completed,
                title: Some(c.card.clone()),
                card: c.plan.clone().map(|p| (p, Some(c.card.clone()))),
                ..Row::default()
            }
        })
        .collect();
    board_rows.extend(l.plans.iter().map(|p| Row {
        name: titles(p).unwrap_or_else(|| p.clone()),
        sub: Some("plan".into()),
        meta: "opened".into(),
        title: Some(p.clone()),
        card: Some((p.clone(), None)),
        ..Row::default()
    }));
    let board = Section {
        id: "board",
        label: "Board",
        count: (l.cards.len() + l.plans.len()) as u32,
        summary: format!("{claimed} claimed · {completed} completed"),
        groups: vec![Group {
            label: None,
            flagged: false,
            rows: board_rows,
        }],
    };
    [tools, md, skills, mcp, board]
        .into_iter()
        .map(|mut s| {
            s.groups.retain(|g| !g.rows.is_empty());
            s
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines() -> Vec<String> {
        serde_json::json!([
            {"type":"attachment","attachment":{"type":"instructions","files":[
                {"path":"C:\\u\\.claude\\CLAUDE.md","type":"User","content":""},
                {"path":"C:\\u\\mem\\memory\\MEMORY.md","type":"AutoMem","content":"- [A](a.md)\n- [B](b.md)"}]}},
            {"type":"attachment","attachment":{"type":"skill_listing","content":"- maomi-board: board\n- figma:figma-use: figma\n- simplify: tidy"}},
            {"type":"attachment","attachment":{"type":"deferred_tools_delta","addedNames":["mcp__claude_ai_Figma__get"]}},
            {"type":"assistant","message":{"content":[
                {"type":"tool_use","id":"1","name":"Read","input":{"file_path":"C:\\u\\mem\\memory\\a.md"}},
                {"type":"tool_use","id":"2","name":"Skill","input":{"skill":"maomi-board"}},
                {"type":"tool_use","id":"3","name":"mcp__maomi-board__claim","input":{"plan":"p-1","milestone":"m-1"}},
                {"type":"tool_use","id":"4","name":"mcp__maomi-board__board","input":{"op":"complete_card","args":{"plan":"p-1","milestone":"m-2"}}},
                {"type":"tool_use","id":"5","name":"Skill","input":{"skill":"simplify"}}]}},
            {"type":"user","message":{"content":[
                {"type":"tool_result","tool_use_id":"1","content":"x"},
                {"type":"tool_result","tool_use_id":"5","is_error":true,"content":"nope"}]}},
            {"type":"assistant","message":{"content":[{"type":"tool_use","id":"1","name":"Read","input":{}}]}}
        ])
        .as_array()
        .unwrap()
        .iter()
        .map(Value::to_string)
        .collect()
    }

    #[test]
    fn builds_the_loadout() {
        let lines = lines();
        let l = from_lines(lines.iter().map(String::as_str));
        assert_eq!(l.tools[0], ("Skill".into(), 2));
        assert_eq!(
            l.tools.iter().map(|t| t.1).sum::<u32>(),
            5,
            "duplicate block ids count once"
        );
        assert_eq!(l.reads.len(), 1);
        assert_eq!(l.memories_unread.len(), 1);
        assert!(l.memories_unread[0].ends_with("b.md"));
        assert_eq!(l.skills, vec![("maomi-board".into(), 1)]);
        assert_eq!(
            l.skills_unused,
            vec!["figma:figma-use".to_owned(), "simplify".to_owned()]
        );
        assert!(
            l.mcp_servers
                .iter()
                .any(|(s, n)| s == "claude_ai_Figma" && *n == 0)
        );
        assert_eq!(l.cards.len(), 2);
        assert!(l.cards.iter().any(|c| c.card == "m-2" && c.completed));
    }

    #[test]
    fn sections_merge_live_servers_and_titles() {
        let lines = lines();
        let l = from_lines(lines.iter().map(String::as_str));
        let live = vec![McpServer {
            name: "claude.ai Figma".into(),
            status: "needs-auth".into(),
            tools: None,
            error: None,
            scope: None,
        }];
        let s = sections(&l, Some(&live), |id| {
            (id == "m-1").then(|| "SDK host".into())
        });
        let mcp = s.iter().find(|s| s.id == "mcp").unwrap();
        let figma = mcp.groups[0]
            .rows
            .iter()
            .find(|r| r.name == "claude.ai Figma")
            .unwrap();
        assert_eq!(figma.meta, "needs-auth");
        let board = s.iter().find(|s| s.id == "board").unwrap();
        assert_eq!(board.groups[0].rows[0].name, "SDK host");
        assert_eq!(board.summary, "1 claimed · 1 completed");
        let md = s.iter().find(|s| s.id == "md").unwrap();
        assert!(md.groups.iter().any(|g| g.flagged));
    }
}
