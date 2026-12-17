use windows_sys::Win32::System::Threading::{
    GetCurrentThread, GetThreadPriority, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL,
};

struct Restored {
    priority: i32,
}

impl Drop for Restored {
    fn drop(&mut self) {
        set(self.priority);
    }
}

fn current() -> i32 {
    // SAFETY: a query on the calling thread's pseudo-handle.
    unsafe { GetThreadPriority(GetCurrentThread()) }
}

fn set(priority: i32) -> bool {
    // SAFETY: the pseudo-handle names the calling thread.
    unsafe { SetThreadPriority(GetCurrentThread(), priority) != 0 }
}

pub(crate) fn while_others_wait<T>(work: impl FnOnce() -> T) -> T {
    let priority = current();
    let _restored = (priority < THREAD_PRIORITY_TIME_CRITICAL && set(THREAD_PRIORITY_TIME_CRITICAL))
        .then_some(Restored { priority });
    work()
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Threading::THREAD_PRIORITY_BELOW_NORMAL;

    fn on_a_streaming_thread(check: impl FnOnce() + Send + 'static) {
        std::thread::spawn(|| {
            assert!(set(THREAD_PRIORITY_BELOW_NORMAL));
            check();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn work_others_wait_for_is_urgent_and_the_thread_is_not_after_it() {
        on_a_streaming_thread(|| {
            let during = while_others_wait(|| (current(), while_others_wait(current), current()));
            assert_eq!(during, (THREAD_PRIORITY_TIME_CRITICAL, THREAD_PRIORITY_TIME_CRITICAL, THREAD_PRIORITY_TIME_CRITICAL));
            assert_eq!(current(), THREAD_PRIORITY_BELOW_NORMAL);
        });
    }

    #[test]
    fn a_panic_in_the_work_gives_the_priority_back() {
        on_a_streaming_thread(|| {
            let failed = std::panic::catch_unwind(|| while_others_wait(|| panic!("the work failed")));
            assert!(failed.is_err());
            assert_eq!(current(), THREAD_PRIORITY_BELOW_NORMAL);
        });
    }
}
