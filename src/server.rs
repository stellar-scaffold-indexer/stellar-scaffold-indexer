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

/// Who may talk to the API.
///
/// The server listens on 127.0.0.1 only, but a web page in the user's own
/// browser can still send requests there, and (with a permissive CORS header)
/// read the answers. Two checks stop that:
///
/// - **Host**: the request must be addressed to `localhost`, `127.0.0.1` or
///   `[::1]` on this server's port. A DNS-rebinding page reaches the server
///   under its own domain name, so its `Host` is something else and is
///   refused. (CORS cannot help there: after rebinding the page is
///   same-origin.)
/// - **Origin**: if the browser names the page's origin, it must be a page on
///   this machine (`localhost`, `127.0.0.1`, `[::1]`, `*.localhost`, any
///   port) or one given with `--allow-origin`. Only then is it echoed in
///   `Access-Control-Allow-Origin`, so no other site can read a response.
///
/// Requests with no `Origin` (curl, scripts, a Node client) are fine: only
/// browsers send one, and the Host check already covers them.
pub struct Policy {
    port: u16,
    extra_origins: Vec<String>,
}

/// What to do with a request.
#[derive(Debug, PartialEq)]
pub enum Gate {
    /// Answer it. `allow_origin` is what to put in `Access-Control-Allow-Origin`.
    Allow { allow_origin: Option<String> },
    /// Refuse with 403 and this explanation.
    Deny(String),
}

impl Policy {
    pub fn new(port: u16, extra_origins: &[String]) -> Self {
        Policy {
            port,
            extra_origins: extra_origins.iter().map(|o| normal_origin(o)).collect(),
        }
    }

    pub fn gate(&self, host: Option<&str>, origin: Option<&str>) -> Gate {
        if let Some(h) = host {
            let (name, port) = split_host_port(h.trim());
            let right_port = port.and_then(|p| p.parse::<u16>().ok()) == Some(self.port);
            if !(is_loopback_name(name) && right_port) {
                return Gate::Deny(format!(
                    "this API only answers requests addressed to localhost or 127.0.0.1 on port {}",
                    self.port
                ));
            }
        }
        match origin.map(str::trim) {
            None => Gate::Allow { allow_origin: None },
            Some(o) if self.origin_allowed(o) => Gate::Allow {
                allow_origin: Some(o.to_string()),
            },
            Some(o) => Gate::Deny(format!(
                "the origin {o:?} may not read this API. If it is your frontend, start `serve` with --allow-origin {o}"
            )),
        }
    }

    fn origin_allowed(&self, origin: &str) -> bool {
        if self.extra_origins.contains(&normal_origin(origin)) {
            return true;
        }
        let Some((scheme, rest)) = origin.split_once("://") else {
            return false; // includes the literal "null" of sandboxed pages and file://
        };
        if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")) {
            return false;
        }
        // An origin is scheme://host[:port]: anything more is not an origin.
        if rest.contains(['/', '?', '#', '@']) {
            return false;
        }
        let (name, port) = split_host_port(rest);
        let name = name.to_ascii_lowercase();
        port.is_none_or(|p| p.parse::<u16>().is_ok())
            && (is_loopback_name(&name) || name.ends_with(".localhost"))
    }
}

fn normal_origin(o: &str) -> String {
    o.trim().trim_end_matches('/').to_ascii_lowercase()
}

fn is_loopback_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n == "localhost" || n == "127.0.0.1" || n == "[::1]"
}

/// `host:port` -> (`host`, Some(`port`)); an IPv6 literal keeps its brackets.
fn split_host_port(h: &str) -> (&str, Option<&str>) {
    if h.starts_with('[') {
        return match h.find(']') {
            Some(end) => (&h[..=end], h[end + 1..].strip_prefix(':')),
            None => (h, None),
        };
    }
    match h.rsplit_once(':') {
        Some((name, port)) if port.chars().all(|c| c.is_ascii_digit()) => (name, Some(port)),
        _ => (h, None),
    }
}

