//! Host copies of memory the GPU owns outside the title's alias pool
//! (`crate::shadow`'s owned copies), placed in heaps shared by many.
//!
//! Each such copy was a committed buffer of its own. Making one is a call
//! into the kernel, 1 to 3 ms on an RTX 5060, on the title's render thread
//! that binds the view asking for it. A frame reset made about 210 of them
//! in one frame (190 to 370 ms of the reset's stall), and the world's entry
//! 2,320 (640 ms). Placing a buffer in a heap made already takes
//! microseconds.
//!
//! A copy is placed at the next free offset of the heap made last, and a
//! range is never placed twice: a heap is zeroed when it is made, so a copy
//! starts with zeroed bytes, as a committed buffer did. When a copy does not
//! fit, a new heap is made and the last one is let go here: each placed copy
//! holds its heap (`crate::poolheap::hold`), so a heap goes with the last
//! copy in it, after the card is done with that copy. A copy larger than
//! [`LARGEST`] is committed as before, and so is one whose heap or placement
//! the host refuses.
//!
//! **What heaps keep.** A copy that lives on keeps its whole heap, with the
//! ranges of copies gone before it. So the bytes of the copies alive
//! (`Counts::live`) and of the heaps they keep (`Counts::kept`) are
//! counted, and a heap is made only while the heaps kept, with it, stay
//! within twice the copies alive and [`SLACK`] ([`may_grow`]). Past that a
//! copy is committed on its own until copies are let go. So the heaps
//! kept never pass twice the most bytes of copies alive at once, the slack
//! and the heap being filled; a committed buffer each kept the bytes alive.
//!
//! **Cards under 7 GB** place copies in `crate::heaps` instead ([`reuse`]):
//! there a range is placed again, and cleared first ([`CopyBuffer::stale`]).

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use windows::Win32::Graphics::Direct3D12::{
    D3D12_HEAP_DESC, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS, D3D12_HEAP_PROPERTIES,
    D3D12_HEAP_TYPE_DEFAULT, ID3D12Heap, ID3D12Resource,
};

/// The bytes of a heap.
const HEAP: u64 = 16 << 20;
const SIX_GB_CARD_SLAB: u64 = 4 << 20;
/// The largest copy placed: one heap holds 16 of them at least.
const LARGEST: u64 = 1 << 20;
/// A buffer's placement alignment.
const ALIGN: u64 = 1 << 16;
/// What the heaps kept may hold past twice the copies alive.
const SLACK: u64 = 64 << 20;

/// The bytes of copies placed and alive, and of the heaps that hold them
/// (with the one placed in now).
#[derive(Default)]
struct Counts {
    live: AtomicU64,
    kept: AtomicU64,
}

static COUNTS: Counts = Counts {
    live: AtomicU64::new(0),
    kept: AtomicU64::new(0),
};

/// A heap's share of `Counts::kept`, given back when the last copy in it
/// and the heap's turn as the one placed in are over.
struct Book {
    counts: &'static Counts,
    heap_bytes: u64,
}

impl Drop for Book {
    fn drop(&mut self) {
        self.counts.kept.fetch_sub(self.heap_bytes, Relaxed);
    }
}

/// A copy's place: kept with the copy, it counts the copy's bytes as alive
/// and its heap as kept until the copy is let go.
pub(crate) struct Placed {
    book: Arc<Book>,
    bytes: u64,
}

impl Drop for Placed {
    fn drop(&mut self) {
        self.book.counts.live.fetch_sub(self.bytes, Relaxed);
    }
}

/// Where in a heap whose next free offset is `next` a buffer of `size`
/// bytes goes (the offset, and the next free one after it); `None` if it
/// does not fit.
fn fit(next: u64, size: u64, heap_bytes: u64) -> Option<(u64, u64)> {
    let at = next.checked_next_multiple_of(ALIGN)?;
    let end = at.checked_add(size.checked_next_multiple_of(ALIGN)?)?;
    (end <= heap_bytes).then_some((at, end))
}

