//! The two Stellar RPC methods the indexer needs: `getHealth` (to learn the
//! ledger range the node still holds) and `getEvents`.

use std::time::Duration;

use std::str::FromStr;

use serde::Deserialize;
use serde_json::{Value, json};
use stellar_xdr::{
    ContractDataDurability, ContractExecutable, LedgerEntryData, LedgerKey, LedgerKeyContractCode,
    LedgerKeyContractData, Limits, ReadXdr, ScAddress, ScVal, WriteXdr,
};

/// Largest page we ask for. Nodes cap `limit` (10,000 on stellar-rpc's
/// default); 1,000 keeps responses small.
pub const PAGE_LIMIT: u32 = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Health {
    pub oldest_ledger: u32,
    pub latest_ledger: u32,
}

#[derive(Debug, Clone)]
pub enum Position {
    /// Scan from this ledger (inclusive).
    StartLedger(u32),
    /// Continue after this cursor (an event id, or the end-of-window cursor
    /// the node returned).
    Cursor(String),
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawEvent {
    pub id: String,
    pub ledger: u32,
    #[serde(default)]
    pub ledger_closed_at: String,
    #[serde(default)]
    pub tx_hash: String,
    #[serde(default = "yes")]
    pub in_successful_contract_call: bool,
    #[serde(default)]
    pub topic: Vec<String>,
    #[serde(default)]
    pub value: String,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventsPage {
    #[serde(default)]
    pub events: Vec<RawEvent>,
    #[serde(default)]
    pub cursor: String,
    pub latest_ledger: u32,
    #[serde(default)]
    pub oldest_ledger: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RpcError {
    /// The requested position is outside the ledgers the node holds.
    OutOfRange(String),
    Other(String),
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            // Whatever the message says, an RPC URL in it is shown without
            // its path, query or credentials.
            RpcError::OutOfRange(m) | RpcError::Other(m) => f.write_str(&crate::redact::in_text(m)),
        }
    }
}

/// What a deployed contract runs.
#[derive(Debug, Clone, PartialEq)]
pub enum ContractCode {
    Wasm(Vec<u8>),
    /// A built-in Stellar Asset Contract: no Wasm, so no event spec.
    StellarAsset,
    /// Any other kind of executable; the text says which.
    Other(String),
}

pub trait Rpc {
    fn health(&self) -> Result<Health, RpcError>;
    /// The code a contract id runs, read from the node's ledger state.
    fn contract_code(&self, contract_id: &str) -> Result<ContractCode, RpcError>;
    fn get_events(
        &self,
        contract_id: &str,
        pos: &Position,
        limit: u32,
    ) -> Result<EventsPage, RpcError>;
}

/// How many times one call is tried before giving up.
const MAX_ATTEMPTS: u32 = 4;
/// First wait between attempts; it doubles each time.
const BASE_DELAY: Duration = Duration::from_millis(500);
/// No single wait is longer than this, even if the node asks for more.
const MAX_DELAY: Duration = Duration::from_secs(60);

pub struct HttpRpc {
    url: String,
    /// Sent with every request (an API key, for instance). Never logged,
    /// never part of an error message.
    headers: Vec<(String, String)>,
    agent: ureq::Agent,
    base_delay: Duration,
    max_delay: Duration,
}

/// The outcome of one HTTP attempt.
enum Attempt {
    /// A final answer, good or bad: retrying would not change it.
    Done(Result<Value, RpcError>),
    /// A temporary failure: the same request may work shortly.
    Retry {
        why: String,
        retry_after: Option<Duration>,
    },
}

impl HttpRpc {
    pub fn new(url: &str) -> Self {
        Self::with_backoff(url, BASE_DELAY, MAX_DELAY)
    }

