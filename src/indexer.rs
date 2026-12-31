//! The polling loop: brings one contract's stored events up to the node's
//! latest ledger, and records — loudly — any ledgers it could not read
//! because the node no longer holds them.
//!
//! Position handling mirrors how stellar-rpc's `getEvents` works:
//!
//! - A request scans one window of at most 10,000 ledgers from its start.
//! - If the window holds more events than the page limit, the response
//!   cursor is the last event's id and the next request continues after it.
//! - Otherwise the cursor marks the end of the window, which has then been
//!   read completely; the next request starts at the following ledger.
//!
//! Before every request the start position is compared with the oldest
//! ledger the node still holds. Anything older is gone from the node, so the
//! skipped range is stored as a gap and reported, instead of being lost
//! without a trace (some providers answer an out-of-range request with an
//! empty success rather than an error, so the error alone cannot be relied on).

use serde_json::{Value, json};
use stellar_xdr::{ReadXdr, ScVal};

use crate::db::{ContractRow, Db, StoredEvent};
use crate::decode::{decode, fit_maps};
use crate::rpc::{Health, Position, RawEvent, Rpc, RpcError, cursor_ledger};
use crate::scval::to_json;
use crate::spec;

/// A tracked contract whose scanned position is this far beyond the node's
/// latest ledger is on a network that was reset (a restarted local
/// quickstart, or a testnet reset).
const RESET_MARGIN: u32 = 10;

/// Why a range was never indexed; shown next to the range in `status`.
pub const GAP_REASON: &str =
    "the RPC node no longer held these ledgers, so events in them were not indexed";

/// How far back the first scan of a contract goes when nobody said where to
/// start: about a month of ledgers, which one round of requests covers. A node
/// that keeps all history would otherwise be read from the first ledger ever.
const FIRST_SCAN_LEDGERS: u32 = 500_000;

/// Why the first scan left older ledgers out; shown like `GAP_REASON`.
pub const NOT_READ_REASON: &str = "older than the first scan goes, so not read yet; `rescan` with --from-ledger, then `sync` or a running `serve`, reads them if the node holds them";

/// Upper bound on requests per contract per poll, so one contract with a
/// long backlog cannot starve the others. The next poll continues.
const MAX_REQUESTS_PER_POLL: usize = 50;

#[derive(Debug, Default, Clone, PartialEq)]
pub struct PollReport {
    /// The node's latest ledger when the poll ended.
    pub latest_ledger: u32,
    pub inserted: usize,
    pub gaps: Vec<(u32, u32)>,
    pub reset: bool,
    pub caught_up: bool,
}