fn header_value<'a>(req: &'a Request, name: &str) -> Option<&'a str> {
    req.headers()
        .iter()
        .find(|h| h.field.as_str().as_str().eq_ignore_ascii_case(name))
        .map(|h| h.value.as_str())
}

pub fn serve(server: Server, db: Db, extra_origins: Vec<String>) {
    let port = server
        .server_addr()
        .to_ip()
        .map(|a| a.port())
        .unwrap_or_default();
    let policy = Policy::new(port, &extra_origins);
    for req in server.incoming_requests() {
        let gate = policy.gate(header_value(&req, "Host"), header_value(&req, "Origin"));
        let private_network =
            header_value(&req, "Access-Control-Request-Private-Network").is_some();
        let wanted_headers = header_value(&req, "Access-Control-Request-Headers")
            .filter(|h| {
                // Only header names go back out, never anything else.
                h.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | ',' | ' '))
            })
            .map(str::to_string);
        match gate {
            Gate::Deny(why) => respond(req, 403, json!({ "error": why }), None, false, None),
            Gate::Allow { allow_origin } => {
                let (status, body) = handle(&db, req.method(), req.url());
                respond(
                    req,
                    status,
                    body,
                    allow_origin,
                    private_network,
                    wanted_headers,
                );
            }
        }
    }
}

