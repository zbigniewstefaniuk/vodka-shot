use super::{Cut, Heap, Pool, STEP, Usage};

pub(crate) const MIB: u64 = 1 << 20;

const SAMPLES: usize = 37;
pub(crate) const COPIES_ALIVE_MB: [u64; SAMPLES] = [
    414, 415, 416, 414, 424, 398, 420, 442, 461, 463, 463, 464, 472, 453, 450, 450, 456, 453, 452,
    452, 455, 461, 460, 438, 445, 444, 447, 447, 487, 409, 409, 426, 421, 423, 421, 422, 420,
];
pub(crate) const COPY_HEAPS_LOGGED_MB: [u64; SAMPLES] = [
    436, 444, 448, 452, 476, 496, 532, 588, 624, 628, 644, 676, 700, 680, 680, 688, 704, 716, 736,
    712, 680, 684, 680, 652, 664, 676, 684, 684, 760, 560, 572, 632, 644, 652, 640, 656, 660,
];
pub(crate) fn mean(samples: &[u64]) -> u64 {
    samples.iter().sum::<u64>() / samples.len() as u64
}

pub(crate) fn follows_the_log(modelled: &[u64], logged: &[u64]) -> bool {
    mean(modelled).abs_diff(mean(logged)) * 4 < mean(logged)
}

pub(crate) struct Random(u64);

impl Random {
    pub(crate) fn new() -> Self {
        Random(0x9e37_79b9_7f4a_7c15)
    }

    pub(crate) fn below(&mut self, end: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % end as u64) as usize
    }
}

pub(crate) struct Piece {
    number: usize,
    at: u64,
    len: u64,
    stale: bool,
}

pub(crate) struct Heaps {
    pool: Pool<()>,
    heap_bytes: u64,
}

impl Heaps {
    pub(crate) fn new(heap_bytes: u64) -> Self {
        Heaps {
            pool: Pool::new(),
            heap_bytes,
        }
    }

    pub(crate) fn take(&mut self, len: u64) -> Piece {
        let Cut {
            number, at, stale, ..
        } = self.pool.cut(len).unwrap_or_else(|| {
            self.pool.install(Heap::new((), self.heap_bytes, None));
            self.pool.cut(len).expect("a new heap has room")
        });
        Piece {
            number,
            at,
            len,
            stale,
        }
    }

    pub(crate) fn give_back(&mut self, piece: Piece) {
        let Piece {
            number, at, len, ..
        } = piece;
        self.pool.give_back(number, at, len, None, |others| {
            others.next().map(|_| number)
        });
    }

    pub(crate) fn usage(&self) -> Usage {
        self.pool.usage()
    }
}

#[test]
fn a_piece_is_stale_from_its_second_use_on() {
    let mut heaps = Heaps::new(4 * STEP);
    let first = heaps.take(2 * STEP);
    let second = heaps.take(STEP);
    assert!(!first.stale && !second.stale);
    heaps.give_back(second);
    let over_the_edge = heaps.take(2 * STEP);
    assert!(over_the_edge.stale);
    heaps.give_back(over_the_edge);
    heaps.give_back(first);
    let whole = heaps.take(4 * STEP);
    assert!(whole.stale);
    let in_another_heap = heaps.take(STEP);
    assert!(!in_another_heap.stale);
}
