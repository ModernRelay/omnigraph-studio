//! What a session's time is: the system's in the app, another where time is not the system's
//! (a test, an offscreen recording that draws frames slower than they play), so a replay's
//! pauses and the turn watchdog keep pace with what is drawn.

use std::time::{Duration, Instant};

pub trait Clock: Send + Sync {
    fn now(&self) -> Instant;
    fn sleep(&self, duration: Duration);
}

/// The system's clock.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}
