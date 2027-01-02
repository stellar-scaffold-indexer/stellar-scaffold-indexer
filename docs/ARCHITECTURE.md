# Architecture

Written 20 December 2026 from the code as built. A one-page version of the decisions an agent must
not break is [`ARCHITECTURE_ESSENTIALS.md`](ARCHITECTURE_ESSENTIALS.md). The files are in
[`project_structure.md`](project_structure.md). What the product must do is in [`PRD.md`](PRD.md).

## 1. The rule that shapes everything

**The node is the only source of events; the database is a durable copy with an honest account of
what it is missing.** Every design choice protects one sentence: if an event is not in the
database, either it never happened or `/status` says the range was not read.

## 2. Tech stack

| Layer | Choice | Why |
|---|---|---|
| Language | Rust 2024, minimum 1.89 | one binary that Scaffold can find on `PATH`; the Stellar types (`stellar-xdr` 30) are Rust |
| Storage | SQLite through `rusqlite` 0.37 (bundled) | one file, no server, transactions |
| HTTP server | `tiny_http` 0.12 | small and synchronous; the API is local |
| HTTP client | `ureq` 3 | synchronous; redirects off; timeouts |
| Contract spec | `wasmparser` 0.264 and `stellar-xdr` | reads the `contractspecv0` section |
| Scaffold protocol | `stellar-scaffold-ext-types` 0.0.5 | the types Scaffold sends to extensions |
| Command line | `clap` 4 | |
| Numbers | `num-bigint` | integers wider than 64 bits |
| CI | GitHub Actions: tests on three systems, fmt and clippy, minimum Rust build, end-to-end runs against a real local node, one through a Scaffold build | |

## 3. System overview

```mermaid
flowchart LR
  S[Scaffold build or watch] -->|manifest, post-deploy| H[hooks.rs]
  H -->|register contract, write ts| D[(SQLite: contracts, events, gaps)]
  P[serve / sync: poll loop] -->|getEvents, getHealth| R[Stellar RPC]
  P -->|save events and cursor in one transaction| D
  A[HTTP API on 127.0.0.1] -->|read| D
  F[Frontend] -->|typed client| A
  H -->|app-lib/indexer/name.ts| F
```

Two processes use one database file: the Scaffold hook (short-lived, writes) and `serve` (long
lived, polls and reads). They never share memory.

## 4. Data model

| Table | Holds |
|---|---|
| `contracts` | one row per tracked contract id: name, network label (`env`), RPC URL, passphrase, Wasm hash, the contract's spec bytes, where to start, the cursor, how far it was scanned, whether it is active, the latest poll's health (`last_poll_at`, `last_ok_at`, `last_error`, `node_latest_ledger`) |
| `events` | `(contract_id, id)` primary key; ledger, close time, transaction hash, success flag, declaration name, decoded `fields`, readable `topics` and `data`, and the raw XDR of topics and value |
| `gaps` | `(contract_id, from_ledger, to_ledger, detected_at, reason)`; overlapping and neighbouring ranges with the same reason are merged; ledgers that are read are cut out, in the same transaction as their events |

The schema version is SQLite's `user_version` (currently 3). Migrations are an ordered list that
is never edited or reordered. A database from a newer version is refused with a clear message.

## 5. The poll

One poll of one contract (`indexer::poll_contract`):

1. If the contract was scanned past the node's latest ledger plus a margin of 10, the network was reset: mark it inactive and stop.
2. Pick the position: the stored cursor, else the stored start ledger, else the oldest ledger the node holds, at most 500,000 back (the rest is recorded as not read).
3. If the position is older than the node's oldest ledger, record the skipped range as a **gap**, warn, and continue from the oldest ledger. This check runs before every request, because some providers answer an out-of-range request with an empty success.
4. Ask `getEvents`. A full page continues after its last event's id; a short page means the window (at most 10,000 ledgers) was read completely and the next start is the following ledger.
5. Decode each event with the contract's declarations and save the page, the new position and the scan mark **in one transaction**.
6. Stop when caught up, or after 50 requests so one contract with a long backlog cannot starve the others.

