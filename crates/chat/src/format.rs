//! Short texts the chat shows: clock times, token counts, durations.

use chrono::{Local, TimeZone as _};

/// Local clock time of epoch ms: `9:58`.
pub fn hm(at_ms: u64) -> String {
    match Local.timestamp_millis_opt(at_ms as i64).single() {
        Some(t) => t.format("%-H:%M").to_string(),
        None => String::new(),
    }
}

/// Local date and time for tooltips: `1 Dec 2026, 9:58:12`.
pub fn full_time(at_ms: u64) -> String {
    match Local.timestamp_millis_opt(at_ms as i64).single() {
        Some(t) => t.format("%-d %b %Y, %-H:%M:%S").to_string(),
        None => String::new(),
    }
}

/// `now`, `10:05`, `yesterday`, `Mon`, then `Nov 3`.
pub fn when_text(at_ms: u64, now_ms: u64) -> String {
    if now_ms.saturating_sub(at_ms) < 60_000 {
        return "now".into();
    }
    let (Some(at), Some(now)) = (
        Local.timestamp_millis_opt(at_ms as i64).single(),
        Local.timestamp_millis_opt(now_ms as i64).single(),
    ) else {
        return String::new();
    };
    let days = (now.date_naive() - at.date_naive()).num_days();
    match days {
        ..=0 => hm(at_ms),
        1 => "yesterday".into(),
        2..=6 => at.format("%a").to_string(),
        _ => at.format("%b %-d").to_string(),
    }
}

/// The day divider of a timeline: `Today`, `Yesterday`, else `Mon 30 Nov`.
pub fn day_label(at_ms: u64, now_ms: u64) -> String {
    let (Some(at), Some(now)) = (
        Local.timestamp_millis_opt(at_ms as i64).single(),
        Local.timestamp_millis_opt(now_ms as i64).single(),
    ) else {
        return String::new();
    };
    match (now.date_naive() - at.date_naive()).num_days() {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        _ => at.format("%a %-d %b").to_string(),
    }
}

/// The local weekday of epoch ms: `Sat`.
pub fn weekday(at_ms: u64) -> String {
    Local
        .timestamp_millis_opt(at_ms as i64)
        .single()
        .map(|t| t.format("%a").to_string())
        .unwrap_or_default()
}

/// `950`, `12k`, `1.2M`.
pub fn tokens(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..10_000 => trim_one(n as f64 / 1_000.0, "k"),
        10_000..1_000_000 => format!("{}k", (n as f64 / 1_000.0).round()),
        _ => trim_one(n as f64 / 1_000_000.0, "M"),
    }
}

fn trim_one(v: f64, unit: &str) -> String {
    let s = format!("{v:.1}");
    format!("{}{unit}", s.strip_suffix(".0").unwrap_or(&s))
}

/// `48s`, `3m 12s`, `2h 10m`, `3d 4h`.
pub fn elapsed(ms: u64) -> String {
    let s = ms / 1000;
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m {}s", s / 60, s % 60),
        3600..86_400 => format!("{}h {}m", s / 3600, (s % 3600) / 60),
        _ => format!("{}d {}h", s / 86_400, (s % 86_400) / 3600),
    }
}

/// `$1.42`.
pub fn usd(v: f64) -> String {
    format!("${v:.2}")
}

/// `claude-opus-5-5` → `Opus 5.5`; unknown ids stay as they are.
pub fn model_name(model: &str) -> String {
    let Some(id) = model.strip_prefix("claude-") else {
        // An alias (`opus`, `default`).
        return capitalize(model);
    };
    let mut parts = id.split('-');
    let family = capitalize(parts.next().unwrap_or_default());
    // Short numeric parts are the version; a date suffix (`20251001`) is not.
    let version: Vec<&str> = parts
        .take_while(|p| p.len() <= 2 && p.chars().all(|c| c.is_ascii_digit()))
        .collect();
    if family.is_empty() || version.is_empty() {
        return model.to_owned();
    }
    format!("{family} {}", version.join("."))
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|first| first.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

/// The model family for colours: `opus`, `sonnet`, `haiku`, `fable`, or empty.
pub fn model_family(text: &str) -> &'static str {
    let t = text.to_ascii_lowercase();
    ["fable", "opus", "sonnet", "haiku"]
        .into_iter()
        .find(|f| t.contains(f))
        .unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_counts() {
        assert_eq!(tokens(950), "950");
        assert_eq!(tokens(1_200), "1.2k");
        assert_eq!(tokens(3_000), "3k");
        assert_eq!(tokens(184_000), "184k");
        assert_eq!(tokens(1_000_000), "1M");
    }

    #[test]
    fn durations() {
        assert_eq!(elapsed(48_000), "48s");
        assert_eq!(elapsed(192_000), "3m 12s");
        assert_eq!(elapsed(7_800_000), "2h 10m");
    }

    #[test]
    fn model_names() {
        assert_eq!(model_name("claude-opus-5-5"), "Opus 5.5");
        assert_eq!(model_name("claude-fable-5-2"), "Fable 5.2");
        assert_eq!(model_name("opus"), "Opus");
        assert_eq!(model_name("default"), "Default");
        assert_eq!(model_family("claude-sonnet-5-5"), "sonnet");
    }
}
