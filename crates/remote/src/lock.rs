//! Phone lock. With a PIN set on the desktop, a paired device unused for [`IDLE_LIMIT`] must unlock again before
//! its sockets work. The server enforces it: a locked device's `/ws` is refused and its open sockets close.

use std::collections::HashMap;
use std::num::NonZeroU32;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::devices::{hex, random_bytes};

pub const IDLE_LIMIT: Duration = Duration::from_secs(15 * 60);
/// Wrong PINs one device may enter; the last one revokes it, so it has to pair again.
pub const WRONG_LIMIT: u32 = 5;
const PIN_ITERATIONS: u32 = 100_000;
const PIN_MIN: usize = 4;
const PIN_MAX: usize = 12;

/// A PIN of 4 to 12 digits.
pub fn valid_pin(pin: &str) -> bool {
    (PIN_MIN..=PIN_MAX).contains(&pin.len()) && pin.bytes().all(|b| b.is_ascii_digit())
}

/// PBKDF2-HMAC-SHA256 of the PIN. The PIN itself is never stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PinHash {
    salt: String,
    hash: String,
    iterations: u32,
}

impl PinHash {
    pub fn new(pin: &str) -> Self {
        let mut salt = [0u8; 16];
        random_bytes(&mut salt);
        let mut hash = [0u8; 32];
        ring::pbkdf2::derive(
            ring::pbkdf2::PBKDF2_HMAC_SHA256,
            NonZeroU32::new(PIN_ITERATIONS).expect("non-zero"),
            &salt,
            pin.as_bytes(),
            &mut hash,
        );
        Self {
            salt: hex(&salt),
            hash: hex(&hash),
            iterations: PIN_ITERATIONS,
        }
    }

    /// Constant-time check; false for a damaged stored hash.
    pub fn verify(&self, pin: &str) -> bool {
        let (Some(salt), Some(hash), Some(n)) = (
            unhex(&self.salt),
            unhex(&self.hash),
            NonZeroU32::new(self.iterations),
        ) else {
            return false;
        };
        ring::pbkdf2::verify(
            ring::pbkdf2::PBKDF2_HMAC_SHA256,
            n,
            &salt,
            pin.as_bytes(),
            &hash,
        )
        .is_ok()
    }
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.is_ascii() || s.is_empty() {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

/// A passkey challenge lives this long.
pub const CHALLENGE_LIFE: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    Register,
    Unlock,
}

/// When each device was last used while unlocked, its wrong PINs and its open passkey challenge. In memory only:
/// after a restart every device starts locked.
#[derive(Debug, Default)]
pub struct Locks {
    active: HashMap<String, Instant>,
    wrong: HashMap<String, u32>,
    challenges: HashMap<String, (Purpose, [u8; 32], Instant)>,
}

impl Locks {
    pub fn is_locked(&self, device: &str, pin_set: bool, now: Instant) -> bool {
        pin_set
            && self
                .active
                .get(device)
                .is_none_or(|t| now.duration_since(*t) >= IDLE_LIMIT)
    }

    /// A use of an unlocked device: its idle time starts again. Wrong tries stay counted.
    pub fn touch(&mut self, device: &str, now: Instant) {
        self.active.insert(device.to_owned(), now);
    }

    /// A right PIN or passkey (or a new pairing): unlocked, and its wrong tries are cleared.
    pub fn unlock(&mut self, device: &str, now: Instant) {
        self.active.insert(device.to_owned(), now);
        self.wrong.remove(device);
    }

    /// Takes one try before a PIN is checked, so checks running at once cannot go past the limit. Returns the
    /// tries left should this one be wrong (0: revoke the device), or None when none is left.
    pub fn begin_try(&mut self, device: &str) -> Option<u32> {
        let n = self.wrong.entry(device.to_owned()).or_insert(0);
        if *n >= WRONG_LIMIT {
            return None;
        }
        *n += 1;
        Some(WRONG_LIMIT - *n)
    }

    /// Counts a wrong passkey answer (checked under the state lock, so one at a time); returns the tries left.
    pub fn wrong_pin(&mut self, device: &str) -> u32 {
        let n = self.wrong.entry(device.to_owned()).or_insert(0);
        *n += 1;
        WRONG_LIMIT.saturating_sub(*n)
    }

