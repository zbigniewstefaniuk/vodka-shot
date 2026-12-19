use std::time::{Duration, Instant};

use larp_overlay::perf::{Cpu, Thread};

const EVERY: Duration = Duration::from_secs(1);
const BUSIEST_THREADS: usize = 3;
const TICKS_PER_SECOND: f64 = 1e7;
const PERCENT: f64 = 100.0;
const PROCESS_RECORD: usize = 0x100;
const THREAD_RECORD: usize = 0x50;
const PROCESSOR_RECORD: usize = 48;
const MOST_PROCESSORS: usize = 64;
const SNAPSHOT_START: usize = 512 * 1024;
const SNAPSHOT_MOST: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct CoreTimes {
    pub idle: u64,
    pub total: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ThreadTime {
    pub id: u32,
    pub ticks: u64,
}

#[derive(Default)]
pub(super) struct CpuSampler {
    at: Option<Instant>,
    process: u64,
    cores: Vec<CoreTimes>,
    fresh_cores: Vec<CoreTimes>,
    threads: Vec<ThreadTime>,
    fresh_threads: Vec<ThreadTime>,
    snapshot: Vec<u8>,
    processors: Vec<u8>,
    names: Vec<(u32, String)>,
    last: Option<Cpu>,
}

impl CpuSampler {
    pub fn sample(&mut self, now: Instant) -> Option<Cpu> {
        if self.at.is_some_and(|at| now.duration_since(at) < EVERY) {
            return self.last.clone();
        }
        let process = os::process_ticks()?;
        os::processor_times(&mut self.processors, &mut self.fresh_cores);
        os::thread_times(&mut self.snapshot, &mut self.fresh_threads);
        if let Some(at) = self.at {
            let wall = now.duration_since(at).as_secs_f64() * TICKS_PER_SECOND;
            let (cores, busy, total) = core_loads(&self.cores, &self.fresh_cores);
            if total > 0 {
                let share = |part: u64| (part as f64 * PERCENT / total as f64).clamp(0.0, PERCENT) as f32;
                let busiest = busiest(&self.threads, &self.fresh_threads, wall);
                let threads = busiest.into_iter().map(|(id, percent)| Thread { name: self.name(id), percent }).collect();
                self.names.retain(|(id, _)| self.fresh_threads.iter().any(|t| t.id == *id));
                self.last = Some(Cpu {
                    own: share(process.saturating_sub(self.process)),
                    pc: share(busy),
                    cores,
                    threads,
                });
            }
        }
        self.at = Some(now);
        self.process = process;
        std::mem::swap(&mut self.cores, &mut self.fresh_cores);
        std::mem::swap(&mut self.threads, &mut self.fresh_threads);
        self.last.clone()
    }

    fn name(&mut self, id: u32) -> String {
        if let Some((_, name)) = self.names.iter().find(|(known, _)| *known == id) {
            return name.clone();
        }
        let given = crate::stall::name_of(id);
        let name = if given.trim().is_empty() { format!("thread {id}") } else { given };
        self.names.push((id, name.clone()));
        name
    }
}

pub(super) fn core_loads(before: &[CoreTimes], after: &[CoreTimes]) -> (Vec<f32>, u64, u64) {
    let mut busy_all = 0u64;
    let mut total_all = 0u64;
    let loads = before.iter().zip(after).map(|(b, a)| {
        let total = a.total.saturating_sub(b.total);
        let busy = total.saturating_sub(a.idle.saturating_sub(b.idle));
        busy_all = busy_all.saturating_add(busy);
        total_all = total_all.saturating_add(total);
        if total == 0 { 0.0 } else { (busy as f64 * PERCENT / total as f64).clamp(0.0, PERCENT) as f32 }
    }).collect();
    (loads, busy_all, total_all)
}

pub(super) fn busiest(before: &[ThreadTime], after: &[ThreadTime], wall: f64) -> Vec<(u32, f32)> {
    if wall.is_nan() || wall <= 0.0 {
        return Vec::new();
    }
    let mut ran: Vec<(u32, u64)> = after.iter()
        .filter_map(|t| before.iter().find(|b| b.id == t.id).map(|b| (t.id, t.ticks.saturating_sub(b.ticks))))
        .collect();
    let most = BUSIEST_THREADS.min(ran.len());
    if most == 0 {
        return Vec::new();
    }
    let longest_first = |a: &(u32, u64), b: &(u32, u64)| b.1.cmp(&a.1).then(a.0.cmp(&b.0));
    ran.select_nth_unstable_by(most - 1, longest_first);
    ran.truncate(most);
    ran.sort_unstable_by(longest_first);
    ran.into_iter().map(|(id, ticks)| (id, (ticks as f64 * PERCENT / wall).clamp(0.0, PERCENT) as f32)).collect()
}

fn read_u64(buf: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(buf[at..at + 8].try_into().unwrap_or_default())
}

fn read_ticks(buf: &[u8], at: usize) -> u64 {
    i64::from_le_bytes(buf[at..at + 8].try_into().unwrap_or_default()).max(0) as u64
}

pub(super) fn parse_processors(buf: &[u8], out: &mut Vec<CoreTimes>) {
    out.clear();
    out.extend(buf.chunks_exact(PROCESSOR_RECORD).take(MOST_PROCESSORS).map(|record| {
        let idle = read_ticks(record, 0);
        let kernel = read_ticks(record, 8);
        let user = read_ticks(record, 16);
        CoreTimes { idle, total: kernel.saturating_add(user) }
    }));
}

pub(super) fn parse_threads(mut buf: &[u8], me: u32, out: &mut Vec<ThreadTime>) {
    out.clear();
    while buf.len() >= PROCESS_RECORD {
        let next = u32::from_le_bytes(buf[..4].try_into().unwrap_or_default()) as usize;
        let end = if next == 0 { buf.len() } else { next };
        if !(PROCESS_RECORD..=buf.len()).contains(&end) {
            return;
        }
        if read_u64(buf, 0x50) == u64::from(me) {
            let count = u32::from_le_bytes(buf[4..8].try_into().unwrap_or_default()) as usize;
            for thread in buf[PROCESS_RECORD..end].chunks_exact(THREAD_RECORD).take(count) {
                let id = read_u64(thread, 0x30) as u32;
                if id != 0 {
                    out.push(ThreadTime { id, ticks: read_ticks(thread, 0).saturating_add(read_ticks(thread, 8)) });
                }
            }
            return;
        }
        buf = &buf[end..];
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
mod os {
    use std::ffi::c_void;

    use super::{CoreTimes, MOST_PROCESSORS, PROCESSOR_RECORD, SNAPSHOT_MOST, SNAPSHOT_START, ThreadTime};

    #[link(name = "ntdll", kind = "raw-dylib")]
    unsafe extern "system" {
        fn NtQuerySystemInformation(class: u32, info: *mut c_void, len: u32, ret_len: *mut u32) -> i32;
    }

    const SYSTEM_PROCESS_INFORMATION: u32 = 5;
    const SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION: u32 = 8;
    const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;
    const ATTEMPTS: usize = 4;

    fn query(class: u32, buf: &mut Vec<u8>, start: usize) -> Option<usize> {
        if buf.len() < start {
            buf.resize(start, 0);
        }
        for _ in 0..ATTEMPTS {
            let mut written = 0u32;
            // SAFETY: the buffer is writable for the length given.
            let status = unsafe {
                NtQuerySystemInformation(class, buf.as_mut_ptr().cast(), buf.len() as u32, &mut written)
            };
            if status >= 0 {
                return Some((written as usize).min(buf.len()));
            }
            if status != STATUS_INFO_LENGTH_MISMATCH || buf.len() >= SNAPSHOT_MOST {
                return None;
            }
            let grown = (written as usize).max(buf.len() * 2).min(SNAPSHOT_MOST);
            buf.resize(grown, 0);
        }
        None
    }

    pub fn processor_times(buf: &mut Vec<u8>, out: &mut Vec<CoreTimes>) {
        match query(SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION, buf, PROCESSOR_RECORD * MOST_PROCESSORS) {
            Some(len) => super::parse_processors(&buf[..len], out),
            None => out.clear(),
        }
    }

    pub fn thread_times(buf: &mut Vec<u8>, out: &mut Vec<ThreadTime>) {
        use windows_sys::Win32::System::Threading::GetCurrentProcessId;
        // SAFETY: a plain query of this process's id.
        let me = unsafe { GetCurrentProcessId() };
        match query(SYSTEM_PROCESS_INFORMATION, buf, SNAPSHOT_START) {
            Some(len) => super::parse_threads(&buf[..len], me, out),
            None => out.clear(),
        }
    }

    pub fn process_ticks() -> Option<u64> {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
        let ticks = |f: FILETIME| (u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime);
        let mut created = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let mut exited = created;
        let mut kernel = created;
        let mut user = created;
        // SAFETY: a plain query filling the FILETIMEs given.
        let ok = unsafe { GetProcessTimes(GetCurrentProcess(), &mut created, &mut exited, &mut kernel, &mut user) } != 0;
        ok.then(|| ticks(kernel) + ticks(user))
    }
}

#[cfg(not(all(windows, target_arch = "x86_64")))]
mod os {
    use super::{CoreTimes, ThreadTime};

    pub fn processor_times(_: &mut Vec<u8>, out: &mut Vec<CoreTimes>) {
        out.clear();
    }

    pub fn thread_times(_: &mut Vec<u8>, out: &mut Vec<ThreadTime>) {
        out.clear();
    }

    pub fn process_ticks() -> Option<u64> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thread_sample_matches_the_process_id_and_stays_within_its_record() {
        let mut buf = [0u8; 0x350];
        buf[..4].copy_from_slice(&0x100u32.to_le_bytes());
        buf[0x68..0x70].copy_from_slice(&42u64.to_le_bytes());
        let process = &mut buf[0x100..];
        process[..4].copy_from_slice(&0x150u32.to_le_bytes());
        process[4..8].copy_from_slice(&2u32.to_le_bytes());
        process[0x50..0x58].copy_from_slice(&42u64.to_le_bytes());
        process[0x100..0x108].copy_from_slice(&7i64.to_le_bytes());
        process[0x108..0x110].copy_from_slice(&11i64.to_le_bytes());
        process[0x130..0x138].copy_from_slice(&17u64.to_le_bytes());
        process[0x180..0x188].copy_from_slice(&99u64.to_le_bytes());
        let mut out = vec![ThreadTime { id: 5, ticks: 5 }];
        parse_threads(&buf, 42, &mut out);
        assert_eq!(out, [ThreadTime { id: 17, ticks: 18 }]);
        parse_threads(&buf, 43, &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn processor_records_give_idle_and_kernel_plus_user_time() {
        let mut buf = vec![0u8; PROCESSOR_RECORD * 2 + 7];
        for (core, (idle, kernel, user)) in [(30i64, 50i64, 20i64), (-1, 10, 5)].into_iter().enumerate() {
            let record = &mut buf[core * PROCESSOR_RECORD..];
            record[..8].copy_from_slice(&idle.to_le_bytes());
            record[8..16].copy_from_slice(&kernel.to_le_bytes());
            record[16..24].copy_from_slice(&user.to_le_bytes());
        }
        let mut out = Vec::new();
        parse_processors(&buf, &mut out);
        assert_eq!(out, [CoreTimes { idle: 30, total: 70 }, CoreTimes { idle: 0, total: 15 }]);
    }

    #[test]
    fn core_loads_sum_to_the_whole_pc() {
        let before = [CoreTimes { idle: 100, total: 200 }, CoreTimes { idle: 100, total: 200 }];
        let after = [CoreTimes { idle: 110, total: 300 }, CoreTimes { idle: 190, total: 300 }];
        let (loads, busy, total) = core_loads(&before, &after);
        assert_eq!(loads, [90.0, 10.0]);
        assert_eq!((busy, total), (100, 200));
        let (loads, _, total) = core_loads(&before, &before);
        assert_eq!((loads, total), (vec![0.0, 0.0], 0));
    }

    #[test]
    fn busiest_threads_are_the_three_that_ran_longest_in_both_samples() {
        let before = [(1, 0), (2, 0), (3, 0), (4, 0), (9, 0)].map(|(id, ticks)| ThreadTime { id, ticks });
        let after = [(1, 9_700_000), (2, 3_000_000), (3, 8_800_000), (4, 6_100_000), (5, 9_999_999)]
            .map(|(id, ticks)| ThreadTime { id, ticks });
        assert_eq!(busiest(&before, &after, TICKS_PER_SECOND), [(1, 97.0), (3, 88.0), (4, 61.0)]);
        assert_eq!(busiest(&before[..1], &after, TICKS_PER_SECOND), [(1, 97.0)]);
        assert!(busiest(&before, &after, 0.0).is_empty());
        let over = [ThreadTime { id: 1, ticks: 30_000_000 }];
        assert_eq!(busiest(&before, &over, TICKS_PER_SECOND), [(1, 100.0)]);
    }
}
