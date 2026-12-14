//! The pairing code, the per-address rate limit and the "Allow this device?" requests.
//!
//! Every function takes `now`, so tests can move time without sleeping.

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use subtle::ConstantTimeEq;

use crate::devices::random_bytes;

pub const CODE_LIFETIME: Duration = Duration::from_secs(120);
/// Wrong answers from one address; after them that address may not answer this code again.
pub const MAX_WRONG_PER_ADDRESS: u8 = 3;
/// Wrong answers from all addresses before the code dies. Per-address counting stops one peer from killing the
/// code for the owner; this total still bounds guessing (20 in 1,000,000).
pub const MAX_WRONG: u8 = 20;
pub const RATE_WINDOW: Duration = Duration::from_secs(60);
pub const RATE_MAX: usize = 10;
/// Addresses the rate limiter tracks; past this, posts from new addresses are refused.
const RATE_MAX_ADDRESSES: usize = 1024;
pub const DECIDE_LIMIT: Duration = Duration::from_secs(60);
/// Answered requests are kept this long so the page's poll can read the answer.
const ANSWERED_KEEP: Duration = Duration::from_secs(300);
/// Requests waiting for the desktop user at once.
const MAX_WAITING: usize = 4;
const MAX_REQUESTS: usize = 16;
pub const NAME_MAX: usize = 40;

/// The code Settings shows while pairing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingCode {
    /// Six digits.
    pub code: String,
    pub expires: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairState {
    Waiting,
    Allowed,
    Denied,
    /// The cookie went out, or the request timed out after an answer.
    Expired,
}

#[derive(Debug)]
pub struct PairRequest {
    pub name: String,
    pub ip: IpAddr,
    /// The Tailscale node that posted the code; only it may collect the cookie. None over LAN.
    pub node: Option<String>,
    pub state: PairState,
    created: Instant,
    answered: Option<Instant>,
}

/// What `POST /api/pair` answers.
#[derive(Debug, PartialEq, Eq)]
pub enum PostOutcome {
    /// `202 {"pairId"}`; the glue gets `PairingAsked`.
    Accepted { pair_id: String },
    /// `403`: wrong, used or expired code (or no code).
    Refused,
    /// `429`.
    RateLimited,
}

#[derive(Debug, Default)]
pub struct Pairing {
    code: Option<ActiveCode>,
    pub requests: HashMap<String, PairRequest>,
    posts: HashMap<IpAddr, VecDeque<Instant>>,
}

#[derive(Debug)]
struct ActiveCode {
    digits: [u8; 6],
    expires: Instant,
    wrong: u8,
    wrong_by: HashMap<IpAddr, u8>,
}

impl Pairing {
    /// Makes a new code; it replaces any earlier one.
    pub fn begin(&mut self, now: Instant) -> PairingCode {
        let n = random_below_million();
        let text = format!("{n:06}");
        let mut digits = [0u8; 6];
        digits.copy_from_slice(text.as_bytes());
        let expires = now + CODE_LIFETIME;
        self.code = Some(ActiveCode {
            digits,
            expires,
            wrong: 0,
            wrong_by: HashMap::new(),
        });
        PairingCode {
            code: text,
            expires,
        }
    }

    pub fn cancel(&mut self) {
        self.code = None;
    }

    pub fn has_code(&self) -> bool {
        self.code.is_some()
    }

    /// The live code, if any.
    pub fn code(&self, now: Instant) -> Option<PairingCode> {
        let c = self.code.as_ref().filter(|c| now < c.expires)?;
        Some(PairingCode {
            code: String::from_utf8_lossy(&c.digits).into_owned(),
            expires: c.expires,
        })
    }