    pub fn with_backoff(url: &str, base_delay: Duration, max_delay: Duration) -> Self {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(30)))
            // Never follow a redirect: it would send the configured RPC
            // headers (an API key) to whatever host the answer names. A 3xx
            // is reported as an error instead.
            .max_redirects(0)
            .max_redirects_will_error(false)
            // Read 429 and 5xx answers ourselves so their headers can be used.
            .http_status_as_error(false)
            .build()
            .into();
        HttpRpc {
            url: url.to_string(),
            headers: Vec::new(),
            agent,
            base_delay,
            max_delay,
        }
    }

    /// The node's address as it may be printed: no credentials, path or query.
    fn shown(&self) -> String {
        crate::redact::url(&self.url)
    }

    /// The same client, sending these headers with every request.
    pub fn with_headers(mut self, headers: Vec<(String, String)>) -> Self {
        self.headers = headers;
        self
    }

    fn call(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
        let mut last = String::new();
        for attempt in 0..MAX_ATTEMPTS {
            match self.once(method, &body) {
                Attempt::Done(r) => return r,
                Attempt::Retry { why, retry_after } => {
                    last = why;
                    if attempt + 1 < MAX_ATTEMPTS {
                        std::thread::sleep(retry_delay(
                            attempt,
                            retry_after,
                            self.base_delay,
                            self.max_delay,
                        ));
                    }
                }
            }
        }
        Err(RpcError::Other(format!(
            "{method} to {}: {last} (gave up after {MAX_ATTEMPTS} attempts)",
            self.shown()
        )))
    }

    fn once(&self, method: &str, body: &Value) -> Attempt {
        let mut request = self.agent.post(&self.url);
        for (name, value) in &self.headers {
            request = request.header(name.as_str(), value.as_str());
        }
        let mut resp = match request.send_json(body) {
            Ok(r) => r,
            // A malformed URL or header will not get better by waiting. The
            // message never includes the header values.
            // The library's text repeats the URL, which may hold a key: it is
            // not passed on.
            Err(ureq::Error::BadUri(_)) => {
                return Attempt::Done(Err(RpcError::Other(format!(
                    "{method}: the RPC URL ({}) is not valid; check it. It is not printed in full because it may contain a key",
                    self.shown()
                ))));
            }
            Err(ureq::Error::Http(_)) => {
                return Attempt::Done(Err(RpcError::Other(format!(
                    "{method} to {}: the request is not valid (check the RPC headers in the Scaffold config)",
                    self.shown()
                ))));
            }
            // Connection refused, DNS, timeout, reset: the node may be restarting.
            Err(e) => {
                return Attempt::Retry {
                    why: e.to_string(),
                    retry_after: None,
                };
            }
        };
        let status = resp.status().as_u16();
        if matches!(status, 408 | 425 | 429 | 500 | 502 | 503 | 504) {
            let retry_after = resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<u64>().ok())
                .map(Duration::from_secs);
            let why = if status == 429 {
                "rate limited (HTTP 429)".to_string()
            } else {
                format!("HTTP {status}")
            };
            return Attempt::Retry { why, retry_after };
        }
        if !(200..300).contains(&status) {
            let hint = if (300..400).contains(&status) {
                " (redirects are not followed, so that RPC headers only go to the configured URL; use the final URL)"
            } else {
                ""
            };
            return Attempt::Done(Err(RpcError::Other(format!(
                "{method} to {}: HTTP {status}{hint}",
                self.shown()
            ))));
        }
        let v: Value = match resp.body_mut().read_json() {
            Ok(v) => v,
            // The connection broke or timed out while the body was arriving
            // (large getEvents pages are the usual case): the node may be fine.
            Err(ureq::Error::Json(e)) if e.is_io() => {
                return Attempt::Retry {
                    why: format!("the response was cut off ({e})"),
                    retry_after: None,
                };
            }
            Err(
                e @ (ureq::Error::Io(_) | ureq::Error::Timeout(_) | ureq::Error::ConnectionFailed),
            ) => {
                return Attempt::Retry {
                    why: format!("the response was cut off ({e})"),
                    retry_after: None,
                };
            }
            Err(e) => {
                return Attempt::Done(Err(RpcError::Other(format!(
                    "{method}: unreadable response: {e}"
                ))));
            }
        };
        if let Some(err) = v.get("error") {
            let msg = err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("unknown error")
                .to_string();
            return Attempt::Done(Err(classify(method, msg)));
        }
        Attempt::Done(
            v.get("result")
                .cloned()
                .ok_or_else(|| RpcError::Other(format!("{method}: response has no result"))),
        )
    }
}

