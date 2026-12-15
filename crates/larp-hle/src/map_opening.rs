use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

const LONGEST: Duration = Duration::from_secs(30);

#[derive(Clone, Copy)]
struct Reads {
    count: u64,
    bytes: u64,
}

#[derive(Clone, Copy)]
struct Asked {
    at: Instant,
    reads: Reads,
}

#[derive(Debug, PartialEq, Eq)]
struct Took {
    after: Duration,
    reads: u64,
    bytes: u64,
}

#[derive(Default)]
struct Opening {
    asked: Option<Asked>,
    shown: Option<Asked>,
}

impl Opening {
    fn ask(&mut self, asked: Asked) {
        *self = Self { asked: Some(asked), shown: None };
    }

    fn show(&mut self, now: Asked) -> Option<Took> {
        let asked = self.asked.take().filter(|asked| now.at - asked.at <= LONGEST)?;
        self.shown = Some(asked);
        Some(asked.took(now))
    }

    fn settle(&mut self, now: Asked) -> Option<Took> {
        self.shown.take().map(|asked| asked.took(now))
    }
}

impl Asked {
    fn now() -> Self {
        let reads = Reads { count: READS.load(Relaxed), bytes: BYTES.load(Relaxed) };
        Self { at: Instant::now(), reads }
    }

    fn took(self, now: Self) -> Took {
        Took {
            after: now.at - self.at,
            reads: now.reads.count - self.reads.count,
            bytes: now.reads.bytes - self.reads.bytes,
        }
    }
}

static READS: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);
static HELD: AtomicBool = AtomicBool::new(false);
static OPENING: Mutex<Opening> = Mutex::new(Opening { asked: None, shown: None });

fn opening() -> std::sync::MutexGuard<'static, Opening> {
    OPENING.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn read_served(bytes: u32) {
    READS.fetch_add(1, Relaxed);
    BYTES.fetch_add(u64::from(bytes), Relaxed);
}

pub(crate) fn button(held: bool) {
    if held != HELD.swap(held, Relaxed) && held && !crate::mouselook::map_active() {
        opening().ask(Asked::now());
    }
}

fn say(stage: &str, took: Option<Took>) {
    if let Some(Took { after, reads, bytes }) = took {
        tracing::info!(after_button_ms = after.as_millis(), reads, read_mb = bytes >> 20, "map: {stage}");
    }
}

pub(crate) fn shown() {
    say("shown", opening().show(Asked::now()));
}

pub(crate) fn settled() {
    say("ready", opening().settle(Asked::now()));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(start: Instant, ms: u64, count: u64, bytes: u64) -> Asked {
        Asked { at: start + Duration::from_millis(ms), reads: Reads { count, bytes } }
    }

    #[test]
    fn each_opening_is_timed_once_from_the_button() {
        let start = Instant::now();
        let mut opening = Opening::default();
        assert_eq!(opening.show(at(start, 5, 0, 0)), None);
        opening.ask(at(start, 10, 3, 100));
        assert_eq!(opening.settle(at(start, 11, 3, 100)), None);
        let shown = Took { after: Duration::from_millis(400), reads: 2, bytes: 50 };
        assert_eq!(opening.show(at(start, 410, 5, 150)), Some(shown));
        assert_eq!(opening.show(at(start, 420, 5, 150)), None);
        let ready = Took { after: Duration::from_millis(900), reads: 6, bytes: 300 };
        assert_eq!(opening.settle(at(start, 910, 9, 400)), Some(ready));
        assert_eq!(opening.settle(at(start, 920, 9, 400)), None);
    }

    #[test]
    fn a_button_press_that_opened_no_map_is_forgotten() {
        let start = Instant::now();
        let mut opening = Opening::default();
        opening.ask(at(start, 0, 0, 0));
        let later = LONGEST.as_millis() as u64 + 1;
        assert_eq!(opening.show(at(start, later, 1, 1)), None);
        assert_eq!(opening.settle(at(start, later, 1, 1)), None);
    }
}
