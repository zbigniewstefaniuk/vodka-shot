use super::{Cut, FIXED_TILE_HEAP, GEOMETRY_HEAP, Heap, Pool, SIX_GB_CARD_HEAP, STEP, Usage};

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
const GEOMETRY_MB: [u64; SAMPLES] = [
    668, 708, 732, 712, 784, 640, 536, 640, 780, 792, 820, 824, 964, 800, 828, 828, 884, 868, 884,
    884, 856, 852, 852, 780, 776, 776, 772, 768, 680, 636, 640, 708, 756, 752, 744, 808, 808,
];
const RAY_TRACING_MB: [u64; SAMPLES] = [
    282, 316, 302, 307, 331, 257, 226, 288, 331, 315, 328, 358, 437, 311, 373, 381, 415, 412, 454,
    418, 424, 433, 426, 312, 318, 311, 307, 273, 393, 298, 324, 437, 406, 388, 374, 368, 360,
];
const BUFFER_HEAPS_FREE_LOGGED_MB: [u64; SAMPLES] = [
    130, 75, 104, 100, 99, 301, 366, 169, 62, 83, 67, 57, 80, 306, 193, 182, 111, 136, 126, 164,
    154, 152, 158, 299, 281, 289, 312, 331, 285, 372, 324, 216, 197, 222, 242, 200, 210,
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
    made: u32,
}

impl Heaps {
    pub(crate) fn new(heap_bytes: u64) -> Self {
        Heaps {
            pool: Pool::new(),
            heap_bytes,
            made: 0,
        }
    }

    pub(crate) fn take(&mut self, len: u64) -> Piece {
        let Cut {
            number, at, stale, ..
        } = self.pool.cut(len).unwrap_or_else(|| {
            self.pool.install(Heap::new((), self.heap_bytes, None));
            self.made += 1;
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

struct Holders {
    alive: Vec<Vec<Piece>>,
    pieces_each: usize,
    piece_bytes: u64,
    replaced_each_step: usize,
}

impl Holders {
    fn follow(&mut self, heaps: &mut Heaps, random: &mut Random, target_bytes: u64) {
        let wanted = (target_bytes / (self.piece_bytes * self.pieces_each as u64)) as usize;
        let kept = wanted.min(self.alive.len().saturating_sub(self.replaced_each_step));
        while self.alive.len() > kept {
            for piece in self.alive.swap_remove(random.below(self.alive.len())) {
                heaps.give_back(piece);
            }
        }
        while self.alive.len() < wanted {
            self.alive.push(
                (0..self.pieces_each)
                    .map(|_| heaps.take(self.piece_bytes))
                    .collect(),
            );
        }
    }
}

struct FrameBuffers {
    alive: std::collections::VecDeque<Piece>,
}

impl FrameBuffers {
    const ALIVE: usize = 16;
    const SIZES: [u64; 8] = [
        STEP,
        STEP,
        STEP,
        4 * STEP,
        4 * STEP,
        8 * STEP,
        2 * MIB,
        8 * MIB,
    ];

    fn turn(&mut self, heaps: &mut Heaps, random: &mut Random) {
        if self.alive.len() == Self::ALIVE
            && let Some(oldest) = self.alive.pop_front()
        {
            heaps.give_back(oldest);
        }
        self.alive
            .push_back(heaps.take(Self::SIZES[random.below(Self::SIZES.len())]));
    }
}

struct Replay {
    free_mb: Vec<u64>,
    heaps_made: u32,
}

fn replay(geometry_apart: bool) -> Replay {
    const FRAME_BUFFERS_EACH_STEP: usize = 8;
    const STEPS: u64 = 10;

    let mut random = Random::new();
    let mut buffers = Heaps::new(SIX_GB_CARD_HEAP);
    let mut tiles = Heaps::new(FIXED_TILE_HEAP);
    let mut chunks = Heaps::new(GEOMETRY_HEAP);
    let mut geometry = Holders {
        alive: Vec::new(),
        pieces_each: 1,
        piece_bytes: GEOMETRY_HEAP,
        replaced_each_step: 2,
    };
    let mut structures = Holders {
        alive: Vec::new(),
        pieces_each: 32,
        piece_bytes: STEP,
        replaced_each_step: 1,
    };
    let mut frame = FrameBuffers {
        alive: Default::default(),
    };
    let mut free_mb = Vec::new();
    let mut geometry_from = 0;
    let mut structures_from = 0;
    for (geometry_to, structures_to) in GEOMETRY_MB.into_iter().zip(RAY_TRACING_MB) {
        for step in 1..=STEPS {
            let between = |from: u64, to: u64| (from * (STEPS - step) + to * step) / STEPS * MIB;
            let geometry_heaps = if geometry_apart {
                &mut chunks
            } else {
                &mut buffers
            };
            geometry.follow(
                geometry_heaps,
                &mut random,
                between(geometry_from, geometry_to),
            );
            structures.follow(
                &mut tiles,
                &mut random,
                between(structures_from, structures_to),
            );
            for _ in 0..FRAME_BUFFERS_EACH_STEP {
                frame.turn(&mut buffers, &mut random);
            }
        }
        geometry_from = geometry_to;
        structures_from = structures_to;
        free_mb.push((buffers.usage().free + tiles.usage().free + chunks.usage().free) / MIB);
    }
    Replay {
        free_mb,
        heaps_made: buffers.made + tiles.made + chunks.made,
    }
}

#[test]
fn a_replayed_drive_leaves_less_free_space_with_geometry_in_heaps_of_its_own() {
    let together = replay(false);
    let apart = replay(true);
    let print = |name: &str, free_mb: &[u64]| {
        eprintln!(
            "free space of the buffer heaps, {name}: mean {} MB, most {} MB, last {} MB",
            mean(free_mb),
            free_mb.iter().max().unwrap(),
            free_mb.last().unwrap()
        );
    };
    print("logged", &BUFFER_HEAPS_FREE_LOGGED_MB);
    print("geometry together", &together.free_mb);
    print("geometry apart", &apart.free_mb);
    eprintln!(
        "heaps made: together {}, apart {}",
        together.heaps_made, apart.heaps_made
    );
    assert!(follows_the_log(
        &together.free_mb,
        &BUFFER_HEAPS_FREE_LOGGED_MB
    ));
    assert!(2 * mean(&apart.free_mb) < mean(&together.free_mb));
    assert!(2 * apart.free_mb.iter().max().unwrap() < *together.free_mb.iter().max().unwrap());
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
