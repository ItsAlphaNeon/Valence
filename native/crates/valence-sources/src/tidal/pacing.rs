//! Human-ish pacing between track downloads: a 3–5 s gap between tracks and a 30–60 s pause every
//! 20 tracks. One pacer is shared across jobs so back-to-back albums are paced too; time already
//! spent idle counts toward the next wait.

use parking_lot::Mutex;
use valence_import::source::{CancelToken, SourceError};

use crate::clock::SharedClock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitReason {
    Gap,
    Break,
}

pub struct PacerOptions {
    pub gap_ms: (u64, u64),
    pub break_every: u64,
    pub break_ms: (u64, u64),
}

impl Default for PacerOptions {
    fn default() -> Self {
        PacerOptions { gap_ms: (3_000, 5_000), break_every: 20, break_ms: (30_000, 60_000) }
    }
}

struct State {
    count: u64,
    last: Option<u64>,
}

pub struct Pacer {
    clock: SharedClock,
    opts: PacerOptions,
    state: Mutex<State>,
}

impl Pacer {
    pub fn new(clock: SharedClock, opts: PacerOptions) -> Self {
        Pacer { clock, opts, state: Mutex::new(State { count: 0, last: None }) }
    }

    fn pick(&self, (lo, hi): (u64, u64)) -> u64 {
        (lo as f64 + (hi - lo) as f64 * self.clock.random()).round() as u64
    }

    /// The wait the next track needs right now (without sleeping).
    pub fn plan(&self) -> (u64, WaitReason) {
        let mut st = self.state.lock();
        let Some(last) = st.last.filter(|_| st.count != 0) else { return (0, WaitReason::Gap) };
        let idle = self.clock.now_ms().saturating_sub(last);
        // A long idle period already was a break; start a fresh run of tracks.
        if idle >= self.opts.break_ms.1 {
            st.count = 0;
            return (0, WaitReason::Break);
        }
        let reason = if st.count.is_multiple_of(self.opts.break_every) { WaitReason::Break } else { WaitReason::Gap };
        let ms = self.pick(if reason == WaitReason::Break { self.opts.break_ms } else { self.opts.gap_ms });
        (ms.saturating_sub(idle), reason)
    }

    /// Waits before the next track download. Returns the time waited.
    pub fn wait(&self, cancel: &CancelToken, on_wait: impl FnOnce(u64, WaitReason)) -> Result<u64, SourceError> {
        let (ms, reason) = self.plan();
        if ms > 0 {
            on_wait(ms, reason);
            self.clock.sleep(ms, cancel)?;
        }
        Ok(ms)
    }

    /// Marks a track download as finished (successful or not).
    pub fn done(&self) {
        let mut st = self.state.lock();
        st.count += 1;
        st.last = Some(self.clock.now_ms());
    }

    pub fn reset(&self) {
        let mut st = self.state.lock();
        st.count = 0;
        st.last = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::manual::ManualClock;
    use valence_import::source::SourceErrorKind;

    #[test]
    fn gaps_and_breaks_every_twenty() {
        let mut r = 0.0;
        let clock = ManualClock::with_random(0, move || {
            r = (r + 0.37) % 1.0;
            r
        });
        let pacer = Pacer::new(clock.clone(), PacerOptions::default());
        let mut waits = Vec::new();
        for _ in 0..41 {
            pacer.wait(&CancelToken::new(), |ms, reason| waits.push((ms, reason))).unwrap();
            pacer.done();
        }
        assert_eq!(waits.len(), 40);
        let breaks: Vec<usize> = waits.iter().enumerate().filter(|(_, w)| w.1 == WaitReason::Break).map(|(i, _)| i + 1).collect();
        assert_eq!(breaks, vec![20, 40]);
        for (ms, reason) in waits {
            match reason {
                WaitReason::Gap => assert!((3000..=5000).contains(&ms)),
                WaitReason::Break => assert!((30_000..=60_000).contains(&ms)),
            }
        }
    }

    #[test]
    fn no_wait_first_and_idle_counts() {
        let clock = ManualClock::with_random(0, || 0.5);
        let pacer = Pacer::new(clock.clone(), PacerOptions::default());
        assert_eq!(pacer.wait(&CancelToken::new(), |_, _| {}).unwrap(), 0);
        pacer.done();
        clock.advance(1500);
        assert_eq!(pacer.wait(&CancelToken::new(), |_, _| {}).unwrap(), 2500); // 4000 planned - 1500 idle
        pacer.done();
        clock.advance(120_000); // a long idle period resets the run
        assert_eq!(pacer.plan(), (0, WaitReason::Break));
    }

    #[test]
    fn cancel_aborts_the_wait() {
        let pacer = Pacer::new(crate::clock::system(), PacerOptions { gap_ms: (3000, 3000), ..Default::default() });
        pacer.done();
        let cancel = CancelToken::new();
        let c2 = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(200));
            c2.cancel();
        });
        let t = std::time::Instant::now();
        assert_eq!(pacer.wait(&cancel, |_, _| {}).unwrap_err().kind, SourceErrorKind::Cancelled);
        assert!(t.elapsed().as_millis() < 2000);
    }

    #[test]
    fn injected_clock_counts_idle_but_not_download_time() {
        let clock = ManualClock::with_random(0, || 1.0);
        let pacer = Pacer::new(clock.clone(), PacerOptions { break_every: 2, ..Default::default() });
        for _ in 0..4 {
            pacer.wait(&CancelToken::new(), |_, _| {}).unwrap();
            clock.advance(10_000); // download time does not count as idle
            pacer.done();
            clock.advance(100); // idle time does
        }
        assert_eq!(clock.slept(), vec![4900, 59_900, 4900]);
    }
}