    /// Handles one `POST /api/pair`. `code` is the raw submitted value, `name` the cleaned device name.
    /// The second value is true when the code was used up or died (Settings should refresh).
    pub fn post(
        &mut self,
        ip: IpAddr,
        code: &str,
        name: String,
        now: Instant,
    ) -> (PostOutcome, bool) {
        if !self.rate_ok(ip, now) {
            return (PostOutcome::RateLimited, false);
        }
        let Some(active) = self.code.as_mut() else {
            return (PostOutcome::Refused, false);
        };
        if now >= active.expires {
            self.code = None;
            return (PostOutcome::Refused, true);
        }
        // Checked before the code, so an address out of tries learns nothing from a later right guess.
        let tries = active.wrong_by.entry(ip).or_insert(0);
        if *tries >= MAX_WRONG_PER_ADDRESS {
            return (PostOutcome::Refused, false);
        }
        let right = code.len() == 6 && bool::from(code.as_bytes().ct_eq(&active.digits));
        if !right {
            *tries += 1;
            active.wrong += 1;
            if active.wrong >= MAX_WRONG {
                self.code = None;
                return (PostOutcome::Refused, true);
            }
            return (PostOutcome::Refused, false);
        }
        let waiting = self
            .requests
            .values()
            .filter(|r| r.state == PairState::Waiting)
            .count();
        if waiting >= MAX_WAITING {
            return (PostOutcome::RateLimited, false);
        }
        self.code = None;
        self.trim_requests();
        let pair_id = new_pair_id();
        self.requests.insert(
            pair_id.clone(),
            PairRequest {
                name,
                ip,
                node: None,
                state: PairState::Waiting,
                created: now,
                answered: None,
            },
        );
        (PostOutcome::Accepted { pair_id }, true)
    }

    /// The desktop user's answer. True when the request was waiting.
    pub fn decide(&mut self, pair_id: &str, allow: bool, now: Instant) -> bool {
        match self.requests.get_mut(pair_id) {
            Some(r) if r.state == PairState::Waiting => {
                r.state = if allow {
                    PairState::Allowed
                } else {
                    PairState::Denied
                };
                r.answered = Some(now);
                true
            }
            _ => false,
        }
    }

    /// Times out unanswered requests (denied) and forgets old answered ones. Returns the ids that timed out.
    pub fn sweep(&mut self, now: Instant) -> Vec<String> {
        let mut timed_out = Vec::new();
        for (id, r) in &mut self.requests {
            if r.state == PairState::Waiting && now.duration_since(r.created) >= DECIDE_LIMIT {
                r.state = PairState::Denied;
                r.answered = Some(now);
                timed_out.push(id.clone());
            }
        }
        self.requests.retain(|_, r| {
            r.answered
                .is_none_or(|t| now.duration_since(t) < ANSWERED_KEEP)
        });
        self.posts.retain(|_, times| {
            while times
                .front()
                .is_some_and(|t| now.duration_since(*t) >= RATE_WINDOW)
            {
                times.pop_front();
            }
            !times.is_empty()
        });
        if self.code.as_ref().is_some_and(|c| now >= c.expires) {
            self.code = None;
        }
        timed_out
    }

    /// Counts one post from `ip`; false when it is over the limit.
    fn rate_ok(&mut self, ip: IpAddr, now: Instant) -> bool {
        if !self.posts.contains_key(&ip) && self.posts.len() >= RATE_MAX_ADDRESSES {
            self.sweep_posts(now);
            if self.posts.len() >= RATE_MAX_ADDRESSES {
                return false;
            }
        }
        let times = self.posts.entry(ip).or_default();
        while times
            .front()
            .is_some_and(|t| now.duration_since(*t) >= RATE_WINDOW)
        {
            times.pop_front();
        }
        if times.len() >= RATE_MAX {
            return false;
        }
        times.push_back(now);
        true
    }

    fn sweep_posts(&mut self, now: Instant) {
        self.posts.retain(|_, times| {
            times
                .back()
                .is_some_and(|t| now.duration_since(*t) < RATE_WINDOW)
        });
    }

    /// Keeps the request table small: drops the oldest answered requests first.
    fn trim_requests(&mut self) {
        while self.requests.len() >= MAX_REQUESTS {
            let oldest = self
                .requests
                .iter()
                .min_by_key(|(_, r)| (r.state == PairState::Waiting, r.created))
                .map(|(id, _)| id.clone());
            match oldest {
                Some(id) => _ = self.requests.remove(&id),
                None => break,
            }
        }
    }
}

/// A device name as the desktop shows it: control and bidi-override characters removed, at most
/// [`NAME_MAX`] characters, trimmed. Empty becomes "Device".
pub fn clean_name(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control() && !is_invisible_format(*c) && !is_double_quote(*c))
        .take(NAME_MAX)
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "Device".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Desktop toasts show the name in double quotes; one inside could make the sentence read differently.
fn is_double_quote(c: char) -> bool {
    matches!(
        c,
        '"' | '\u{201C}'
            | '\u{201D}'
            | '\u{201E}'
            | '\u{201F}'
            | '\u{00AB}'
            | '\u{00BB}'
            | '\u{FF02}'
    )
}

