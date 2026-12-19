use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

use larp_overlay::Rgb;
use larp_overlay::perf::Lows;

mod cpu;
mod ring;
mod sampler;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Size {
    Off = 0,
    Simple = 1,
    Full = 2,
}

const SIZES: u32 = 3;

impl Size {
    pub fn of(n: u32) -> Size {
        match n % SIZES {
            1 => Size::Simple,
            2 => Size::Full,
            _ => Size::Off,
        }
    }
}

static TOGGLES: AtomicU32 = AtomicU32::new(UNREAD);
const UNREAD: u32 = u32::MAX;
static PUBLISH: Mutex<()> = Mutex::new(());

fn toggles() -> u32 {
    let t = TOGGLES.load(Ordering::Acquire);
    if t != UNREAD {
        return t;
    }
    let start = match std::env::var("LARP_PERF_OVERLAY").unwrap_or_default().trim().to_ascii_lowercase().as_str() {
        "" | "0" | "off" => Size::Off,
        "mini" | "small" | "simple" => Size::Simple,
        _ => Size::Full,
    };
    let _ = TOGGLES.compare_exchange(UNREAD, start as u32, Ordering::AcqRel, Ordering::Acquire);
    if start != Size::Off {
        sampler::start();
    }
    TOGGLES.load(Ordering::Acquire)
}

fn same_session(before: u32, now: u32) -> bool {
    before.div_ceil(SIZES) == now.div_ceil(SIZES)
}

pub(super) fn panel_open() -> bool {
    Size::of(toggles()) != Size::Off
}

pub fn toggle() {
    toggles();
    sampler::start();
    {
        let _published = PUBLISH.lock().unwrap_or_else(PoisonError::into_inner);
        let next = TOGGLES.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
        match Size::of(next) {
            Size::Off => super::hide_corner(),
            Size::Simple => ring::RING.restart(),
            Size::Full => {}
        }
    }
    sampler::wake();
}

fn publish(toggles: u32, view: larp_overlay::PerfView) {
    let _published = PUBLISH.lock().unwrap_or_else(PoisonError::into_inner);
    if TOGGLES.load(Ordering::Acquire) == toggles {
        super::show_perf(view);
    }
}

static PRESENTS: AtomicU64 = AtomicU64::new(0);