pub fn poll_contract(
    db: &mut Db,
    rpc: &dyn Rpc,
    mut health: Health,
    contract_id: &str,
    limit: u32,
    log: &mut dyn FnMut(String),
) -> Result<PollReport, String> {
    let mut report = PollReport::default();
    let Some(mut c) = db.contract(contract_id)? else {
        return Err(format!("{contract_id} is not tracked"));
    };
    if !c.active {
        return Ok(report);
    }
    if let Some(s) = c.scanned_through
        && s > health.latest_ledger.saturating_add(RESET_MARGIN)
    {
        let note = format!(
            "network reset: the node's latest ledger is {}, but this contract was indexed up to {s}",
            health.latest_ledger
        );
        log(format!(
            "{} ({}): {note}; no longer tracking it",
            c.name,
            short(&c.contract_id)
        ));
        db.set_inactive(&c.contract_id, &note)?;
        report.reset = true;
        return Ok(report);
    }
    let entries = spec::entries_from_section(c.spec.as_deref());
    let decls = spec::events(&entries);

    for _ in 0..MAX_REQUESTS_PER_POLL {
        let (pos, pos_ledger) = match (&c.cursor, c.start_ledger) {
            (Some(cur), _) => match cursor_ledger(cur) {
                Some(l) => (Position::Cursor(cur.clone()), l),
                None => return Err(format!("stored cursor {cur:?} is not a valid event id")),
            },
            (None, Some(s)) => (Position::StartLedger(s), s),
            (None, None) => {
                let s = health
                    .latest_ledger
                    .saturating_sub(FIRST_SCAN_LEDGERS - 1)
                    .max(health.oldest_ledger);
                if s > health.oldest_ledger {
                    let (from, to) = (health.oldest_ledger, s - 1);
                    log(format!(
                        "WARNING {} ({}): the first scan starts at ledger {s}, so ledgers {from}-{to} were not read. To read them: stellar-scaffold-indexer rescan {} --from-ledger {from}, then `sync` (or leave `serve` running)",
                        c.name,
                        short(&c.contract_id),
                        c.contract_id
                    ));
                    db.record_gap(&c.contract_id, from, to, NOT_READ_REASON)?;
                    report.gaps.push((from, to));
                }
                c.start_ledger = Some(s);
                db.set_position(&c.contract_id, Some(s), None)?;
                (Position::StartLedger(s), s)
            }
        };

        if pos_ledger < health.oldest_ledger {
            let (from, to) = (pos_ledger, health.oldest_ledger - 1);
            log(format!(
                "WARNING {} ({}): the RPC node no longer holds ledgers {from}-{to}, so events in them were not indexed",
                c.name,
                short(&c.contract_id)
            ));
            // The stored reason names no ledgers: neighbouring gaps are merged
            // into one range, so numbers in the text would go stale.
            db.record_gap(&c.contract_id, from, to, GAP_REASON)?;
            report.gaps.push((from, to));
            c.cursor = None;
            c.start_ledger = Some(health.oldest_ledger);
            db.set_position(&c.contract_id, c.start_ledger, None)?;
            continue;
        }
        if matches!(pos, Position::StartLedger(_)) && pos_ledger > health.latest_ledger {
            report.caught_up = true;
            break;
        }

        let page = match rpc.get_events(&c.contract_id, &pos, limit) {
            Ok(p) => p,
            Err(RpcError::OutOfRange(msg)) => {
                // The node's range moved since we last asked; refresh it and
                // let the checks above handle the new position.
                let fresh = rpc.health().map_err(|e| e.to_string())?;
                if fresh.oldest_ledger <= pos_ledger && pos_ledger <= fresh.latest_ledger {
                    return Err(format!("getEvents rejected ledger {pos_ledger}: {msg}"));
                }
                health = fresh;
                continue;
            }
            Err(e) => return Err(e.to_string()),
        };
        if let Some(o) = page.oldest_ledger {
            health.oldest_ledger = o;
        }
        health.latest_ledger = page.latest_ledger;

        let stored: Vec<StoredEvent> = page
            .events
            .iter()
            .map(|ev| to_stored(&c.contract_id, ev, &decls, &entries))
            .collect();
        let full = page.events.len() as u32 >= limit;
        let window_end = if full {
            None
        } else {
            // The window's last ledger; if a provider omits the cursor, fall
            // back to the most this request could have covered.
            Some(
                cursor_ledger(&page.cursor)
                    .unwrap_or_else(|| pos_ledger.saturating_add(9_999).min(page.latest_ledger)),
            )
        };
        // The last ledger this page finished. A full page may stop inside a
        // ledger, so that one is not finished yet.
        let finished = match window_end {
            Some(end) => end,
            None => page
                .events
                .last()
                .map_or(0, |ev| ev.ledger.saturating_sub(1)),
        };
        // If the node dropped ledgers while answering, those were not read.
        if pos_ledger < health.oldest_ledger {
            let (from, to) = (pos_ledger, health.oldest_ledger - 1);
            log(format!(
                "WARNING {} ({}): the RPC node dropped ledgers {from}-{to} while answering, so events in them were not indexed",
                c.name,
                short(&c.contract_id)
            ));
            db.record_gap(&c.contract_id, from, to, GAP_REASON)?;
            report.gaps.push((from, to));
        }
        let first = pos_ledger.max(health.oldest_ledger);
        let read = (first <= finished).then_some((first, finished));
        match window_end {
            None => {
                let last = page.events.last().expect("a full page has events");
                c.cursor = Some(if page.cursor.is_empty() {
                    last.id.clone()
                } else {
                    page.cursor.clone()
                });
                c.scanned_through = Some(last.ledger.saturating_sub(1)).max(c.scanned_through);
            }
            Some(end) => {
                c.cursor = None;
                c.start_ledger = Some(end + 1);
                c.scanned_through = Some(end).max(c.scanned_through);
            }
        }
        report.inserted += db.save_page(
            &c.contract_id,
            &stored,
            c.start_ledger,
            c.cursor.as_deref(),
            c.scanned_through,
            read,
        )?;
        if let Some(end) = window_end
            && end >= page.latest_ledger
        {
            report.caught_up = true;
            break;
        }
    }
    report.latest_ledger = health.latest_ledger;
    Ok(report)
}

