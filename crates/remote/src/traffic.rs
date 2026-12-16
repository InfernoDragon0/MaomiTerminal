//! Byte counts of what the server sends to and reads from phones, by kind, so Settings > Remote can show where
//! the data goes. Counts are payload bytes (frame text, HTTP bodies); TLS, TCP and WebSocket headers add a little.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

/// One kind of traffic: total bytes and how many frames or responses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrafficRow {
    pub label: String,
    pub bytes: u64,
    pub count: u64,
}

/// Counts since the server started or [`crate::Remote::reset_traffic`].
#[derive(Debug, Clone)]
pub struct TrafficReport {
    pub since: Instant,
    /// Sent kinds, most bytes first.
    pub sent: Vec<TrafficRow>,
    pub received_bytes: u64,
    pub received_count: u64,
}

impl TrafficReport {
    pub fn sent_bytes(&self) -> u64 {
        self.sent.iter().map(|r| r.bytes).sum()
    }
}

#[derive(Debug)]
pub struct Traffic {
    inner: Mutex<Inner>,
}

#[derive(Debug)]
struct Inner {
    since: Instant,
    sent: HashMap<String, (u64, u64)>,
    received: (u64, u64),
}

impl Default for Traffic {
    fn default() -> Self {
        Self {
            inner: Mutex::new(Inner {
                since: Instant::now(),
                sent: HashMap::new(),
                received: (0, 0),
            }),
        }
    }
}

impl Traffic {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn sent(&self, label: &str, bytes: usize) {
        let mut inner = self.lock();
        // Labels repeat, so the key is only allocated the first time.
        if let Some(row) = inner.sent.get_mut(label) {
            row.0 += bytes as u64;
            row.1 += 1;
        } else {
            inner.sent.insert(label.to_owned(), (bytes as u64, 1));
        }
    }

    pub fn received(&self, bytes: usize) {
        let mut inner = self.lock();
        inner.received.0 += bytes as u64;
        inner.received.1 += 1;
    }

    pub fn report(&self) -> TrafficReport {
        let inner = self.lock();
        let mut sent: Vec<TrafficRow> = inner
            .sent
            .iter()
            .map(|(label, &(bytes, count))| TrafficRow {
                label: label.clone(),
                bytes,
                count,
            })
            .collect();
        sent.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.label.cmp(&b.label)));
        TrafficReport {
            since: inner.since,
            sent,
            received_bytes: inner.received.0,
            received_count: inner.received.1,
        }
    }

    pub fn reset(&self) {
        let mut inner = self.lock();
        inner.since = Instant::now();
        inner.sent.clear();
        inner.received = (0, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums_by_label_biggest_first() {
        let t = Traffic::default();
        t.sent("a", 10);
        t.sent("b", 100);
        t.sent("a", 5);
        t.received(7);
        let r = t.report();
        assert_eq!(
            r.sent[0],
            TrafficRow {
                label: "b".into(),
                bytes: 100,
                count: 1
            }
        );
        assert_eq!(
            r.sent[1],
            TrafficRow {
                label: "a".into(),
                bytes: 15,
                count: 2
            }
        );
        assert_eq!(r.sent_bytes(), 115);
        assert_eq!((r.received_bytes, r.received_count), (7, 1));
        t.reset();
        assert!(t.report().sent.is_empty());
    }
}