/// How long to wait before attempt `attempt + 1`: the node's `Retry-After`
/// if it gave one (in seconds), otherwise `base` doubled per attempt plus up
/// to 25% jitter so several indexers do not retry in lockstep. Never more
/// than `max`.
pub fn retry_delay(
    attempt: u32,
    retry_after: Option<Duration>,
    base: Duration,
    max: Duration,
) -> Duration {
    if let Some(d) = retry_after {
        return d.min(max);
    }
    let exp = base.saturating_mul(1u32 << attempt.min(16)).min(max);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let jitter = exp.mul_f64(f64::from(nanos % 251) / 1000.0);
    exp.saturating_add(jitter).min(max)
}

/// stellar-rpc answers an out-of-range start with
/// "startLedger must be within the ledger range: X - Y".
pub fn classify(method: &str, msg: String) -> RpcError {
    if msg.contains("ledger range") {
        RpcError::OutOfRange(msg)
    } else {
        RpcError::Other(format!("{method}: {msg}"))
    }
}

impl HttpRpc {
    /// Reads current ledger entries by key. Keys with no live entry (never
    /// created, or expired and archived) are simply absent from the answer.
    fn ledger_entries(&self, keys: &[LedgerKey]) -> Result<Vec<LedgerEntryData>, RpcError> {
        let encoded: Result<Vec<String>, _> = keys
            .iter()
            .map(|k| k.to_xdr_base64(Limits::none()))
            .collect();
        let encoded = encoded
            .map_err(|e| RpcError::Other(format!("getLedgerEntries: cannot encode key: {e}")))?;
        let v = self.call(
            "getLedgerEntries",
            json!({ "keys": encoded, "xdrFormat": "base64" }),
        )?;
        let entries = v
            .get("entries")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        entries
            .iter()
            .map(|e| {
                let xdr = e.get("xdr").and_then(Value::as_str).ok_or_else(|| {
                    RpcError::Other("getLedgerEntries: an entry has no xdr".into())
                })?;
                LedgerEntryData::from_xdr_base64(xdr, crate::scval::limits(xdr.len())).map_err(
                    |err| RpcError::Other(format!("getLedgerEntries: unreadable entry: {err}")),
                )
            })
            .collect()
    }
}

impl Rpc for HttpRpc {
    fn contract_code(&self, contract_id: &str) -> Result<ContractCode, RpcError> {
        let address = ScAddress::from_str(contract_id).map_err(|e| {
            RpcError::Other(format!("{contract_id:?} is not a valid contract id: {e}"))
        })?;
        let instance_key = LedgerKey::ContractData(LedgerKeyContractData {
            contract: address,
            key: ScVal::LedgerKeyContractInstance,
            durability: ContractDataDurability::Persistent,
        });
        let not_found = || {
            RpcError::Other(format!(
                "contract {contract_id} not found on this network (wrong id or network, or its state has expired)"
            ))
        };
        let Some(LedgerEntryData::ContractData(data)) =
            self.ledger_entries(&[instance_key])?.into_iter().next()
        else {
            return Err(not_found());
        };
        let ScVal::ContractInstance(instance) = data.val else {
            return Err(RpcError::Other(format!(
                "contract {contract_id}: its instance entry is not an instance"
            )));
        };
        match instance.executable {
            ContractExecutable::StellarAsset => Ok(ContractCode::StellarAsset),
            ContractExecutable::Wasm(hash) => {
                let code_key = LedgerKey::ContractCode(LedgerKeyContractCode { hash });
                match self.ledger_entries(&[code_key])?.into_iter().next() {
                    Some(LedgerEntryData::ContractCode(c)) => {
                        Ok(ContractCode::Wasm(c.code.to_vec()))
                    }
                    _ => Err(RpcError::Other(format!(
                        "contract {contract_id}: its Wasm is no longer on the node (archived); pass the file with --wasm"
                    ))),
                }
            }
            other => Ok(ContractCode::Other(
                format!("{other:?}").chars().take(60).collect(),
            )),
        }
    }

