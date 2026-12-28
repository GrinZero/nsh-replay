use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use std::time::Instant;

/// Monotonic clock source shared across Core, Platform UI, and Host marks.
pub trait ReplayClock: Send + Sync + 'static {
    /// Returns monotonic microseconds relative to session start.
    fn now_us(&self) -> u64;
}

/// Real system monotonic clock anchored at session creation.
#[derive(Debug)]
pub struct SystemMonotonicClock {
    origin: Instant,
}

impl SystemMonotonicClock {
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

impl Default for SystemMonotonicClock {
    fn default() -> Self {
        Self::new()
    }
}

impl ReplayClock for SystemMonotonicClock {
    fn now_us(&self) -> u64 {
        self.origin.elapsed().as_micros() as u64
    }
}

/// Deterministic controllable clock for tests and scripted demos.
#[derive(Debug, Clone)]
pub struct ManualClock {
    now: Arc<AtomicU64>,
}

impl ManualClock {
    pub fn new(initial_us: u64) -> Self {
        Self {
            now: Arc::new(AtomicU64::new(initial_us)),
        }
    }

    pub fn set_us(&self, us: u64) {
        self.now.store(us, Ordering::SeqCst);
    }

    pub fn advance_us(&self, delta_us: u64) -> u64 {
        self.now.fetch_add(delta_us, Ordering::SeqCst) + delta_us
    }

    pub fn advance_ms(&self, delta_ms: u64) -> u64 {
        self.advance_us(delta_ms * 1_000)
    }
}

impl ReplayClock for ManualClock {
    fn now_us(&self) -> u64 {
        self.now.load(Ordering::SeqCst)
    }
}