Errors are retried with backoff (rate limiting with `Retry-After`, 5xx, connection failures,
responses cut off mid-read). A repeating error is printed once, recovery is announced, and the loop
waits longer while failing.

## 6. Decoding and the TypeScript client

- `spec.rs` finds event declarations in the Wasm's spec section. `decode.rs` matches each event to a declaration with the same rules as `parseEvent` in the JavaScript SDK and stores fields by name. An event matching no declaration is kept raw.
- `scval.rs` turns values into JSON: integers wider than 32 bits become decimal strings, bytes hex, addresses strkeys, error values `{"error", "code"}`. Three kinds (`contract_instance`, `ledger_key_contract_instance`, `ledger_key_nonce`) are stored as `{"unsupported": …}`.
- `tsgen.rs` writes one TypeScript file per contract: an interface per event, structs as interfaces, enums as unions of numbers, unions as tuples, error enums with `code`, and a small client with `list`, `listByName` and `status`. Names from the spec are escaped so they cannot close a comment or break out of a string.

## 7. The HTTP API

`GET /events`, `GET /status`, `GET /health` on `127.0.0.1` only. A request must carry a Host of
localhost on the server's port (DNS-rebinding defence); a browser origin must be local or listed
with `--allow-origin`; requests without an Origin (curl, Node) are answered. Paging is by event id
(`after`, `next`); `limit` is clamped to 1000. A contract name on several networks answers 409
until `env` is given. The server handles one request at a time.

## 8. Architecture decisions

| Decision | Reason | Cost |
|---|---|---|
| SQLite file per project | no setup, atomic saves | grows without limit; one writer at a time |
| Store events decoded at index time, plus the raw XDR | the answer is instant and the raw data is never lost | an upgrade that changes an event leaves old rows with the old decoding |
| Gaps as data, not as logs | the frontend can show "history is incomplete" | one more table and more states |
| Synchronous HTTP both ways | simple, testable with a fake | a slow request blocks the API |
| Redirects off, headers only to the RPC host | an API key must not follow a redirect | a provider that redirects needs its final URL |
| Track by hook, with `track` for the rest | zero setup for Scaffold contracts, no parsing of `scaffold.yml` | pinned contracts need one command |
| Read Scaffold's resolved config through `stellar-scaffold config show --json` | never parse Scaffold's own file | needs the Scaffold CLI on `PATH` |

## 9. Security

RPC headers come from Scaffold only with `--from-scaffold`, go only to that network's RPC URL, and
are never stored or printed. URLs are printed as host only. Text from nodes and from Scaffold has
control characters removed. XDR is read with a depth limit of 500. A contract name becomes a file
name only if it holds letters, digits, `_` and `-`. The full RPC URL is stored in the local
database (polling needs it), and the default `.scaffold-indexer/` folder ignores itself in Git.
There is no authentication on the API: it relies on being bound to localhost. See
[`THREAT_MODEL.md`](THREAT_MODEL.md).

## 10. Hard questions

### What do you think would break?

- **Database size.** No pruning, and every event is stored three ways.
- **A slow or oversized local request** can hold the single-threaded server.
- **A change in Scaffold's extension protocol** (the crate is 0.0.5); CI runs one pinned Scaffold version.
- **Public provider limits** with many contracts: one request per contract per interval.
- **The window logic** depends on stellar-rpc's `getEvents` rules (10,000 ledgers, cursor semantics). The fake in the tests encodes them; a change in the real node is only caught by the weekly end-to-end run.
- **Mainnet.** Never run.

### What edge cases are we missing?

Event spec changes on upgrade, contract code archived on the network, two projects on one port,
huge events, many events in one ledger, removed contracts that stay in the database, a contract
with the same name redeployed on a different network, clock skew for health timestamps.

### What is overengineered?

Three schema migrations for a deletable database; the free-form network handling of `track`.
Neither is large. Not overengineered: gap detection before every request, redaction, the
generator.
