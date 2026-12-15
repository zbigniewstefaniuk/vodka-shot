use std::collections::BTreeMap;

const BLOCK: u32 = 4096;

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct FreeUnits {
    runs: BTreeMap<u32, u32>,
    longest: Vec<u32>,
}

impl FreeUnits {
    pub(super) fn whole(units: u32) -> Self {
        let mut free = Self { runs: BTreeMap::new(), longest: vec![0; units.div_ceil(BLOCK) as usize] };
        free.insert(0, units);
        free
    }

    pub(super) fn take(&mut self, units: u32) -> Option<u32> {
        let block = self.longest.iter().position(|&longest| longest >= units)? as u32;
        let (&first, &run) = self.runs.range(block * BLOCK..).find(|&(_, &run)| run >= units)?;
        self.remove(first);
        if run > units {
            self.insert(first + units, run - units);
        }
        Some(first)
    }

    pub(super) fn give(&mut self, mut first: u32, mut units: u32) {
        if let Some((&before, &run)) = self.runs.range(..first).next_back()
            && before + run == first
        {
            self.remove(before);
            first = before;
            units += run;
        }
        if let Some(run) = self.remove(first + units) {
            units += run;
        }
        self.insert(first, units);
    }

    fn insert(&mut self, first: u32, run: u32) {
        self.runs.insert(first, run);
        let longest = &mut self.longest[(first / BLOCK) as usize];
        *longest = run.max(*longest);
    }

    fn remove(&mut self, first: u32) -> Option<u32> {
        let run = self.runs.remove(&first)?;
        let block = first / BLOCK;
        if self.longest[block as usize] == run {
            self.longest[block as usize] = self.longest_in(block);
        }
        Some(run)
    }

    fn longest_in(&self, block: u32) -> u32 {
        self.runs.range(block * BLOCK..(block + 1) * BLOCK).map(|(_, &run)| run).max().unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::super::UNITS;
    use super::*;

    const STEPS: usize = 60_000;
    const BENCH_ROUNDS: usize = 5;

    #[derive(Debug, PartialEq, Eq)]
    struct Walked(BTreeMap<u32, u32>);

    impl Walked {
        fn whole(units: u32) -> Self {
            Self(BTreeMap::from([(0, units)]))
        }

        fn take(&mut self, units: u32) -> Option<u32> {
            let (&first, &run) = self.0.iter().find(|&(_, &run)| run >= units)?;
            self.0.remove(&first);
            if run > units {
                self.0.insert(first + units, run - units);
            }
            Some(first)
        }

        fn give(&mut self, mut first: u32, mut units: u32) {
            if let Some((&before, &run)) = self.0.range(..first).next_back()
                && before + run == first
            {
                self.0.remove(&before);
                first = before;
                units += run;
            }
            if let Some(run) = self.0.remove(&(first + units)) {
                units += run;
            }
            self.0.insert(first, units);
        }
    }

    trait Units {
        fn take(&mut self, units: u32) -> Option<u32>;
        fn give(&mut self, first: u32, units: u32);
    }

    impl Units for Walked {
        fn take(&mut self, units: u32) -> Option<u32> {
            Walked::take(self, units)
        }
        fn give(&mut self, first: u32, units: u32) {
            Walked::give(self, first, units);
        }
    }

    impl Units for FreeUnits {
        fn take(&mut self, units: u32) -> Option<u32> {
            FreeUnits::take(self, units)
        }
        fn give(&mut self, first: u32, units: u32) {
            FreeUnits::give(self, first, units);
        }
    }

    struct Random(u64);

    impl Random {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn piece(&mut self, mean: u32) -> u32 {
            let r = self.next();
            let spread = (r >> 8) as u32;
            if r.is_multiple_of(10) { mean + spread % (9 * mean) } else { 1 + spread % mean }
        }
    }

    fn stream(free: &mut impl Units, live: usize, steps: usize, seed: u64) -> Vec<Option<u32>> {
        let mean = UNITS / live as u32;
        let mut random = Random(seed);
        let mut held: Vec<(u32, u32)> = Vec::new();
        let mut taken = Vec::new();
        for _ in 0..steps {
            let release = held.len() >= live || (held.len() > live / 2 && random.next().is_multiple_of(2));
            if release {
                let (first, units) = held.swap_remove(random.next() as usize % held.len());
                free.give(first, units);
            } else {
                let units = random.piece(mean);
                let first = free.take(units);
                taken.push(first);
                held.extend(first.map(|first| (first, units)));
            }
        }
        for (first, units) in held {
            free.give(first, units);
        }
        taken
    }

    #[test]
    fn blocks_find_the_run_a_walk_finds() {
        for seed in 1..=6 {
            let (mut walked, mut blocks) = (Walked::whole(UNITS), FreeUnits::whole(UNITS));
            assert_eq!(stream(&mut walked, 3_000, STEPS, seed), stream(&mut blocks, 3_000, STEPS, seed));
            assert_eq!(blocks, FreeUnits::whole(UNITS));
            assert_eq!(walked, Walked::whole(UNITS));
        }
    }

    #[test]
    fn the_longest_run_of_a_block_follows_takes_and_gives() {
        let mut free = FreeUnits::whole(3 * BLOCK);
        assert_eq!(free.longest, [3 * BLOCK, 0, 0]);
        assert_eq!(free.take(BLOCK + 5), Some(0));
        assert_eq!(free.longest, [0, 2 * BLOCK - 5, 0]);
        free.give(10, 20);
        assert_eq!(free.longest, [20, 2 * BLOCK - 5, 0]);
        assert_eq!(free.take(21), Some(BLOCK + 5));
        assert_eq!(free.take(20), Some(10));
        assert_eq!(free.take(2 * BLOCK), None);
        assert_eq!(free.longest, [0, 2 * BLOCK - 26, 0]);
    }

    #[test]
    #[ignore = "a timing, said and not asserted"]
    fn benchmark_streaming_pieces() {
        for live in [2_000, 8_000, 20_000] {
            let mut best = [f64::MAX; 2];
            let mut refused = 0;
            for seed in 1..=BENCH_ROUNDS as u64 {
                let (mut walked, mut blocks) = (Walked::whole(UNITS), FreeUnits::whole(UNITS));
                let started = std::time::Instant::now();
                let by_walk = stream(&mut walked, live, STEPS, seed);
                best[0] = best[0].min(started.elapsed().as_secs_f64());
                let started = std::time::Instant::now();
                let by_blocks = stream(&mut blocks, live, STEPS, seed);
                best[1] = best[1].min(started.elapsed().as_secs_f64());
                assert_eq!(by_walk, by_blocks);
                refused = by_walk.iter().filter(|first| first.is_none()).count();
            }
            let [walk, blocks] = best.map(|seconds| seconds * 1e9 / STEPS as f64);
            println!("{live} pieces at most: {walk:.0} ns a step by the walk, {blocks:.0} ns by blocks ({refused} refused)");
        }
    }
}
