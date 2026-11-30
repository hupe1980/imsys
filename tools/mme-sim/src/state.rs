//! One writer for the local display archive and the published DLMS snapshot.
use mme::{DisplayPeriod, Reading};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use smgw_lmn::simulator::{History, ID, VirtualMeter};
use std::{error::Error, fs::OpenOptions, io, path::Path, time::Duration};

pub type Result<T> = std::result::Result<T, Box<dyn Error>>;
const APP_ID: i32 = i32::from_be_bytes(*b"MMED");
const STEP: i64 = 900;
const DAY: i64 = 86_400;
const PROFILE_ROWS: i64 = VirtualMeter::CAPACITY as i64;
pub const MAX_COUNT: u32 = 730 * 96;

pub struct State {
    pub meter: VirtualMeter,
    db: Connection,
}

impl State {
    pub fn open(seed: History, path: Option<&Path>) -> Result<Self> {
        let mut db = match path {
            Some(path) => private_connection(path)?,
            None => Connection::open_in_memory()?,
        };
        db.busy_timeout(Duration::from_millis(500))?;
        db.execute_batch(
            "PRAGMA trusted_schema=OFF; PRAGMA synchronous=FULL; PRAGMA locking_mode=EXCLUSIVE;",
        )?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Exclusive)?;
        let app_id: i32 = tx.query_one("PRAGMA application_id", [], |r| r.get(0))?;
        let meter = if app_id == APP_ID {
            restore(&tx)?
        } else {
            let empty: bool =
                tx.query_one("SELECT NOT EXISTS(SELECT 1 FROM sqlite_schema)", [], |r| {
                    r.get(0)
                })?;
            if app_id != 0 || !empty {
                return Err("expected an mme-sim state database".into());
            }
            tx.execute_batch(
                "CREATE TABLE readings (
                utc INTEGER PRIMARY KEY CHECK(utc >= 0 AND utc % 900 = 0),
                import_dwh INTEGER NOT NULL CHECK(import_dwh BETWEEN 0 AND 4294967295)
            ) STRICT;
            CREATE TABLE display_clock (
                singleton INTEGER PRIMARY KEY CHECK(singleton=1),
                origin INTEGER NOT NULL CHECK(origin>=0 AND origin%900=0)
            ) STRICT;
            INSERT INTO display_clock VALUES(1,0);",
            )?;
            tx.pragma_update(None, "application_id", APP_ID)?;
            let meter = seed.meter();
            for reading in meter.readings() {
                tx.execute(
                    "INSERT INTO readings VALUES (?1, ?2)",
                    params![reading.utc, reading.import_dwh],
                )?;
            }
            meter
        };
        tx.commit()?;
        Ok(Self { db, meter })
    }

    pub fn display_origin(&self) -> Result<i64> {
        Ok(self.db.query_one(
            "SELECT origin FROM display_clock WHERE singleton=1",
            [],
            |r| r.get(0),
        )?)
    }
    pub fn clear_display(&mut self, expected: i64) -> Result<()> {
        if expected != self.meter.current().utc {
            return Err("meter advanced; review the new meter time".into());
        }
        let tx = self.db.transaction()?;
        tx.execute(
            "UPDATE display_clock SET origin=?1 WHERE singleton=1",
            [expected],
        )?;
        tx.execute(
            "DELETE FROM readings WHERE utc<=?1",
            [expected - PROFILE_ROWS * STEP],
        )?;
        tx.commit()?;
        Ok(())
    }
    pub fn advance(&mut self, delta: u32, count: u32) -> Result<Reading> {
        if !(1..=MAX_COUNT).contains(&count) {
            return Err("count must be 1..70080".into());
        }
        let opening = self.meter.current();
        let end = opening
            .utc
            .checked_add(i64::from(count) * STEP)
            .ok_or("simulation time exhausted")?;
        delta
            .checked_mul(count)
            .and_then(|total| opening.import_dwh.checked_add(total))
            .ok_or("register overflow")?;
        let origin = self.display_origin()?;
        let mut next = self.meter.clone();
        let tx = self.db.transaction()?;
        {
            let mut insert =
                tx.prepare_cached("INSERT INTO readings(utc, import_dwh) VALUES (?1, ?2)")?;
            for i in 1..=count {
                let utc = opening.utc + i64::from(i) * STEP;
                let reading = next.advance(utc, delta)?;
                if (utc - origin) % DAY == 0 || utc > end - PROFILE_ROWS * STEP {
                    insert.execute(params![utc, reading.import_dwh])?;
                }
            }
        }
        let oldest_day =
            origin + (end - origin) / DAY * DAY - i64::from(DisplayPeriod::Day.depth()) * DAY;
        tx.execute(
            "DELETE FROM readings WHERE utc <= ?2 AND (utc < ?1 OR utc < ?3 OR (utc-?3) % 86400 != 0)",
            params![oldest_day, end - PROFILE_ROWS * STEP,origin],
        )?;
        tx.commit()?;
        self.meter = next;
        Ok(self.meter.current())
    }

    pub fn display(&self, period: DisplayPeriod, age: u16) -> Result<Option<(i64, i64, u32)>> {
        if !(1..=period.depth()).contains(&age) {
            return Err(format!("age must be 1..{} for this period", period.depth()).into());
        }
        let Some(window) = period.window(self.display_origin()?, self.meter.current().utc, age)
        else {
            return Ok(None);
        };
        let (first, last) = window.into_inner();
        let value = self.db.query_one(
            "SELECT b.import_dwh - a.import_dwh FROM readings a, readings b WHERE a.utc=?1 AND b.utc=?2",
            params![first,last], |r| r.get(0))?;
        Ok(Some((first, last, value)))
    }
}

