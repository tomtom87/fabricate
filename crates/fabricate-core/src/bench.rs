//! Measuring how long a run took, for the readiness report's benchmarks.
//!
//! This is the one place the factory reads a clock. It is a stopwatch, not
//! a timer: nothing waits on it, no work is started, retried or killed
//! because of it (RULES.md §1 bans those). `tests/no_timers.rs` allows
//! `Instant::now` in this file only, and still bans every other timer
//! pattern here.

use std::time::Instant;

/// Run `f` and return its value and how many milliseconds it took.
pub fn measure<T>(f: impl FnOnce() -> T) -> (T, u64) {
    let start = Instant::now();
    let v = f();
    (
        v,
        u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX),
    )
}
