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
    held: Mutex<Held>,
    moved: Condvar,
    /// Says that a pause has begun: one waits to be taken at most.
    begun: (smol::channel::Sender<()>, smol::channel::Receiver<()>),
    /// How many times GPUI's clock moved it, for the test that holds an idle demo to costing
    /// nothing.
    #[cfg(test)]
    moves: std::sync::atomic::AtomicUsize,
}

struct Held {
    now: Instant,
    /// The pauses waiting on it now.
    sleepers: usize,
}

impl DrivenClock {
    pub fn new(now: Instant) -> Arc<Self> {
        Arc::new(Self {
            held: Mutex::new(Held { now, sleepers: 0 }),
            moved: Condvar::new(),
            begun: smol::channel::bounded(1),
            #[cfg(test)]
            moves: Default::default(),
        })
    }

    /// GPUI's clock reads `now`.
    pub fn set(&self, now: Instant) {
        #[cfg(test)]
        self.moves
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Ok(mut held) = self.held.lock()
            && now > held.now
        {
            held.now = now;
            self.moved.notify_all();
        }
    }

    /// Whether a pause waits on the clock now: only then need it be moved. The demo waiting on
    /// the person, or for what they say next, waits on no pause (fourth review of #235,
    /// finding 8).
    pub fn waited_on(&self) -> bool {
        self.held.lock().is_ok_and(|held| held.sleepers > 0)
    }

    /// Signalled when a pause begins: what moves the clock waits on this while nothing waits on
    /// the clock.
    pub fn pause_begun(&self) -> smol::channel::Receiver<()> {
        self.begun.1.clone()
    }

    /// How many times GPUI's clock moved it (tests).
    #[cfg(test)]
    pub fn moves(&self) -> usize {
        self.moves.load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl Clock for DrivenClock {
    fn now(&self) -> Instant {
        self.held
            .lock()
            .map(|held| held.now)
            .unwrap_or_else(|_| Instant::now())
    }

    fn sleep(&self, duration: Duration) {
        let Ok(mut held) = self.held.lock() else {
            return;
        };
        let until = held.now + duration;
        held.sleepers += 1;
        self.begun.0.try_send(()).ok();
        let started = Instant::now();
        while held.now < until && started.elapsed() < STALL {
            match self.moved.wait_timeout(held, STALL) {
                Ok((again, _)) => held = again,
                // Poisoned: nothing more is counted on it.
                Err(_) => return,
            }
        }
        held.sleepers -= 1;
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
        assert!(clock.waited_on(), "a pause waits on it");
        clock.set(start + Duration::from_millis(120));
        done.join().unwrap();
        assert!(!clock.waited_on(), "and no longer once it has ended");
        assert!(
            clock.pause_begun().try_recv().is_ok(),
            "its beginning was said"
        );
    }
}
