//! One durable backup before setting the temporary frame interval. If the
//! desktop or helper exits unexpectedly, the next GUI can use the same path.
use super::*;

const TEMPORARY: Interval = Interval::Value(15);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Interval {
    Absent,
    Value(u32),
}
impl Interval {
    pub fn encode(self) -> u64 {
        match self {
            Self::Absent => u64::MAX,
            Self::Value(v) => u64::from(v),
        }
    }
    pub fn decode(v: u64) -> Result<Self> {
        if v == u64::MAX {
            Ok(Self::Absent)
        } else {
            Ok(Self::Value(
                u32::try_from(v).context("Bad restoration record")?,
            ))
        }
    }
}
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub(super) enum Journal {
    Clean,
    Pending(Interval),
}

pub(super) trait Store {
    fn read(&self) -> Result<Interval>;
    fn pending(&self) -> Result<Journal>;
    fn back_up(&mut self, original: Interval) -> Result<()>;
    fn write(&mut self, value: Interval) -> Result<()>;
    fn sync(&mut self) -> Result<()>;
    fn clear(&mut self) -> Result<()>;
    fn flush_clear(&mut self) -> Result<()>;
}

// Deletion and its flush are separate steps. A retry after deletion must
// still flush the log, even though the marker is already absent in memory.
enum Restore {
    Inspect,
    Clear,
    Flush,
    Done,
}
impl Restore {
    fn run(&mut self, store: &mut impl Store) -> Result<()> {
        if matches!(self, Self::Inspect) {
            let Journal::Pending(original) = store.pending()? else {
                *self = Self::Done;
                return Ok(());
            };
            let current = store.read()?;
            let expected = if current == TEMPORARY {
                store.write(original)?;
                original
            } else {
                // Preserve another writer's edit, including a deleted value.
                current
            };
            // The value and the journal are in different registry hives.
            // A visible value (ours or external) might not be durable yet.
            store.sync()?;
            ensure!(
                store.read()? == expected,
                "frame interval verification failed"
            );
            *self = Self::Clear;
        }
        if matches!(self, Self::Clear) {
            store.clear()?;
            *self = Self::Flush;
        }
        if matches!(self, Self::Flush) {
            store.flush_clear()?;
            *self = Self::Done;
        }
        Ok(())
    }
}
pub(super) fn restore(store: &mut impl Store) -> Result<()> {
    Restore::Inspect.run(store)
}