// The file lives in an operator-controlled directory. The creation handle is
// only opened on a new inode. SQLite owns all handles to existing state.
fn private_connection(path: &Path) -> Result<Connection> {
    // Resolve directory aliases (e.g. macOS /var), while SQLite still refuses
    // a symlink in the final component. The directory belongs to the operator.
    let absolute = std::path::absolute(path)?;
    let name = absolute
        .file_name()
        .ok_or("expected a meter state filename")?;
    let path = absolute
        .parent()
        .ok_or("expected a parent directory")?
        .canonicalize()?
        .join(name);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    match options.open(&path) {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    let meta = path.symlink_metadata()?;
    if !meta.is_file() {
        return Err("expected a regular meter state file".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.mode() & 0o077 != 0 || meta.nlink() != 1 {
            return Err(
                "meter state requires owner-only permissions and a single hard link".into(),
            );
        }
    }
    // An absolute filename keeps SQLite's special :memory: name out of this path.
    Ok(Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?)
}

fn restore(db: &Connection) -> Result<VirtualMeter> {
    let expected_schema: bool = db.query_one(
        "SELECT count(*)=2 AND count(*) FILTER (WHERE type='table' AND name IN ('readings','display_clock'))=2 FROM sqlite_schema",
        [], |row| row.get(0))?;
    if !expected_schema {
        return Err("unexpected meter state schema".into());
    }
    let latest: i64 = db
        .query_row(
            "SELECT utc FROM readings ORDER BY utc DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()?
        .ok_or("meter state has no opening register")?;
    if latest < 0 || latest % STEP != 0 {
        return Err("invalid meter state clock".into());
    }
    let origin: i64 = db.query_one(
        "SELECT origin FROM display_clock WHERE singleton=1",
        [],
        |r| r.get(0),
    )?;
    if origin < 0 || origin > latest || origin % STEP != 0 {
        return Err("invalid display clock".into());
    }
    let last_day = origin + (latest - origin) / DAY * DAY;
    let oldest_day = (last_day - i64::from(DisplayPeriod::Day.depth()) * DAY).max(origin);
    let oldest_slot = (latest - (PROFILE_ROWS - 1) * STEP).max(0);
    // Exactly the union of the retained daily boundaries and the recent profile.
    let expected_times = (oldest_day..oldest_slot)
        .step_by(DAY as usize)
        .chain((oldest_slot..=latest).step_by(STEP as usize));
    let mut query = db.prepare("SELECT utc, import_dwh FROM readings ORDER BY utc")?;
    let mut rows = query.query([])?;
    let mut meter: Option<VirtualMeter> = None;
    let mut previous = None;
    for expected in expected_times {
        let row = rows.next()?.ok_or("missing meter observation")?;
        let utc: i64 = row.get(0)?;
        let value: u32 = row.get(1)?;
        if utc != expected || previous.is_some_and(|v| v > value) {
            return Err("inconsistent meter history".into());
        }
        if utc >= oldest_slot {
            if let Some(m) = &mut meter {
                m.advance(utc, value - m.current().import_dwh)?;
            } else {
                meter = Some(VirtualMeter::new(ID, utc, value)?);
            }
        }
        previous = Some(value);
    }
    if rows.next()?.is_some() {
        return Err("unexpected meter observations".into());
    }
    meter.ok_or_else(|| "empty meter profile".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_years_preserve_only_retained_endpoints() -> Result<()> {
        let mut state = State::open(History::Opening, None)?;
        state.advance(1, MAX_COUNT)?;
        state.advance(2, 96)?;
        for (period, newest, oldest) in [
            (DisplayPeriod::Day, 192, 96),
            (DisplayPeriod::Week, 768, 672),
            (DisplayPeriod::Month, 2976, 2880),
            (DisplayPeriod::Year, 35136, 35040),
        ] {
            assert_eq!(state.display(period, 1)?.unwrap().2, newest);
            assert_eq!(state.display(period, period.depth())?.unwrap().2, oldest);
            assert!(state.display(period, period.depth() + 1).is_err());
            assert!(state.display(period, 0).is_err());
        }
        assert_eq!(state.meter.readings().count(), 96);
        assert_eq!(
            state
                .db
                .query_one("SELECT count(*) FROM readings", [], |r| r.get::<_, i64>(0))?,
            826
        );
        assert!(restore(&state.db)?.readings().eq(state.meter.readings()));
        state
            .db
            .execute("DELETE FROM readings WHERE utc=?1", [DAY])?;
        assert!(restore(&state.db).is_err());
        Ok(())
    }

    #[test]
    fn clear_preserves_profile_and_restarts_every_display_period() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("meter.sqlite");
        let mut state = State::open(History::Opening, Some(&path))?;
        let at = state.advance(1, 97)?.utc;
        let before = state.meter.clone();
        assert!(state.display(DisplayPeriod::Day, 1)?.is_some());
        assert!(state.clear_display(at - STEP).is_err());
        state.clear_display(at)?;
        drop(state);
        let mut state = State::open(History::Opening, Some(&path))?;
        assert!(state.meter.readings().eq(before.readings()));
        state.advance(2, 95)?;
        assert_eq!(state.display(DisplayPeriod::Day, 1)?, None);
        state.advance(2, 1)?;
        assert_eq!(
            state.display(DisplayPeriod::Day, 1)?,
            Some((at, at + DAY, 192))
        );
        assert_eq!(state.display(DisplayPeriod::Week, 1)?, None);
        state.advance(1, MAX_COUNT)?;
        assert!(restore(&state.db)?.readings().eq(state.meter.readings()));
        assert!(state.display(DisplayPeriod::Year, 2)?.is_some());
        Ok(())
    }

    #[test]
    fn failed_batch_keeps_register_and_archive_unchanged() -> Result<()> {
        let mut state = State::open(History::Opening, None)?;
        state.advance(3, 95)?;
        let before = state.meter.clone();
        for (value, count) in [(1, 0), (1, MAX_COUNT + 1), (u32::MAX, 2)] {
            assert!(state.advance(value, count).is_err());
        }
        state.db.execute_batch(
            "CREATE TEMP TRIGGER stop_batch BEFORE INSERT ON readings
            WHEN NEW.utc=87300 BEGIN SELECT RAISE(ABORT, 'simulated storage failure'); END;",
        )?;
        assert!(state.advance(3, 2).is_err());
        assert!(state.meter.readings().eq(before.readings()));
        assert!(restore(&state.db)?.readings().eq(before.readings()));
        assert_eq!(state.display(DisplayPeriod::Day, 1)?, None);
        Ok(())
    }

    #[test]
    fn refuses_foreign_or_inconsistent_state() -> Result<()> {
        let work = tempfile::tempdir()?;
        let path = work.path().join("state.sqlite");
        let db = private_connection(&path)?;
        db.execute_batch("CREATE TABLE unrelated(x INTEGER)")?;
        drop(db);
        assert!(State::open(History::Opening, Some(&path)).is_err());
        let other = work.path().join("other.sqlite");
        let mut state = State::open(History::Opening, Some(&other))?;
        state.advance(0, 96)?;
        state
            .db
            .execute("UPDATE readings SET import_dwh=5 WHERE utc=900", [])?;
        drop(state);
        assert!(State::open(History::Opening, Some(&other)).is_err());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn refuses_shared_files_and_links() -> Result<()> {
        use std::{
            fs,
            os::unix::fs::{PermissionsExt, symlink},
        };
        let work = tempfile::tempdir()?;
        let path = work.path().join("meter");
        drop(State::open(History::Opening, Some(&path))?);
        assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, 0o600);
        let link = work.path().join("alias");
        symlink(&path, &link)?;
        assert!(State::open(History::Opening, Some(&link)).is_err());
        fs::remove_file(&link)?;
        fs::hard_link(&path, &link)?;
        assert!(State::open(History::Opening, Some(&path)).is_err());
        fs::remove_file(link)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644))?;
        assert!(State::open(History::Opening, Some(&path)).is_err());
        Ok(())
    }
}
