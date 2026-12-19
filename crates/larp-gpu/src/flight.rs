use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

pub const PARTS: usize = 8;
const SLOW_US: u32 = 65_000;
const ROOM: usize = 1 << 14;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Sample {
    interval_us: u32,
    draws: u32,
    preparing_us: u32,
}

static MEASURING: AtomicBool = AtomicBool::new(false);
static SAMPLES: Mutex<Vec<Sample>> = Mutex::new(Vec::new());

pub fn start_measuring() {
    let mut samples = SAMPLES.lock().unwrap_or_else(PoisonError::into_inner);
    samples.clear();
    samples.reserve(ROOM);
    MEASURING.store(true, Ordering::Release);
}

pub fn stop_measuring() -> Option<Measured> {
    MEASURING.store(false, Ordering::Release);
    let samples = std::mem::take(&mut *SAMPLES.lock().unwrap_or_else(PoisonError::into_inner));
    Measured::of(&samples)
}

pub(crate) fn frame(interval_us: u32, draws: u64, preparing_us: u64) {
    if !MEASURING.load(Ordering::Acquire) {
        return;
    }
    let sample = Sample {
        interval_us,
        draws: u32::try_from(draws).unwrap_or(u32::MAX),
        preparing_us: u32::try_from(preparing_us).unwrap_or(u32::MAX),
    };
    SAMPLES.lock().unwrap_or_else(PoisonError::into_inner).push(sample);
}

