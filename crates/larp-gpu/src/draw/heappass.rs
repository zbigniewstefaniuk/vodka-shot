use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};

pub(super) struct HeapPasses {
    completed: AtomicU64,
    running: Mutex<Option<u64>>,
    ended: Condvar,
}

pub(super) enum Turn<'a> {
    Completed,
    Elsewhere(u64),
    Ours(HeapPass<'a>),
}

pub(super) struct HeapPass<'a> {
    passes: &'a HeapPasses,
    stamp: u64,
}

impl HeapPasses {
    pub(super) const fn new() -> Self {
        Self { completed: AtomicU64::new(0), running: Mutex::new(None), ended: Condvar::new() }
    }

    fn running(&self) -> MutexGuard<'_, Option<u64>> {
        self.running.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn completed(&self, stamp: u64) -> bool {
        self.completed.load(Ordering::Acquire) >= stamp
    }

    pub(super) fn turn(&self, frame: u64) -> Turn<'_> {
        let stamp = frame.saturating_add(1);
        if self.completed(stamp) {
            return Turn::Completed;
        }
        let mut running = self.running();
        loop {
            if self.completed(stamp) {
                return Turn::Completed;
            }
            match *running {
                None => {
                    *running = Some(stamp);
                    return Turn::Ours(HeapPass { passes: self, stamp });
                }
                Some(other) if other >= stamp => return Turn::Elsewhere(other),
                Some(_) => running = self.ended.wait(running).unwrap_or_else(|e| e.into_inner()),
            }
        }
    }

    pub(super) fn wait_for(&self, stamp: u64) {
        if self.completed(stamp) {
            return;
        }
        let mut running = self.running();
        while *running == Some(stamp) {
            running = self.ended.wait(running).unwrap_or_else(|e| e.into_inner());
        }
    }
}

impl HeapPass<'_> {
    pub(super) fn finish(self) {
        self.passes.completed.store(self.stamp, Ordering::Release);
    }
}

impl Drop for HeapPass<'_> {
    fn drop(&mut self) {
        *self.passes.running() = None;
        self.passes.ended.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::channel;
    use std::time::Duration;

    use super::*;

    const FRAME: u64 = 7;
    const STILL_WAITING: Duration = Duration::from_millis(50);
    const LONG_ENOUGH: Duration = Duration::from_secs(5);

    fn begun(passes: &HeapPasses, frame: u64) -> HeapPass<'_> {
        match passes.turn(frame) {
            Turn::Ours(pass) => pass,
            _ => panic!("the pass of frame {frame} is not ours"),
        }
    }

    #[test]
    fn lists_of_the_frame_go_on_while_one_makes_the_pass_and_wait_for_it_at_their_end() {
        let passes = &HeapPasses::new();
        let pass = begun(passes, FRAME);
        let Turn::Elsewhere(stamp) = passes.turn(FRAME) else { panic!("a second pass of one frame") };
        std::thread::scope(|scope| {
            let (told, ended) = channel();
            scope.spawn(move || {
                passes.wait_for(stamp);
                told.send(matches!(passes.turn(FRAME), Turn::Completed)).unwrap();
            });
            assert!(ended.recv_timeout(STILL_WAITING).is_err());
            pass.finish();
            assert_eq!(ended.recv_timeout(LONG_ENOUGH), Ok(true));
        });
        passes.wait_for(stamp);
    }

    #[test]
    fn a_pass_of_an_earlier_frame_does_not_stand_for_the_next() {
        let passes = &HeapPasses::new();
        let pass = begun(passes, FRAME);
        std::thread::scope(|scope| {
            let (told, next) = channel();
            scope.spawn(move || {
                begun(passes, FRAME + 1).finish();
                told.send(()).unwrap();
            });
            assert!(next.recv_timeout(STILL_WAITING).is_err());
            pass.finish();
            assert_eq!(next.recv_timeout(LONG_ENOUGH), Ok(()));
        });
        assert!(matches!(passes.turn(FRAME + 1), Turn::Completed));
    }

    #[test]
    fn a_pass_given_up_leaves_the_turn_to_another_list() {
        let passes = HeapPasses::new();
        drop(begun(&passes, FRAME));
        passes.wait_for(FRAME + 1);
        begun(&passes, FRAME).finish();
        assert!(matches!(passes.turn(FRAME), Turn::Completed));
    }
}
