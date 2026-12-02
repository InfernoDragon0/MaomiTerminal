//! Board context in the chat (ported from AgentSummary `chatBoard.ts` and `chatReviews.ts`):
//! - the Working-on strip: the card the chat's session holds, its tasks and progress;
//! - Board rows: a maomi-board call as one short line (`Ticked ✓ Map SDK messages`);
//! - refs: card ids and titles, plan ids, decision / lesson ids and "task 2" of the held card
//!   in Claude's text become chips; the first card named in a turn shows as a card block;
//! - the end_session handoff with its Daydream, reviews the session asked for, and plans to
//!   continue.
//!
//! The board is the chat folder's project: its active plans plus plans the session holds cards
//! on (at most 8), and its decision log. Only ids and titles on it match.

use std::path::{Path, PathBuf};

use maomi_workbench::{Card, CardType, Column, MockupStatus, Plan, PlanStatus, PlanSummary};
use regex::Regex;
use serde::Deserialize;
use serde_json::Value;

const MAX_PLANS: usize = 8;
/// Card titles shorter than this stay plain text (too likely to be ordinary words).
const MIN_TITLE: usize = 12;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Decision {
    pub id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub at: i64,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub retired: bool,
    #[serde(default)]
    pub superseded_by: Option<String>,
    #[serde(skip)]
    pub plan_id: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ChatBoard {
    pub project_key: String,
    pub project_path: PathBuf,
    pub board_dir: PathBuf,
    pub plans: Vec<Plan>,
    pub summaries: Vec<PlanSummary>,
    pub decisions: Vec<Decision>,
    pub card_types: Vec<CardType>,
}

fn within(dir: &Path, root: &Path) -> bool {
    let norm = |p: &Path| {
        p.display()
            .to_string()
            .replace('\\', "/")
            .trim_end_matches('/')
            .to_lowercase()
    };
    let (d, r) = (norm(dir), norm(root));
    d == r || d.starts_with(&format!("{r}/"))
}

#[derive(Deserialize)]
struct LogFile {
    #[serde(default)]
    entries: Vec<Decision>,
}

fn read_log(path: &Path, plan_id: Option<&str>) -> Vec<Decision> {
    let Ok(bytes) = std::fs::read(path) else {
        return Vec::new();
    };
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    serde_json::from_slice::<LogFile>(bytes)
        .map(|f| {
            f.entries
                .into_iter()
                .map(|mut d| {
                    d.plan_id = plan_id.map(str::to_owned);
                    d
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The board of the project `cwd` is in; None without one. Reads files: call off the UI thread.
pub fn load(cwd: &Path, session_id: Option<&str>) -> Option<ChatBoard> {
    let project = maomi_workbench::projects()
        .into_iter()
        .filter(|p| p.path.as_deref().is_some_and(|root| within(cwd, root)))
        // The innermost project wins when boards nest.
        .max_by_key(|p| p.path.as_ref().map_or(0, |r| r.as_os_str().len()))?;
    let summaries = maomi_workbench::list_plans(&project.board_dir);
    let mut plans = Vec::new();
    let mut decisions = read_log(&project.board_dir.join("_project.d").join("log.json"), None);
    for s in &summaries {
        let Ok(plan) = maomi_workbench::read_plan(&s.path) else {
            continue;
        };
        let held = session_id.is_some_and(|sid| {
            plan.cards
                .iter()
                .any(|c| c.assignees.iter().any(|a| a == sid))
        });
        let plan_log = s
            .path
            .with_file_name(format!("{}.d", s.id))
            .join("log.json");
        decisions.extend(read_log(&plan_log, Some(&s.id)));
        if (s.status == PlanStatus::Active || held) && plans.len() < MAX_PLANS {
            plans.push(plan);
        }
    }
    let card_types = maomi_workbench::read_settings(&project.board_dir).card_types;
    Some(ChatBoard {
        project_key: project.key,
        project_path: project.path.unwrap_or_else(|| cwd.to_owned()),
        board_dir: project.board_dir,
        plans,
        summaries,
        decisions,
        card_types,
    })
}

impl ChatBoard {
    pub fn find_card(&self, id: &str) -> Option<(&Plan, &Card)> {
        self.plans
            .iter()
            .find_map(|p| p.cards.iter().find(|c| c.id == id).map(|c| (p, c)))
    }

    pub fn plan_title(&self, id: &str) -> Option<&str> {
        self.plans
            .iter()
            .find(|p| p.id == id)
            .map(|p| p.title.as_str())
            .or_else(|| {
                self.summaries
                    .iter()
                    .find(|s| s.id == id)
                    .map(|s| s.title.as_str())
            })
    }

    /// A card or plan title by id (the loadout's Board rows).
    pub fn title_of(&self, id: &str) -> Option<String> {
        self.find_card(id)
            .map(|(_, c)| c.title.clone())
            .or_else(|| self.plan_title(id).map(str::to_owned))
    }
}

pub fn column_label(c: &Column) -> &str {
    match c {
        Column::InProgress => "in progress",
        Column::Review => "in review",
        other => other.as_str(),
    }
}

fn clip(t: &str, max: usize) -> String {
    if t.chars().count() > max {
        format!("{}…", t.chars().take(max - 1).collect::<String>())
    } else {
        t.to_owned()
    }
}

fn done_count(card: &Card) -> usize {
    card.tasks.iter().filter(|t| t.done).count()
}

/// `Card · L · opus · in progress · 3/6 tasks`.
pub fn card_line(card: &Card) -> String {
    let mut parts = vec!["Card".to_owned()];
    if let Some(size) = &card.size {
        parts.push(size.as_str().to_owned());
    }
    if let Some(agent) = &card.agent {
        parts.push(agent.model.clone());
    }
    parts.push(column_label(&card.column).to_owned());
    if !card.tasks.is_empty() {
        parts.push(format!("{}/{} tasks", done_count(card), card.tasks.len()));
    }
    parts.join(" · ")
}

// ---- Working-on strip -----------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskState {
    Done,
    Current,
    Todo,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorkingOn {
    pub plan_id: String,
    pub plan_title: String,
    pub card_id: String,
    pub title: String,
    /// `card 2 of 8`.
    pub position: String,
    pub size: Option<String>,
    pub agent: Option<String>,
    pub column: String,
    pub tasks: Vec<(String, TaskState)>,
    pub done: usize,
    pub total: usize,
    pub percent: u32,
}

/// The open card the session holds (in progress first); the first open task is current.
pub fn working_on(board: Option<&ChatBoard>, session_id: Option<&str>) -> Option<WorkingOn> {
    let (board, sid) = (board?, session_id?);
    let held: Vec<(&Plan, &Card)> = board
        .plans
        .iter()
        .flat_map(|p| p.cards.iter().map(move |c| (p, c)))
        .filter(|(_, c)| c.column != Column::Done && c.assignees.iter().any(|a| a == sid))
        .collect();
    let (plan, card) = held
        .iter()
        .find(|(_, c)| c.column == Column::InProgress)
        .or(held.first())
        .copied()?;
    let first_open = card.tasks.iter().position(|t| !t.done);
    let done = done_count(card);
    let total = card.tasks.len();
    Some(WorkingOn {
        plan_id: plan.id.clone(),
        plan_title: plan.title.clone(),
        card_id: card.id.clone(),
        title: card.title.clone(),
        position: format!(
            "card {} of {}",
            plan.cards.iter().position(|c| c.id == card.id).unwrap_or(0) + 1,
            plan.cards.len()
        ),
        size: card.size.as_ref().map(|s| s.as_str().to_owned()),
        agent: card.agent.as_ref().map(|a| a.model.clone()),
        column: column_label(&card.column).to_owned(),
        tasks: card
            .tasks
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let state = if t.done {
                    TaskState::Done
                } else if Some(i) == first_open {
                    TaskState::Current
                } else {
                    TaskState::Todo
                };
                (t.text.clone(), state)
            })
            .collect(),
        done,
        total,
        percent: if total > 0 {
            ((done as f64 / total as f64) * 100.0).round() as u32
        } else {
            0
        },
    })
}

// ---- Board rows -----------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardRow {
    pub label: String,
    /// `3/6`, `gotcha`, `blocking`.
    pub meta: String,
    /// A review request (amber).
    pub review: bool,
    /// A call that saved, changed or showed a mockup page: the row offers to open it.
    pub mockup_id: Option<String>,
}

/// `maomi-board` op of a tool name (`mcp__maomi-board__claim` → `claim`).
fn board_op(name: &str) -> Option<&str> {
    let (_, op) = name.rsplit_once("maomi-board__")?;
    (!op.is_empty() && op.chars().all(|c| c.is_ascii_lowercase() || c == '_')).then_some(op)
}

fn s(v: &Value, k: &str) -> String {
    match v.get(k) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// One maomi-board call as a short Board row; None for any other tool.
pub fn board_row(name: &str, input: &str, board: Option<&ChatBoard>) -> Option<BoardRow> {
    let mut op = board_op(name)?.to_owned();
    let parsed: Value = serde_json::from_str(input).unwrap_or(Value::Null);
    let mut a = parsed.clone();
    if op == "board" {
        op = Some(s(&parsed, "op"))
            .filter(|o| !o.is_empty())
            .unwrap_or_else(|| "board".into());
        a = parsed.get("args").cloned().unwrap_or(Value::Null);
    }
    if let Some(id) = crate::timeline::board_mockup_id(name, input) {
        let what = match op.as_str() {
            "mockup_save" => "Saved mockup",
            "mockup_patch" => "Changed mockup",
            "mockup_studio" => "Opened mockup in Colab",
            "show" => "Showed mockup",
            _ => "Mockup",
        };
        return Some(BoardRow {
            label: format!("{what} · {id}"),
            meta: String::new(),
            review: false,
            mockup_id: Some(id),
        });
    }
    let card_id = s(&a, "milestone");
    let hit = board.and_then(|b| b.find_card(&card_id));
    let card_name = match hit {
        Some((_, c)) => clip(&c.title, 80),
        None if !card_id.is_empty() => card_id.clone(),
        None => "a card".into(),
    };
    let plan_name = || {
        let id = s(&a, "plan");
        clip(board.and_then(|b| b.plan_title(&id)).unwrap_or(&id), 80)
    };
    let progress = hit
        .filter(|(_, c)| !c.tasks.is_empty())
        .map(|(_, c)| format!("{}/{}", done_count(c), c.tasks.len()))
        .unwrap_or_default();
    let row = |label: String, meta: String| BoardRow {
        label,
        meta,
        review: false,
        mockup_id: None,
    };
    Some(match op.as_str() {
        "claim" => row(
            format!("Claimed {card_name}"),
            if a.get("start") == Some(&Value::Bool(true)) {
                "started".into()
            } else {
                String::new()
            },
        ),
        "update_task" => {
            let task = match a.get("task") {
                Some(Value::Number(n)) => n.as_u64().and_then(|n| {
                    hit.and_then(|(_, c)| c.tasks.get((n as usize).saturating_sub(1)))
                }),
                Some(Value::String(id)) => {
                    hit.and_then(|(_, c)| c.tasks.iter().find(|t| t.id == *id))
                }
                _ => None,
            };
            let what = clip(
                &task.map_or_else(|| format!("task {}", s(&a, "task")), |t| t.text.clone()),
                80,
            );
            match a.get("done") {
                Some(Value::Bool(true)) => row(format!("Ticked ✓ {what}"), progress),
                Some(Value::Bool(false)) => row(format!("Unticked {what}"), progress),
                _ => row(format!("Updated {what}"), progress),
            }
        }
        "add_note" => {
            let first = s(&a, "text")
                .lines()
                .next()
                .unwrap_or("")
                .replace(['*', '_', '`'], "");
            let phase = s(&a, "phase");
            row(
                format!("Note: {}", clip(&first, 80)),
                if phase.is_empty() {
                    "note".into()
                } else {
                    phase
                },
            )
        }
        "request_review" => BoardRow {
            label: format!("Review: {card_name}"),
            meta: match a.get("blocking") {
                Some(Value::Bool(true)) => "blocking".into(),
                Some(Value::Bool(false)) => "later".into(),
                _ => String::new(),
            },
            review: true,
            mockup_id: None,
        },
        "complete_card" => row(format!("Completed {card_name}"), "done".into()),
        "add_task" => row(
            format!("Added task: {}", clip(&s(&a, "text"), 80)),
            card_name,
        ),
        "add_decision" => row(
            format!(
                "{}: {}",
                if s(&a, "kind") == "lesson" {
                    "Lesson"
                } else {
                    "Decision"
                },
                clip(&s(&a, "title"), 80)
            ),
            String::new(),
        ),
        "end_session" => row(
            "Handoff saved".into(),
            a.get("done")
                .and_then(Value::as_array)
                .map(|d| format!("{} done", d.len()))
                .unwrap_or_default(),
        ),
        "batch" => row(
            format!(
                "Batch of {} changes",
                a.get("changes")
                    .and_then(Value::as_array)
                    .map_or_else(|| "?".to_owned(), |c| c.len().to_string())
            ),
            plan_name(),
        ),
        "open_plan" => row(format!("Opened plan {}", plan_name()), String::new()),
        "open_card" | "get_milestone" => row(format!("Read {card_name}"), String::new()),
        "frontier" => row(format!("Next cards of {}", plan_name()), String::new()),
        "search" => row(
            format!("Searched the board: {}", clip(&s(&a, "query"), 60)),
            String::new(),
        ),
        "find" | "read_symbol" | "refs" | "outline" | "repo_map" | "find_similar" => {
            let what = ["query", "name", "file", "dir"]
                .iter()
                .map(|k| s(&a, k))
                .find(|v| !v.is_empty())
                .unwrap_or_default();
            row(
                format!("Code {}: {}", op.replacen('_', " ", 1), clip(&what, 60)),
                String::new(),
            )
        }
        other => row(other.replace('_', " "), String::new()),
    })
}

// ---- handoff + daydream ---------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bullet {
    /// `added`, `fixed`, …; empty when the bullet has none.
    pub tag: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    pub id: String,
    pub verdict: String,
    pub into: Option<String>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaydreamTool {
    pub path: String,
    pub keep: bool,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Daydream {
    pub summary: String,
    pub verdicts: Vec<Verdict>,
    /// (is_lesson, title) of the decisions and lessons the handoff records.
    pub decisions: Vec<(bool, String)>,
    pub tools: Vec<DaydreamTool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoffCall {
    pub done: Vec<Bullet>,
    pub next: Vec<Bullet>,
    pub blockers: Vec<String>,
    /// (text, options) as asked; ids and answers live on the board's handoff.
    pub questions: Vec<(String, Vec<String>)>,
    pub plan: String,
    pub daydream: Option<Daydream>,
}

fn strings(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|x| !x.is_empty())
        .map(str::to_owned)
        .collect()
}

fn bullets(v: Option<&Value>) -> Vec<Bullet> {
    strings(v)
        .into_iter()
        .map(|x| {
            if let Some(rest) = x.strip_prefix('[')
                && let Some((tag, text)) = rest.split_once(']')
                && !tag.is_empty()
                && tag.chars().all(|c| c.is_ascii_alphabetic())
            {
                Bullet {
                    tag: tag.to_ascii_lowercase(),
                    text: text.trim().to_owned(),
                }
            } else {
                Bullet {
                    tag: String::new(),
                    text: x,
                }
            }
        })
        .collect()
}

fn objs(v: Option<&Value>) -> impl Iterator<Item = &Value> {
    v.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|x| x.is_object())
}

fn opt(v: &Value, k: &str) -> Option<String> {
    Some(s(v, k)).filter(|x| !x.is_empty())
}

/// A maomi-board end_session call as the chat's handoff; None for anything else.
pub fn handoff_call(name: &str, input: &str) -> Option<HandoffCall> {
    if board_op(name)? != "end_session" {
        return None;
    }
    let a: Value = serde_json::from_str(input).unwrap_or(Value::Null);
    let dd = a.get("daydream").filter(|d| d.is_object());
    let summary = dd
        .map(|d| s(d, "summary").trim().to_owned())
        .unwrap_or_default();
    let daydream = (!summary.is_empty()).then(|| {
        let dd = dd.unwrap_or(&Value::Null);
        Daydream {
            summary,
            verdicts: objs(dd.get("verdicts"))
                .filter(|v| !s(v, "id").is_empty() && !s(v, "verdict").is_empty())
                .map(|v| Verdict {
                    id: s(v, "id"),
                    verdict: s(v, "verdict"),
                    into: opt(v, "into"),
                    reason: opt(v, "reason"),
                })
                .collect(),
            decisions: objs(a.get("decisions"))
                .filter(|d| !s(d, "title").is_empty())
                .map(|d| (s(d, "kind") == "lesson", s(d, "title")))
                .collect(),
            tools: objs(dd.get("tools"))
                .filter(|t| !s(t, "path").is_empty())
                .map(|t| DaydreamTool {
                    path: s(t, "path"),
                    keep: t.get("keep") == Some(&Value::Bool(true)),
                    note: opt(t, "note"),
                })
                .collect(),
        }
    });
    Some(HandoffCall {
        done: bullets(a.get("done")),
        next: bullets(a.get("next")),
        blockers: strings(a.get("blockers")),
        questions: objs(a.get("questions"))
            .filter(|q| !s(q, "text").trim().is_empty())
            .map(|q| (s(q, "text").trim().to_owned(), strings(q.get("options"))))
            .collect(),
        plan: s(&a, "plan").trim().to_owned(),
        daydream,
    })
}

/// The handoff id an end_session reply names (`Handoff h-… saved`).
pub fn handoff_id_of(result: &str) -> Option<String> {
    let i = result.find("andoff h-")?;
    let id: String = result[i + 7..]
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect();
    (id.len() > 2).then_some(id)
}

// ---- card blocks ----------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct CardBlock {
    pub plan_id: String,
    pub card_id: String,
    pub title: String,
    /// `Claude tab · in progress · L · opus`.
    pub meta: String,
    pub percent: u32,
    pub done: usize,
    pub total: usize,
    pub current: Option<String>,
    pub tasks: Vec<(String, bool)>,
    /// The description's first paragraph.
    pub desc: String,
    pub column: Column,
    /// (label, colour token name).
    pub card_type: Option<(String, String)>,
}

/// The card block of `card_id`; None when the card is not on the loaded board.
pub fn card_block(board: Option<&ChatBoard>, card_id: &str) -> Option<CardBlock> {
    let board = board?;
    let (plan, card) = board.find_card(card_id)?;
    let desc: String = card
        .description
        .split("\n\n")
        .next()
        .unwrap_or("")
        .chars()
        .filter(|c| !matches!(c, '*' | '`' | '#' | '>'))
        .collect::<String>()
        .split_whitespace()
        .map(|w| w.trim_matches('_'))
        .collect::<Vec<_>>()
        .join(" ");
    let mut meta = vec![clip(&plan.title, 60), column_label(&card.column).to_owned()];
    meta.extend(card.size.as_ref().map(|s| s.as_str().to_owned()));
    meta.extend(card.agent.as_ref().map(|a| a.model.clone()));
    Some(CardBlock {
        plan_id: plan.id.clone(),
        card_id: card.id.clone(),
        title: card.title.clone(),
        meta: meta.join(" · "),
        percent: card.progress().round() as u32,
        done: done_count(card),
        total: card.tasks.len(),
        current: card
            .tasks
            .iter()
            .find(|t| !t.done)
            .filter(|_| card.column != Column::Done)
            .map(|t| clip(&t.text, 120)),
        tasks: card
            .tasks
            .iter()
            .map(|t| (clip(&t.text, 160), t.done))
            .collect(),
        desc: clip(&desc, 400),
        column: card.column.clone(),
        card_type: card
            .type_id
            .as_deref()
            .and_then(|id| board.card_types.iter().find(|t| t.id == id))
            .map(|t| (t.label.clone(), t.color.clone())),
    })
}

// ---- refs -----------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefTarget {
    Card {
        plan_id: String,
        card_id: String,
        title: String,
        sub: String,
    },
    Plan {
        plan_id: String,
        title: String,
        sub: String,
    },
    /// A decision or lesson; it opens its plan (or the project's plans).
    Decision {
        plan_id: Option<String>,
        title: String,
        sub: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Segment {
    Text(String),
    Ref { text: String, target: RefTarget },
}

/// Matches board ids, card titles, plan ids, decision ids and "task n" of the held card.
pub struct RefMatcher {
    re: Option<Regex>,
    by_key: std::collections::HashMap<String, RefTarget>,
    titles: std::collections::HashSet<String>,
    held: Option<HeldCard>,
}

/// The card the session holds, for "task n" refs.
struct HeldCard {
    plan_id: String,
    card_id: String,
    title: String,
    tasks: Vec<(String, bool)>,
}

fn escape(t: &str) -> String {
    regex::escape(t)
}

impl RefMatcher {
    pub fn new(board: Option<&ChatBoard>, held_card: Option<&str>) -> Self {
        let mut by_key = std::collections::HashMap::new();
        let mut titles: Vec<String> = Vec::new();
        let Some(board) = board else {
            return Self {
                re: None,
                by_key,
                titles: Default::default(),
                held: None,
            };
        };
        for plan in &board.plans {
            let done = plan
                .cards
                .iter()
                .filter(|c| c.column == Column::Done)
                .count();
            let n = plan.cards.len();
            by_key.insert(
                plan.id.clone(),
                RefTarget::Plan {
                    plan_id: plan.id.clone(),
                    title: plan.title.clone(),
                    sub: format!(
                        "Plan · {n} cards · {}% done",
                        (done * 100).checked_div(n).unwrap_or(0)
                    ),
                },
            );
            for card in &plan.cards {
                let target = RefTarget::Card {
                    plan_id: plan.id.clone(),
                    card_id: card.id.clone(),
                    title: card.title.clone(),
                    sub: card_line(card),
                };
                by_key.insert(card.id.clone(), target.clone());
                if card.title.chars().count() >= MIN_TITLE && !by_key.contains_key(&card.title) {
                    by_key.insert(card.title.clone(), target);
                    titles.push(card.title.clone());
                }
            }
        }
        for s in &board.summaries {
            by_key
                .entry(s.id.clone())
                .or_insert_with(|| RefTarget::Plan {
                    plan_id: s.id.clone(),
                    title: s.title.clone(),
                    sub: format!(
                        "Plan · {} cards · {}% done",
                        s.card_count,
                        s.progress.round()
                    ),
                });
        }
        for d in &board.decisions {
            if d.retired || by_key.contains_key(&d.id) {
                continue;
            }
            let mut sub = vec![
                if d.kind == "lesson" {
                    "Lesson"
                } else {
                    "Decision"
                }
                .to_owned(),
            ];
            if d.draft {
                sub.push("draft".into());
            }
            if let Some(by) = &d.superseded_by {
                sub.push(format!("superseded by {by}"));
            }
            if d.at > 0 {
                sub.push(crate::format::when_text(
                    d.at as u64,
                    d.at as u64 + 86_400_000 * 8,
                ));
            }
            by_key.insert(
                d.id.clone(),
                RefTarget::Decision {
                    plan_id: d.plan_id.clone(),
                    title: d.title.clone(),
                    sub: sub.join(" · "),
                },
            );
        }
        let held = held_card
            .and_then(|id| board.find_card(id))
            .map(|(p, c)| HeldCard {
                plan_id: p.id.clone(),
                card_id: c.id.clone(),
                title: c.title.clone(),
                tasks: c.tasks.iter().map(|t| (t.text.clone(), t.done)).collect(),
            });
        // Longest titles first, so a title holding a shorter one wins.
        titles.sort_by_key(|t| std::cmp::Reverse(t.len()));
        let mut parts = vec![
            r"\b[mp]-[a-z0-9]{12}\b".to_owned(),
            r"\b[XDL]\d{1,4}\b".to_owned(),
        ];
        if held.is_some() {
            parts.push(r"(?i:\btask \d{1,2}\b)".to_owned());
        }
        parts.extend(titles.iter().map(|t| escape(t)));
        Self {
            re: Regex::new(&parts.join("|")).ok(),
            by_key,
            titles: titles.into_iter().collect(),
            held,
        }
    }

    fn task_ref(&self, n: usize) -> Option<RefTarget> {
        let held = self.held.as_ref()?;
        let (text, done) = held.tasks.get(n.checked_sub(1)?)?;
        let title = &held.title;
        Some(RefTarget::Card {
            plan_id: held.plan_id.clone(),
            card_id: held.card_id.clone(),
            title: text.clone(),
            sub: format!(
                "Task {n} of {title} · {}",
                if *done { "done" } else { "not done" }
            ),
        })
    }

    /// `text` cut into plain text and refs.
    pub fn split(&self, text: &str) -> Vec<Segment> {
        let Some(re) = &self.re else {
            return vec![Segment::Text(text.to_owned())];
        };
        let mut out = Vec::new();
        let mut last = 0;
        let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '-');
        for m in re.find_iter(text) {
            let found = m.as_str();
            let target = if found.len() > 5 && found[..5].eq_ignore_ascii_case("task ") {
                found[5..].parse().ok().and_then(|n| self.task_ref(n))
            } else if self.titles.contains(found) {
                // A title must stand as its own words.
                let before = text[..m.start()].chars().next_back();
                let after = text[m.end()..].chars().next();
                (!word(before) && !word(after))
                    .then(|| self.by_key.get(found).cloned())
                    .flatten()
            } else {
                self.by_key.get(found).cloned()
            };
            let Some(target) = target else { continue };
            if m.start() > last {
                out.push(Segment::Text(text[last..m.start()].to_owned()));
            }
            out.push(Segment::Ref {
                text: found.to_owned(),
                target,
            });
            last = m.end();
        }
        if last < text.len() {
            out.push(Segment::Text(text[last..].to_owned()));
        }
        if out.is_empty() {
            out.push(Segment::Text(text.to_owned()));
        }
        out
    }
}

// ---- reviews + plans to continue ------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewTarget {
    Card { plan_id: String, card_id: String },
    Mockup { id: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Review {
    pub key: String,
    pub title: String,
    /// `Card · in review · Plan` / `Mockup · v3 · for Card`.
    pub sub: String,
    pub target: ReviewTarget,
}

/// Cards the session handed to the user (in review, or done "to check"), newest first, each
/// followed by its mockups in review.
pub fn session_reviews(board: Option<&ChatBoard>, session_id: Option<&str>) -> Vec<Review> {
    let (Some(board), Some(sid)) = (board, session_id) else {
        return Vec::new();
    };
    let mut asked: Vec<(i64, &Plan, &Card, bool)> = Vec::new();
    for plan in &board.plans {
        for card in &plan.cards {
            if card.column == Column::Review
                && let Some(r) = card.review.as_ref().filter(|r| r.by == sid)
            {
                asked.push((r.at, plan, card, true));
            } else if let Some(r) = card.check.as_ref().filter(|r| r.by == sid) {
                asked.push((r.at, plan, card, false));
            }
        }
    }
    asked.sort_by_key(|a| std::cmp::Reverse(a.0));
    let mockups = maomi_workbench::read_mockups(&maomi_workbench::mockups_dir(&board.project_path));
    let mut out: Vec<Review> = Vec::new();
    for (_, plan, card, review) in asked {
        out.push(Review {
            key: format!("c:{}", card.id),
            title: card.title.clone(),
            sub: format!(
                "Card · {} · {}",
                if review { "in review" } else { "to check" },
                plan.title
            ),
            target: ReviewTarget::Card {
                plan_id: plan.id.clone(),
                card_id: card.id.clone(),
            },
        });
        for page in &mockups.pages {
            if page.status != MockupStatus::Review || page.archived {
                continue;
            }
            let linked = page
                .plans
                .iter()
                .any(|l| l.plan == plan.id && l.milestone.as_deref() == Some(card.id.as_str()));
            let key = format!("m:{}", page.id);
            if linked && !out.iter().any(|r| r.key == key) {
                out.push(Review {
                    key,
                    title: page.title.clone(),
                    sub: format!("Mockup · v{} · for {}", page.version, card.title),
                    target: ReviewTarget::Mockup {
                        id: page.id.clone(),
                    },
                });
            }
        }
    }
    out
}

/// Active plans under 100 %, most recently updated first: (id, title, progress 0–100).
pub fn open_plans(board: Option<&ChatBoard>) -> Vec<(String, String, f64)> {
    let Some(board) = board else {
        return Vec::new();
    };
    let mut plans: Vec<&PlanSummary> = board
        .summaries
        .iter()
        .filter(|p| p.status == PlanStatus::Active && p.progress < 100.0)
        .collect();
    plans.sort_by_key(|p| std::cmp::Reverse(p.updated_at));
    plans
        .into_iter()
        .map(|p| (p.id.clone(), p.title.clone(), p.progress))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn board() -> ChatBoard {
        let plan: Plan = serde_json::from_value(serde_json::json!({
            "id": "p-aaaaaaaaaaaa", "projectKey": "k", "projectName": "n", "title": "Claude tab",
            "milestones": [
                {"id": "m-bbbbbbbbbbbb", "title": "SDK session host", "column": "in-progress",
                 "description": "Spawn the **host**\n\nmore", "size": "L", "agent": {"model": "opus"},
                 "assignees": ["sess-1"],
                 "tasks": [{"id": "t1", "text": "Spawn it", "done": true}, {"id": "t2", "text": "Map events", "done": false}]},
                {"id": "m-cccccccccccc", "title": "Usage strip", "column": "review",
                 "review": {"by": "sess-1", "at": 5}, "tasks": []}
            ]
        }))
        .unwrap();
        ChatBoard {
            project_key: "k".into(),
            plans: vec![plan],
            decisions: vec![Decision {
                id: "X4".into(),
                kind: "decision".into(),
                title: "Reuse the host".into(),
                at: 0,
                draft: true,
                retired: false,
                superseded_by: None,
                plan_id: None,
            }],
            ..ChatBoard::default()
        }
    }

    #[test]
    fn working_on_the_held_card() {
        let b = board();
        let w = working_on(Some(&b), Some("sess-1")).unwrap();
        assert_eq!(w.title, "SDK session host");
        assert_eq!(w.position, "card 1 of 2");
        assert_eq!(w.tasks[1].1, TaskState::Current);
        assert_eq!(w.percent, 50);
        assert!(working_on(Some(&b), Some("other")).is_none());
    }

    #[test]
    fn board_rows() {
        let b = board();
        let r = board_row(
            "mcp__maomi-board__update_task",
            r#"{"milestone":"m-bbbbbbbbbbbb","task":1,"done":true}"#,
            Some(&b),
        )
        .unwrap();
        assert_eq!(r.label, "Ticked ✓ Spawn it");
        assert_eq!(r.meta, "1/2");
        let r = board_row(
            "mcp__maomi-board__board",
            r#"{"op":"request_review","args":{"milestone":"m-cccccccccccc","blocking":true}}"#,
            Some(&b),
        )
        .unwrap();
        assert!(r.review);
        assert_eq!(r.label, "Review: Usage strip");
        assert!(board_row("Read", "{}", Some(&b)).is_none());
    }

    #[test]
    fn refs_split_text() {
        let b = board();
        let m = RefMatcher::new(Some(&b), Some("m-bbbbbbbbbbbb"));
        let segs = m.split("This is SDK session host, task 2, per X4 in p-aaaaaaaaaaaa.");
        let refs: Vec<&str> = segs
            .iter()
            .filter_map(|s| match s {
                Segment::Ref { text, .. } => Some(text.as_str()),
                Segment::Text(_) => None,
            })
            .collect();
        assert_eq!(refs, ["SDK session host", "task 2", "X4", "p-aaaaaaaaaaaa"]);
        // A title inside a longer word does not match.
        assert_eq!(m.split("xSDK session hosty").len(), 1);
        assert_eq!(RefMatcher::new(None, None).split("m-bbbbbbbbbbbb").len(), 1);
    }

    #[test]
    fn card_blocks_and_handoffs() {
        let b = board();
        let block = card_block(Some(&b), "m-bbbbbbbbbbbb").unwrap();
        assert_eq!(block.desc, "Spawn the host");
        assert_eq!(block.current.as_deref(), Some("Map events"));
        assert!(block.meta.contains("in progress · L · opus"));
        let h = handoff_call(
            "mcp__maomi-board__end_session",
            r#"{"done":["[fixed] the strip","plain"],"questions":[{"text":"Node?","options":["PATH","Bundle"]}],
               "decisions":[{"kind":"lesson","title":"Count the strip"}],
               "daydream":{"summary":"Short.","verdicts":[{"id":"X2","verdict":"merge","into":"X1"}],"tools":[{"path":"tools/a.ps1","keep":true}]}}"#,
        )
        .unwrap();
        assert_eq!(h.done[0].tag, "fixed");
        assert_eq!(h.done[1].tag, "");
        let dd = h.daydream.unwrap();
        assert_eq!(dd.verdicts[0].into.as_deref(), Some("X1"));
        assert_eq!(dd.decisions, vec![(true, "Count the strip".to_owned())]);
        assert_eq!(
            handoff_id_of("Handoff h-mx4abc saved"),
            Some("h-mx4abc".into())
        );
        let reviews = session_reviews(Some(&b), Some("sess-1"));
        assert_eq!(reviews[0].sub, "Card · in review · Claude tab");
    }
}
