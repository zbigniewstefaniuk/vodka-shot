use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

const SLOTS: usize = 8192;
const NANOS_PER_MS: f32 = 1_000_000.0;
const TAG_SHIFT: u32 = 32;
const TAG_MASK: u64 = u32::MAX as u64;

pub(super) static RING: Ring = Ring::new();

pub(super) struct Ring {
    times: [AtomicU64; SLOTS],
    written: AtomicU64,
    last: AtomicU64,
    epoch: OnceLock<Instant>,
}

impl Ring {
    pub const fn new() -> Self {
        Self {
            times: [const { AtomicU64::new(0) }; SLOTS],
            written: AtomicU64::new(0),
            last: AtomicU64::new(0),
            epoch: OnceLock::new(),
        }
    }

    pub fn record(&self, now: Instant) {
        let epoch = *self.epoch.get_or_init(|| now);
        let at = (now.saturating_duration_since(epoch).as_nanos() as u64).saturating_add(1);
        let before = self.last.swap(at, Ordering::Relaxed);
        if before == 0 || at <= before {
            return;
        }
        let ms = (at - before) as f32 / NANOS_PER_MS;
        let n = self.written.load(Ordering::Relaxed);
        self.times[n as usize % SLOTS].store((n << TAG_SHIFT) | u64::from(ms.to_bits()), Ordering::Relaxed);
        self.written.store(n + 1, Ordering::Release);
    }

    pub fn restart(&self) {
        self.last.store(0, Ordering::Relaxed);
    }

    pub fn written(&self) -> u64 {
        self.written.load(Ordering::Acquire)
    }

    pub fn drain(&self, read: &mut u64) -> impl Iterator<Item = f32> + '_ {
        let end = self.written();
        let start = (*read).max(end.saturating_sub(SLOTS as u64));
        *read = end;
        (start..end).filter_map(|n| {
            let slot = self.times[n as usize % SLOTS].load(Ordering::Relaxed);
            (slot >> TAG_SHIFT == n & TAG_MASK).then(|| f32::from_bits(slot as u32))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn frames_come_out_in_order_once_and_the_first_after_a_restart_is_skipped() {
        let ring = Box::new(Ring::new());
        let start = Instant::now();
        let mut read = ring.written();
        for ms in [0, 16, 50, 75] {
            ring.record(start + Duration::from_millis(ms));
        }
        assert_eq!(ring.drain(&mut read).collect::<Vec<_>>(), [16.0, 34.0, 25.0]);
        assert_eq!(ring.drain(&mut read).count(), 0);
        ring.restart();
        ring.record(start + Duration::from_secs(60));
        ring.record(start + Duration::from_millis(60_020));
        assert_eq!(ring.drain(&mut read).collect::<Vec<_>>(), [20.0]);
    }

    #[test]
    fn a_reader_that_fell_behind_keeps_only_the_newest_lap() {
        let ring = Box::new(Ring::new());
        let start = Instant::now();
        let mut read = 0;
        for i in 0..=(SLOTS as u64 + 10) {
            ring.record(start + Duration::from_millis(i));
        }
        let frames: Vec<_> = ring.drain(&mut read).collect();
        assert_eq!(frames.len(), SLOTS);
        assert!(frames.iter().all(|&ms| ms == 1.0));
        assert_eq!(read, SLOTS as u64 + 10);
    }

    #[test]
    fn an_overwritten_slot_is_skipped_rather_than_read_as_a_newer_frame() {
        let ring = Box::new(Ring::new());
        ring.times[3].store((3 + SLOTS as u64) << TAG_SHIFT | u64::from(7.0f32.to_bits()), Ordering::Relaxed);
        ring.written.store(4, Ordering::Release);
        let mut read = 3;
        assert_eq!(ring.drain(&mut read).count(), 0);
    }
}
