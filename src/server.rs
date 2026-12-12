//! A small local HTTP API over the stored events.
//!
//! - `GET /health`
//! - `GET /status[?contract=<name|id>]`
//! - `GET /events?contract=<name|id>[&env=<network>][&name=<declaration>][&after=<id>][&limit=<n>][&order=asc|desc][&all=true]`
//!
//! A contract given by name means its current deployment(s); `all=true`
//! includes earlier deployments of that name. If the name is tracked on
//! several networks (say `local` and `testnet`), `/events` answers 409 and
//! asks for `env`, instead of quietly mixing events of different chains.

use serde_json::{Value, json};
use tiny_http::{Header, Method, Request, Response, Server};

use crate::db::{ContractRow, Db, EventQuery, StoredEvent};

pub const MAX_LIMIT: u32 = 1000;
pub const DEFAULT_LIMIT: u32 = 100;

pub fn serve(server: Server, db: Db) {
    for req in server.incoming_requests() {
        let (status, body) = handle(&db, req.method(), req.url());
        respond(req, status, body);
    }
}

fn respond(req: Request, status: u16, body: Value) {
    let headers = [
        Header::from_bytes("Content-Type", "application/json").unwrap(),
        Header::from_bytes("Access-Control-Allow-Origin", "*").unwrap(),
        Header::from_bytes("Access-Control-Allow-Methods", "GET, OPTIONS").unwrap(),
    ];
    let mut resp = Response::from_string(body.to_string()).with_status_code(status);
    for h in headers {
        resp.add_header(h);
    }
    let _ = req.respond(resp);
}

pub fn handle(db: &Db, method: &Method, url: &str) -> (u16, Value) {
    if *method == Method::Options {
        return (204, Value::Null);
    }
    if *method != Method::Get {
        return (405, json!({ "error": "only GET is supported" }));
    }
    let (path, query) = url.split_once('?').unwrap_or((url, ""));
    let q = parse_query(query);
    let get = |k: &str| q.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str());
    let result = match path.trim_end_matches('/') {
        "" | "/health" => Ok(json!({ "ok": true })),
        "/status" => status(db, get("contract"), get("env")),
        "/events" => events(db, &get),
        _ => Err((404, format!("no route {path}"))),
    };
    match result {
        Ok(v) => (200, v),
        Err((code, msg)) => (code, json!({ "error": msg })),
    }
}

type Res = Result<Value, (u16, String)>;

fn select(
    db: &Db,
    contract: &str,
    all: bool,
    env: Option<&str>,
) -> Result<Vec<ContractRow>, (u16, String)> {
    let rows = db.contracts(false).map_err(|e| (500, e))?;
    let by_id: Vec<ContractRow> = rows
        .iter()
        .filter(|c| c.contract_id == contract)
        .cloned()
        .collect();
    if !by_id.is_empty() {
        return Ok(by_id);
    }
    let by_name: Vec<ContractRow> = rows
        .into_iter()
        .filter(|c| c.name == contract && (all || c.active) && env.is_none_or(|e| c.env == e))
        .collect();
    if by_name.is_empty() {
        return Err((
            404,
            match env {
                Some(e) => format!("no tracked contract named {contract:?} on {e:?}"),
                None => format!("no tracked contract named or with id {contract:?}"),
            },
        ));
    }
    Ok(by_name)
}

/// The networks a set of deployments is spread over, sorted and without repeats.
fn envs_of(rows: &[ContractRow]) -> Vec<String> {
    let mut envs: Vec<String> = rows.iter().map(|c| c.env.clone()).collect();
    envs.sort();
    envs.dedup();
    envs
}

fn status(db: &Db, contract: Option<&str>, get_env: Option<&str>) -> Res {
    let rows = match contract {
        Some(c) => select(db, c, true, get_env)?,
        None => db.contracts(false).map_err(|e| (500, e))?,
    };
    let mut out = Vec::new();
    for c in rows {
        let gaps = db.gaps(&c.contract_id).map_err(|e| (500, e))?;
        let poll = db.poll_status(&c.contract_id).map_err(|e| (500, e))?;
        // How far behind the node the stored history is, as of the last good poll.
        let lag = match (poll.node_latest_ledger, c.scanned_through) {
            (Some(node), Some(done)) => Some(node.saturating_sub(done)),
            _ => None,
        };
        out.push(json!({
            "name": c.name,
            "contractId": c.contract_id,
            "env": c.env,
            "active": c.active,
            "note": c.note,
            "scannedThrough": c.scanned_through,
            "lastPollAt": poll.last_poll_at,
            "lastOkAt": poll.last_ok_at,
            "lastError": poll.last_error,
            "nodeLatestLedger": poll.node_latest_ledger,
            "lagLedgers": lag,
            "eventCount": db.event_count(&c.contract_id).map_err(|e| (500, e))?,
            "gaps": gaps.iter().map(|g| json!({
                "fromLedger": g.from_ledger, "toLedger": g.to_ledger, "reason": g.reason, "detectedAt": g.detected_at,
            })).collect::<Vec<_>>(),
        }));
    }
    Ok(json!({ "contracts": out }))
}