    /// Devices that just went idle; each is returned once, so the caller closes its sockets once.
    pub fn expire(&mut self, now: Instant) -> Vec<String> {
        let mut gone = Vec::new();
        self.active.retain(|id, t| {
            let keep = now.duration_since(*t) < IDLE_LIMIT;
            if !keep {
                gone.push(id.clone());
            }
            keep
        });
        gone
    }

    pub fn forget(&mut self, device: &str) {
        self.active.remove(device);
        self.wrong.remove(device);
        self.challenges.remove(device);
    }

    /// A new random challenge for the device; it replaces any earlier one.
    pub fn new_challenge(&mut self, device: &str, purpose: Purpose, now: Instant) -> [u8; 32] {
        let mut c = [0u8; 32];
        random_bytes(&mut c);
        self.challenges.insert(device.to_owned(), (purpose, c, now));
        c
    }

    /// The device's live challenge for `purpose`. Taken: each challenge answers once.
    pub fn take_challenge(
        &mut self,
        device: &str,
        purpose: Purpose,
        now: Instant,
    ) -> Option<[u8; 32]> {
        let (p, c, at) = self.challenges.remove(device)?;
        (p == purpose && now.duration_since(at) < CHALLENGE_LIFE).then_some(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pin_rules_and_hash() {
        assert!(valid_pin("1234") && valid_pin("123456789012"));
        assert!(!valid_pin("123") && !valid_pin("1234567890123") && !valid_pin("12a4"));
        let h = PinHash::new("2468");
        assert!(h.verify("2468"));
        assert!(!h.verify("2469"));
        assert_ne!(h, PinHash::new("2468"), "salted");
        let text = serde_json::to_string(&h).unwrap();
        assert!(!text.contains("2468"));
        let back: PinHash = serde_json::from_str(&text).unwrap();
        assert!(back.verify("2468"));
    }

    #[test]
    fn devices_lock_when_idle_and_only_with_a_pin() {
        let t0 = Instant::now();
        let mut locks = Locks::default();
        assert!(
            locks.is_locked("d", true, t0),
            "unknown devices start locked"
        );
        assert!(!locks.is_locked("d", false, t0), "no PIN, no lock");
        locks.unlock("d", t0);
        assert!(!locks.is_locked("d", true, t0 + IDLE_LIMIT / 2));
        assert!(locks.expire(t0 + IDLE_LIMIT / 2).is_empty());
        assert!(locks.is_locked("d", true, t0 + IDLE_LIMIT));
        assert_eq!(locks.expire(t0 + IDLE_LIMIT), vec!["d".to_owned()]);
        assert!(locks.expire(t0 + IDLE_LIMIT).is_empty(), "reported once");
    }

    #[test]
    fn challenges_answer_once_and_expire() {
        let t0 = Instant::now();
        let mut locks = Locks::default();
        let c = locks.new_challenge("d", Purpose::Unlock, t0);
        assert_eq!(locks.take_challenge("d", Purpose::Unlock, t0), Some(c));
        assert_eq!(locks.take_challenge("d", Purpose::Unlock, t0), None);
        locks.new_challenge("d", Purpose::Register, t0);
        assert_eq!(
            locks.take_challenge("d", Purpose::Unlock, t0),
            None,
            "wrong purpose"
        );
        locks.new_challenge("d", Purpose::Unlock, t0);
        assert_eq!(
            locks.take_challenge("d", Purpose::Unlock, t0 + CHALLENGE_LIFE),
            None
        );
    }

    #[test]
    fn tries_are_taken_before_the_check_and_kept_by_plain_use() {
        let t0 = Instant::now();
        let mut locks = Locks::default();
        for left in (0..WRONG_LIMIT).rev() {
            assert_eq!(locks.begin_try("d"), Some(left));
            locks.touch("d", t0);
        }
        assert_eq!(locks.begin_try("d"), None, "use does not give tries back");
        locks.unlock("d", t0);
        assert_eq!(locks.begin_try("d"), Some(WRONG_LIMIT - 1));
    }

    #[test]
    fn wrong_pins_count_down_and_reset_on_unlock() {
        let t0 = Instant::now();
        let mut locks = Locks::default();
        assert_eq!(locks.wrong_pin("d"), WRONG_LIMIT - 1);
        locks.unlock("d", t0);
        for left in (0..WRONG_LIMIT).rev() {
            assert_eq!(locks.wrong_pin("d"), left);
        }
    }
}
