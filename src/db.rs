//! SQLite storage: tracked contracts with their scan position, events, and
//! the gaps the indexer could not fill.

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::Value;

/// The first schema. Written with `IF NOT EXISTS` so that a database made
/// before schema versions existed (version 0, tables already present) passes
/// through it unchanged and is then recorded as version 1.
const SCHEMA_V1: &str = r#"
CREATE TABLE IF NOT EXISTS contracts (
    contract_id        TEXT PRIMARY KEY,
    name               TEXT NOT NULL,
    env                TEXT NOT NULL,
    rpc_url            TEXT NOT NULL,
    network_passphrase TEXT NOT NULL,
    wasm_hash          TEXT,
    spec               BLOB,
    start_ledger       INTEGER,
    cursor             TEXT,
    scanned_through    INTEGER,
    active             INTEGER NOT NULL DEFAULT 1,
    note               TEXT,
    registered_at      INTEGER NOT NULL,
    updated_at         INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS events (
    contract_id      TEXT NOT NULL,
    id               TEXT NOT NULL,
    ledger           INTEGER NOT NULL,
    ledger_closed_at TEXT NOT NULL,
    tx_hash          TEXT NOT NULL,
    successful       INTEGER NOT NULL,
    name             TEXT,
    fields           TEXT,
    topics           TEXT NOT NULL,
    data             TEXT NOT NULL,
    topics_xdr       TEXT NOT NULL,
    value_xdr        TEXT NOT NULL,
    PRIMARY KEY (contract_id, id)
);
CREATE INDEX IF NOT EXISTS events_by_name ON events (contract_id, name, id);
CREATE TABLE IF NOT EXISTS gaps (
    contract_id TEXT NOT NULL,
    from_ledger INTEGER NOT NULL,
    to_ledger   INTEGER NOT NULL,
    detected_at INTEGER NOT NULL,
    reason      TEXT NOT NULL
);
"#;

type Migration = fn(&Connection) -> rusqlite::Result<()>;

/// Schema changes in order. Entry `i` upgrades a database from version `i` to
/// `i + 1`, and the version is stored in SQLite's `user_version`. Never edit
/// or reorder an existing entry: databases in the wild have already passed it.
const MIGRATIONS: &[Migration] = &[
    |c| c.execute_batch(SCHEMA_V1),
    // 2: how the latest polls went, so `status` can show a stalled indexer.
    |c| {
        c.execute_batch(
            "ALTER TABLE contracts ADD COLUMN last_poll_at INTEGER;
             ALTER TABLE contracts ADD COLUMN last_ok_at INTEGER;
             ALTER TABLE contracts ADD COLUMN last_error TEXT;
             ALTER TABLE contracts ADD COLUMN node_latest_ledger INTEGER;",
        )
    },
    // 3: versions before 0.2.1 stored poll errors that could contain the RPC
    // URL, API key included. Drop them; the next poll records a clean one.
    |c| c.execute_batch("UPDATE contracts SET last_error = NULL;"),
];

/// Brings a database up to the newest schema. Each step runs in its own
/// immediate transaction and re-reads the version inside it, so the Scaffold
/// hook and `serve` opening the same old file at once cannot both apply it.
fn migrate(conn: &mut Connection) -> R<()> {
    let version = |c: &Connection| -> R<usize> {
        c.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
            .map(|v| v as usize)
            .map_err(e)
    };
    let found = version(conn)?;
    if found > MIGRATIONS.len() {
        return Err(format!(
            "this database was written by a newer stellar-scaffold-indexer (schema version {found}; this one understands up to {}). Upgrade the extension.",
            MIGRATIONS.len()
        ));
    }
    for (i, step) in MIGRATIONS.iter().enumerate() {
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(e)?;
        if version(&tx)? > i {
            continue;
        }
        step(&tx).map_err(e)?;
        tx.pragma_update(None, "user_version", (i + 1) as i64)
            .map_err(e)?;
        tx.commit().map_err(e)?;
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContractRow {
    pub contract_id: String,
    pub name: String,
    pub env: String,
    pub rpc_url: String,
    pub network_passphrase: String,
    pub wasm_hash: Option<String>,
    pub spec: Option<Vec<u8>>,
    /// First ledger to scan. `None` means "the oldest ledger the node still
    /// holds", resolved on the first poll.
    pub start_ledger: Option<u32>,
    /// Set only while paging through a window that had more events than one
    /// page holds.
    pub cursor: Option<String>,
    /// Every ledger up to and including this one has been scanned.
    pub scanned_through: Option<u32>,
    pub active: bool,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StoredEvent {
    pub contract_id: String,
    pub id: String,
    pub ledger: u32,
    pub ledger_closed_at: String,
    pub tx_hash: String,
    pub successful: bool,
    pub name: Option<String>,
    pub fields: Option<Value>,
    pub topics: Value,
    pub data: Value,
    pub topics_xdr: Vec<String>,
    pub value_xdr: String,
}

/// How the most recent polls of a contract went (unix seconds).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PollStatus {
    /// The last time a poll was tried, successful or not.
    pub last_poll_at: Option<u64>,
    /// The last time a poll completed without an error.
    pub last_ok_at: Option<u64>,
    /// Why the latest poll failed; `None` when it succeeded.
    pub last_error: Option<String>,
    /// The node's latest ledger at the last successful poll.
    pub node_latest_ledger: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Gap {
    pub from_ledger: u32,
    pub to_ledger: u32,
    pub detected_at: u64,
    pub reason: String,
}

#[derive(Debug, Clone, Default)]
pub struct EventQuery {
    pub contract_ids: Vec<String>,
    pub name: Option<String>,
    pub after: Option<String>,
    pub descending: bool,
    pub limit: u32,
}

pub struct Db {
    conn: Connection,
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

type R<T> = Result<T, String>;

fn e(err: rusqlite::Error) -> String {
    format!("database: {err}")
}

fn gaps_of(conn: &Connection, id: &str) -> R<Vec<Gap>> {
    let mut st = conn
        .prepare("SELECT from_ledger, to_ledger, detected_at, reason FROM gaps WHERE contract_id = ?1 ORDER BY from_ledger")
        .map_err(e)?;
    st.query_map([id], |r| {
        Ok(Gap {
            from_ledger: r.get(0)?,
            to_ledger: r.get(1)?,
            detected_at: r.get::<_, i64>(2)? as u64,
            reason: r.get(3)?,
        })
    })
    .map_err(e)?
    .collect::<Result<_, _>>()
    .map_err(e)
}

fn insert_gap(
    conn: &Connection,
    id: &str,
    from: u32,
    to: u32,
    detected: u64,
    reason: &str,
) -> R<()> {
    conn.execute(
        "INSERT INTO gaps (contract_id, from_ledger, to_ledger, detected_at, reason) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![id, from, to, detected as i64, reason],
    )
    .map(|_| ())
    .map_err(e)
}

/// Takes ledgers `from..=to` out of a contract's gaps: a gap inside the range
/// goes, one that reaches past it shrinks, and one around it splits in two.
fn cut_gaps(conn: &Connection, id: &str, from: u32, to: u32) -> R<()> {
    for g in gaps_of(conn, id)? {
        if g.to_ledger < from || g.from_ledger > to {
            continue;
        }
        conn.execute(
            "DELETE FROM gaps WHERE contract_id = ?1 AND from_ledger = ?2 AND to_ledger = ?3",
            params![id, g.from_ledger, g.to_ledger],
        )
        .map_err(e)?;
        if g.from_ledger < from {
            insert_gap(conn, id, g.from_ledger, from - 1, g.detected_at, &g.reason)?;
        }
        if g.to_ledger > to {
            insert_gap(conn, id, to + 1, g.to_ledger, g.detected_at, &g.reason)?;
        }
    }
    Ok(())
}

impl Db {
    pub fn open(path: &Path) -> R<Db> {
        if let Some(dir) = path.parent()
            && !dir.as_os_str().is_empty()
        {
            std::fs::create_dir_all(dir)
                .map_err(|err| format!("create {}: {err}", dir.display()))?;
            // The default folder holds RPC URLs, which can contain an API key, so
            // it must not be committed by accident. Best effort, and never
            // overwrites a .gitignore someone wrote.
            if dir.file_name().is_some_and(|n| n == ".scaffold-indexer") {
                let ignore = dir.join(".gitignore");
                if !ignore.exists() {
                    let _ = std::fs::write(ignore, "*\n");
                }
            }
        }
        let mut conn = Connection::open(path).map_err(e)?;
        conn.busy_timeout(Duration::from_secs(10)).map_err(e)?;
        conn.pragma_update(None, "journal_mode", "WAL").map_err(e)?;
        migrate(&mut conn)?;
        Ok(Db { conn })
    }

    #[cfg(test)]
    pub fn memory() -> Db {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate(&mut conn).unwrap();
        Db { conn }
    }

    fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ContractRow> {
        Ok(ContractRow {
            contract_id: r.get(0)?,
            name: r.get(1)?,
            env: r.get(2)?,
            rpc_url: r.get(3)?,
            network_passphrase: r.get(4)?,
            wasm_hash: r.get(5)?,
            spec: r.get(6)?,
            start_ledger: r.get(7)?,
            cursor: r.get(8)?,
            scanned_through: r.get(9)?,
            active: r.get::<_, i64>(10)? != 0,
            note: r.get(11)?,
        })
    }

    const COLS: &'static str = "contract_id, name, env, rpc_url, network_passphrase, wasm_hash, spec, \
         start_ledger, cursor, scanned_through, active, note";

    pub fn contract(&self, id: &str) -> R<Option<ContractRow>> {
        self.conn
            .query_row(
                &format!(
                    "SELECT {} FROM contracts WHERE contract_id = ?1",
                    Self::COLS
                ),
                [id],
                Self::row,
            )
            .optional()
            .map_err(e)
    }

    pub fn contracts(&self, only_active: bool) -> R<Vec<ContractRow>> {
        let sql = format!(
            "SELECT {} FROM contracts {} ORDER BY name, registered_at",
            Self::COLS,
            if only_active { "WHERE active = 1" } else { "" }
        );
        let mut st = self.conn.prepare(&sql).map_err(e)?;
        st.query_map([], Self::row)
            .map_err(e)?
            .collect::<Result<_, _>>()
            .map_err(e)
    }

    pub fn upsert_contract(&self, c: &ContractRow) -> R<()> {
        let t = now() as i64;
        self.conn
            .execute(
                "INSERT INTO contracts (contract_id, name, env, rpc_url, network_passphrase, wasm_hash, spec, \
                 start_ledger, cursor, scanned_through, active, note, registered_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?13)
                 ON CONFLICT (contract_id) DO UPDATE SET
                   name = ?2, env = ?3, rpc_url = ?4, network_passphrase = ?5, wasm_hash = ?6, spec = ?7,
                   start_ledger = ?8, cursor = ?9, scanned_through = ?10, active = ?11, note = ?12, updated_at = ?13",
                params![
                    c.contract_id,
                    c.name,
                    c.env,
                    c.rpc_url,
                    c.network_passphrase,
                    c.wasm_hash,
                    c.spec,
                    c.start_ledger,
                    c.cursor,
                    c.scanned_through,
                    c.active as i64,
                    c.note,
                    t
                ],
            )
            .map(|_| ())
            .map_err(e)
    }

    /// Stops tracking every other active contract with this name on the same
    /// network (an earlier deployment that a fresh deploy replaced).
    pub fn retire_others(&self, keep: &ContractRow) -> R<Vec<String>> {
        let mut st = self
            .conn
            .prepare(
                "SELECT contract_id FROM contracts WHERE active = 1 AND name = ?1 AND env = ?2 \
                 AND network_passphrase = ?3 AND contract_id <> ?4",
            )
            .map_err(e)?;
        let ids: Vec<String> = st
            .query_map(
                params![
                    keep.name,
                    keep.env,
                    keep.network_passphrase,
                    keep.contract_id
                ],
                |r| r.get(0),
            )
            .map_err(e)?
            .collect::<Result<_, _>>()
            .map_err(e)?;
        for id in &ids {
            self.set_inactive(id, &format!("replaced by {}", keep.contract_id))?;
        }
        Ok(ids)
    }

    pub fn record_poll_ok(&self, id: &str, node_latest_ledger: u32) -> R<()> {
        let t = now() as i64;
        self.conn
            .execute(
                "UPDATE contracts SET last_poll_at = ?2, last_ok_at = ?2, last_error = NULL, node_latest_ledger = ?3 \
                 WHERE contract_id = ?1",
                params![id, t, node_latest_ledger],
            )
            .map(|_| ())
            .map_err(e)
    }

    pub fn record_poll_error(&self, id: &str, error: &str) -> R<()> {
        self.conn
            .execute(
                "UPDATE contracts SET last_poll_at = ?2, last_error = ?3 WHERE contract_id = ?1",
                params![id, now() as i64, error],
            )
            .map(|_| ())
            .map_err(e)
    }

    pub fn poll_status(&self, id: &str) -> R<PollStatus> {
        self.conn
            .query_row(
                "SELECT last_poll_at, last_ok_at, last_error, node_latest_ledger FROM contracts WHERE contract_id = ?1",
                [id],
                |r| {
                    Ok(PollStatus {
                        last_poll_at: r.get::<_, Option<i64>>(0)?.map(|v| v as u64),
                        last_ok_at: r.get::<_, Option<i64>>(1)?.map(|v| v as u64),
                        last_error: r.get(2)?,
                        node_latest_ledger: r.get(3)?,
                    })
                },
            )
            .optional()
            .map(Option::unwrap_or_default)
            .map_err(e)
    }

    pub fn set_inactive(&self, id: &str, note: &str) -> R<()> {
        self.conn
            .execute(
                "UPDATE contracts SET active = 0, note = ?2, updated_at = ?3 WHERE contract_id = ?1",
                params![id, note, now() as i64],
            )
            .map(|_| ())
            .map_err(e)
    }

    /// Deletes the stored events and gaps of a contract. Used when the same
    /// contract id is deployed fresh again, which means the network was reset
    /// and the old events belong to a chain that no longer exists.
    pub fn clear_history(&self, id: &str) -> R<usize> {
        let n = self
            .conn
            .execute("DELETE FROM events WHERE contract_id = ?1", [id])
            .map_err(e)?;
        self.conn
            .execute("DELETE FROM gaps WHERE contract_id = ?1", [id])
            .map_err(e)?;
        Ok(n)
    }

    pub fn set_position(&self, id: &str, start_ledger: Option<u32>, cursor: Option<&str>) -> R<()> {
        self.conn
            .execute(
                "UPDATE contracts SET start_ledger = ?2, cursor = ?3, updated_at = ?4 WHERE contract_id = ?1",
                params![id, start_ledger, cursor, now() as i64],
            )
            .map(|_| ())
            .map_err(e)
    }

    /// Records ledgers that could not be indexed. A range that overlaps or
    /// touches ranges already recorded is merged with them, so scanning the
    /// same history again (for example `rescan`) never piles up duplicates.
    pub fn record_gap(&self, id: &str, from: u32, to: u32, reason: &str) -> R<()> {
        let tx = self.conn.unchecked_transaction().map_err(e)?;
        let (mut lo, mut hi, mut detected) = (from, to, now());
        for g in gaps_of(&tx, id)? {
            let touches =
                g.from_ledger <= to.saturating_add(1) && g.to_ledger >= from.saturating_sub(1);
            if touches && g.reason == reason {
                lo = lo.min(g.from_ledger);
                hi = hi.max(g.to_ledger);
                detected = detected.min(g.detected_at);
            }
        }
        // Also cuts the range out of gaps with another reason, so no ledger is
        // ever reported twice.
        cut_gaps(&tx, id, lo, hi)?;
        insert_gap(&tx, id, lo, hi, detected, reason)?;
        tx.commit().map_err(e)
    }

    pub fn gaps(&self, id: &str) -> R<Vec<Gap>> {
        gaps_of(&self.conn, id)
    }

    /// Stores a page of events and the scan position after it in one
    /// transaction, so a crash can never leave the position ahead of the
    /// events. `read` is the range of ledgers this page finished: they are no
    /// longer missing, so they leave the contract's gaps in the same step.
    pub fn save_page(
        &mut self,
        id: &str,
        events: &[StoredEvent],
        start_ledger: Option<u32>,
        cursor: Option<&str>,
        scanned_through: Option<u32>,
        read: Option<(u32, u32)>,
    ) -> R<usize> {
        let tx = self.conn.transaction().map_err(e)?;
        let mut inserted = 0;
        {
            let mut st = tx
                .prepare(
                    "INSERT OR IGNORE INTO events (contract_id, id, ledger, ledger_closed_at, tx_hash, successful, name, \
                     fields, topics, data, topics_xdr, value_xdr) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                )
                .map_err(e)?;
            for ev in events {
                inserted += st
                    .execute(params![
                        ev.contract_id,
                        ev.id,
                        ev.ledger,
                        ev.ledger_closed_at,
                        ev.tx_hash,
                        ev.successful as i64,
                        ev.name,
                        ev.fields.as_ref().map(Value::to_string),
                        ev.topics.to_string(),
                        ev.data.to_string(),
                        serde_json::to_string(&ev.topics_xdr).unwrap_or_default(),
                        ev.value_xdr,
                    ])
                    .map_err(e)?;
            }
        }
        tx.execute(
            "UPDATE contracts SET start_ledger = ?2, cursor = ?3, \
             scanned_through = COALESCE(?4, scanned_through), updated_at = ?5 WHERE contract_id = ?1",
            params![id, start_ledger, cursor, scanned_through, now() as i64],
        )
        .map_err(e)?;
        if let Some((from, to)) = read {
            cut_gaps(&tx, id, from, to)?;
        }
        tx.commit().map_err(e)?;
        Ok(inserted)
    }

    pub fn event_count(&self, id: &str) -> R<u64> {
        self.conn
            .query_row(
                "SELECT COUNT(*) FROM events WHERE contract_id = ?1",
                [id],
                |r| r.get::<_, i64>(0),
            )
            .map(|n| n as u64)
            .map_err(e)
    }

    pub fn events(&self, q: &EventQuery) -> R<Vec<StoredEvent>> {
        if q.contract_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut sql = String::from(
            "SELECT contract_id, id, ledger, ledger_closed_at, tx_hash, successful, name, fields, topics, data, \
             topics_xdr, value_xdr FROM events WHERE contract_id IN (",
        );
        let mut args: Vec<rusqlite::types::Value> = Vec::new();
        for (i, c) in q.contract_ids.iter().enumerate() {
            if i > 0 {
                sql.push(',');
            }
            sql.push('?');
            args.push(c.clone().into());
        }
        sql.push(')');
        if let Some(name) = &q.name {
            sql.push_str(" AND name = ? COLLATE NOCASE");
            args.push(name.clone().into());
        }
        if let Some(after) = &q.after {
            sql.push_str(if q.descending {
                " AND id < ?"
            } else {
                " AND id > ?"
            });
            args.push(after.clone().into());
        }
        sql.push_str(if q.descending {
            " ORDER BY id DESC"
        } else {
            " ORDER BY id ASC"
        });
        sql.push_str(" LIMIT ?");
        args.push(i64::from(q.limit).into());
        let mut st = self.conn.prepare(&sql).map_err(e)?;
        st.query_map(rusqlite::params_from_iter(args), |r| {
            let json = |i: usize| -> rusqlite::Result<Value> {
                let s: String = r.get(i)?;
                Ok(serde_json::from_str(&s).unwrap_or(Value::Null))
            };
            let fields: Option<String> = r.get(7)?;
            let topics_xdr: String = r.get(10)?;
            Ok(StoredEvent {
                contract_id: r.get(0)?,
                id: r.get(1)?,
                ledger: r.get(2)?,
                ledger_closed_at: r.get(3)?,
                tx_hash: r.get(4)?,
                successful: r.get::<_, i64>(5)? != 0,
                name: r.get(6)?,
                fields: fields.and_then(|f| serde_json::from_str(&f).ok()),
                topics: json(8)?,
                data: json(9)?,
                topics_xdr: serde_json::from_str(&topics_xdr).unwrap_or_default(),
                value_xdr: r.get(11)?,
            })
        })
        .map_err(e)?
        .collect::<Result<_, _>>()
        .map_err(e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_db(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ssi-db-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("events.sqlite")
    }

    fn user_version(path: &Path) -> i64 {
        Connection::open(path)
            .unwrap()
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn the_default_data_folder_ignores_itself_in_git_and_other_folders_are_left_alone() {
        let base = std::env::temp_dir().join(format!("ssi-gitignore-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let default = base.join(".scaffold-indexer");
        Db::open(&default.join("events.sqlite")).unwrap();
        assert_eq!(
            std::fs::read_to_string(default.join(".gitignore")).unwrap(),
            "*\n"
        );
        // someone's own .gitignore is never overwritten
        std::fs::write(default.join(".gitignore"), "mine\n").unwrap();
        Db::open(&default.join("events.sqlite")).unwrap();
        assert_eq!(
            std::fs::read_to_string(default.join(".gitignore")).unwrap(),
            "mine\n"
        );
        // a folder the user chose is theirs
        let custom = base.join("my-data");
        Db::open(&custom.join("events.sqlite")).unwrap();
        assert!(!custom.join(".gitignore").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_database_from_before_schema_versions_keeps_its_data() {
        let path = temp_db("legacy");
        // What v0.1 wrote: the tables, no schema version.
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch(SCHEMA_V1).unwrap();
            c.execute(
                "INSERT INTO contracts (contract_id, name, env, rpc_url, network_passphrase, active, registered_at, updated_at) \
                 VALUES ('CAAA', 'token', 'testnet', 'https://rpc', 'pass', 1, 1, 1)",
                [],
            )
            .unwrap();
            assert_eq!(user_version(&path), 0);
        }
        let db = Db::open(&path).unwrap();
        assert_eq!(db.contract("CAAA").unwrap().unwrap().name, "token");
        assert_eq!(user_version(&path), MIGRATIONS.len() as i64);
    }

    fn ranges(db: &Db) -> Vec<(u32, u32)> {
        db.gaps("C1")
            .unwrap()
            .iter()
            .map(|g| (g.from_ledger, g.to_ledger))
            .collect()
    }

    #[test]
    fn recording_the_same_gap_again_adds_nothing() {
        let db = Db::memory();
        db.record_gap("C1", 1000, 6000, "r").unwrap();
        db.record_gap("C1", 1000, 6000, "r").unwrap();
        assert_eq!(ranges(&db), vec![(1000, 6000)]);
    }

    #[test]
    fn overlapping_and_touching_gaps_become_one_range() {
        let db = Db::memory();
        db.record_gap("C1", 1000, 6000, "r").unwrap();
        // A later rescan: the node's oldest ledger moved on, so the range grew.
        db.record_gap("C1", 1000, 9000, "r").unwrap();
        assert_eq!(ranges(&db), vec![(1000, 9000)]);
        // Directly after the range: touches it, so it extends it.
        db.record_gap("C1", 9001, 9500, "r").unwrap();
        assert_eq!(ranges(&db), vec![(1000, 9500)]);
        // Far away: stays separate.
        db.record_gap("C1", 20000, 21000, "r").unwrap();
        assert_eq!(ranges(&db), vec![(1000, 9500), (20000, 21000)]);
        // One range bridging both joins them.
        db.record_gap("C1", 9400, 20100, "r").unwrap();
        assert_eq!(ranges(&db), vec![(1000, 21000)]);
    }

    #[test]
    fn a_gap_with_another_reason_is_not_merged_and_no_ledger_is_in_two() {
        let db = Db::memory();
        db.record_gap("C1", 1, 1000, "a").unwrap();
        db.record_gap("C1", 400, 600, "b").unwrap();
        let got: Vec<_> = db
            .gaps("C1")
            .unwrap()
            .into_iter()
            .map(|g| (g.from_ledger, g.to_ledger, g.reason))
            .collect();
        assert_eq!(
            got,
            vec![
                (1, 399, "a".to_string()),
                (400, 600, "b".to_string()),
                (601, 1000, "a".to_string())
            ]
        );
    }

    #[test]
    fn ledgers_that_were_read_leave_the_gap() {
        for (read, left) in [
            ((100, 200), vec![]),
            ((50, 300), vec![]),
            ((100, 150), vec![(151, 200)]),
            ((150, 200), vec![(100, 149)]),
            ((120, 180), vec![(100, 119), (181, 200)]),
            ((100, 100), vec![(101, 200)]),
            ((201, 300), vec![(100, 200)]),
            ((1, 99), vec![(100, 200)]),
        ] {
            let mut db = Db::memory();
            db.record_gap("C1", 100, 200, "r").unwrap();
            db.record_gap("C2", 100, 200, "r").unwrap();
            db.save_page("C1", &[], None, None, None, Some(read))
                .unwrap();
            assert_eq!(ranges(&db), left, "read {read:?}");
            assert_eq!(db.gaps("C2").unwrap().len(), 1);
        }
    }

    #[test]
    fn gaps_of_different_contracts_stay_apart() {
        let db = Db::memory();
        db.record_gap("C1", 1, 100, "r").unwrap();
        db.record_gap("C2", 1, 100, "r").unwrap();
        assert_eq!(db.gaps("C1").unwrap().len(), 1);
        assert_eq!(db.gaps("C2").unwrap().len(), 1);
    }

    fn add_contract(db: &Db) {
        db.upsert_contract(&ContractRow {
            contract_id: "C1".into(),
            name: "token".into(),
            env: "testnet".into(),
            rpc_url: "https://rpc".into(),
            network_passphrase: "p".into(),
            wasm_hash: None,
            spec: None,
            start_ledger: None,
            cursor: None,
            scanned_through: None,
            active: true,
            note: None,
        })
        .unwrap();
    }

    #[test]
    fn poll_outcomes_are_remembered_and_a_success_clears_the_error() {
        let db = Db::memory();
        add_contract(&db);
        assert_eq!(db.poll_status("C1").unwrap(), PollStatus::default());

        db.record_poll_error("C1", "connection refused").unwrap();
        let failed = db.poll_status("C1").unwrap();
        assert_eq!(failed.last_error.as_deref(), Some("connection refused"));
        assert!(failed.last_poll_at.is_some());
        assert_eq!(failed.last_ok_at, None);

        db.record_poll_ok("C1", 777).unwrap();
        let ok = db.poll_status("C1").unwrap();
        assert_eq!(ok.last_error, None);
        assert_eq!(ok.node_latest_ledger, Some(777));
        assert!(ok.last_ok_at.is_some());
    }

    #[test]
    fn a_v1_database_gains_the_poll_columns_with_its_data_intact() {
        let path = temp_db("v1-to-v2");
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch(SCHEMA_V1).unwrap();
            c.pragma_update(None, "user_version", 1i64).unwrap();
            c.execute(
                "INSERT INTO contracts (contract_id, name, env, rpc_url, network_passphrase, active, registered_at, updated_at) \
                 VALUES ('C1', 'token', 'testnet', 'u', 'p', 1, 1, 1)",
                [],
            )
            .unwrap();
        }
        let db = Db::open(&path).unwrap();
        assert_eq!(db.contract("C1").unwrap().unwrap().name, "token");
        db.record_poll_error("C1", "boom").unwrap();
        assert_eq!(
            db.poll_status("C1").unwrap().last_error.as_deref(),
            Some("boom")
        );
    }

    #[test]
    fn errors_stored_by_older_versions_are_dropped_because_they_may_hold_a_key() {
        let path = temp_db("v2-to-v3");
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch(SCHEMA_V1).unwrap();
            c.execute_batch(
                "ALTER TABLE contracts ADD COLUMN last_poll_at INTEGER;
                 ALTER TABLE contracts ADD COLUMN last_ok_at INTEGER;
                 ALTER TABLE contracts ADD COLUMN last_error TEXT;
                 ALTER TABLE contracts ADD COLUMN node_latest_ledger INTEGER;",
            )
            .unwrap();
            c.pragma_update(None, "user_version", 2i64).unwrap();
            c.execute(
                "INSERT INTO contracts (contract_id, name, env, rpc_url, network_passphrase, active, registered_at, updated_at, last_poll_at, last_error) \
                 VALUES ('C1', 'token', 'testnet', 'https://rpc.example/v1/KEY', 'p', 1, 1, 1, 5, \
                         'getHealth to https://rpc.example/v1/KEY?apikey=SECRET: refused')",
                [],
            )
            .unwrap();
        }
        let db = Db::open(&path).unwrap();
        let status = db.poll_status("C1").unwrap();
        assert_eq!(status.last_error, None);
        // Everything else about the contract is untouched.
        assert_eq!(status.last_poll_at, Some(5));
        assert_eq!(
            db.contract("C1").unwrap().unwrap().rpc_url,
            "https://rpc.example/v1/KEY"
        );
    }

    #[test]
    fn opening_twice_changes_nothing() {
        let path = temp_db("twice");
        drop(Db::open(&path).unwrap());
        let before = user_version(&path);
        drop(Db::open(&path).unwrap());
        assert_eq!(user_version(&path), before);
        assert_eq!(before, MIGRATIONS.len() as i64);
    }

    #[test]
    fn a_database_from_a_newer_version_is_refused_not_damaged() {
        let path = temp_db("newer");
        drop(Db::open(&path).unwrap());
        Connection::open(&path)
            .unwrap()
            .pragma_update(None, "user_version", 99i64)
            .unwrap();
        let err = Db::open(&path).err().expect("must refuse");
        assert!(err.contains("newer stellar-scaffold-indexer"), "{err}");
        assert_eq!(user_version(&path), 99);
    }
}