/// Bidi controls, zero-width and other invisible characters, and line or paragraph separators, which could make
/// a name in the Allow dialog read as another or break onto a line of its own.
fn is_invisible_format(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{061C}'
            | '\u{115F}'
            | '\u{1160}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{2028}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{FFF9}'..='\u{FFFB}'
    )
}

/// 22 base64url characters (128 random bits).
fn new_pair_id() -> String {
    let mut raw = [0u8; 16];
    random_bytes(&mut raw);
    URL_SAFE_NO_PAD.encode(raw)
}

const MATCH_ADJECTIVES: [&str; 32] = [
    "amber", "brave", "calm", "cosy", "crisp", "dusky", "eager", "fuzzy", "gentle", "golden",
    "happy", "jolly", "lucky", "mellow", "merry", "misty", "nimble", "olive", "plucky", "quiet",
    "rosy", "rusty", "silver", "sleepy", "snowy", "sunny", "swift", "tidy", "velvet", "witty",
    "zesty", "breezy",
];
const MATCH_ANIMALS: [&str; 32] = [
    "badger", "beaver", "bunny", "cat", "corgi", "crane", "deer", "dove", "ferret", "finch", "fox",
    "gecko", "goose", "hedgehog", "heron", "koala", "lemur", "lynx", "marten", "mole", "moth",
    "newt", "otter", "owl", "panda", "puffin", "quail", "raccoon", "robin", "seal", "stoat",
    "wolf",
];

/// Two words the phone page and the desktop's Allow prompt both show for one request ("sunny otter"). A code
/// seen on screen lets someone else post first, but their page shows other words than the owner's phone.
/// Taken from the pair id's random bytes, so nobody can pick them.
pub fn match_word(pair_id: &str) -> String {
    let raw = URL_SAFE_NO_PAD.decode(pair_id).unwrap_or_default();
    let byte = |i: usize| usize::from(raw.get(i).copied().unwrap_or(0));
    format!(
        "{} {}",
        MATCH_ADJECTIVES[byte(0) % MATCH_ADJECTIVES.len()],
        MATCH_ANIMALS[byte(1) % MATCH_ANIMALS.len()]
    )
}

