//! The usage strip as view data (ported from AgentSummary `chatUsage.ts`): plan windows with
//! reset times, the context fill, the chat's tokens and cost, and the prompt cache timer.

use std::collections::BTreeMap;

use crate::format;
use crate::protocol::{ContextUsage, ModelUsage, UsageWindow};

/// Under 60 % ok, 60–85 % warn, over 85 % error; the cache timer adds `Hot` (orange).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Ok,
    Warn,
    Hot,
    Err,
}

pub fn usage_level(percent: Option<f64>) -> Level {
    match percent {
        Some(p) if p > 85.0 => Level::Err,
        Some(p) if p >= 60.0 => Level::Warn,
        _ => Level::Ok,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct UsageRow {
    pub id: String,
    pub short: String,
    pub label: String,
    pub percent: Option<f64>,
    pub level: Level,
    /// `resets 2h 10m`, `resets Sat`; empty when unknown.
    pub resets: String,
    /// Shown in the folded line.
    pub folded: bool,
}

/// Under a day: the time left; later: the weekday.
pub fn resets_text(resets_at: Option<u64>, now: u64) -> String {
    let Some(at) = resets_at else {
        return String::new();
    };
    let ms = at.saturating_sub(now);
    if ms <= 60_000 {
        "resets now".into()
    } else if ms < 86_400_000 {
        format!("resets {}", format::elapsed(ms))
    } else {
        format!("resets {}", format::weekday(at))
    }
}

fn rank(id: &str) -> u8 {
    match id {
        "five_hour" => 0,
        "seven_day" => 1,
        _ if id.starts_with("model:") => 2,
        _ => 3,
    }
}

/// Strip rows: 5-hour, 7-day, per-model rows (Fable), then the Opus / Sonnet windows. A window
/// whose reset has passed is dropped. The folded line shows 5h, 7d and the per-model rows.
pub fn usage_rows(windows: &BTreeMap<String, UsageWindow>, now: u64) -> Vec<UsageRow> {
    let mut rows: Vec<&UsageWindow> = windows
        .values()
        .filter(|w| w.resets_at.is_none_or(|at| at > now))
        .collect();
    rows.sort_by_key(|w| rank(&w.id));
    rows.into_iter()
        .map(|w| UsageRow {
            id: w.id.clone(),
            short: w.short.clone(),
            label: w.label.clone(),
            percent: w.percent,
            level: usage_level(w.percent),
            resets: resets_text(w.resets_at, now),
            folded: rank(&w.id) <= 2,
        })
        .collect()
}

/// A rate-limit event's window as a strip row: `utilization` is a 0–1 share, `resets_at` in
/// seconds (or ms). Unknown windows give None.
pub fn rate_limit_window(
    window: &str,
    utilization: Option<f64>,
    resets_at: Option<f64>,
) -> Option<UsageWindow> {
    let (short, label) = match window {
        "five_hour" => ("5h", "5-hour"),
        "seven_day" => ("7d", "7-day"),
        "seven_day_opus" => ("Opus", "Opus 7-day"),
        "seven_day_sonnet" => ("Sonnet", "Sonnet 7-day"),
        _ => return None,
    };
    Some(UsageWindow {
        id: window.to_owned(),
        short: short.into(),
        label: label.into(),
        percent: utilization
            .filter(|u| u.is_finite())
            .map(|u| (u * 100.0).max(0.0)),
        resets_at: resets_at.filter(|r| *r > 0.0).map(|r| {
            if r < 1e12 {
                (r * 1000.0) as u64
            } else {
                r as u64
            }
        }),
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContextRow {
    pub percent: f64,
    pub level: Level,
    /// `310k / 1M`.
    pub text: String,
}

/// `33.5%`: one decimal, so a single turn's change shows.
pub fn percent_text(percent: f64) -> String {
    format!("{percent:.1}%")
}

pub fn context_row(c: Option<&ContextUsage>) -> Option<ContextRow> {
    let c = c?;
    Some(ContextRow {
        percent: c.percent,
        level: usage_level(Some(c.percent)),
        text: format!(
            "{} / {}",
            format::tokens(c.tokens),
            format::tokens(c.max_tokens)
        ),
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct Totals {
    pub tokens: u64,
    /// Share of input read from the cache, 0–100; None before any input.
    pub cache_percent: Option<u32>,
    pub cost_usd: f64,
}

pub fn session_totals(models: &[ModelUsage], cost_usd: f64) -> Option<Totals> {
    if models.is_empty() {
        return None;
    }
    let (mut tokens, mut input, mut read) = (0, 0, 0);
    for m in models {
        tokens += m.tokens();
        input += m.input_tokens + m.cache_read_tokens + m.cache_write_tokens;
        read += m.cache_read_tokens;
    }
    Some(Totals {
        tokens,
        cache_percent: (input > 0).then(|| ((read as f64 / input as f64) * 100.0).round() as u32),
        cost_usd,
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct CacheTimer {
    /// Whole minutes left, rounded up (0 once expired).
    pub minutes: u64,
    pub expired: bool,
    pub level: Level,
    /// `57m`, `expired`.
    pub label: String,
    /// Share of the lifetime left, 0–1 (the draining bar).
    pub fraction: f32,
    /// `57m left`, `cold · full price`.
    pub detail: String,
    pub title: String,
}

/// Green over 30m, amber ≤ 30m, orange ≤ 15m, red ≤ 5m and expired.
pub fn cache_level(minutes: u64) -> Level {
    match minutes {
        ..=5 => Level::Err,
        6..=15 => Level::Hot,
        16..=30 => Level::Warn,
        _ => Level::Ok,
    }
}

/// Counts down from the last turn's end over the cache lifetime; while Claude works it shows
/// the full lifetime (each call refreshes the cache). None before a turn wrote a cache.
pub fn cache_timer(
    last_turn_at: Option<u64>,
    ttl_ms: Option<u64>,
    working: bool,
    now: u64,
) -> Option<CacheTimer> {
    let ttl = ttl_ms.filter(|t| *t > 0)?;
    if last_turn_at.is_none() && !working {
        return None;
    }
    let left = match last_turn_at {
        Some(at) if !working => (at + ttl).saturating_sub(now),
        _ => ttl,
    };
    let minutes = left.div_ceil(60_000);
    let expired = left == 0;
    let label = if expired {
        "expired".to_owned()
    } else {
        format!("{minutes}m")
    };
    Some(CacheTimer {
        minutes,
        expired,
        level: cache_level(minutes),
        fraction: (left as f32 / ttl as f32).min(1.0),
        detail: if expired {
            "cold · full price".into()
        } else {
            format!("{label} left")
        },
        title: if expired {
            "Prompt cache expired: the next message re-reads the whole context at full price."
                .into()
        } else if working {
            format!(
                "Prompt cache refreshes with each call while Claude works ({}-minute lifetime).",
                ttl / 60_000
            )
        } else {
            format!("Prompt cache warm, about {minutes} min left before it goes cold.")
        },
        label,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels() {
        assert_eq!(usage_level(Some(31.0)), Level::Ok);
        assert_eq!(usage_level(Some(60.0)), Level::Warn);
        assert_eq!(usage_level(Some(88.0)), Level::Err);
        assert_eq!(cache_level(57), Level::Ok);
        assert_eq!(cache_level(28), Level::Warn);
        assert_eq!(cache_level(12), Level::Hot);
        assert_eq!(cache_level(4), Level::Err);
    }

    #[test]
    fn cache_timer_counts_down_and_holds_while_working() {
        let hour = 3_600_000;
        let t = cache_timer(Some(0), Some(hour), false, 3 * 60_000).unwrap();
        assert_eq!(t.label, "57m");
        assert_eq!(t.level, Level::Ok);
        let t = cache_timer(Some(0), Some(hour), true, 50 * 60_000).unwrap();
        assert_eq!(t.label, "60m");
        let t = cache_timer(Some(0), Some(hour), false, 2 * hour).unwrap();
        assert!(t.expired);
        assert_eq!(t.detail, "cold · full price");
        assert!(cache_timer(None, Some(hour), false, 0).is_none());
    }

    #[test]
    fn rows_sort_and_drop_passed_resets() {
        let mut w = BTreeMap::new();
        for (id, short, resets) in [
            ("seven_day_opus", "Opus", None),
            ("model:Fable", "Fable", None),
            ("seven_day", "7d", Some(10)),
            ("five_hour", "5h", None),
        ] {
            w.insert(
                id.to_owned(),
                UsageWindow {
                    id: id.into(),
                    short: short.into(),
                    label: short.into(),
                    percent: Some(40.0),
                    resets_at: resets,
                },
            );
        }
        let rows = usage_rows(&w, 100);
        let ids: Vec<&str> = rows.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["five_hour", "model:Fable", "seven_day_opus"]);
        assert!(!rows[2].folded);
    }

    #[test]
    fn percent_text_keeps_one_decimal() {
        assert_eq!(percent_text(33.46), "33.5%");
        assert_eq!(percent_text(3.0), "3.0%");
    }

    #[test]
    fn rate_limit_events_become_rows() {
        let w = rate_limit_window("five_hour", Some(0.42), Some(1_800_000_000.0)).unwrap();
        assert_eq!(w.percent, Some(42.0));
        assert_eq!(w.resets_at, Some(1_800_000_000_000));
        assert!(rate_limit_window("other", None, None).is_none());
    }
}
