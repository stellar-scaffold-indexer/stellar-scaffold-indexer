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

pub struct HttpRpc {
    url: String,
    agent: ureq::Agent,
}

impl HttpRpc {
    pub fn new(url: &str) -> Self {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(30)))
            .build()
            .into();
        HttpRpc { url: url.to_string(), agent }
    }

    fn call(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
        let mut resp = self
            .agent
            .post(&self.url)
            .send_json(&body)
            .map_err(|e| RpcError::Other(format!("{method} to {}: {e}", self.url)))?;
        let v: Value = resp
            .body_mut()
            .read_json()
            .map_err(|e| RpcError::Other(format!("{method}: unreadable response: {e}")))?;
        if let Some(err) = v.get("error") {
            let msg = err.get("message").and_then(Value::as_str).unwrap_or("unknown error").to_string();
            return Err(classify(method, msg));
        }
        v.get("result")
            .cloned()
            .ok_or_else(|| RpcError::Other(format!("{method}: response has no result")))
    }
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

    #[test]
    fn classifies_out_of_range() {
        let e = classify("getEvents", "startLedger must be within the ledger range: 10 - 20".into());
        assert!(matches!(e, RpcError::OutOfRange(_)));
        assert!(matches!(classify("getEvents", "boom".into()), RpcError::Other(_)));
    }
}