/// True when `id` looks like a pair id; anything else is never looked up.
pub fn is_pair_id(id: &str) -> bool {
    id.len() == 22
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Uniform in 0..1_000_000 (rejection sampling avoids modulo bias).
fn random_below_million() -> u32 {
    const LIMIT: u32 = 4_294_000_000; // largest multiple of 1_000_000 that fits in u32
    loop {
        let mut raw = [0u8; 4];
        random_bytes(&mut raw);
        let n = u32::from_le_bytes(raw);
        if n < LIMIT {
            return n % 1_000_000;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn wrong(code: &str) -> String {
        let first = (code.as_bytes()[0] - b'0' + 1) % 10;
        format!("{first}{}", &code[1..])
    }

    #[test]
    fn right_code_is_used_up() {
        let now = Instant::now();
        let mut p = Pairing::default();
        let code = p.begin(now).code;
        assert_eq!(code.len(), 6);
        let (out, _) = p.post(ip("100.64.0.2"), &code, "Phone".into(), now);
        assert!(matches!(out, PostOutcome::Accepted { .. }));
        let (out, _) = p.post(ip("100.64.0.2"), &code, "Phone".into(), now);
        assert_eq!(out, PostOutcome::Refused);
    }

    #[test]
    fn one_address_cannot_kill_the_code() {
        let now = Instant::now();
        let mut p = Pairing::default();
        let code = p.begin(now).code;
        for _ in 0..MAX_WRONG_PER_ADDRESS + 2 {
            let (out, died) = p.post(ip("100.64.0.66"), &wrong(&code), "x".into(), now);
            assert_eq!(out, PostOutcome::Refused);
            assert!(!died);
        }
        // Out of tries: even the right code is refused from there ...
        let (out, _) = p.post(ip("100.64.0.66"), &code, "x".into(), now);
        assert_eq!(out, PostOutcome::Refused);
        // ... while the owner's phone still pairs.
        let (out, _) = p.post(ip("100.64.0.2"), &code, "Phone".into(), now);
        assert!(matches!(out, PostOutcome::Accepted { .. }));
    }

    #[test]
    fn wrong_answers_from_all_addresses_kill_the_code() {
        let now = Instant::now();
        let mut p = Pairing::default();
        let code = p.begin(now).code;
        for i in 0..MAX_WRONG {
            let from = ip(&format!("100.64.1.{}", i / MAX_WRONG_PER_ADDRESS));
            let (out, died) = p.post(from, &wrong(&code), "x".into(), now);
            assert_eq!(out, PostOutcome::Refused);
            assert_eq!(died, i + 1 == MAX_WRONG);
        }
        let (out, _) = p.post(ip("100.64.0.2"), &code, "x".into(), now);
        assert_eq!(out, PostOutcome::Refused);
        assert!(p.code(now).is_none());
    }

    #[test]
    fn expired_code_is_refused() {
        let now = Instant::now();
        let mut p = Pairing::default();
        let code = p.begin(now).code;
        let later = now + CODE_LIFETIME;
        let (out, _) = p.post(ip("100.64.0.2"), &code, "x".into(), later);
        assert_eq!(out, PostOutcome::Refused);
    }

    #[test]
    fn rate_limit_per_address() {
        let now = Instant::now();
        let mut p = Pairing::default();
        p.begin(now);
        for _ in 0..RATE_MAX {
            let (out, _) = p.post(ip("100.64.0.9"), "abc", "x".into(), now);
            assert_ne!(out, PostOutcome::RateLimited);
        }
        let (out, _) = p.post(ip("100.64.0.9"), "abc", "x".into(), now);
        assert_eq!(out, PostOutcome::RateLimited);
        // Another address is not limited; the first one is again after the window.
        let (out, _) = p.post(ip("100.64.0.10"), "abc", "x".into(), now);
        assert_ne!(out, PostOutcome::RateLimited);
        let (out, _) = p.post(ip("100.64.0.9"), "abc", "x".into(), now + RATE_WINDOW);
        assert_ne!(out, PostOutcome::RateLimited);
    }

    #[test]
    fn unanswered_request_is_denied_after_a_minute() {
        let now = Instant::now();
        let mut p = Pairing::default();
        let code = p.begin(now).code;
        let (PostOutcome::Accepted { pair_id }, _) =
            p.post(ip("100.64.0.2"), &code, "x".into(), now)
        else {
            panic!("accepted");
        };
        assert!(p.sweep(now + Duration::from_secs(59)).is_empty());
        assert_eq!(p.sweep(now + DECIDE_LIMIT), vec![pair_id.clone()]);
        assert_eq!(p.requests[&pair_id].state, PairState::Denied);
        assert!(!p.decide(&pair_id, true, now + DECIDE_LIMIT));
    }

    #[test]
    fn names_are_cleaned() {
        assert_eq!(clean_name("  Pixel\u{0007} 9\n"), "Pixel 9");
        assert_eq!(clean_name("a\u{202E}b"), "ab");
        // Line separators and invisible marks cannot split or disguise the name in the Allow dialog.
        assert_eq!(clean_name("Pixel\u{2028}Allow\u{2029}"), "PixelAllow");
        assert_eq!(clean_name("a\u{061C}\u{00AD}\u{180E}b"), "ab");
        assert_eq!(clean_name(""), "Device");
        // Toasts quote the name; apostrophes stay (iPhones name themselves "Ann's iPhone" with U+2019).
        assert_eq!(
            clean_name("Pixel\u{201D} closed nothing. \u{201C}x\""),
            "Pixel closed nothing. x"
        );
        assert_eq!(clean_name("Ann\u{2019}s iPhone"), "Ann\u{2019}s iPhone");
        assert_eq!(clean_name(&"é".repeat(100)).chars().count(), NAME_MAX);
    }

    #[test]
    fn match_words_follow_the_pair_id() {
        let id = new_pair_id();
        assert_eq!(match_word(&id), match_word(&id));
        assert_eq!(match_word(&id).split(' ').count(), 2);
        // 0x00 0x21 -> first adjective, animal 1.
        assert_eq!(
            match_word(&URL_SAFE_NO_PAD.encode([0u8, 0x21, 0])),
            "amber beaver"
        );
    }

    #[test]
    fn codes_are_six_digits() {
        let mut p = Pairing::default();
        for _ in 0..50 {
            let c = p.begin(Instant::now()).code;
            assert_eq!(c.len(), 6);
            assert!(c.bytes().all(|b| b.is_ascii_digit()));
        }
    }
}