/// Whether one more heap may be made for a copy of `size` bytes, with
/// `live` bytes of copies alive and `kept` bytes of heaps kept.
fn may_grow(live: u64, kept: u64, size: u64, heap_bytes: u64) -> bool {
    kept.saturating_add(heap_bytes)
        <= live
            .saturating_add(size)
            .saturating_mul(2)
            .saturating_add(SLACK)
}

/// The heap placed in now, and its next free offset.
struct Now<H> {
    heap: H,
    next: u64,
    book: Arc<Book>,
}

/// The heaps copies are placed in, of `H` (a host heap; a stand-in in the
/// tests).
struct Slabs<H> {
    counts: &'static Counts,
    now: Option<Now<H>>,
    heap_bytes: fn() -> u64,
}

/// Adapted from VODKA #1644 (larpcity/larp #6276, VictoryX-dev/Revive #110).
/// The old heap may call into the driver on final release, even if growth failed.
struct Placing<H> {
    placed: Option<(H, u64, Placed)>,
    gone: Option<H>,
}

impl<H: Clone> Slabs<H> {
    #[cfg(test)]
    fn place(&mut self, size: u64, make: impl FnOnce() -> Option<H>) -> Option<(H, u64, Placed)> {
        self.place_with_gone(size, make).placed
    }

    /// A heap and an offset in it, never placed before, for a buffer of
    /// `size` bytes, made by `make` if the last does not hold it; `None`
    /// for a copy to commit on its own.
    fn place_with_gone(&mut self, size: u64, make: impl FnOnce() -> Option<H>) -> Placing<H> {
        let mut out = Placing { placed: None, gone: None };
        if size == 0 || size > LARGEST {
            return out;
        }
        let bytes = size.next_multiple_of(ALIGN);
        let counts = self.counts;
        if let Some(n) = self.now.as_mut()
            && let Some((at, end)) = fit(n.next, bytes, n.book.heap_bytes)
        {
            n.next = end;
            counts.live.fetch_add(bytes, Relaxed);
            let placed = Placed {
                book: n.book.clone(),
                bytes,
            };
            out.placed = Some((n.heap.clone(), at, placed));
            return out;
        }
        // Release the book before checking the budget. The last placed
        // copy, if any, still keeps its share of the accounting alive.
        out.gone = self.now.take().map(|n| n.heap);
        let heap_bytes = (self.heap_bytes)();
        if !may_grow(counts.live.load(Relaxed), counts.kept.load(Relaxed), bytes, heap_bytes) {
            return out;
        }
        let Some((at, end)) = fit(0, bytes, heap_bytes) else { return out };
        let Some(heap) = make() else { return out };
        counts.kept.fetch_add(heap_bytes, Relaxed);
        let book = Arc::new(Book { counts, heap_bytes });
        counts.live.fetch_add(bytes, Relaxed);
        let placed = Placed {
            book: book.clone(),
            bytes,
        };
        self.now = Some(Now {
            heap: heap.clone(),
            next: end,
            book,
        });
        out.placed = Some((heap, at, placed));
        out
    }
}

// The two heap types have different budgets and mapping requirements.
// Do not let system memory occupancy prevent a VRAM allocation or vice
// versa. A slab never reuses a range, so a partial copy still starts zeroed.
static SHARED_COUNTS: Counts = Counts {
    live: AtomicU64::new(0),
    kept: AtomicU64::new(0),
};
static SLABS: Mutex<Slabs<ID3D12Heap>> = Mutex::new(Slabs { counts: &COUNTS, now: None, heap_bytes: card_slab_bytes });
static SHARED: Mutex<Slabs<ID3D12Heap>> = Mutex::new(Slabs { counts: &SHARED_COUNTS, now: None, heap_bytes: shared_slab_bytes });

fn card_slab_bytes_for(dedicated: u64) -> u64 {
    if crate::heaps::is_six_gb_card(dedicated) { SIX_GB_CARD_SLAB } else { HEAP }
}

