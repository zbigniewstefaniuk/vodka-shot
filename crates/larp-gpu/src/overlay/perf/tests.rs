use std::time::{Duration, Instant};

use super::*;
use crate::hostmem::{Account, POOLS, Pool};

const MB: u64 = 1 << 20;

fn rows(account: &Account, used: u64) -> Vec<(String, u64)> {
    pools(account, used).into_iter().map(|p| (p.name, p.bytes / MB)).collect()
}

fn empty() -> Account {
    Account { pools: [[0; 2]; POOLS.len()], free: [0; 2], streamed_free: 0 }
}

#[test]
fn settings_samples_only_the_intervals_while_open() {
    let mut last = None;
    let start = Instant::now();
    let mut sample = |ms, count| settings_fps(&mut last, start + Duration::from_millis(ms), count);
    assert_eq!(sample(0, 200), None);
    assert_eq!(sample(500, 230), Some(60.0));
    assert_eq!(sample(8000, 560), None);
    assert_eq!(sample(8500, 580), Some(40.0));
}

#[test]
fn every_pool_from_64_mb_gets_its_own_row_and_the_rest_share_one() {
    let mut account = empty();
    account.free = [50 * MB, 0];
    account.pools[Pool::Streamed as usize] = [1900 * MB, 0];
    account.pools[Pool::Copies as usize] = [640 * MB, 0];
    account.pools[Pool::FedHeap as usize] = [70 * MB, 0];
    account.pools[Pool::RetiredAliasPool as usize] = [300 * MB, 0];
    account.pools[Pool::Diagnostics as usize] = [20 * MB, 0];
    account.pools[Pool::Upload as usize] = [10 * MB, 900 * MB];
    let total = 1900 + 640 + 70 + 300 + 20 + 10 + 50;
    assert_eq!(rows(&account, (total + 380) * MB), [
        ("Streamed textures".to_owned(), 1900),
        ("Title memory copies".to_owned(), 640),
        ("Named by no pool".to_owned(), 380),
        ("Old alias pool".to_owned(), 300),
        ("Fed graphics heap".to_owned(), 70),
        ("3 smaller pools".to_owned(), 80),
    ]);
    let all: u64 = pools(&account, (total + 380) * MB).iter().map(|p| p.bytes).sum();
    assert_eq!(all, (total + 380) * MB);
}

#[test]
fn dxgi_lagging_behind_the_accounts_adds_no_unnamed_row() {
    let mut account = empty();
    account.pools[Pool::Textures as usize] = [900 * MB, 0];
    account.pools[Pool::Geometry as usize] = [10 * MB, 0];
    assert_eq!(rows(&account, 0), [("Texture objects".to_owned(), 900), ("Geometry pieces".to_owned(), 10)]);
    assert!(pools(&empty(), 0).is_empty());
}

#[test]
fn each_pool_has_its_own_colour_and_a_name_that_fits_the_row() {
    let mut seen = Vec::new();
    for pool in POOLS {
        let (name, colour) = look(pool);
        assert!(!name.is_empty() && name.len() <= 20, "{name}");
        assert!(!seen.contains(&colour), "{name} repeats a colour");
        seen.push(colour);
    }
    for (_, colour) in [HEAPS_FREE, NAMED_BY_NONE] {
        assert!(!seen.contains(&colour));
        seen.push(colour);
    }
    assert!(!seen.contains(&SMALLER));
}

#[test]
fn sessions_survive_a_size_change_but_not_a_close() {
    assert!(same_session(1, 1));
    assert!(same_session(1, 2));
    assert!(same_session(4, 5));
    assert!(!same_session(2, 4));
    assert!(!same_session(1, 4));
    assert!(!same_session(5, 7));
}

#[test]
fn frame_lows_match_the_sorted_tail_across_cutoffs_and_ties() {
    let mut scratch = Vec::new();
    for n in [0usize, 99, 100, 101, 200, 999, 1000, 1001, 3600] {
        let mut times: Vec<_> = (0..n).map(|i| (i * 37 % 53 + 5) as f32).collect();
        let got = frame_lows(times.iter().copied(), &mut scratch);
        if n < LOWS_LEAST {
            assert_eq!(got, None);
            continue;
        }
        times.sort_by(|a, b| b.total_cmp(a));
        let mean = |k: usize| times[..k].iter().sum::<f32>() / k as f32;
        assert_eq!(got, Some(Lows {
            one_percent_ms: mean(n.div_ceil(ONE_PERCENT)),
            tenth_percent_ms: mean(n.div_ceil(TENTH_PERCENT)),
            longest_ms: times[0],
        }));
    }
}
