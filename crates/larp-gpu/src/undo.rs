use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Change {
    PieceQueue,
    ReadEpochs,
    StoragePriority,
    ReflexSleep,
    HeapPass,
}

static UNDONE: AtomicU32 = AtomicU32::new(Undone::NONE.0);

impl Change {
    const NAMED: [(Self, &str); 5] = [
        (Self::PieceQueue, "queue"),
        (Self::ReadEpochs, "epochs"),
        (Self::StoragePriority, "storage"),
        (Self::ReflexSleep, "reflex"),
        (Self::HeapPass, "pass"),
    ];

    const fn bit(self) -> u32 {
        1 << self as u32
    }

    pub(crate) fn undone(self) -> bool {
        UNDONE.load(Relaxed) & self.bit() != 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Undone(u32);

impl Undone {
    pub(crate) const NONE: Self = Self(0);

    pub(crate) fn with(self, name: &str) -> Option<Self> {
        let (change, _) = Change::NAMED.into_iter().find(|(_, known)| known.eq_ignore_ascii_case(name))?;
        Some(Self(self.0 | change.bit()))
    }

    pub(crate) fn names(self) -> impl Iterator<Item = &'static str> {
        Change::NAMED.into_iter().filter(move |(change, _)| self.0 & change.bit() != 0).map(|(_, name)| name)
    }

    pub(crate) fn apply(self) {
        UNDONE.store(self.0, Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_are_undone_by_name() {
        let both = Undone::NONE.with("Epochs").and_then(|undone| undone.with("queue")).unwrap();
        assert_eq!(both.names().collect::<Vec<_>>(), ["queue", "epochs"]);
        assert_eq!(Undone::NONE.with("other"), None);
        assert_eq!(Undone::NONE.names().count(), 0);
    }
}