fn card_slab_bytes() -> u64 {
    crate::host::host().map_or(HEAP, |host| card_slab_bytes_for(host.adapter_memory()))
}

fn shared_slab_bytes() -> u64 {
    HEAP
}

pub(crate) struct CardUse {
    pub(crate) alive: u64,
    pub(crate) heaps: u64,
}

pub(crate) fn card_use() -> CardUse {
    let reused = crate::heaps::usage(crate::heaps::Kind::CardCopies);
    CardUse {
        alive: COUNTS.live.load(Relaxed) + reused.heaps - reused.free,
        heaps: COUNTS.kept.load(Relaxed) + reused.heaps,
    }
}

/// Owned-copy slab placement defaults on (VGLALALA, vodka#1634).
fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    crate::perf_flags::env_bool(&ON, "LARP_COPY_SLAB", "owned-copy slab heaps")
}

fn reuse() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    crate::heaps::on_six_gb_card()
        && crate::perf_flags::env_bool(&ON, "LARP_COPY_REUSE", "freed ranges of small copies used again")
}

pub(crate) struct CopyBuffer {
    pub(crate) buffer: ID3D12Resource,
    pub(crate) slab: Option<Placed>,
    pub(crate) stale: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Range {
    NeverUsed,
    MayBeStale,
}

pub(crate) fn zeros() -> Option<&'static ID3D12Resource> {
    static ZEROS: std::sync::OnceLock<Option<ID3D12Resource>> = std::sync::OnceLock::new();
    ZEROS
        .get_or_init(|| {
            let buffer = crate::host::host()?.uav_buffer(crate::hostmem::Pool::Copies, LARGEST)?;
            crate::host::name(&buffer, || "zeros for copies in ranges used before".to_owned());
            Some(buffer)
        })
        .as_ref()
}

pub(crate) fn card_buffer(
    size: u64,
    range: Range,
    make_buffer: impl FnOnce(&ID3D12Heap, u64) -> Option<ID3D12Resource>,
) -> Option<CopyBuffer> {
    if size == 0 || size > LARGEST || !enabled() {
        return None;
    }
    if range == Range::MayBeStale && reuse() && zeros().is_some() {
        let device = &crate::host::host()?.device;
        let placed = crate::heaps::place(
            device,
            crate::heaps::Kind::CardCopies,
            crate::hostmem::Pool::Copies,
            size,
            make_buffer,
        )?;
        return Some(CopyBuffer { buffer: placed.buffer, slab: None, stale: placed.stale });
    }
    let (heap, offset, placed) = place_owned(&SLABS, size, true, || make(false))?;
    let buffer = make_buffer(&heap, offset).filter(|buffer| crate::poolheap::hold(buffer, &heap))?;
    Some(CopyBuffer { buffer, slab: Some(placed), stale: false })
}

fn place_owned<H: Clone>(
    slabs: &Mutex<Slabs<H>>,
    size: u64,
    enabled: bool,
    make: impl FnOnce() -> Option<H>,
) -> Option<(H, u64, Placed)> {
    if !enabled {
        return None;
    }
    let out = slabs.lock().unwrap_or_else(|e| e.into_inner()).place_with_gone(size, make);
    drop(out.gone);
    out.placed
}

/// Adapted from larpcity/larp#5400. Retain the heap on the resource
/// itself before publishing it, including when it is a staging buffer
/// whose lifetime can extend past the shadow's.
pub(crate) fn shadow_buffer(size: u64, shared: bool) -> Option<CopyBuffer> {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if size == 0 || size > LARGEST || !crate::perf_flags::env_bool(&ON, "LARP_SHADOW_SLABS", "pool small shadow buffers") {
        return None;
    }
    let host = crate::host::host()?;
    let place_buffer = |heap: &ID3D12Heap, offset| host.uav_buffer_from(heap, offset, size);
    let copy = if shared {
        let (heap, offset, placed) = place_owned(&SHARED, size, true, || make(true))?;
        let buffer = place_buffer(&heap, offset).filter(|buffer| crate::poolheap::hold(buffer, &heap))?;
        CopyBuffer { buffer, slab: Some(placed), stale: false }
    } else {
        card_buffer(size, Range::MayBeStale, place_buffer)?
    };
    crate::host::note_buffer(if shared { "shared" } else { "unordered access" }, &copy.buffer, size);
    Some(copy)
}