    fn health(&self) -> Result<Health, RpcError> {
        let v = self.call("getHealth", Value::Null)?;
        let n = |k: &str| {
            v.get(k)
                .and_then(Value::as_u64)
                .map(|n| n as u32)
                .ok_or_else(|| RpcError::Other(format!("getHealth: missing {k}")))
        };
        Ok(Health {
            oldest_ledger: n("oldestLedger")?,
            latest_ledger: n("latestLedger")?,
        })
    }

    fn get_events(
        &self,
        contract_id: &str,
        pos: &Position,
        limit: u32,
    ) -> Result<EventsPage, RpcError> {
        let mut params = json!({
            "filters": [{ "type": "contract", "contractIds": [contract_id] }],
            "xdrFormat": "base64",
        });
        match pos {
            Position::StartLedger(l) => {
                params["startLedger"] = json!(l);
                params["pagination"] = json!({ "limit": limit });
            }
            Position::Cursor(c) => {
                params["pagination"] = json!({ "cursor": c, "limit": limit });
            }
        }
        let v = self.call("getEvents", params)?;
        serde_json::from_value(v)
            .map_err(|e| RpcError::Other(format!("getEvents: unexpected response: {e}")))
    }
}

/// The ledger a cursor or event id points into. Ids are `"<toid>-<event>"`,
/// where the toid holds the ledger sequence in its high 32 bits.
pub fn cursor_ledger(cursor: &str) -> Option<u32> {
    let toid: i64 = cursor.split('-').next()?.parse().ok()?;
    u32::try_from(toid >> 32).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_ledger_from_cursor() {
        // toid for ledger 1234, tx 1, op 0, event 0.
        let toid: i64 = (1234i64 << 32) | (1 << 12);
        assert_eq!(cursor_ledger(&format!("{toid:019}-0000000000")), Some(1234));
        assert_eq!(cursor_ledger("garbage"), None);
    }

    /// A tiny HTTP server that answers each request with the next scripted
    /// response, so retry behaviour is tested against a real socket.
    fn scripted_server(
        responses: Vec<String>,
    ) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::sync::atomic::{AtomicUsize, Ordering};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let seen = std::sync::Arc::new(AtomicUsize::new(0));
        let counter = seen.clone();
        std::thread::spawn(move || {
            for response in responses {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut content_length = 0usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        content_length = v.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0u8; content_length];
                let _ = reader.read_exact(&mut body);
                counter.fetch_add(1, Ordering::SeqCst);
                let _ = stream.write_all(response.as_bytes());
            }
        });
        (url, seen)
    }

    fn http(status: &str, headers: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    const HEALTH_OK: &str =
        r#"{"jsonrpc":"2.0","id":1,"result":{"oldestLedger":10,"latestLedger":20}}"#;

    fn quick(url: &str) -> HttpRpc {
        HttpRpc::with_backoff(url, Duration::from_millis(1), Duration::from_millis(50))
    }

    fn entries_response(entries: &[LedgerEntryData]) -> String {
        let list: Vec<Value> = entries
            .iter()
            .map(|e| json!({ "key": "", "xdr": e.to_xdr_base64(Limits::none()).unwrap(), "lastModifiedLedgerSeq": 1 }))
            .collect();
        let body =
            json!({ "jsonrpc": "2.0", "id": 1, "result": { "entries": list, "latestLedger": 99 } })
                .to_string();
        http("200 OK", "Content-Type: application/json\r\n", &body)
    }

    fn instance_entry(contract_id: &str, executable: ContractExecutable) -> LedgerEntryData {
        use stellar_xdr::{ContractDataEntry, ExtensionPoint, ScContractInstance};
        LedgerEntryData::ContractData(ContractDataEntry {
            ext: ExtensionPoint::V0,
            contract: ScAddress::from_str(contract_id).unwrap(),
            key: ScVal::LedgerKeyContractInstance,
            durability: ContractDataDurability::Persistent,
            val: ScVal::ContractInstance(ScContractInstance {
                executable,
                storage: None,
            }),
        })
    }

    const SOME_CONTRACT: &str = "CB2PWFKIFMJA6XUP2WJCTFC2PA5ZNZ735D6C2UUF556FDAMQK2UQASAY";

    #[test]
    fn a_contracts_code_is_found_through_its_instance_entry() {
        use stellar_xdr::{ContractCodeEntry, ContractCodeEntryExt, Hash};
        let hash = Hash([7u8; 32]);
        let wasm = b"\0asm\x01\0\0\0".to_vec();
        let code = LedgerEntryData::ContractCode(ContractCodeEntry {
            ext: ContractCodeEntryExt::V0,
            hash: hash.clone(),
            code: wasm.clone().try_into().unwrap(),
        });
        let (url, seen) = scripted_server(vec![
            entries_response(&[instance_entry(
                SOME_CONTRACT,
                ContractExecutable::Wasm(hash),
            )]),
            entries_response(&[code]),
        ]);
        assert_eq!(
            quick(&url).contract_code(SOME_CONTRACT).unwrap(),
            ContractCode::Wasm(wasm)
        );
        assert_eq!(seen.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    /// A one-request server that returns the request's header lines.
    fn capturing_server(response: String) -> (String, std::sync::mpsc::Receiver<Vec<String>>) {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let (mut lines, mut content_length) = (Vec::new(), 0usize);
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    content_length = v.trim().parse().unwrap_or(0);
                }
                lines.push(line.trim_end().to_string());
            }
            let mut body = vec![0u8; content_length];
            let _ = reader.read_exact(&mut body);
            let _ = tx.send(lines);
            let _ = stream.write_all(response.as_bytes());
        });
        (url, rx)
    }

    #[test]
    fn configured_headers_are_sent_with_the_request() {
        let (url, seen) = capturing_server(http(
            "200 OK",
            "Content-Type: application/json\r\n",
            HEALTH_OK,
        ));
        let rpc = quick(&url).with_headers(vec![("Authorization".into(), "Bearer s3cret".into())]);
        rpc.health().unwrap();
        let lines = seen.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            lines
                .iter()
                .any(|l| l.eq_ignore_ascii_case("authorization: Bearer s3cret")),
            "{lines:?}"
        );
    }

    #[test]
    fn a_redirect_is_not_followed_so_headers_never_reach_another_host() {
        let (elsewhere, elsewhere_seen) = capturing_server(http(
            "200 OK",
            "Content-Type: application/json\r\n",
            HEALTH_OK,
        ));
        let (url, first_seen) =
            capturing_server(http("302 Found", &format!("Location: {elsewhere}\r\n"), ""));
        let rpc = quick(&url).with_headers(vec![("X-Api-Key".into(), "HDRSECRET999".into())]);

        let err = rpc.health().unwrap_err().to_string();

        assert!(err.contains("HTTP 302"), "{err}");
        assert!(err.contains("redirects are not followed"), "{err}");
        // The node we configured got the header; the redirect target got nothing.
        let sent = first_seen.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            sent.iter()
                .any(|l| l.eq_ignore_ascii_case("x-api-key: HDRSECRET999"))
        );
        assert!(
            elsewhere_seen
                .recv_timeout(Duration::from_millis(500))
                .is_err()
        );
    }

    #[test]
    fn a_header_the_http_library_rejects_is_reported_without_its_value() {
        let rpc = quick("http://127.0.0.1:9")
            .with_headers(vec![("Bad Name".into(), "very-secret-value".into())]);
        let err = rpc.health().unwrap_err().to_string();
        assert!(err.contains("RPC headers"), "{err}");
        assert!(!err.contains("very-secret-value"), "{err}");
    }

    #[test]
    fn a_stellar_asset_contract_has_no_wasm() {
        let (url, _) = scripted_server(vec![entries_response(&[instance_entry(
            SOME_CONTRACT,
            ContractExecutable::StellarAsset,
        )])]);
        assert_eq!(
            quick(&url).contract_code(SOME_CONTRACT).unwrap(),
            ContractCode::StellarAsset
        );
    }

    #[test]
    fn a_missing_contract_and_archived_code_are_explained() {
        let (url, _) = scripted_server(vec![entries_response(&[])]);
        let err = quick(&url)
            .contract_code(SOME_CONTRACT)
            .unwrap_err()
            .to_string();
        assert!(err.contains("not found on this network"), "{err}");

        let hash = stellar_xdr::Hash([1u8; 32]);
        let (url, _) = scripted_server(vec![
            entries_response(&[instance_entry(
                SOME_CONTRACT,
                ContractExecutable::Wasm(hash),
            )]),
            entries_response(&[]),
        ]);
        let err = quick(&url)
            .contract_code(SOME_CONTRACT)
            .unwrap_err()
            .to_string();
        assert!(err.contains("--wasm"), "{err}");
    }

    #[test]
    fn rate_limiting_is_waited_out_and_the_call_then_succeeds() {
        let (url, seen) = scripted_server(vec![
            http("429 Too Many Requests", "Retry-After: 0\r\n", ""),
            http("429 Too Many Requests", "", ""),
            http("200 OK", "Content-Type: application/json\r\n", HEALTH_OK),
        ]);
        let h = quick(&url).health().unwrap();
        assert_eq!((h.oldest_ledger, h.latest_ledger), (10, 20));
        assert_eq!(seen.load(std::sync::atomic::Ordering::SeqCst), 3);
    }

    #[test]
    fn a_node_that_stays_down_is_given_up_on_with_a_clear_error() {
        let (url, seen) = scripted_server(vec![http("503 Service Unavailable", "", ""); 4]);
        let err = quick(&url).health().unwrap_err().to_string();
        assert!(
            err.contains("HTTP 503") && err.contains("gave up after 4 attempts"),
            "{err}"
        );
        assert_eq!(seen.load(std::sync::atomic::Ordering::SeqCst), 4);
    }

    const KEYED: &str = "PATHKEY123/?apikey=QUERYKEY456";

    /// Every way a call can fail, against a URL that carries credentials in
    /// its user info, path and query. None of them may show a secret.
    #[test]
    fn no_error_shows_the_credentials_in_the_rpc_url() {
        let secrets = ["PATHKEY123", "QUERYKEY456", "pa55word", "someuser"];
        let check = |err: String, host_expected: bool| {
            for s in secrets {
                assert!(!err.contains(s), "{s} leaked in: {err}");
            }
            if host_expected {
                assert!(
                    err.contains("127.0.0.1"),
                    "the host should still be shown: {err}"
                );
            }
        };
        let with_secrets = |url: &str| {
            format!(
                "{}/v1/{KEYED}",
                url.replacen("http://", "http://someuser:pa55word@", 1)
            )
        };

        // refused connection (gives up after retries)
        let dead = quick(&with_secrets("http://127.0.0.1:9"));
        check(dead.health().unwrap_err().to_string(), true);

        // an HTTP error status
        let (url, _) = scripted_server(vec![http("401 Unauthorized", "", "no")]);
        check(
            quick(&with_secrets(&url)).health().unwrap_err().to_string(),
            true,
        );

        // retried statuses that never recover
        let (url, _) = scripted_server(
            (0..MAX_ATTEMPTS)
                .map(|_| http("503 Service Unavailable", "", ""))
                .collect(),
        );
        check(
            quick(&with_secrets(&url)).health().unwrap_err().to_string(),
            true,
        );

        // a response cut off mid-body, every time
        let cut = || {
            "HTTP/1.1 200 OK\r\nContent-Length: 500\r\nConnection: close\r\n\r\n{\"a\"".to_string()
        };
        let (url, _) = scripted_server((0..MAX_ATTEMPTS).map(|_| cut()).collect());
        check(
            quick(&with_secrets(&url)).health().unwrap_err().to_string(),
            true,
        );

        // a body that is not JSON (the message does not mention the node at all)
        let (url, _) = scripted_server(vec![http(
            "200 OK",
            "Content-Type: application/json\r\n",
            "nope",
        )]);
        check(
            quick(&with_secrets(&url)).health().unwrap_err().to_string(),
            false,
        );

        // a URL the HTTP library rejects: nothing of it is echoed
        for bad in [
            "someuser:pa55word@host/PATHKEY123?apikey=QUERYKEY456",
            "http://bad host/PATHKEY123?apikey=QUERYKEY456",
        ] {
            check(quick(bad).health().unwrap_err().to_string(), false);
        }
    }

    #[test]
    fn a_response_cut_off_mid_body_is_retried() {
        // Promises 500 bytes, delivers 20, then the connection closes.
        let cut = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 500\r\nConnection: close\r\n\r\n{\"jsonrpc\":\"2.0\",\"id\"".to_string();
        let (url, seen) = scripted_server(vec![
            cut,
            http("200 OK", "Content-Type: application/json\r\n", HEALTH_OK),
        ]);
        let health = quick(&url).health().unwrap();
        assert_eq!(health.latest_ledger, 20);
        assert_eq!(seen.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    #[test]
    fn a_complete_but_invalid_body_is_not_retried() {
        let (url, seen) = scripted_server(vec![http(
            "200 OK",
            "Content-Type: application/json\r\n",
            "this is not json",
        )]);
        let err = quick(&url).health().unwrap_err().to_string();
        assert!(err.contains("unreadable response"), "{err}");
        assert_eq!(seen.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn a_permanent_error_is_not_retried() {
        let (url, seen) = scripted_server(vec![http("400 Bad Request", "", "")]);
        let err = quick(&url).health().unwrap_err().to_string();
        assert!(
            err.contains("HTTP 400") && !err.contains("gave up"),
            "{err}"
        );
        assert_eq!(seen.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn an_unreachable_node_is_retried_then_reported() {
        // Nothing listens here: bind a port, then free it.
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let err = quick(&format!("http://127.0.0.1:{port}"))
            .health()
            .unwrap_err()
            .to_string();
        assert!(err.contains("gave up after 4 attempts"), "{err}");
    }

    #[test]
    fn a_jsonrpc_error_in_a_200_is_final_and_still_classified() {
        let body = r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32602,"message":"startLedger must be within the ledger range: 10 - 20"}}"#;
        let (url, seen) = scripted_server(vec![http(
            "200 OK",
            "Content-Type: application/json\r\n",
            body,
        )]);
        let err = quick(&url)
            .get_events("CAAA", &Position::StartLedger(1), 10)
            .unwrap_err();
        assert!(matches!(err, RpcError::OutOfRange(_)), "{err:?}");
        assert_eq!(seen.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn retry_delay_honours_retry_after_and_otherwise_backs_off_with_a_cap() {
        let (base, max) = (Duration::from_millis(100), Duration::from_secs(2));
        // The node's own instruction wins, but never beyond the cap.
        assert_eq!(
            retry_delay(0, Some(Duration::from_secs(1)), base, max),
            Duration::from_secs(1)
        );
        assert_eq!(
            retry_delay(0, Some(Duration::from_secs(600)), base, max),
            max
        );
        // Without it: doubling, with at most 25% jitter on top.
        for (attempt, floor) in [(0u32, 100u64), (1, 200), (2, 400), (3, 800)] {
            let d = retry_delay(attempt, None, base, max).as_millis() as u64;
            assert!(
                d >= floor && d <= floor + floor / 4 + 1,
                "attempt {attempt}: {d}ms"
            );
        }
        assert_eq!(retry_delay(10, None, base, max), max);
    }

    #[test]
    fn classifies_out_of_range() {
        let e = classify(
            "getEvents",
            "startLedger must be within the ledger range: 10 - 20".into(),
        );
        assert!(matches!(e, RpcError::OutOfRange(_)));
        assert!(matches!(
            classify("getEvents", "boom".into()),
            RpcError::Other(_)
        ));
    }
}