pub(super) fn with_interval(
    store: &mut impl Store,
    valid: impl FnOnce() -> Result<bool>,
    hold: impl FnOnce() -> Result<()>,
    mut retry: impl FnMut(),
) -> Result<()> {
    restore(store)?;
    let original = store.read()?;
    if original == TEMPORARY {
        return Ok(());
    }
    store.back_up(original)?;
    ensure!(
        store.pending()? == Journal::Pending(original),
        "Frame interval backup failed"
    );
    let eligible = valid().and_then(|alive| {
        ensure!(
            alive && store.read()? == original,
            "frame lease changed before install"
        );
        Ok(())
    });
    // Before installation even a new value of 15 belongs to the other
    // writer. Only retire our backup, including on a failed flush.
    let (result, mut cleanup) = if let Err(reason) = eligible {
        (Err(reason), Restore::Clear)
    } else {
        let result = (|| {
            store.write(TEMPORARY)?;
            ensure!(
                store.read()? == TEMPORARY,
                "Frame interval verification failed"
            );
            hold()
        })();
        (result, Restore::Inspect)
    };
    // Exit paths, including broken stdout or cancelled startup, all restore.
    for _ in 0..3 {
        if cleanup.run(store).is_ok() {
            return result;
        }
        retry();
    }
    cleanup.run(store)?;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    // Test the actual transaction without touching HKLM, the desktop, or WTS.
    struct Memory {
        current: Interval,
        record: Journal,
        failures: u32,
        sync_failures: u32,
        clear_flush_failures: u32,
        clear_flushes: usize,
        external: Option<Interval>,
        corrupt_backup: bool,
        writes: Vec<Interval>,
    }
    impl Memory {
        fn new(current: Interval) -> Self {
            Self {
                current,
                record: Journal::Clean,
                failures: 0,
                sync_failures: 0,
                clear_flush_failures: 0,
                clear_flushes: 0,
                external: None,
                corrupt_backup: false,
                writes: vec![],
            }
        }
    }
    impl Store for Memory {
        fn read(&self) -> Result<Interval> {
            Ok(self.current)
        }
        fn pending(&self) -> Result<Journal> {
            Ok(self.record)
        }
        fn back_up(&mut self, v: Interval) -> Result<()> {
            assert_eq!(self.record, Journal::Clean);
            if !self.corrupt_backup {
                self.record = Journal::Pending(v)
            }
            if let Some(external) = self.external.take() {
                self.current = external;
            }
            Ok(())
        }
        fn write(&mut self, v: Interval) -> Result<()> {
            assert!(matches!(self.record, Journal::Pending(_)));
            if v != TEMPORARY && self.failures > 0 {
                self.failures -= 1;
                bail!("write failed")
            }
            self.writes.push(v);
            self.current = v;
            Ok(())
        }
        fn sync(&mut self) -> Result<()> {
            if self.sync_failures > 0 {
                self.sync_failures -= 1;
                bail!("cannot flush")
            }
            Ok(())
        }
        fn clear(&mut self) -> Result<()> {
            self.record = Journal::Clean;
            Ok(())
        }
        fn flush_clear(&mut self) -> Result<()> {
            self.clear_flushes += 1;
            if self.clear_flush_failures > 0 {
                self.clear_flush_failures -= 1;
                bail!("cannot flush deleted record")
            }
            Ok(())
        }
    }
    #[test]
    fn clearing_the_journal_retries_its_own_flush_without_writing_the_interval_again() {
        for failures in [1, 4] {
            let original = Interval::Value(24);
            let mut s = Memory::new(original);
            s.clear_flush_failures = failures;
            let mut retries = 0;
            let outcome = with_interval(&mut s, || Ok(true), || Ok(()), || retries += 1);
            assert_eq!(outcome.is_ok(), failures < 4);
            assert_eq!(s.clear_flushes, (failures + 1).min(4) as usize);
            assert_eq!(retries, failures.min(3));
            assert_eq!(s.writes, [TEMPORARY, original]);
        }
    }
    #[test]
    fn an_external_edit_must_be_durable_before_clearing_the_backup() -> Result<()> {
        let mut s = Memory::new(Interval::Value(32));
        let original = Journal::Pending(Interval::Absent);
        s.record = original;
        s.sync_failures = 1;
        assert!(restore(&mut s).is_err());
        assert_eq!(s.record, original);
        restore(&mut s)?;
        assert_eq!(s.record, Journal::Clean);
        assert_eq!(s.current, Interval::Value(32));
        assert!(s.writes.is_empty());
        Ok(())
    }
    #[test]
    fn unsuccessful_flush_keeps_the_record_until_the_restored_value_is_durable() -> Result<()> {
        let original = Interval::Absent;
        let mut s = Memory::new(original);
        s.sync_failures = 4;
        let mut retries = 0;
        assert!(with_interval(&mut s, || Ok(true), || Ok(()), || retries += 1).is_err());
        assert_eq!(retries, 3);
        assert_eq!(s.current, original);
        assert_eq!(s.record, Journal::Pending(original));
        restore(&mut s)?;
        assert_eq!(s.writes, [TEMPORARY, original]);
        assert_eq!(s.record, Journal::Clean);
        Ok(())
    }
    #[test]
    fn a_concurrent_change_during_backup_is_never_treated_as_our_override() {
        for value in [Interval::Absent, TEMPORARY, Interval::Value(50)] {
            let mut s = Memory::new(Interval::Value(32));
            s.external = Some(value);
            assert!(with_interval(&mut s, || Ok(true), || panic!(), || panic!()).is_err());
            assert!(s.writes.is_empty());
            assert_eq!((s.current, s.record), (value, Journal::Clean));
        }
    }
    #[test]
    fn verified_backup_precedes_the_override_and_a_failed_worker_still_restores() -> Result<()> {
        for previous in [
            Interval::Absent,
            Interval::Value(0),
            Interval::Value(u32::MAX),
        ] {
            assert_eq!(Interval::decode(previous.encode())?, previous);
            let mut s = Memory::new(previous);
            assert!(
                with_interval(&mut s, || Ok(true), || bail!("broken pipe"), || panic!()).is_err()
            );
            assert_eq!(s.writes, [TEMPORARY, previous]);
            assert_eq!((s.current, s.record), (previous, Journal::Clean));
        }
        assert!(Interval::decode(1 << 40).is_err());
        let mut unchanged = Memory::new(TEMPORARY);
        with_interval(&mut unchanged, || panic!(), || panic!(), || panic!())?;
        assert!(unchanged.writes.is_empty());
        let mut missing = Memory::new(Interval::Absent);
        missing.corrupt_backup = true;
        assert!(with_interval(&mut missing, || panic!(), || panic!(), || panic!()).is_err());
        assert!(missing.writes.is_empty());
        Ok(())
    }
    #[test]
    fn restore_retries_leaves_a_durable_record_and_preserves_external_edits() -> Result<()> {
        let mut s = Memory::new(Interval::Value(24));
        s.failures = 4;
        let mut retries = 0;
        assert!(with_interval(&mut s, || Ok(true), || Ok(()), || retries += 1).is_err());
        assert_eq!(retries, 3);
        assert_eq!(
            (s.current, s.record),
            (TEMPORARY, Journal::Pending(Interval::Value(24)))
        );
        restore(&mut s)?;
        assert_eq!((s.current, s.record), (Interval::Value(24), Journal::Clean));
        let mut edited = Memory::new(Interval::Value(32));
        edited.record = Journal::Pending(Interval::Absent);
        restore(&mut edited)?;
        assert_eq!(edited.current, Interval::Value(32));
        assert!(edited.writes.is_empty() && edited.record == Journal::Clean);
        assert!(with_interval(&mut edited, || Ok(false), || panic!(), || panic!()).is_err());
        assert_eq!(edited.record, Journal::Clean);
        assert!(edited.writes.is_empty());
        Ok(())
    }
}
