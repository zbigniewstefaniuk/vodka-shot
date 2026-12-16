use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::Debug::{CONTEXT_CONTROL_AMD64, GetThreadContext};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, MODULEENTRY32W, Module32FirstW, Module32NextW, TH32CS_SNAPMODULE,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, OpenThread, ResumeThread, SuspendThread, THREAD_GET_CONTEXT,
    THREAD_QUERY_INFORMATION, THREAD_SUSPEND_RESUME,
};

use crate::crash::locate;
use crate::stacks::{Aligned, name_of, other_threads, start_of};

const SWITCH: &str = "LARP_CPU_SAMPLES";
const SWEEP_EVERY: Duration = Duration::from_millis(10);
const THREADS_EVERY: Duration = Duration::from_secs(2);
const SAVE_EVERY: Duration = Duration::from_secs(60);
const SUSPEND_FAILED: u32 = u32::MAX;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn QueryThreadCycleTime(thread: HANDLE, cycles: *mut u64) -> i32;
}

struct Watched {
    handle: HANDLE,
    cycles: u64,
    kind: usize,
}

impl Drop for Watched {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.handle) };
    }
}

#[derive(Default)]
struct Samples {
    kinds: Vec<String>,
    cycles_at: HashMap<(usize, u64), u64>,
}

impl Samples {
    fn kind(&mut self, name: String) -> usize {
        self.kinds
            .iter()
            .position(|known| *known == name)
            .unwrap_or_else(|| {
                self.kinds.push(name);
                self.kinds.len() - 1
            })
    }

    fn add(&mut self, kind: usize, code: u64, cycles: u64) {
        *self.cycles_at.entry((kind, code)).or_default() += cycles;
    }

    fn text(&self, modules: &[Module]) -> String {
        let mut text = String::new();
        for module in modules {
            let _ = writeln!(
                text,
                "module {:#x} {:#x} {}",
                module.base, module.size, module.name
            );
        }
        for (&(kind, code), cycles) in &self.cycles_at {
            let _ = writeln!(text, "code {code:#x} {cycles} {}", self.kinds[kind]);
        }
        text
    }
}

struct Module {
    base: usize,
    size: u32,
    name: String,
}

fn kind_name(name: &str, start: impl FnOnce() -> String) -> String {
    if name.is_empty() {
        return start();
    }
    name.trim_end_matches(|c: char| c.is_ascii_digit())
        .to_owned()
}

fn cycles_of(thread: HANDLE) -> u64 {
    let mut cycles = 0;
    unsafe { QueryThreadCycleTime(thread, &mut cycles) };
    cycles
}

fn running_code(thread: HANDLE) -> Option<u64> {
    let mut context = Aligned(unsafe { std::mem::zeroed() });
    context.0.ContextFlags = CONTEXT_CONTROL_AMD64;
    unsafe {
        if SuspendThread(thread) == SUSPEND_FAILED {
            return None;
        }
        let read = GetThreadContext(thread, &mut context.0);
        ResumeThread(thread);
        (read != 0).then_some(context.0.Rip)
    }
}

fn watch(id: u32, samples: &mut Samples) -> Option<Watched> {
    let rights = THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_QUERY_INFORMATION;
    let handle = unsafe { OpenThread(rights, 0, id) };
    if handle.is_null() {
        return None;
    }
    let name = kind_name(&name_of(handle), || locate(start_of(handle)));
    Some(Watched {
        handle,
        cycles: cycles_of(handle),
        kind: samples.kind(name),
    })
}

fn follow_threads(watched: &mut HashMap<u32, Watched>, samples: &mut Samples) {
    let alive: HashSet<u32> = other_threads().into_iter().collect();
    watched.retain(|id, _| alive.contains(id));
    for id in alive {
        if !watched.contains_key(&id)
            && let Some(thread) = watch(id, samples)
        {
            watched.insert(id, thread);
        }
    }
}

fn sweep(watched: &mut HashMap<u32, Watched>, samples: &mut Samples) {
    for thread in watched.values_mut() {
        let cycles = cycles_of(thread.handle);
        if cycles == thread.cycles {
            continue;
        }
        if let Some(code) = running_code(thread.handle) {
            samples.add(thread.kind, code, cycles - thread.cycles);
        }
        thread.cycles = cycles;
    }
}

fn modules() -> Vec<Module> {
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPMODULE, GetCurrentProcessId()) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Vec::new();
    }
    let mut entry: MODULEENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = size_of::<MODULEENTRY32W>() as u32;
    let mut modules = Vec::new();
    let mut more = unsafe { Module32FirstW(snapshot, &mut entry) } != 0;
    while more {
        let length = entry
            .szModule
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(entry.szModule.len());
        modules.push(Module {
            base: entry.modBaseAddr as usize,
            size: entry.modBaseSize,
            name: String::from_utf16_lossy(&entry.szModule[..length]),
        });
        more = unsafe { Module32NextW(snapshot, &mut entry) } != 0;
    }
    unsafe { CloseHandle(snapshot) };
    modules
}

fn record(out: &Path) -> std::io::Result<()> {
    let mut samples = Samples::default();
    let mut watched = HashMap::new();
    loop {
        let saved = Instant::now();
        while saved.elapsed() < SAVE_EVERY {
            follow_threads(&mut watched, &mut samples);
            let followed = Instant::now();
            while followed.elapsed() < THREADS_EVERY {
                std::thread::sleep(SWEEP_EVERY);
                sweep(&mut watched, &mut samples);
            }
        }
        std::fs::write(out, samples.text(&modules()))?;
    }
}

pub fn record_running_code() {
    let Some(out) = std::env::var_os(SWITCH)
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
    else {
        return;
    };
    tracing::info!(
        ?out,
        "processor samples ({SWITCH}): the code each thread runs, saved once a minute"
    );
    std::thread::spawn(move || {
        if let Err(error) = record(&out) {
            tracing::warn!(?out, %error, "processor samples: not saved, recording ends");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

    #[test]
    fn numbered_threads_are_one_kind_and_unnamed_ones_go_by_their_start() {
        let start = || "title+0x10".to_owned();
        assert_eq!(kind_name("larp-list-2", start), "larp-list-");
        assert_eq!(kind_name("", start), "title+0x10");
    }

    #[test]
    fn a_busy_thread_is_seen_in_a_loaded_module() {
        let stop = Arc::new(AtomicBool::new(false));
        let busy = std::thread::Builder::new()
            .name("sampled-busy-1".into())
            .spawn({
                let stop = stop.clone();
                move || {
                    while !stop.load(Relaxed) {
                        std::hint::spin_loop();
                    }
                }
            })
            .unwrap();
        let mut samples = Samples::default();
        let mut watched = HashMap::new();
        follow_threads(&mut watched, &mut samples);
        for _ in 0..20 {
            std::thread::sleep(SWEEP_EVERY);
            sweep(&mut watched, &mut samples);
        }
        stop.store(true, Relaxed);
        busy.join().unwrap();
        let kind = samples
            .kinds
            .iter()
            .position(|name| name == "sampled-busy-")
            .unwrap();
        let modules = modules();
        let seen = samples.cycles_at.keys().filter(|(of, _)| *of == kind);
        let in_a_module = seen.filter(|(_, code)| {
            modules.iter().any(|module| {
                (module.base..module.base + module.size as usize).contains(&(*code as usize))
            })
        });
        assert!(in_a_module.count() > 0);
        assert!(
            samples
                .text(&modules)
                .lines()
                .any(|line| line.ends_with("sampled-busy-"))
        );
    }
}
