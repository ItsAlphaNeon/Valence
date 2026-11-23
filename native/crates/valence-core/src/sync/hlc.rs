//! Hybrid logical clock: wall-clock milliseconds plus a counter, tie-broken by device id. Orders
//! events across devices even when their clocks drift a little. Encoded as a sortable string
//! (`<ms base36, 9>-<counter base36, 4>-<device>`), the same on desktop and phone.

use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hlc {
    pub ms: u64,
    pub c: u64,
    pub d: String,
}

/// Source of "now" in epoch milliseconds (injectable for tests).
pub type NowFn = Arc<dyn Fn() -> u64 + Send + Sync>;

pub fn system_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

pub struct HlcClock {
    device_id: String,
    now: NowFn,
    last: Hlc,
}

impl std::fmt::Debug for HlcClock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HlcClock").field("device_id", &self.device_id).field("last", &self.last).finish()
    }
}

impl HlcClock {
    pub fn new(device_id: impl Into<String>) -> Self {
        Self::with_now(device_id, Arc::new(system_now))
    }

    pub fn with_now(device_id: impl Into<String>, now: NowFn) -> Self {
        let device_id = device_id.into();
        Self { last: Hlc { ms: 0, c: 0, d: device_id.clone() }, device_id, now }
    }

    pub fn tick(&mut self) -> String {
        let ms = (self.now)().max(self.last.ms);
        self.last = if ms == self.last.ms {
            Hlc { ms, c: self.last.c + 1, d: self.device_id.clone() }
        } else {
            Hlc { ms, c: 0, d: self.device_id.clone() }
        };
        encode_hlc(&self.last)
    }

    /// Advances past a remotely observed timestamp.
    pub fn observe(&mut self, remote: &str) {
        let Some(r) = decode_hlc(remote) else { return };
        let ms = (self.now)().max(self.last.ms).max(r.ms);
        let c = if ms == self.last.ms && ms == r.ms {
            self.last.c.max(r.c) + 1
        } else if ms == self.last.ms {
            self.last.c + 1
        } else if ms == r.ms {
            r.c + 1
        } else {
            0
        };
        self.last = Hlc { ms, c, d: self.device_id.clone() };
    }
}

fn to_base36(mut n: u64) -> String {
    if n == 0 {
        return "0".into();
    }
    let mut digits = Vec::new();
    while n > 0 {
        let d = (n % 36) as u8;
        digits.push(if d < 10 { b'0' + d } else { b'a' + d - 10 });
        n /= 36;
    }
    digits.reverse();
    String::from_utf8(digits).unwrap_or_default()
}

pub fn encode_hlc(h: &Hlc) -> String {
    format!("{:0>9}-{:0>4}-{}", to_base36(h.ms), to_base36(h.c), h.d)
}

/// `parseInt(s, 36)` on a string already known to be `[0-9a-z]+`. Values past u64 saturate (a
/// JS number would lose precision there instead; neither happens with real clocks).
fn parse_base36(s: &str) -> u64 {
    s.bytes().fold(0u64, |acc, b| {
        let d = if b.is_ascii_digit() { b - b'0' } else { b - b'a' + 10 };
        acc.saturating_mul(36).saturating_add(u64::from(d))
    })
}

/// `/^([0-9a-z]+)-([0-9a-z]+)-(.+)$/`.
pub fn decode_hlc(s: &str) -> Option<Hlc> {
    let is_b36 = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit() || b.is_ascii_lowercase());
    let (ms, rest) = s.split_once('-')?;
    let (c, d) = rest.split_once('-')?;
    // `(.+)$`: `.` stops at line terminators, so a device id containing one doesn't decode.
    if !is_b36(ms) || !is_b36(c) || d.is_empty() || d.contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
        return None;
    }
    Some(Hlc { ms: parse_base36(ms), c: parse_base36(c), d: d.to_string() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[test]
    fn ticks_and_observes() {
        let t = Arc::new(AtomicU64::new(1000));
        let t2 = t.clone();
        let mut a = HlcClock::with_now("aaaa", Arc::new(move || t2.load(Ordering::SeqCst)));
        let first = a.tick();
        let second = a.tick();
        assert!(second > first);
        t.store(500, Ordering::SeqCst);
        assert!(a.tick() > second, "clock going back still advances");
        a.observe("zzzzzzzzz-0000-bbbb");
        assert!(a.tick().starts_with("zzzzzzzzz-"));
        assert_eq!(decode_hlc("abc"), None);
        assert_eq!(encode_hlc(&Hlc { ms: 1793765024371, c: 46655, d: "x".into() }), "0mw1ldqwj-0zzz-x");
    }
}
