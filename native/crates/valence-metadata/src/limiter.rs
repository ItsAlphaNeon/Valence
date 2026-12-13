//! Minimum-interval rate limiter (port of `limiter.ts`). Serial limiters also wait for the
//! previous task to finish (MusicBrainz wants one request at a time); non-serial ones only space
//! out start times.

use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use parking_lot::Mutex;

pub struct RateLimiter {
    interval: Duration,
    serial: bool,
    next: Mutex<Instant>,
    /// Held for the whole task by serial limiters.
    run: Mutex<()>,
}

impl RateLimiter {
    pub fn new(interval_ms: u64, serial: bool) -> Self {
        Self { interval: Duration::from_millis(interval_ms), serial, next: Mutex::new(Instant::now()), run: Mutex::new(()) }
    }

    /// No spacing at all (tests).
    pub fn unlimited() -> Self {
        Self::new(0, false)
    }

    /// Pushes the next start slot back, e.g. after a 503 with Retry-After.
    pub fn delay(&self, d: Duration) {
        let mut next = self.next.lock();
        *next = (*next).max(Instant::now() + d);
    }

    pub fn schedule<T>(&self, f: impl FnOnce() -> T) -> T {
        if !self.serial {
            let wait = {
                let mut next = self.next.lock();
                let now = Instant::now();
                let slot = (*next).max(now);
                *next = slot + self.interval;
                slot - now
            };
            if !wait.is_zero() {
                std::thread::sleep(wait);
            }
            return f();
        }
        let _turn = self.run.lock();
        let wait = self.next.lock().saturating_duration_since(Instant::now());
        if !wait.is_zero() {
            std::thread::sleep(wait);
        }
        *self.next.lock() = Instant::now() + self.interval;
        f()
    }
}

/// One limiter per service.
#[derive(Clone)]
pub struct LimiterSet {
    pub musicbrainz: Arc<RateLimiter>,
    pub acoustid: Arc<RateLimiter>,
    pub lrclib: Arc<RateLimiter>,
}

impl LimiterSet {
    /// No spacing (tests against recorded responses).
    pub fn unlimited() -> Self {
        Self {
            musicbrainz: Arc::new(RateLimiter::unlimited()),
            acoustid: Arc::new(RateLimiter::unlimited()),
            lrclib: Arc::new(RateLimiter::unlimited()),
        }
    }
}

/// Process-wide limiters (MusicBrainz 1 req / 1.1 s serial, AcoustID 3/s, LRCLIB 2/s), shared by
/// every service instance so two imports can't double the request rate.
pub static GLOBAL_LIMITERS: LazyLock<LimiterSet> = LazyLock::new(|| LimiterSet {
    musicbrainz: Arc::new(RateLimiter::new(1100, true)),
    acoustid: Arc::new(RateLimiter::new(334, false)),
    lrclib: Arc::new(RateLimiter::new(500, false)),
});

#[cfg(test)]
mod tests {
    // Port of tests/unit/meta-limiter.test.ts (real time, intervals scaled down 10×).
    use super::*;

    fn ms_since(t0: Instant) -> i64 {
        t0.elapsed().as_millis() as i64
    }

    /// Sleeps only ever run late, so timing checks are lower bounds plus a generous ceiling
    /// (the suite runs alongside heavy builds).
    fn near(got: &[i64], want: &[i64]) {
        for (g, w) in got.iter().zip(want) {
            assert!(*g >= w - 5 && *g <= w + 250, "starts {got:?}, want {want:?}");
        }
    }

    #[test]
    fn serial_spaces_starts_and_waits_for_the_previous_task() {
        // Lock hand-off between waiting threads isn't FIFO (the TS chained promises), and for
        // MusicBrainz only the spacing matters, so check that: one task at a time, each start
        // at least an interval after the previous start and after the previous task finished.
        let lim = Arc::new(RateLimiter::new(110, true));
        let t0 = Instant::now();
        let runs = Arc::new(Mutex::new(Vec::new()));
        let handles: Vec<_> = [1u64, 200, 1, 1]
            .into_iter()
            .map(|ms| {
                let (lim, runs) = (lim.clone(), runs.clone());
                std::thread::spawn(move || {
                    lim.schedule(|| {
                        let start = ms_since(t0);
                        std::thread::sleep(Duration::from_millis(ms));
                        runs.lock().push((start, ms_since(t0)));
                    })
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        let mut runs = runs.lock().clone();
        runs.sort();
        assert_eq!(runs.len(), 4);
        for w in runs.windows(2) {
            let ((s0, e0), (s1, _)) = (w[0], w[1]);
            assert!(s1 >= e0, "overlapping tasks: {runs:?}");
            assert!(s1 - s0 >= 105, "starts closer than the interval: {runs:?}");
        }
        // four starts need at least 3 intervals plus the slow task's extra 90 ms
        let span = runs[3].0 - runs[0].0;
        assert!(span >= 3 * 110 + 85, "span {span}: {runs:?}");
    }

    #[test]
    fn non_serial_only_spaces_start_times() {
        let lim = Arc::new(RateLimiter::new(100, false));
        let t0 = Instant::now();
        let starts = Arc::new(Mutex::new(Vec::new()));
        let hs: Vec<_> = (0..4)
            .map(|_| {
                let (lim, starts) = (lim.clone(), starts.clone());
                std::thread::spawn(move || lim.schedule(|| starts.lock().push(ms_since(t0))))
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        let mut s = starts.lock().clone();
        s.sort();
        near(&s, &[0, 100, 200, 300]);
    }

    #[test]
    fn delay_pushes_the_next_slot_back() {
        let lim = RateLimiter::new(50, false);
        let t0 = Instant::now();
        lim.schedule(|| ());
        lim.delay(Duration::from_millis(300));
        lim.schedule(|| ());
        let t = ms_since(t0);
        assert!((280..400).contains(&t), "{t}");
    }
}
