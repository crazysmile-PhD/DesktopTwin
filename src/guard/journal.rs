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
    fn sync(&self) -> Result<()>;
    fn clear(&mut self) -> Result<()>;
}

pub(super) fn restore(store: &mut impl Store) -> Result<()> {
    let Journal::Pending(original) = store.pending()? else {
        return Ok(());
    };
    // Never overwrite a value that another program has already changed.
    if store.read()? == TEMPORARY {
        store.write(original)?;
        store.sync()?;
        ensure!(
            store.read()? == original,
            "frame interval verification failed"
        );
    }
    store.clear()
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
    let result = (|| {
        ensure!(store.read()? == original && valid()?);
        store.write(TEMPORARY)?;
        ensure!(
            store.read()? == TEMPORARY,
            "Frame interval verification failed"
        );
        hold()
    })();
    // Exit paths, including broken stdout or cancelled startup, all restore.
    for _ in 0..3 {
        if restore(store).is_ok() {
            return result;
        }
        retry();
    }
    restore(store)?;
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
        corrupt_backup: bool,
        writes: Vec<Interval>,
    }
    impl Memory {
        fn new(current: Interval) -> Self {
            Self {
                current,
                record: Journal::Clean,
                failures: 0,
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
        fn sync(&self) -> Result<()> {
            Ok(())
        }
        fn clear(&mut self) -> Result<()> {
            self.record = Journal::Clean;
            Ok(())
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
