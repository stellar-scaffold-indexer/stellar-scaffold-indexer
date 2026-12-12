//! The two Stellar RPC methods the indexer needs: `getHealth` (to learn the
//! ledger range the node still holds) and `getEvents`.

use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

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
            RpcError::OutOfRange(m) | RpcError::Other(m) => f.write_str(m),
        }
    }
}

pub trait Rpc {
    fn health(&self) -> Result<Health, RpcError>;
    fn get_events(&self, contract_id: &str, pos: &Position, limit: u32) -> Result<EventsPage, RpcError>;
}

/// How many times one call is tried before giving up.
const MAX_ATTEMPTS: u32 = 4;
/// First wait between attempts; it doubles each time.
const BASE_DELAY: Duration = Duration::from_millis(500);
/// No single wait is longer than this, even if the node asks for more.
const MAX_DELAY: Duration = Duration::from_secs(60);

pub struct HttpRpc {
    url: String,
    agent: ureq::Agent,
    base_delay: Duration,
    max_delay: Duration,
}

/// The outcome of one HTTP attempt.
enum Attempt {
    /// A final answer, good or bad: retrying would not change it.
    Done(Result<Value, RpcError>),
    /// A temporary failure: the same request may work shortly.
    Retry { why: String, retry_after: Option<Duration> },
}

impl HttpRpc {
    pub fn new(url: &str) -> Self {
        Self::with_backoff(url, BASE_DELAY, MAX_DELAY)
    }

    pub fn with_backoff(url: &str, base_delay: Duration, max_delay: Duration) -> Self {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(30)))
            // Read 429 and 5xx answers ourselves so their headers can be used.
            .http_status_as_error(false)
            .build()
            .into();
        HttpRpc { url: url.to_string(), agent, base_delay, max_delay }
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
                        std::thread::sleep(retry_delay(attempt, retry_after, self.base_delay, self.max_delay));
                    }
                }
            }
        }
        Err(RpcError::Other(format!("{method} to {}: {last} (gave up after {MAX_ATTEMPTS} attempts)", self.url)))
    }

    fn once(&self, method: &str, body: &Value) -> Attempt {
        let mut resp = match self.agent.post(&self.url).send_json(body) {
            Ok(r) => r,
            // A malformed URL will not get better by waiting.
            Err(e @ (ureq::Error::BadUri(_) | ureq::Error::Http(_))) => {
                return Attempt::Done(Err(RpcError::Other(format!("{method} to {}: {e}", self.url))));
            }
            // Connection refused, DNS, timeout, reset: the node may be restarting.
            Err(e) => return Attempt::Retry { why: e.to_string(), retry_after: None },
        };
        let status = resp.status().as_u16();
        if matches!(status, 408 | 425 | 429 | 500 | 502 | 503 | 504) {
            let retry_after = resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<u64>().ok())
                .map(Duration::from_secs);
            let why = if status == 429 { "rate limited (HTTP 429)".to_string() } else { format!("HTTP {status}") };
            return Attempt::Retry { why, retry_after };
        }
        if !(200..300).contains(&status) {
            return Attempt::Done(Err(RpcError::Other(format!("{method} to {}: HTTP {status}", self.url))));
        }
        let v: Value = match resp.body_mut().read_json() {
            Ok(v) => v,
            Err(e) => return Attempt::Done(Err(RpcError::Other(format!("{method}: unreadable response: {e}")))),
        };
        if let Some(err) = v.get("error") {
            let msg = err.get("message").and_then(Value::as_str).unwrap_or("unknown error").to_string();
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
pub fn retry_delay(attempt: u32, retry_after: Option<Duration>, base: Duration, max: Duration) -> Duration {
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

impl Rpc for HttpRpc {
    fn health(&self) -> Result<Health, RpcError> {
        let v = self.call("getHealth", Value::Null)?;
        let n = |k: &str| {
            v.get(k)
                .and_then(Value::as_u64)
                .map(|n| n as u32)
                .ok_or_else(|| RpcError::Other(format!("getHealth: missing {k}")))
        };
        Ok(Health { oldest_ledger: n("oldestLedger")?, latest_ledger: n("latestLedger")? })
    }

    fn get_events(&self, contract_id: &str, pos: &Position, limit: u32) -> Result<EventsPage, RpcError> {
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
        serde_json::from_value(v).map_err(|e| RpcError::Other(format!("getEvents: unexpected response: {e}")))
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
    fn scripted_server(responses: Vec<String>) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::sync::atomic::{AtomicUsize, Ordering};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let seen = std::sync::Arc::new(AtomicUsize::new(0));
        let counter = seen.clone();
        std::thread::spawn(move || {
            for response in responses {
                let Ok((mut stream, _)) = listener.accept() else { return };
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
        format!("HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
    }

    const HEALTH_OK: &str = r#"{"jsonrpc":"2.0","id":1,"result":{"oldestLedger":10,"latestLedger":20}}"#;

    fn quick(url: &str) -> HttpRpc {
        HttpRpc::with_backoff(url, Duration::from_millis(1), Duration::from_millis(50))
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
        assert!(err.contains("HTTP 503") && err.contains("gave up after 4 attempts"), "{err}");
        assert_eq!(seen.load(std::sync::atomic::Ordering::SeqCst), 4);
    }

    #[test]
    fn a_permanent_error_is_not_retried() {
        let (url, seen) = scripted_server(vec![http("400 Bad Request", "", "")]);
        let err = quick(&url).health().unwrap_err().to_string();
        assert!(err.contains("HTTP 400") && !err.contains("gave up"), "{err}");
        assert_eq!(seen.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn an_unreachable_node_is_retried_then_reported() {
        // Nothing listens here: bind a port, then free it.
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let err = quick(&format!("http://127.0.0.1:{port}")).health().unwrap_err().to_string();
        assert!(err.contains("gave up after 4 attempts"), "{err}");
    }

    #[test]
    fn a_jsonrpc_error_in_a_200_is_final_and_still_classified() {
        let body = r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32602,"message":"startLedger must be within the ledger range: 10 - 20"}}"#;
        let (url, seen) = scripted_server(vec![http("200 OK", "Content-Type: application/json\r\n", body)]);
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
        assert_eq!(retry_delay(0, Some(Duration::from_secs(1)), base, max), Duration::from_secs(1));
        assert_eq!(retry_delay(0, Some(Duration::from_secs(600)), base, max), max);
        // Without it: doubling, with at most 25% jitter on top.
        for (attempt, floor) in [(0u32, 100u64), (1, 200), (2, 400), (3, 800)] {
            let d = retry_delay(attempt, None, base, max).as_millis() as u64;
            assert!(d >= floor && d <= floor + floor / 4 + 1, "attempt {attempt}: {d}ms");
        }
        assert_eq!(retry_delay(10, None, base, max), max);
    }

    #[test]
    fn classifies_out_of_range() {
        let e = classify("getEvents", "startLedger must be within the ledger range: 10 - 20".into());
        assert!(matches!(e, RpcError::OutOfRange(_)));
        assert!(matches!(classify("getEvents", "boom".into()), RpcError::Other(_)));
    }
}
