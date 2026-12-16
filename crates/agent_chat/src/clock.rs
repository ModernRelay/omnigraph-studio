//! The demo's clock, moved by GPUI's: the script's pauses end when GPUI's clock has passed
//! them, so an offscreen recording, which moves GPUI's clock a frame at a time however long a
//! frame takes to draw, plays the conversation at the pace it is shown.

use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use agent_provider::Clock;

/// How long a pause waits for its clock at most, in the system's time, should nothing move it
/// (the panel has gone): the script then goes on, and finds its panel gone.
const STALL: Duration = Duration::from_secs(5);

pub struct DrivenClock {
    now: Mutex<Instant>,
    moved: Condvar,
}

impl DrivenClock {
    pub fn new(now: Instant) -> Arc<Self> {
        Arc::new(Self {
            now: Mutex::new(now),
            moved: Condvar::new(),
        })
    }

    /// GPUI's clock reads `now`.
    pub fn set(&self, now: Instant) {
        if let Ok(mut held) = self.now.lock()
            && now > *held
        {
            *held = now;
            self.moved.notify_all();
        }
    }
}

impl Clock for DrivenClock {
    fn now(&self) -> Instant {
        self.now
            .lock()
            .map(|now| *now)
            .unwrap_or_else(|_| Instant::now())
    }

    fn sleep(&self, duration: Duration) {
        let Ok(mut now) = self.now.lock() else {
            return;
        };
        let until = *now + duration;
        let started = Instant::now();
        while *now < until && started.elapsed() < STALL {
            match self.moved.wait_timeout(now, STALL) {
                Ok((held, _)) => now = held,
                Err(_) => return,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pause_ends_when_the_clock_passes_it() {
        let start = Instant::now();
        let clock = DrivenClock::new(start);
        let sleeper = clock.clone();
        let done = std::thread::spawn(move || sleeper.sleep(Duration::from_millis(100)));
        clock.set(start + Duration::from_millis(50));
        std::thread::sleep(Duration::from_millis(20));
        assert!(!done.is_finished());
        clock.set(start + Duration::from_millis(120));
        done.join().unwrap();
    }
}