#[derive(Debug, Clone, PartialEq)]
pub struct Measured {
    pub whole: Stretch,
    pub parts: Vec<Option<Stretch>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Stretch {
    pub frames: usize,
    pub seconds: f64,
    pub mean_ms: f64,
    pub median_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub p999_ms: f64,
    pub longest_ms: f64,
    pub slow: usize,
    pub draws_median: f64,
    pub draws_mean: f64,
    pub preparing_median_ms: f64,
}

impl Measured {
    fn of(samples: &[Sample]) -> Option<Measured> {
        let whole = Stretch::of(samples)?;
        let total_us: u64 = samples.iter().map(|s| u64::from(s.interval_us)).sum();
        let mut parts = vec![Vec::new(); PARTS];
        let mut ended_us = 0u64;
        for sample in samples {
            ended_us += u64::from(sample.interval_us);
            let part = (ended_us * PARTS as u64)
                .saturating_sub(1)
                .checked_div(total_us)
                .map_or(0, |part| (part as usize).min(PARTS - 1));
            parts[part].push(*sample);
        }
        let parts = parts.iter().map(|part| Stretch::of(part)).collect();
        Some(Measured { whole, parts })
    }
}

impl Stretch {
    fn of(samples: &[Sample]) -> Option<Stretch> {
        if samples.is_empty() {
            return None;
        }
        let frames = samples.len();
        let mut intervals: Vec<u32> = samples.iter().map(|s| s.interval_us).collect();
        let mut draws: Vec<u32> = samples.iter().map(|s| s.draws).collect();
        let mut preparing: Vec<u32> = samples.iter().map(|s| s.preparing_us).collect();
        intervals.sort_unstable();
        draws.sort_unstable();
        preparing.sort_unstable();
        let total_us: u64 = intervals.iter().map(|&us| u64::from(us)).sum();
        let draws_total: u64 = draws.iter().map(|&d| u64::from(d)).sum();
        Some(Stretch {
            frames,
            seconds: total_us as f64 / 1e6,
            mean_ms: total_us as f64 / frames as f64 / 1e3,
            median_ms: median(&intervals) / 1e3,
            p95_ms: f64::from(nearest_rank(&intervals, 0.95)) / 1e3,
            p99_ms: f64::from(nearest_rank(&intervals, 0.99)) / 1e3,
            p999_ms: f64::from(nearest_rank(&intervals, 0.999)) / 1e3,
            longest_ms: f64::from(intervals[frames - 1]) / 1e3,
            slow: intervals.iter().filter(|&&us| us > SLOW_US).count(),
            draws_median: median(&draws),
            draws_mean: draws_total as f64 / frames as f64,
            preparing_median_ms: median(&preparing) / 1e3,
        })
    }
}

fn nearest_rank(sorted: &[u32], share: f64) -> u32 {
    let rank = (share * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

fn median(sorted: &[u32]) -> f64 {
    let middle = sorted.len() / 2;
    if sorted.len().is_multiple_of(2) {
        (f64::from(sorted[middle - 1]) + f64::from(sorted[middle])) / 2.0
    } else {
        f64::from(sorted[middle])
    }
}

impl fmt::Display for Stretch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "frames={} seconds={:.1} mean_ms={:.1} median_ms={:.1} p95_ms={:.1} p99_ms={:.1} p999_ms={:.1} \
             longest_ms={:.1} slow={} slow_share={:.1}% draws_median={:.0} draws_mean={:.0} preparing_median_ms={:.1}",
            self.frames,
            self.seconds,
            self.mean_ms,
            self.median_ms,
            self.p95_ms,
            self.p99_ms,
            self.p999_ms,
            self.longest_ms,
            self.slow,
            100.0 * self.slow as f64 / self.frames as f64,
            self.draws_median,
            self.draws_mean,
            self.preparing_median_ms,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn samples(intervals_ms: &[u32]) -> Vec<Sample> {
        intervals_ms
            .iter()
            .enumerate()
            .map(|(k, &ms)| Sample {
                interval_us: ms * 1000,
                draws: 1000 + k as u32,
                preparing_us: 500,
            })
            .collect()
    }

    #[test]
    fn nothing_measured_gives_no_report() {
        assert_eq!(Measured::of(&[]), None);
    }

    #[test]
    fn quantiles_are_nearest_rank_and_the_median_takes_the_middle_pair() {
        let intervals: Vec<u32> = (1..=1000).collect();
        let stretch = Stretch::of(&samples(&intervals)).expect("frames");
        assert_eq!(stretch.frames, 1000);
        assert_eq!(stretch.median_ms, 500.5);
        assert_eq!(stretch.p95_ms, 950.0);
        assert_eq!(stretch.p99_ms, 990.0);
        assert_eq!(stretch.p999_ms, 999.0);
        assert_eq!(stretch.longest_ms, 1000.0);
        assert_eq!(stretch.slow, 1000 - 65);
        assert_eq!(stretch.draws_median, 1499.5);
        assert_eq!(stretch.preparing_median_ms, 0.5);
    }

    #[test]
    fn a_frame_of_exactly_65_ms_is_not_slow() {
        let stretch = Stretch::of(&samples(&[65, 66, 10])).expect("frames");
        assert_eq!(stretch.slow, 1);
        assert_eq!(stretch.median_ms, 65.0);
    }

    #[test]
    fn parts_split_the_measured_time_evenly_and_keep_every_frame() {
        let mut intervals = vec![10; 80];
        intervals.extend([100; 8]);
        let measured = Measured::of(&samples(&intervals)).expect("frames");
        let parts: Vec<&Stretch> = measured.parts.iter().flatten().collect();
        assert_eq!(parts.len(), PARTS);
        assert_eq!(parts.iter().map(|p| p.frames).sum::<usize>(), 88);
        assert!(parts[..PARTS / 2].iter().all(|p| p.median_ms == 10.0));
        assert!(parts[PARTS / 2..].iter().all(|p| p.median_ms == 100.0));
        assert!((measured.whole.seconds - 1.6).abs() < 1e-9);
    }

    #[test]
    fn a_long_frame_leaves_the_parts_it_spans_empty() {
        let measured = Measured::of(&samples(&[10, 10, 300, 10])).expect("frames");
        assert_eq!(measured.parts.len(), PARTS);
        assert_eq!(measured.parts.iter().flatten().map(|p| p.frames).sum::<usize>(), 4);
        assert!(measured.parts.iter().any(Option::is_none));
    }

    #[test]
    fn the_line_names_every_figure_once() {
        let even = [50, 70].map(|ms| Sample {
            interval_us: ms * 1000,
            draws: 1000,
            preparing_us: 500,
        });
        let line = Stretch::of(&even).expect("frames").to_string();
        assert_eq!(
            line,
            "frames=2 seconds=0.1 mean_ms=60.0 median_ms=60.0 p95_ms=70.0 p99_ms=70.0 p999_ms=70.0 longest_ms=70.0 \
             slow=1 slow_share=50.0% draws_median=1000 draws_mean=1000 preparing_median_ms=0.5"
        );
    }

    #[test]
    fn frames_count_only_while_measuring() {
        frame(1000, 5, 6);
        start_measuring();
        frame(2000, 7, 8);
        frame(4000, 9, 10);
        let measured = stop_measuring().expect("frames");
        frame(8000, 11, 12);
        assert_eq!(measured.whole.frames, 2);
        assert_eq!(measured.whole.longest_ms, 4.0);
        assert_eq!(stop_measuring(), None);
    }
}