pub fn to_stored(
    contract_id: &str,
    ev: &RawEvent,
    decls: &[stellar_xdr::ScSpecEventV0],
    spec: &[stellar_xdr::ScSpecEntry],
) -> StoredEvent {
    let topics: Vec<Option<ScVal>> = ev
        .topic
        .iter()
        .map(|t| ScVal::from_xdr_base64(t, crate::scval::limits(t.len())).ok())
        .collect();
    let data = ScVal::from_xdr_base64(&ev.value, crate::scval::limits(ev.value.len())).ok();
    let topics_json = Value::Array(
        topics
            .iter()
            .zip(&ev.topic)
            .map(|(t, raw)| {
                t.as_ref()
                    .map(to_json)
                    .unwrap_or_else(|| json!({ "undecodable": raw }))
            })
            .collect(),
    );
    let data_json = data
        .as_ref()
        .map(to_json)
        .unwrap_or_else(|| json!({ "undecodable": ev.value }));
    let decoded = match (topics.iter().cloned().collect::<Option<Vec<_>>>(), &data) {
        (Some(t), Some(d)) => decode(decls, &t, d),
        _ => None,
    };
    let decoded = decoded.map(|d| fit_maps(d, decls, spec));
    StoredEvent {
        contract_id: contract_id.to_string(),
        id: ev.id.clone(),
        ledger: ev.ledger,
        ledger_closed_at: ev.ledger_closed_at.clone(),
        tx_hash: ev.tx_hash.clone(),
        successful: ev.in_successful_contract_call,
        name: decoded.as_ref().map(|d| d.name.clone()),
        fields: decoded.map(|d| Value::Object(d.fields)),
        topics: topics_json,
        data: data_json,
        topics_xdr: ev.topic.clone(),
        value_xdr: ev.value.clone(),
    }
}

pub fn short(id: &str) -> String {
    if id.len() > 10 {
        format!("{}…{}", &id[..5], &id[id.len() - 4..])
    } else {
        id.to_string()
    }
}

/// Polls every active contract, asking each RPC node for its ledger range
/// once per round. How each contract's poll went is stored, so `status` can
/// tell a stalled indexer from a current one.
/// One contract and how polling it went.
pub type PollResult = (ContractRow, Result<PollReport, String>);