fn respond(
    req: Request,
    status: u16,
    body: Value,
    allow_origin: Option<String>,
    private_network: bool,
    allow_headers: Option<String>,
) {
    let mut resp = Response::from_string(body.to_string()).with_status_code(status);
    let mut add = |name: &str, value: &str| {
        if let Ok(h) = Header::from_bytes(name, value) {
            resp.add_header(h);
        }
    };
    add("Content-Type", "application/json");
    // The answer depends on who asks, so caches must not share it.
    add("Vary", "Origin");
    if let Some(origin) = allow_origin {
        add("Access-Control-Allow-Origin", &origin);
        add("Access-Control-Allow-Methods", "GET, OPTIONS");
        // The API is read-only, so a page on an allowed origin may send any
        // header it asks for (Content-Type, an API key of its own, ...). Without
        // this a browser refuses such a request after the preflight.
        if let Some(headers) = allow_headers {
            add("Access-Control-Allow-Headers", &headers);
        }
        if private_network {
            // Chrome asks before a public page may reach a private address.
            add("Access-Control-Allow-Private-Network", "true");
        }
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
    let mut evs = db
        .events(&EventQuery {
            contract_ids: rows.iter().map(|c| c.contract_id.clone()).collect(),
            name: get("name").map(str::to_string),
            after: get("after").map(str::to_string),
            descending,
            // One more than asked, to know whether another page follows.
            limit: limit + 1,
        })
        .map_err(|e| (500, e))?;
    let more = evs.len() as u32 > limit;
    evs.truncate(limit as usize);
    let next = evs.last().filter(|_| more).map(|e| e.id.clone());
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

    /// The generated client says `next` is null when there are no more, also
    /// when the last page is exactly full.
    #[test]
    fn a_full_last_page_has_no_next() {
        let db = db_with_events();
        for order in ["asc", "desc"] {
            let (_, v) = handle(
                &db,
                &Method::Get,
                &format!("/events?contract=token&limit=5&order={order}"),
            );
            assert_eq!(v["events"].as_array().unwrap().len(), 5);
            assert_eq!(v["next"], Value::Null, "{order}");
        }
        let (_, v) = handle(&db, &Method::Get, "/events?contract=token&limit=4");
        assert_eq!(v["events"].as_array().unwrap().len(), 4);
        assert_eq!(v["next"], v["events"][3]["id"]);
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

    // ---- who may talk to the API

    fn allowed(origin: &str) -> Gate {
        Policy::new(8787, &[]).gate(Some("127.0.0.1:8787"), Some(origin))
    }

    fn echoed(origin: &str) -> Gate {
        Gate::Allow {
            allow_origin: Some(origin.to_string()),
        }
    }

    #[test]
    fn pages_on_this_machine_may_read_the_api_and_get_their_own_origin_echoed() {
        for o in [
            "http://localhost:5173",
            "http://localhost:3000",
            "http://127.0.0.1:5173",
            "https://localhost:8443",
            "http://[::1]:5173",
            "http://app.localhost:5173",
            "http://LOCALHOST:5173",
            "http://localhost",
        ] {
            assert_eq!(allowed(o), echoed(o), "{o}");
        }
    }

    #[test]
    fn other_sites_and_odd_origins_are_refused() {
        for o in [
            "https://evil.example",
            "http://evil.example:8787",
            "http://localhost.evil.example",
            "http://127.0.0.1.evil.example",
            "https://evil.example/localhost",
            "http://localhost@evil.example",
            "http://localhost:5173/path",
            "http://localhost:notaport",
            "null",
            "file://",
            "ftp://localhost",
            "http://192.168.1.20:5173",
            "http://0.0.0.0:5173",
            "",
        ] {
            assert!(
                matches!(allowed(o), Gate::Deny(_)),
                "{o:?} should be refused"
            );
        }
    }

    #[test]
    fn a_request_without_an_origin_is_fine_and_gets_no_cors_header() {
        let p = Policy::new(8787, &[]);
        assert_eq!(
            p.gate(Some("localhost:8787"), None),
            Gate::Allow { allow_origin: None }
        );
        // HTTP/1.0 clients may send no Host at all; browsers always do.
        assert_eq!(p.gate(None, None), Gate::Allow { allow_origin: None });
    }

    #[test]
    fn a_request_addressed_to_another_name_is_refused_even_from_a_local_origin() {
        let p = Policy::new(8787, &[]);
        for host in [
            "rebind.evil.example:8787",
            "evil.example",
            "localhost.evil.example:8787",
            "127.0.0.1:9999",
            "localhost",
            "localhost:",
            "192.168.1.20:8787",
            "[::1]x:8787",
        ] {
            assert!(
                matches!(
                    p.gate(Some(host), Some("http://localhost:5173")),
                    Gate::Deny(_)
                ),
                "Host {host:?} should be refused"
            );
            assert!(
                matches!(p.gate(Some(host), None), Gate::Deny(_)),
                "{host:?}"
            );
        }
        for host in [
            "localhost:8787",
            "127.0.0.1:8787",
            "[::1]:8787",
            "LocalHost:8787",
        ] {
            assert!(
                matches!(p.gate(Some(host), None), Gate::Allow { .. }),
                "{host}"
            );
        }
    }

    #[test]
    fn an_origin_can_be_allowed_explicitly_and_only_that_one() {
        let p = Policy::new(
            8787,
            &["http://192.168.1.20:5173/".to_string(), "null".to_string()],
        );
        let host = Some("127.0.0.1:8787");
        assert_eq!(
            p.gate(host, Some("http://192.168.1.20:5173")),
            echoed("http://192.168.1.20:5173")
        );
        assert_eq!(p.gate(host, Some("null")), echoed("null"));
        assert!(matches!(
            p.gate(host, Some("http://192.168.1.21:5173")),
            Gate::Deny(_)
        ));
        // The explicit list does not weaken the Host check.
        assert!(matches!(
            p.gate(Some("evil.example:8787"), Some("http://192.168.1.20:5173")),
            Gate::Deny(_)
        ));
    }

    /// What really goes over the wire, from a real listening server.
    #[test]
    fn the_running_server_enforces_the_policy_on_the_wire() {
        use std::io::{Read, Write};
        let server = Server::http(("127.0.0.1", 0)).unwrap();
        let port = server.server_addr().to_ip().unwrap().port();
        let db = Db::memory();
        std::thread::spawn(move || serve(server, db, vec!["http://192.168.1.20:5173".into()]));

        let request = |lines: &[&str]| -> String {
            let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
            s.set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            let mut req = lines.join("\r\n");
            req.push_str("\r\nConnection: close\r\n\r\n");
            s.write_all(req.as_bytes()).unwrap();
            let mut out = String::new();
            let _ = s.read_to_string(&mut out);
            out
        };
        let host = format!("Host: 127.0.0.1:{port}");
        let get = "GET /health HTTP/1.1";
        let acao = "access-control-allow-origin";
        let lower = |s: String| s.to_ascii_lowercase();

        // A local page: allowed, and its own origin is echoed, never `*`.
        let ok = lower(request(&[get, &host, "Origin: http://localhost:5173"]));
        assert!(ok.starts_with("http/1.1 200"), "{ok}");
        assert!(
            ok.contains(&format!("{acao}: http://localhost:5173")),
            "{ok}"
        );
        assert!(!ok.contains(&format!("{acao}: *")), "{ok}");
        assert!(ok.contains("vary: origin"), "{ok}");

        // Any other website: refused, and no header that would let it read the answer.
        let evil = lower(request(&[get, &host, "Origin: https://evil.example"]));
        assert!(evil.starts_with("http/1.1 403"), "{evil}");
        assert!(!evil.contains(acao), "{evil}");
        assert!(evil.contains("--allow-origin"), "{evil}");

        // A page that rebound its own domain to 127.0.0.1: Host gives it away.
        let rebind = lower(request(&[
            get,
            &format!("Host: rebind.evil.example:{port}"),
            "Origin: http://rebind.evil.example:5173",
        ]));
        assert!(rebind.starts_with("http/1.1 403"), "{rebind}");
        assert!(!rebind.contains(acao), "{rebind}");
        let rebind_no_origin = lower(request(&[
            get,
            &format!("Host: rebind.evil.example:{port}"),
        ]));
        assert!(
            rebind_no_origin.starts_with("http/1.1 403"),
            "{rebind_no_origin}"
        );

        // curl, scripts and the Node client send no Origin: fine, and no CORS header.
        let plain = lower(request(&[get, &host]));
        assert!(plain.starts_with("http/1.1 200"), "{plain}");
        assert!(!plain.contains(acao), "{plain}");

        // An explicitly allowed origin.
        let lan = lower(request(&[get, &host, "Origin: http://192.168.1.20:5173"]));
        assert!(
            lan.contains(&format!("{acao}: http://192.168.1.20:5173")),
            "{lan}"
        );

        // Preflight from an allowed page; Chrome's private-network question is answered.
        let pre = lower(request(&[
            "OPTIONS /events HTTP/1.1",
            &host,
            "Origin: http://localhost:5173",
            "Access-Control-Request-Method: GET",
            "Access-Control-Request-Private-Network: true",
        ]));
        assert!(pre.starts_with("http/1.1 204"), "{pre}");
        assert!(
            pre.contains("access-control-allow-private-network: true"),
            "{pre}"
        );
        // A page that sends its own headers (Content-Type, an API key) is allowed
        // to: a real browser refuses the request unless the preflight lists them.
        let pre_headers = lower(request(&[
            "OPTIONS /events HTTP/1.1",
            &host,
            "Origin: http://localhost:5173",
            "Access-Control-Request-Method: GET",
            "Access-Control-Request-Headers: Content-Type, X-Api-Key",
        ]));
        assert!(pre_headers.starts_with("http/1.1 204"), "{pre_headers}");
        assert!(
            pre_headers.contains("access-control-allow-headers: content-type, x-api-key"),
            "{pre_headers}"
        );
        // Without a request for headers none are offered.
        assert!(!pre.contains("access-control-allow-headers"), "{pre}");
        // ...and from a foreign page.
        let pre_evil = lower(request(&[
            "OPTIONS /events HTTP/1.1",
            &host,
            "Origin: https://evil.example",
            "Access-Control-Request-Method: GET",
        ]));
        assert!(pre_evil.starts_with("http/1.1 403"), "{pre_evil}");
    }
}