fn properties(shared: bool) -> D3D12_HEAP_PROPERTIES {
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_CPU_PAGE_PROPERTY_WRITE_BACK, D3D12_HEAP_TYPE_CUSTOM, D3D12_MEMORY_POOL_L0,
    };
    if shared {
        D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_CUSTOM,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
            MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
            ..Default::default()
        }
    } else {
        D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() }
    }
}

fn make(shared: bool) -> Option<ID3D12Heap> {
    let host = crate::host::host()?;
    let (counts, heap_bytes) =
        if shared { (&SHARED_COUNTS, shared_slab_bytes()) } else { (&COUNTS, card_slab_bytes()) };
    let desc = D3D12_HEAP_DESC {
        SizeInBytes: heap_bytes,
        Properties: properties(shared),
        Alignment: 0,
        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
    };
    let mut heap: Option<ID3D12Heap> = None;
    // SAFETY: plain creation.
    let made = unsafe { host.device.CreateHeap(&desc, &mut heap) };
    let Some(heap) = made.as_ref().ok().and(heap) else {
        static SAID: [std::sync::Once; 2] = [const { std::sync::Once::new() }; 2];
        SAID[usize::from(shared)].call_once(|| {
            tracing::warn!(error = ?made.err(), shared, "host copies: no heap to place them in: each is made on its own (said once)")
        });
        return None;
    };
    crate::hostmem::heap(crate::hostmem::Pool::Copies, &heap);
    crate::host::name(&heap, || if shared { "shared buffer copies".to_owned() } else { "GPU buffer copies".to_owned() });
    tracing::debug!(
        shared,
        live_mb = counts.live.load(Relaxed) >> 20,
        kept_mb = (counts.kept.load(Relaxed) + heap_bytes) >> 20,
        "host copies: a heap made for buffer copies"
    );
    Some(heap)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counts() -> &'static Counts {
        Box::leak(Box::default())
    }

    #[test]
    fn replaced_heap_releases_after_unlock_even_when_growth_fails() {
        use std::sync::Weak;

        struct Probe(Weak<Mutex<Slabs<Arc<Probe>>>>, Arc<AtomicU64>);
        impl Drop for Probe {
            fn drop(&mut self) {
                if let Some(slabs) = self.0.upgrade() {
                    assert!(slabs.try_lock().is_ok(), "heap released under the placement lock");
                    self.1.fetch_add(1, Relaxed);
                }
            }
        }

        for grow in [true, false] {
            let c = counts();
            let slabs = Arc::new(Mutex::new(Slabs { counts: c, now: None, heap_bytes: || HEAP }));
            let released = Arc::new(AtomicU64::new(0));
            let make = || Arc::new(Probe(Arc::downgrade(&slabs), released.clone()));
            drop(place_owned(&slabs, ALIGN, true, || Some(make())).unwrap());
            slabs.lock().unwrap().now.as_mut().unwrap().next = HEAP;
            let next = place_owned(&slabs, ALIGN, true, || grow.then(make));
            assert_eq!(released.load(Relaxed), 1);
            assert_eq!(next.is_some(), grow);
            assert_eq!(slabs.lock().unwrap().now.is_some(), grow);
            assert_eq!(c.kept.load(Relaxed), if grow { HEAP } else { 0 });
            assert_eq!(c.live.load(Relaxed), if grow { ALIGN } else { 0 });
        }
    }

    #[test]
    fn failed_growth_preserves_outstanding_placements_and_allows_retry() {
        let c = counts();
        let slabs = Mutex::new(Slabs { counts: c, now: None, heap_bytes: || HEAP });
        let old = place_owned(&slabs, ALIGN, true, || Some(1)).unwrap();
        slabs.lock().unwrap().now.as_mut().unwrap().next = HEAP;
        assert!(place_owned(&slabs, ALIGN, true, || None).is_none());
        assert_eq!((c.kept.load(Relaxed), c.live.load(Relaxed)), (HEAP, ALIGN));
        let new = place_owned(&slabs, ALIGN, true, || Some(2)).unwrap();
        assert_eq!((new.0, new.1), (2, 0));
        assert_eq!(c.kept.load(Relaxed), 2 * HEAP);
        drop(old);
        assert_eq!((c.kept.load(Relaxed), c.live.load(Relaxed)), (HEAP, ALIGN));
    }

    #[test]
    fn disabled_copy_slabs_fall_back_without_allocating_or_consuming_a_range() {
        let c = counts();
        let slabs = Mutex::new(Slabs { counts: c, now: None, heap_bytes: || HEAP });
        assert!(place_owned(&slabs, ALIGN, false, || unreachable!()).is_none());
        assert!(place_owned(&slabs, ALIGN, true, || None).is_none());
        let a = place_owned(&slabs, ALIGN, true, || Some(1u32)).unwrap();
        assert!(place_owned(&slabs, ALIGN, false, || unreachable!()).is_none());
        let b = place_owned(&slabs, ALIGN, true, || unreachable!()).unwrap();
        assert_eq!((a.0, a.1, b.0, b.1), (1, 0, 1, ALIGN));
        assert_eq!((c.live.load(Relaxed), c.kept.load(Relaxed)), (2 * ALIGN, HEAP));
    }

    #[test]
    fn shared_placements_match_the_committed_buffer_mapping_and_have_their_own_budget() {
        use windows::Win32::Graphics::Direct3D12::*;
        let shared = properties(true);
        assert_eq!(shared.Type, D3D12_HEAP_TYPE_CUSTOM);
        assert_eq!(shared.CPUPageProperty, D3D12_CPU_PAGE_PROPERTY_WRITE_BACK);
        assert_eq!(shared.MemoryPoolPreference, D3D12_MEMORY_POOL_L0);
        assert_eq!(properties(false).Type, D3D12_HEAP_TYPE_DEFAULT);
        assert!(!std::ptr::eq(&COUNTS, &SHARED_COUNTS));
        assert!(shadow_buffer(0, true).is_none());
        assert!(shadow_buffer(LARGEST + 1, false).is_none());
    }

    #[test]
    fn copies_are_placed_one_after_another_on_64_kib() {
        assert_eq!(fit(0, 1, HEAP), Some((0, ALIGN)));
        assert_eq!(fit(ALIGN, 3 * ALIGN, HEAP), Some((ALIGN, 4 * ALIGN)));
        assert_eq!(fit(ALIGN + 1, ALIGN, HEAP), Some((2 * ALIGN, 3 * ALIGN)));
    }

    #[test]
    fn a_copy_that_does_not_fit_asks_for_a_new_heap() {
        assert_eq!(fit(HEAP - ALIGN, ALIGN, HEAP), Some((HEAP - ALIGN, HEAP)));
        assert_eq!(fit(HEAP - ALIGN, ALIGN + 1, HEAP), None);
        assert_eq!(fit(HEAP, 1, HEAP), None);
        assert_eq!(fit(u64::MAX - 1, ALIGN, HEAP), None);
    }

    #[test]
    fn the_largest_copy_fits_a_fresh_heap_many_times() {
        const { assert!(LARGEST <= HEAP / 16) };
        assert_eq!(fit(0, LARGEST, HEAP), Some((0, LARGEST)));
    }

    #[test]
    fn six_gb_cards_get_smaller_heaps_that_hold_the_largest_copy() {
        assert_eq!(card_slab_bytes_for(6 << 30), SIX_GB_CARD_SLAB);
        assert_eq!(card_slab_bytes_for(8 << 30), HEAP);
        assert_eq!(card_slab_bytes_for(0), HEAP);
        assert_eq!(fit(0, LARGEST, SIX_GB_CARD_SLAB), Some((0, LARGEST)));
    }

    #[test]
    fn a_few_copies_kept_for_good_pin_less_with_smaller_heaps() {
        const PLACED: u32 = 2_000;
        const KEPT_EACH: u32 = 400;
        let kept_with = |heap_bytes: fn() -> u64| {
            let c = counts();
            let mut slabs = Slabs::<u32> { counts: c, now: None, heap_bytes };
            let _kept_for_good: Vec<_> = (0..PLACED)
                .filter_map(|n| slabs.place(ALIGN, || Some(n)).filter(|_| n % KEPT_EACH == 0))
                .collect();
            c.kept.load(Relaxed)
        };
        let (small, large) = (kept_with(|| SIX_GB_CARD_SLAB), kept_with(|| HEAP));
        assert!(2 * small < large, "small {small} large {large}");
    }

    #[test]
    fn a_replayed_session_keeps_heaps_for_the_copies_alive_only() {
        use crate::heaps::session_model::{
            COPIES_ALIVE_MB, COPY_HEAPS_LOGGED_MB, Heaps, MIB, Random, follows_the_log, mean,
        };
        const KEPT_FOR_THE_SESSION: u64 = COPIES_ALIVE_MB[0] * MIB / 4 * 3;
        const MADE_TOGETHER: usize = 8;
        const REPLACED_EACH_SAMPLE: usize = 50;
        const LARGE_EVERY: usize = 64;

        struct Made {
            never_reused: Option<Placed>,
            reused: crate::heaps::session_model::Piece,
            bytes: u64,
        }

        let counts = counts();
        let mut never_reused = Slabs::<u32> { counts, now: None, heap_bytes: || SIX_GB_CARD_SLAB };
        let mut reused = Heaps::new(SIX_GB_CARD_SLAB);
        let mut random = Random::new();
        let mut kept_for_the_session = Vec::new();
        let mut alive: Vec<Vec<Made>> = Vec::new();
        let mut alive_bytes = 0;
        let mut logged_way = Vec::new();
        let mut new_way = Vec::new();
        for target in COPIES_ALIVE_MB.map(|mb| mb * MIB) {
            let mut to_release = REPLACED_EACH_SAMPLE.min(alive.len());
            while to_release > 0 || alive_bytes > target {
                for made in alive.swap_remove(random.below(alive.len())) {
                    drop(made.never_reused);
                    reused.give_back(made.reused);
                    alive_bytes -= made.bytes;
                }
                to_release = to_release.saturating_sub(1);
            }
            while alive_bytes < target {
                let mut together = Vec::new();
                for _ in 0..MADE_TOGETHER {
                    let bytes = if random.below(LARGE_EVERY) == 0 { LARGEST } else { ALIGN };
                    let placed = never_reused.place(bytes, || Some(0)).map(|(_, _, placed)| placed);
                    together.push(Made { never_reused: placed, reused: reused.take(bytes), bytes });
                    alive_bytes += bytes;
                }
                if alive_bytes < KEPT_FOR_THE_SESSION {
                    kept_for_the_session.extend(together);
                } else {
                    alive.push(together);
                }
            }
            logged_way.push(counts.kept.load(Relaxed) / MIB);
            new_way.push(reused.usage().heaps / MIB);
        }
        for (name, heaps) in [
            ("copies alive", COPIES_ALIVE_MB.as_slice()),
            ("heaps logged", &COPY_HEAPS_LOGGED_MB),
            ("heaps with ranges never reused", &logged_way),
            ("heaps with ranges reused", &new_way),
        ] {
            let most = heaps.iter().max().unwrap();
            eprintln!("{name}: mean {} MB, most {most} MB, last {} MB", mean(heaps), heaps.last().unwrap());
        }
        assert!(follows_the_log(&logged_way, &COPY_HEAPS_LOGGED_MB));
        let beyond_alive = |heaps: &[u64]| mean(heaps) - mean(&COPIES_ALIVE_MB);
        assert!(5 * beyond_alive(&new_way) < beyond_alive(&logged_way));
    }

    #[test]
    fn copies_and_heaps_are_counted_until_let_go() {
        let c = counts();
        let mut slabs = Slabs::<u32> {
            counts: c,
            now: None,
            heap_bytes: || HEAP,
        };
        let a = slabs.place(1, || Some(1)).unwrap();
        let b = slabs.place(ALIGN + 1, || unreachable!()).unwrap();
        assert_eq!((a.0, a.1, b.0, b.1), (1, 0, 1, ALIGN));
        assert_eq!(
            (c.live.load(Relaxed), c.kept.load(Relaxed)),
            (3 * ALIGN, HEAP)
        );
        assert!(slabs.place(LARGEST + 1, || unreachable!()).is_none());
        drop((a, b));
        assert_eq!(c.live.load(Relaxed), 0);
        // The heap placed in now is still kept.
        assert_eq!(c.kept.load(Relaxed), HEAP);
        slabs.now = None;
        assert_eq!(c.kept.load(Relaxed), 0);
    }

    /// Places 200,000 copies of 64 KiB, the `n`th let go `life(n)` copies
    /// later (never for `None`), and checks after each that the heaps kept
    /// stay within twice the most copies alive so far, the slack and the
    /// heap being filled. Returns the copies placed, those left to commit,
    /// and the bytes of copies alive and of heaps kept at the end.
    fn churn(life: impl Fn(u32) -> Option<u32>) -> (u32, u32, u64, u64) {
        let c = counts();
        let mut slabs = Slabs::<u32> {
            counts: c,
            now: None,
            heap_bytes: || HEAP,
        };
        let mut alive: std::collections::BTreeMap<u32, Vec<Placed>> = Default::default();
        let mut forever = Vec::new();
        let (mut placed, mut committed, mut most) = (0, 0, 0);
        for n in 0..200_000u32 {
            alive.remove(&n);
            match slabs.place(ALIGN, || Some(n)) {
                Some((_, _, p)) => {
                    placed += 1;
                    match life(n) {
                        Some(l) => alive.entry(n + l.max(1)).or_default().push(p),
                        None => forever.push(p),
                    }
                }
                None => committed += 1,
            }
            let (live, kept) = (c.live.load(Relaxed), c.kept.load(Relaxed));
            most = most.max(live);
            assert!(
                kept <= 2 * most + SLACK + HEAP,
                "kept {kept} most alive {most} at {n}"
            );
        }
        (
            placed,
            committed,
            c.live.load(Relaxed),
            c.kept.load(Relaxed),
        )
    }

    /// Copies let go after a few hundred others, as a frame's are: all are
    /// placed.
    #[test]
    fn short_lived_copies_are_all_placed() {
        let (placed, committed, _, kept) = churn(|n| Some(200 + n % 300));
        assert_eq!((placed, committed), (200_000, 0));
        // The copies of about two heaps alive at the end.
        assert!(kept <= 3 * HEAP, "kept {kept}");
    }

    /// Lifetimes from one copy to about 100,000, spread: the heaps kept stay
    /// within the bound, and every copy is placed or committed.
    #[test]
    fn staggered_lifetimes_stay_within_the_bound() {
        let (placed, committed, _, _) = churn(|n| Some(n.wrapping_mul(2_654_435_761) % 100_000));
        assert_eq!(placed + committed, 200_000);
    }

    /// One copy in seven kept for good pins every heap: past the bound the
    /// rest are committed on their own, and the heaps kept stay within it.
    #[test]
    fn copies_kept_for_good_fall_back_to_their_own_buffers() {
        let (placed, committed, _, _) = churn(|n| (n % 7 != 0).then_some(300));
        assert!(
            placed > 0 && committed > 0,
            "placed {placed} committed {committed}"
        );
    }
}