fn events<'a>(db: &Db, get: &dyn Fn(&str) -> Option<&'a str>) -> Res {
    let contract = get("contract").ok_or((
        400,
        "contract is required (a name or a contract id)".to_string(),
    ))?;
    let rows = select(db, contract, get("all") == Some("true"), get("env"))?;
    let envs = envs_of(&rows);
    if envs.len() > 1 {
        return Err((
            409,
            format!(
                "{contract:?} is tracked on several networks ({}); add env=<network> to say which one, or use the contract id",
                envs.join(", ")
            ),
        ));
    }
    let limit = match get("limit") {
        Some(l) => l
            .parse::<u32>()
            .map_err(|_| (400, format!("limit must be a number, got {l:?}")))?,
        None => DEFAULT_LIMIT,
    }
    .clamp(1, MAX_LIMIT);
    let descending = match get("order") {
        None | Some("asc") => false,
        Some("desc") => true,
        Some(o) => return Err((400, format!("order must be asc or desc, got {o:?}"))),
    };
    let names: std::collections::HashMap<String, String> = rows
        .iter()
        .map(|c| (c.contract_id.clone(), c.name.clone()))
        .collect();
    let evs = db
        .events(&EventQuery {
            contract_ids: rows.iter().map(|c| c.contract_id.clone()).collect(),
            name: get("name").map(str::to_string),
            after: get("after").map(str::to_string),
            descending,
            limit,
        })
        .map_err(|e| (500, e))?;
    let next = if evs.len() as u32 == limit {
        evs.last().map(|e| e.id.clone())
    } else {
        None
    };
    Ok(json!({
        "events": evs.iter().map(|e| event_json(e, names.get(&e.contract_id).map(String::as_str).unwrap_or(""))).collect::<Vec<_>>(),
        "next": next,
    }))
}

fn event_json(e: &StoredEvent, contract_name: &str) -> Value {
    json!({
        "id": e.id,
        "ledger": e.ledger,
        "ledgerClosedAt": e.ledger_closed_at,
        "txHash": e.tx_hash,
        "contractId": e.contract_id,
        "contractName": contract_name,
        "successful": e.successful,
        "name": e.name,
        "fields": e.fields,
        "topics": e.topics,
        "data": e.data,
    })
}

fn parse_query(q: &str) -> Vec<(String, String)> {
    q.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (decode(k), decode(v))
        })
        .collect()
}

