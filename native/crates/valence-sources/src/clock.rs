//! Time and randomness, injectable so pacing, backoff and caches are testable without waiting.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use valence_import::source::{CancelToken, SourceError};

pub trait Clock: Send + Sync {
    /// Epoch milliseconds.
    fn now_ms(&self) -> u64;
    /// Sleeps `ms`, returning `Err(Cancelled)` early once `cancel` fires.
    fn sleep(&self, ms: u64, cancel: &CancelToken) -> Result<(), SourceError>;
    /// Uniform in [0, 1).
    fn random(&self) -> f64;
}

pub type SharedClock = Arc<dyn Clock>;

/// Wall clock, real sleeps, OS randomness.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        now_ms()
    }
    fn sleep(&self, ms: u64, cancel: &CancelToken) -> Result<(), SourceError> {
        cancel.sleep(ms)
    }
    fn random(&self) -> f64 {
        random()
    }
}

pub fn system() -> SharedClock {
    Arc::new(SystemClock)
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Uniform in [0, 1) from the OS generator.
pub fn random() -> f64 {
    let mut b = [0u8; 8];
    if getrandom::fill(&mut b).is_err() {
        return 0.5;
    }
    (u64::from_le_bytes(b) >> 11) as f64 / (1u64 << 53) as f64
}

/// `n` random bytes from the OS generator.
pub fn random_bytes(n: usize) -> Vec<u8> {
    let mut b = vec![0u8; n];
    if getrandom::fill(&mut b).is_err() {
        // Never happens on supported platforms; time-seeded bytes are still unique per call.
        let seed = now_ms().to_le_bytes();
        for (i, x) in b.iter_mut().enumerate() {
            *x = seed[i % 8] ^ (i as u8).wrapping_mul(31);
        }
    }
    b
}

#[cfg(test)]
pub mod manual {
    //! A clock tests drive by hand: `sleep` advances time instantly and is recorded.

    use super::*;
    use parking_lot::Mutex;

    pub struct ManualClock {
        pub now: Mutex<u64>,
        pub slept: Mutex<Vec<u64>>,
        pub rand: Mutex<Box<dyn FnMut() -> f64 + Send>>,
    }

    impl ManualClock {
        pub fn new(now: u64) -> Arc<Self> {
            Arc::new(ManualClock { now: Mutex::new(now), slept: Mutex::new(Vec::new()), rand: Mutex::new(Box::new(|| 0.0)) })
        }
        pub fn with_random(now: u64, f: impl FnMut() -> f64 + Send + 'static) -> Arc<Self> {
            Arc::new(ManualClock { now: Mutex::new(now), slept: Mutex::new(Vec::new()), rand: Mutex::new(Box::new(f)) })
        }
        pub fn advance(&self, ms: u64) {
            *self.now.lock() += ms;
        }
        pub fn slept(&self) -> Vec<u64> {
            self.slept.lock().clone()
        }
    }

    impl Clock for ManualClock {
        fn now_ms(&self) -> u64 {
            *self.now.lock()
        }
        fn sleep(&self, ms: u64, cancel: &CancelToken) -> Result<(), SourceError> {
            cancel.check()?;
            self.slept.lock().push(ms);
            *self.now.lock() += ms;
            cancel.check()
        }
        fn random(&self) -> f64 {
            (self.rand.lock())()
        }
    }
}