pub(crate) fn presented() {
    PRESENTS.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn presented_more(n: u64) {
    PRESENTS.fetch_add(n, Ordering::Relaxed);
}

static BUSY: AtomicU32 = AtomicU32::new(u32::MAX);
static COPIED: AtomicU32 = AtomicU32::new(u32::MAX);

pub(crate) fn second(busy_percent: f64, copied_mb: f64) {
    BUSY.store((busy_percent as f32).to_bits(), Ordering::Relaxed);
    COPIED.store((copied_mb as f32).to_bits(), Ordering::Relaxed);
    super::advisor::start();
}

pub(super) fn gpu_busy() -> Option<f32> {
    Some(f32::from_bits(BUSY.load(Ordering::Relaxed))).filter(|b| !b.is_nan())
}

pub(crate) fn frame() {
    super::advisor::frame();
    if Size::of(toggles()) != Size::Off {
        ring::RING.record(Instant::now());
    }
}

pub fn settings_stats() -> (Option<f32>, Option<larp_overlay::Vram>) {
    static LAST: Mutex<Option<(Instant, u64)>> = Mutex::new(None);
    let fps = {
        let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
        settings_fps(&mut last, Instant::now(), crate::frame::current())
    };
    let groups = crate::host::host().and_then(|h| h.video_memory_groups());
    (fps, groups.map(|[local, _]| vram(local)))
}

const SETTINGS_STALE_SECONDS: f32 = 2.0;

fn settings_fps(last: &mut Option<(Instant, u64)>, now: Instant, frames: u64) -> Option<f32> {
    let (at, count) = last.replace((now, frames))?;
    let seconds = now.duration_since(at).as_secs_f32();
    (seconds > 0.0 && seconds <= SETTINGS_STALE_SECONDS).then(|| frames.saturating_sub(count) as f32 / seconds)
}

fn vram([budget, used, ..]: [u64; 4]) -> larp_overlay::Vram {
    larp_overlay::Vram {
        used,
        target: crate::cardmem::figures().map(|f| f.target()),
        budget,
        pools: pools(&crate::hostmem::now(), used),
    }
}

const POOL_ROW_LEAST: u64 = 64 << 20;
const HEAPS_FREE: (&str, Rgb) = ("Heaps' free space", Rgb::hex(0x8a8178));
const NAMED_BY_NONE: (&str, Rgb) = ("Named by no pool", Rgb::hex(0x6b625b));
const SMALLER: Rgb = Rgb::hex(0x57534e);

fn look(pool: crate::hostmem::Pool) -> (&'static str, Rgb) {
    use crate::hostmem::Pool;
    match pool {
        Pool::Streamed => ("Streamed textures", Rgb::hex(0xf97316)),
        Pool::Textures => ("Texture objects", Rgb::hex(0xfbbf24)),
        Pool::Copies => ("Title memory copies", Rgb::hex(0x4ade80)),
        Pool::FedHeap => ("Fed graphics heap", Rgb::hex(0x38bdf8)),
        Pool::Geometry => ("Geometry pieces", Rgb::hex(0xc084fc)),
        Pool::RayTracing => ("Ray tracing", Rgb::hex(0xf87171)),
        Pool::Bind => ("Bind scratch, tables", Rgb::hex(0x2dd4bf)),
        Pool::FrameGen => ("Frame generation", Rgb::hex(0xf472b6)),
        Pool::Sharpen => ("Sharpening", Rgb::hex(0x86efac)),
        Pool::RayReconstruction => ("Ray Reconstruction", Rgb::hex(0x818cf8)),
        Pool::Upload => ("Upload, staging", Rgb::hex(0xa3e635)),
        Pool::ReadBack => ("Readback", Rgb::hex(0xd6b28a)),
        Pool::Diagnostics => ("Diagnostics", Rgb::hex(0xa89f96)),
        Pool::AliasPool => ("Alias pool", Rgb::hex(0xfde047)),
        Pool::RetiredAliasPool => ("Old alias pool", Rgb::hex(0xa16207)),
    }
}

fn pools(account: &crate::hostmem::Account, used: u64) -> Vec<larp_overlay::Pool> {
    use crate::hostmem::Place;

    let mut parts: Vec<(&str, u64, Rgb)> = account.largest(Place::Card).into_iter()
        .map(|(pool, bytes)| {
            let (name, colour) = look(pool);
            (name, bytes, colour)
        })
        .collect();
    let (free_name, free_colour) = HEAPS_FREE;
    parts.push((free_name, account.free[Place::Card as usize], free_colour));
    let (unnamed_name, unnamed_colour) = NAMED_BY_NONE;
    parts.push((unnamed_name, used.saturating_sub(account.total(Place::Card)), unnamed_colour));
    parts.retain(|&(_, bytes, _)| bytes > 0);
    parts.sort_by_key(|&(_, bytes, _)| std::cmp::Reverse(bytes));
    let rows = parts.partition_point(|&(_, bytes, _)| bytes >= POOL_ROW_LEAST);
    let entry = |&(name, bytes, colour): &(&str, u64, Rgb)| larp_overlay::Pool { name: name.into(), bytes, colour };
    let mut pools: Vec<_> = parts[..rows].iter().map(entry).collect();
    match &parts[rows..] {
        [] => {}
        [single] => pools.push(entry(single)),
        smaller => pools.push(larp_overlay::Pool {
            name: format!("{} smaller pools", smaller.len()),
            bytes: smaller.iter().map(|&(_, bytes, _)| bytes).sum(),
            colour: SMALLER,
        }),
    }
    pools
}

const LOWS_LEAST: usize = 100;
const ONE_PERCENT: usize = 100;
const TENTH_PERCENT: usize = 1000;

fn frame_lows(times: impl ExactSizeIterator<Item = f32>, scratch: &mut Vec<f32>) -> Option<Lows> {
    let count = times.len();
    if count < LOWS_LEAST {
        return None;
    }
    scratch.clear();
    scratch.extend(times);
    let one = count.div_ceil(ONE_PERCENT);
    let tenth = count.div_ceil(TENTH_PERCENT);
    let descending = |a: &f32, b: &f32| b.total_cmp(a);
    scratch.select_nth_unstable_by(one - 1, descending);
    let tail = &mut scratch[..one];
    tail.sort_unstable_by(descending);
    Some(Lows {
        one_percent_ms: tail.iter().sum::<f32>() / one as f32,
        tenth_percent_ms: tail[..tenth].iter().sum::<f32>() / tenth as f32,
        longest_ms: tail[0],
    })
}

#[cfg(test)]
mod tests;