fn decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => {
                match u8::from_str_radix(
                    std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("zz"),
                    16,
                ) {
                    Ok(b) => {
                        out.push(b);
                        i += 2;
                    }
                    Err(_) => out.push(b'%'),
                }
            }
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::indexer::poll_contract;
    use crate::indexer::tests::{CID, FakeNode, track, transfer_event};
    use crate::rpc::Rpc;

    fn db_with_events() -> Db {
        let mut db = Db::memory();
        track(&db, Some(100));
        let node = FakeNode::new(
            (0..5)
                .map(|i| transfer_event(100 + i, 1, i as i64))
                .collect(),
            50,
            200,
        );
        poll_contract(
            &mut db,
            &node,
            node.health().unwrap(),
            CID,
            1000,
            &mut |_| {},
        )
        .unwrap();
        db
    }

    #[test]
    fn pages_through_events_by_name() {
        let db = db_with_events();
        let (code, v) = handle(
            &db,
            &Method::Get,
            "/events?contract=token&name=Transfer&limit=2",
        );
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["events"].as_array().unwrap().len(), 2);
        assert_eq!(v["events"][0]["fields"]["amount"], "0");
        assert_eq!(v["events"][0]["contractName"], "token");
        let next = v["next"].as_str().unwrap().to_string();
        let (_, v2) = handle(
            &db,
            &Method::Get,
            &format!("/events?contract={CID}&after={next}&limit=10"),
        );
        assert_eq!(v2["events"].as_array().unwrap().len(), 3);
        assert_eq!(v2["next"], Value::Null);
        let (_, d) = handle(
            &db,
            &Method::Get,
            "/events?contract=token&order=desc&limit=1",
        );
        assert_eq!(d["events"][0]["fields"]["amount"], "4");
    }

    #[test]
    fn event_names_match_regardless_of_case() {
        let db = db_with_events();
        for name in ["Transfer", "transfer", "TRANSFER"] {
            let (code, v) = handle(
                &db,
                &Method::Get,
                &format!("/events?contract=token&name={name}"),
            );
            assert_eq!(code, 200, "{v}");
            assert_eq!(v["events"].as_array().unwrap().len(), 5, "name={name}");
        }
        let (_, none) = handle(&db, &Method::Get, "/events?contract=token&name=Mint");
        assert!(none["events"].as_array().unwrap().is_empty());
    }

    #[test]
    fn reports_status_and_errors() {
        let db = db_with_events();
        let (_, s) = handle(&db, &Method::Get, "/status");
        assert_eq!(s["contracts"][0]["eventCount"], 5);
        assert_eq!(s["contracts"][0]["scannedThrough"], 200);
        assert_eq!(handle(&db, &Method::Get, "/events").0, 400);
        assert_eq!(handle(&db, &Method::Get, "/events?contract=nope").0, 404);
        assert_eq!(
            handle(&db, &Method::Get, "/events?contract=token&order=up").0,
            400
        );
        assert_eq!(handle(&db, &Method::Post, "/events").0, 405);
    }

    fn track_same_name_on_another_network(db: &Db) {
        let mut other = db.contract(CID).unwrap().unwrap();
        other.contract_id = "CBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB".into();
        other.env = "local".into();
        other.network_passphrase = "Standalone Network ; February 2017".into();
        other.start_ledger = None;
        other.cursor = None;
        other.scanned_through = None;
        db.upsert_contract(&other).unwrap();
    }

    #[test]
    fn a_name_on_two_networks_is_never_quietly_mixed() {
        let db = db_with_events();
        track_same_name_on_another_network(&db);

        let (code, v) = handle(&db, &Method::Get, "/events?contract=token");
        assert_eq!(code, 409, "{v}");
        let msg = v["error"].as_str().unwrap();
        assert!(
            msg.contains("local") && msg.contains("testnet") && msg.contains("env="),
            "{msg}"
        );

        // Choosing the network works, and each side shows only its own events.
        let (code, v) = handle(&db, &Method::Get, "/events?contract=token&env=testnet");
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["events"].as_array().unwrap().len(), 5);
        let (_, v) = handle(&db, &Method::Get, "/events?contract=token&env=local");
        assert_eq!(v["events"].as_array().unwrap().len(), 0);

        // A contract id is unambiguous without env.
        let (code, _) = handle(&db, &Method::Get, &format!("/events?contract={CID}"));
        assert_eq!(code, 200);

        // An unknown network is a 404, not an empty success.
        assert_eq!(
            handle(&db, &Method::Get, "/events?contract=token&env=mainnet").0,
            404
        );
    }

    #[test]
    fn status_can_be_narrowed_to_one_network() {
        let db = db_with_events();
        track_same_name_on_another_network(&db);
        let (_, all) = handle(&db, &Method::Get, "/status?contract=token");
        assert_eq!(all["contracts"].as_array().unwrap().len(), 2);
        let (_, one) = handle(&db, &Method::Get, "/status?contract=token&env=local");
        assert_eq!(one["contracts"].as_array().unwrap().len(), 1);
        assert_eq!(one["contracts"][0]["env"], "local");
    }

    #[test]
    fn status_shows_whether_the_indexer_is_failing_or_behind() {
        let db = db_with_events();
        let status = |db: &Db| handle(db, &Method::Get, "/status").1["contracts"][0].clone();

        // Nothing polled through the loop yet: no claims either way.
        let s = status(&db);
        assert_eq!(s["lastError"], Value::Null);
        assert_eq!(s["lagLedgers"], Value::Null);

        db.record_poll_error(CID, "getEvents to https://rpc: connection refused")
            .unwrap();
        let s = status(&db);
        assert_eq!(
            s["lastError"],
            "getEvents to https://rpc: connection refused"
        );
        assert!(s["lastPollAt"].is_u64());
        assert_eq!(s["lastOkAt"], Value::Null);

        // A good poll clears the error. The node is at ledger 260 and the
        // stored history reaches 200, so the indexer is 60 ledgers behind.
        db.record_poll_ok(CID, 260).unwrap();
        let s = status(&db);
        assert_eq!(s["lastError"], Value::Null);
        assert_eq!(s["nodeLatestLedger"], 260);
        assert_eq!(s["lagLedgers"], 60);
    }

    #[test]
    fn decodes_query_strings() {
        assert_eq!(decode("a%20b+c"), "a b c");
        assert_eq!(decode("100%"), "100%");
        assert_eq!(
            parse_query("x=1&y=%41"),
            vec![("x".into(), "1".into()), ("y".into(), "A".into())]
        );
    }
}