pub fn poll_all(
    db: &mut Db,
    rpc_for: &dyn Fn(&str) -> Box<dyn Rpc>,
    limit: u32,
    log: &mut dyn FnMut(String),
) -> Result<Vec<PollResult>, String> {
    let contracts = db.contracts(true)?;
    let mut out = Vec::new();
    let mut healths: std::collections::HashMap<String, Result<Health, String>> = Default::default();
    for c in contracts {
        let rpc = rpc_for(&c.rpc_url);
        let health = healths
            .entry(c.rpc_url.clone())
            .or_insert_with(|| rpc.health().map_err(|e| e.to_string()))
            .clone();
        let result = match health {
            Ok(h) => poll_contract(db, rpc.as_ref(), h, &c.contract_id, limit, log),
            Err(e) => Err(e),
        };
        match &result {
            Ok(r) if r.reset => {}
            Ok(r) => db.record_poll_ok(&c.contract_id, r.latest_ledger)?,
            Err(e) => db.record_poll_error(&c.contract_id, e)?,
        }
        out.push((c, result));
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::decode::tests::{addr, i128v, sym, transfer_decl};
    use crate::rpc::EventsPage;
    use std::cell::RefCell;
    use stellar_xdr::{Limits, ScSpecEntry, WriteXdr};

    pub const CID: &str = "CB2PWFKIFMJA6XUP2WJCTFC2PA5ZNZ735D6C2UUF556FDAMQK2UQASAY";

    fn toid(ledger: u32, tx: u32, op: u32) -> i64 {
        (i64::from(ledger) << 32) | (i64::from(tx) << 12) | i64::from(op)
    }

    pub fn event_id(ledger: u32, tx: u32, n: u32) -> String {
        format!("{:019}-{:010}", toid(ledger, tx, 0), n)
    }

    pub fn transfer_event(ledger: u32, tx: u32, amount: i64) -> RawEvent {
        RawEvent {
            id: event_id(ledger, tx, 0),
            ledger,
            ledger_closed_at: "2026-12-11T00:00:00Z".into(),
            tx_hash: format!("{ledger:064x}"),
            in_successful_contract_call: true,
            topic: [sym("transfer"), addr(1), addr(2)]
                .iter()
                .map(|t| t.to_xdr_base64(Limits::none()).unwrap())
                .collect(),
            value: i128v(amount).to_xdr_base64(Limits::none()).unwrap(),
        }
    }

    /// Behaves like stellar-rpc's getEvents: windows of at most 10,000
    /// ledgers, the last event's id as cursor on a full page, the end of the
    /// window as cursor otherwise, and an error (or, with `silent`, an empty
    /// success) for positions outside the held range.
    pub struct FakeNode {
        pub events: Vec<RawEvent>,
        pub oldest: u32,
        pub latest: u32,
        pub silent: bool,
        pub requests: RefCell<u32>,
        /// When set, every call fails like an unreachable node.
        pub down: std::cell::Cell<bool>,
        /// What `contract_code` answers; `None` means "no such contract".
        pub code: Option<crate::rpc::ContractCode>,
    }

    impl FakeNode {
        pub fn new(events: Vec<RawEvent>, oldest: u32, latest: u32) -> Self {
            let mut events = events;
            events.sort_by(|a, b| a.id.cmp(&b.id));
            FakeNode {
                events,
                oldest,
                latest,
                silent: false,
                requests: RefCell::new(0),
                down: std::cell::Cell::new(false),
                code: None,
            }
        }
    }

    impl Rpc for FakeNode {
        fn contract_code(&self, contract_id: &str) -> Result<crate::rpc::ContractCode, RpcError> {
            self.code.clone().ok_or_else(|| {
                RpcError::Other(format!("contract {contract_id} not found on this network"))
            })
        }

        fn health(&self) -> Result<Health, RpcError> {
            if self.down.get() {
                return Err(RpcError::Other(
                    "getHealth to fake: connection refused".into(),
                ));
            }
            Ok(Health {
                oldest_ledger: self.oldest,
                latest_ledger: self.latest,
            })
        }

        fn get_events(&self, _c: &str, pos: &Position, limit: u32) -> Result<EventsPage, RpcError> {
            *self.requests.borrow_mut() += 1;
            if self.down.get() {
                return Err(RpcError::Other(
                    "getEvents to fake: connection refused".into(),
                ));
            }
            let (start_ledger, after): (u32, Option<&str>) = match pos {
                Position::StartLedger(l) => (*l, None),
                Position::Cursor(c) => (cursor_ledger(c).unwrap(), Some(c.as_str())),
            };
            if start_ledger < self.oldest || start_ledger > self.latest {
                if self.silent {
                    return Ok(EventsPage {
                        events: vec![],
                        cursor: String::new(),
                        latest_ledger: self.latest,
                        oldest_ledger: None,
                    });
                }
                return Err(RpcError::OutOfRange(format!(
                    "startLedger must be within the ledger range: {} - {}",
                    self.oldest, self.latest
                )));
            }
            let end = (start_ledger + 10_000).min(self.latest + 1);
            let results: Vec<RawEvent> = self
                .events
                .iter()
                .filter(|e| {
                    e.ledger >= start_ledger
                        && e.ledger < end
                        && after.is_none_or(|a| e.id.as_str() > a)
                })
                .take(limit as usize)
                .cloned()
                .collect();
            let cursor = if results.len() as u32 == limit {
                results.last().unwrap().id.clone()
            } else {
                format!("{:019}-{:010}", toid(end - 1, 0xFFFFF, 0xFFF), u32::MAX)
            };
            Ok(EventsPage {
                events: results,
                cursor,
                latest_ledger: self.latest,
                oldest_ledger: Some(self.oldest),
            })
        }
    }

    pub fn track(db: &Db, start: Option<u32>) {
        let spec = ScSpecEntry::EventV0(transfer_decl())
            .to_xdr(Limits::none())
            .unwrap();
        db.upsert_contract(&ContractRow {
            contract_id: CID.into(),
            name: "token".into(),
            env: "testnet".into(),
            rpc_url: "fake".into(),
            network_passphrase: "Test SDF Network ; September 2015".into(),
            wasm_hash: None,
            spec: Some(spec),
            start_ledger: start,
            cursor: None,
            scanned_through: None,
            active: true,
            note: None,
        })
        .unwrap();
    }

    fn poll(db: &mut Db, node: &FakeNode, limit: u32) -> PollReport {
        let mut logs = Vec::new();
        poll_contract(db, node, node.health().unwrap(), CID, limit, &mut |l| {
            logs.push(l)
        })
        .unwrap()
    }

    fn all(db: &Db) -> Vec<StoredEvent> {
        db.events(&crate::db::EventQuery {
            contract_ids: vec![CID.into()],
            limit: 100_000,
            ..Default::default()
        })
        .unwrap()
    }

    /// Lets a test keep control of a fake node that `poll_all` also uses.
    pub(crate) struct Shared(pub std::rc::Rc<FakeNode>);
    impl Rpc for Shared {
        fn contract_code(&self, id: &str) -> Result<crate::rpc::ContractCode, RpcError> {
            self.0.contract_code(id)
        }
        fn health(&self) -> Result<Health, RpcError> {
            self.0.health()
        }
        fn get_events(&self, c: &str, pos: &Position, limit: u32) -> Result<EventsPage, RpcError> {
            self.0.get_events(c, pos, limit)
        }
    }

    #[test]
    fn a_down_node_is_recorded_and_recovery_clears_it() {
        let node = std::rc::Rc::new(FakeNode::new(
            (0..3)
                .map(|i| transfer_event(1_000 + i, 1, i as i64))
                .collect(),
            500,
            2_000,
        ));
        let mut db = Db::memory();
        track(&db, Some(900));
        let shared = node.clone();
        let rpc_for = move |_: &str| -> Box<dyn Rpc> { Box::new(Shared(shared.clone())) };

        node.down.set(true);
        let results = poll_all(&mut db, &rpc_for, 100, &mut |_| {}).unwrap();
        assert!(results[0].1.is_err());
        let s = db.poll_status(CID).unwrap();
        assert!(
            s.last_error
                .as_deref()
                .unwrap()
                .contains("connection refused"),
            "{s:?}"
        );
        assert_eq!(s.last_ok_at, None);
        assert_eq!(all(&db).len(), 0);

        node.down.set(false);
        poll_all(&mut db, &rpc_for, 100, &mut |_| {}).unwrap();
        let s = db.poll_status(CID).unwrap();
        assert_eq!(s.last_error, None);
        assert_eq!(s.node_latest_ledger, Some(2_000));
        assert!(s.last_ok_at.is_some());
        assert_eq!(all(&db).len(), 3);
    }

    #[test]
    fn indexes_every_event_across_windows_and_pages() {
        // 3 windows of ledgers, and a ledger with more events than a page.
        let mut evs: Vec<RawEvent> = (0..30)
            .map(|i| transfer_event(1_000 + i * 1_000, 1, i as i64))
            .collect();
        evs.extend((0..7).map(|tx| transfer_event(12_345, tx + 2, 100)));
        let node = FakeNode::new(evs, 500, 32_000);
        let mut db = Db::memory();
        track(&db, Some(900));
        let r = poll(&mut db, &node, 3);
        assert!(r.caught_up, "{r:?}");
        assert_eq!(r.inserted, 37);
        assert!(r.gaps.is_empty());
        let stored = all(&db);
        assert_eq!(stored.len(), 37);
        assert_eq!(stored[0].name.as_deref(), Some("Transfer"));
        assert_eq!(stored[0].fields.as_ref().unwrap()["amount"], json!("0"));
        let c = db.contract(CID).unwrap().unwrap();
        assert_eq!(c.scanned_through, Some(32_000));
        assert_eq!(c.start_ledger, Some(32_001));
    }

    #[test]
    fn resumes_after_restart_without_duplicates_or_misses() {
        let mut node = FakeNode::new(
            (0..5).map(|i| transfer_event(100 + i, 1, 1)).collect(),
            50,
            104,
        );
        let mut db = Db::memory();
        track(&db, Some(100));
        assert_eq!(poll(&mut db, &node, 1000).inserted, 5);
        // New ledgers close while we are "down"; polling again picks up only those.
        node.events
            .extend((0..3).map(|i| transfer_event(105 + i, 1, 2)));
        node.latest = 120;
        let r = poll(&mut db, &node, 1000);
        assert_eq!(r.inserted, 3);
        assert_eq!(all(&db).len(), 8);
        // Nothing new: no inserts, still caught up.
        let r = poll(&mut db, &node, 1000);
        assert_eq!((r.inserted, r.caught_up), (0, true));
    }

    #[test]
    fn records_a_gap_when_history_fell_out_of_retention() {
        let node = FakeNode::new(
            vec![
                transfer_event(150, 1, 1),
                transfer_event(300, 1, 2),
                transfer_event(400, 1, 3),
            ],
            250,
            500,
        );
        let mut db = Db::memory();
        track(&db, Some(100));
        let r = poll(&mut db, &node, 1000);
        assert_eq!(r.gaps, vec![(100, 249)]);
        assert_eq!(r.inserted, 2);
        let gaps = db.gaps(CID).unwrap();
        assert_eq!((gaps[0].from_ledger, gaps[0].to_ledger), (100, 249));
    }

    fn gap_ranges(db: &Db) -> Vec<(u32, u32)> {
        db.gaps(CID)
            .unwrap()
            .iter()
            .map(|g| (g.from_ledger, g.to_ledger))
            .collect()
    }

    #[test]
    fn a_rescan_that_finds_the_missing_history_clears_the_gap() {
        let mut node = FakeNode::new(
            vec![transfer_event(150, 1, 1), transfer_event(300, 1, 2)],
            250,
            500,
        );
        let mut db = Db::memory();
        track(&db, Some(100));
        poll(&mut db, &node, 1000);
        assert_eq!(gap_ranges(&db), vec![(100, 249)]);
        // Later the contract is read from a node that keeps more history.
        node.oldest = 180;
        db.set_position(CID, Some(100), None).unwrap();
        poll(&mut db, &node, 1000);
        assert_eq!(gap_ranges(&db), vec![(100, 179)], "only what was read");
        node.oldest = 2;
        db.set_position(CID, Some(100), None).unwrap();
        poll(&mut db, &node, 1000);
        assert_eq!(gap_ranges(&db), vec![]);
        assert_eq!(all(&db).len(), 2);
    }

    #[test]
    fn a_page_that_stops_inside_a_ledger_does_not_clear_that_ledger() {
        // Three events in ledger 200: a page of two leaves it unfinished.
        let mut node = FakeNode::new(
            (0..3).map(|tx| transfer_event(200, tx + 1, 1)).collect(),
            100,
            400,
        );
        let mut db = Db::memory();
        track(&db, Some(100));
        db.record_gap(CID, 100, 300, GAP_REASON).unwrap();
        let first = node
            .get_events(CID, &Position::StartLedger(100), 2)
            .unwrap();
        // The node goes away after the first page.
        struct OnePage(std::cell::RefCell<Option<EventsPage>>);
        impl Rpc for OnePage {
            fn contract_code(&self, _: &str) -> Result<crate::rpc::ContractCode, RpcError> {
                unreachable!()
            }
            fn health(&self) -> Result<Health, RpcError> {
                unreachable!()
            }
            fn get_events(&self, _: &str, _: &Position, _: u32) -> Result<EventsPage, RpcError> {
                self.0
                    .borrow_mut()
                    .take()
                    .ok_or_else(|| RpcError::Other("gone".into()))
            }
        }
        let one = OnePage(std::cell::RefCell::new(Some(first)));
        let health = node.health().unwrap();
        assert!(poll_contract(&mut db, &one, health, CID, 2, &mut |_| {}).is_err());
        assert_eq!(gap_ranges(&db), vec![(200, 300)]);
        // It comes back, but no longer holds the ledger we stopped in.
        node.oldest = 250;
        poll(&mut db, &node, 2);
        assert_eq!(gap_ranges(&db), vec![(200, 249)]);
    }

    #[test]
    fn ledgers_the_node_drops_while_answering_become_a_gap() {
        let mut node = FakeNode::new(vec![], 150, 400);
        let health = Health {
            oldest_ledger: 100,
            latest_ledger: 400,
        };
        let mut db = Db::memory();
        track(&db, Some(100));
        // The answer to the request from 100 says the node now starts at 150.
        struct Moved<'a>(&'a FakeNode);
        impl Rpc for Moved<'_> {
            fn contract_code(&self, c: &str) -> Result<crate::rpc::ContractCode, RpcError> {
                self.0.contract_code(c)
            }
            fn health(&self) -> Result<Health, RpcError> {
                self.0.health()
            }
            fn get_events(&self, c: &str, _: &Position, l: u32) -> Result<EventsPage, RpcError> {
                self.0.get_events(c, &Position::StartLedger(150), l)
            }
        }
        node.silent = false;
        poll_contract(&mut db, &Moved(&node), health, CID, 10, &mut |_| {}).unwrap();
        assert_eq!(gap_ranges(&db), vec![(100, 149)]);
    }

    #[test]
    fn the_first_scan_of_a_full_history_node_is_bounded_and_says_so() {
        let node = FakeNode::new(
            vec![transfer_event(10, 1, 1), transfer_event(65_900_000, 1, 2)],
            2,
            66_000_000,
        );
        let mut db = Db::memory();
        track(&db, None);
        let mut logs = vec![];
        let health = node.health().unwrap();
        let r = poll_contract(&mut db, &node, health, CID, 1000, &mut |l| logs.push(l)).unwrap();
        assert!(r.caught_up, "one round is enough: {r:?}");
        assert_eq!(*node.requests.borrow(), 50);
        assert_eq!(r.inserted, 1);
        assert_eq!(gap_ranges(&db), vec![(2, 65_500_000)]);
        assert_eq!(db.gaps(CID).unwrap()[0].reason, NOT_READ_REASON);
        assert!(
            logs[0].contains(&format!("rescan {CID} --from-ledger 2")),
            "{logs:?}"
        );
    }

    #[test]
    fn what_the_first_scan_left_out_is_read_after_a_rescan() {
        let node = FakeNode::new(
            vec![transfer_event(10, 1, 1), transfer_event(900_000, 1, 2)],
            2,
            1_200_000,
        );
        let mut db = Db::memory();
        track(&db, None);
        let mut logs = vec![];
        let health = node.health().unwrap();
        poll_contract(&mut db, &node, health, CID, 1000, &mut |l| logs.push(l)).unwrap();
        assert_eq!(all(&db).len(), 1, "the old event is skipped at first");
        assert!(logs[0].contains("then `sync`"), "{logs:?}");

        // `rescan --from-ledger 2` only moves the position: nothing is read yet.
        db.set_position(CID, Some(2), None).unwrap();
        assert_eq!(all(&db).len(), 1);
        // One poll covers 500,000 ledgers, so this range needs more than one.
        assert!(!poll(&mut db, &node, 1000).caught_up);
        assert_eq!(all(&db).len(), 2, "the old event is read");
        assert_eq!(gap_ranges(&db), vec![(500_002, 700_000)]);
        poll(&mut db, &node, 1000);
        assert_eq!(gap_ranges(&db), vec![]);
    }

    #[test]
    fn a_start_somebody_chose_is_not_moved_and_a_short_history_is_read_whole() {
        let node = FakeNode::new(vec![], 2, 66_000_000);
        let mut db = Db::memory();
        track(&db, Some(1_000));
        poll(&mut db, &node, 1000);
        assert_eq!(gap_ranges(&db), vec![]);
        assert_eq!(
            db.contract(CID).unwrap().unwrap().start_ledger,
            Some(501_000)
        );

        // Exactly as much history as the first scan reads: nothing is left out.
        let node = FakeNode::new(vec![transfer_event(2, 1, 1)], 2, 500_001);
        let mut db = Db::memory();
        track(&db, None);
        let r = poll(&mut db, &node, 1000);
        assert!(r.caught_up);
        assert_eq!((r.inserted, gap_ranges(&db)), (1, vec![]));
    }

    #[test]
    fn detects_the_gap_even_when_the_node_answers_out_of_range_with_success() {
        let mut node = FakeNode::new(vec![transfer_event(300, 1, 2)], 250, 500);
        node.silent = true;
        let mut db = Db::memory();
        track(&db, Some(100));
        let r = poll(&mut db, &node, 1000);
        assert_eq!(r.gaps, vec![(100, 249)]);
        assert_eq!(r.inserted, 1);
    }

    #[test]
    fn a_mid_window_cursor_that_expires_is_a_gap_from_its_ledger() {
        let evs: Vec<RawEvent> = (0..4)
            .map(|tx| transfer_event(200, tx + 1, 1))
            .chain([transfer_event(600, 1, 9)])
            .collect();
        let mut node = FakeNode::new(evs, 100, 700);
        let mut db = Db::memory();
        track(&db, Some(100));
        // Stop after one full page: leave a cursor inside ledger 200.
        let mut logs = vec![];
        let page = node
            .get_events(CID, &Position::StartLedger(100), 2)
            .unwrap();
        let stored: Vec<_> = page
            .events
            .iter()
            .map(|e| to_stored(CID, e, &[], &[]))
            .collect();
        db.save_page(CID, &stored, Some(100), Some(&page.cursor), Some(199), None)
            .unwrap();
        // Retention moves past ledger 200 before we poll again.
        node.oldest = 300;
        let r = poll_contract(&mut db, &node, node.health().unwrap(), CID, 2, &mut |l| {
            logs.push(l)
        })
        .unwrap();
        assert_eq!(r.gaps, vec![(200, 299)]);
        assert_eq!(r.inserted, 1);
        assert!(logs.iter().any(|l| l.starts_with("WARNING")));
    }

    #[test]
    fn stops_tracking_on_network_reset() {
        let node = FakeNode::new(vec![], 1, 40);
        let mut db = Db::memory();
        track(&db, Some(1));
        db.save_page(CID, &[], Some(5_001), None, Some(5_000), None)
            .unwrap();
        let r = poll(&mut db, &node, 1000);
        assert!(r.reset);
        let c = db.contract(CID).unwrap().unwrap();
        assert!(!c.active);
        assert!(c.note.unwrap().starts_with("network reset"));
        assert_eq!(*node.requests.borrow(), 0);
    }

    #[test]
    fn unknown_start_begins_at_oldest_without_a_gap() {
        let node = FakeNode::new(vec![transfer_event(300, 1, 2)], 250, 500);
        let mut db = Db::memory();
        track(&db, None);
        let r = poll(&mut db, &node, 1000);
        assert!(r.gaps.is_empty());
        assert_eq!(r.inserted, 1);
    }

    /// An empty map looks the same whatever its keys are. Keyed by anything
    /// but text it is a list of pairs in the generated types, so it must be
    /// stored as one, wherever in the event it sits.
    #[test]
    fn an_empty_map_keyed_by_addresses_is_stored_as_an_empty_list() {
        use crate::decode::tests::{decl, param};
        use stellar_xdr::{
            ScMap, ScMapEntry, ScSpecEventDataFormat, ScSpecTypeDef as T, ScSpecTypeMap,
            ScSpecTypeOption, ScSpecTypeUdt, ScSpecTypeVec, ScSpecUdtStructFieldV0,
            ScSpecUdtStructV0, ScSpecUdtUnionCaseTupleV0, ScSpecUdtUnionCaseV0, ScSpecUdtUnionV0,
            ScVec,
        };
        let by = |key: T| {
            T::Map(Box::new(ScSpecTypeMap {
                key_type: Box::new(key),
                value_type: Box::new(T::U32),
            }))
        };
        let udt = |name: &str| {
            T::Udt(ScSpecTypeUdt {
                name: name.try_into().unwrap(),
            })
        };
        let list = |of: T| {
            T::Vec(Box::new(ScSpecTypeVec {
                element_type: Box::new(of),
            }))
        };
        let spec = [
            ScSpecEntry::UdtStructV0(ScSpecUdtStructV0 {
                doc: "".try_into().unwrap(),
                lib: "".try_into().unwrap(),
                name: "Book".try_into().unwrap(),
                fields: vec![ScSpecUdtStructFieldV0 {
                    doc: "".try_into().unwrap(),
                    name: "holders".try_into().unwrap(),
                    type_: by(T::Address),
                }]
                .try_into()
                .unwrap(),
            }),
            ScSpecEntry::UdtUnionV0(ScSpecUdtUnionV0 {
                doc: "".try_into().unwrap(),
                lib: "".try_into().unwrap(),
                name: "Pick".try_into().unwrap(),
                cases: vec![ScSpecUdtUnionCaseV0::TupleV0(ScSpecUdtUnionCaseTupleV0 {
                    doc: "".try_into().unwrap(),
                    name: "Held".try_into().unwrap(),
                    type_: vec![by(T::Address)].try_into().unwrap(),
                })]
                .try_into()
                .unwrap(),
            }),
        ];
        let ev = decl(
            "Snapshot",
            &["snapshot"],
            vec![
                param("balances", by(T::Address), false),
                param("tags", by(T::Symbol), false),
                param("book", udt("Book"), false),
                param("pick", udt("Pick"), false),
                param(
                    "later",
                    T::Option(Box::new(ScSpecTypeOption {
                        value_type: Box::new(list(by(T::U32))),
                    })),
                    false,
                ),
            ],
            ScSpecEventDataFormat::Map,
        );
        let map = |entries: Vec<(&str, ScVal)>| {
            let entries: Vec<ScMapEntry> = entries
                .into_iter()
                .map(|(k, val)| ScMapEntry { key: sym(k), val })
                .collect();
            ScVal::Map(Some(ScMap(entries.try_into().unwrap())))
        };
        let seq = |items: Vec<ScVal>| ScVal::Vec(Some(ScVec(items.try_into().unwrap())));
        let empty = || map(vec![]);
        // Keys in the order the network keeps them.
        let data = map(vec![
            ("balances", empty()),
            ("book", map(vec![("holders", empty())])),
            ("later", seq(vec![empty()])),
            ("pick", seq(vec![sym("Held"), empty()])),
            ("tags", empty()),
        ]);
        let mut raw = transfer_event(100, 1, 1);
        raw.topic = vec![sym("snapshot").to_xdr_base64(Limits::none()).unwrap()];
        raw.value = data.to_xdr_base64(Limits::none()).unwrap();

        let stored = to_stored(CID, &raw, &[ev], &spec);

        assert_eq!(
            stored.fields.expect("decodes"),
            serde_json::json!({
                "balances": [],
                "book": { "holders": [] },
                "later": [[]],
                "pick": ["Held", []],
                "tags": {},
            })
        );
    }

    #[test]
    fn undecodable_events_are_kept_raw() {
        let mut ev = transfer_event(300, 1, 2);
        ev.topic = vec![sym("other").to_xdr_base64(Limits::none()).unwrap()];
        let s = to_stored(CID, &ev, &[transfer_decl()], &[]);
        assert_eq!(s.name, None);
        assert_eq!(s.topics, json!(["other"]));
        assert_eq!(s.data, json!("2"));
    }
}
