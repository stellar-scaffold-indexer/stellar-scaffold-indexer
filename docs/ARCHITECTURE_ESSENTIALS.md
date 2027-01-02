# Architecture essentials

The decisions that must not be broken by a change. Full reasoning is in
[`ARCHITECTURE.md`](ARCHITECTURE.md). Update this file in the same change as any decision here.

## Stack

Rust 2024 (minimum 1.89) | SQLite via `rusqlite` (bundled) | `tiny_http` server | `ureq` client | `stellar-xdr` 30 | `wasmparser` | `stellar-scaffold-ext-types` 0.0.5 | GitHub Actions on Linux, Windows, macOS.

## Invariants

1. **Events and the scan position are saved in one transaction.** Never save one without the other (`Db::save_page`).
2. **Never lose silently.** Before every `getEvents` request, compare the start position with the node's oldest ledger; anything older is recorded as a gap, logged, and shown by `/status`. Never rely on an error alone.
3. **Events are never dropped.** An event that matches no declaration is stored raw; an undecodable value is stored as `{"unsupported": …}`, not skipped.
4. **Pages are read the way stellar-rpc defines them.** A full page continues after its last id; a short page means the window was read and the next start is the following ledger.
5. **Migrations are an ordered list and are never edited or reordered.** A database from a newer version is refused.
6. **Keys stay home.** RPC headers are read only with `--from-scaffold`, sent only to that network's RPC URL, never stored, never printed (names only). Redirects are not followed.
7. **URLs are printed as host only.** Anything that prints text from a node or from Scaffold removes control characters first and passes it through redaction.
8. **Untrusted input is escaped where it lands.** Spec and contract names are escaped before they enter generated TypeScript; XDR is read with a depth limit (500); a contract name becomes a file name only if it is letters, digits, `_` and `-`.
9. **The API answers only requests whose Host is localhost on its own port,** and lets only local or listed origins read the answer. There is no `*`.
10. **A contract name on several networks is a 409** until `env` is given. Events of different chains are never mixed.
11. **A network reset stops the stale contract** (scan position beyond the node's latest ledger plus 10); it is marked inactive, not deleted.
12. **No contract starves another:** at most 50 requests per contract per poll.
13. **Every behaviour change has a test that fails without it.** Tests run without a network, against a fake node that follows `getEvents` rules; the end-to-end script covers the real node.
14. **README, CHANGELOG and docs say what is true,** including limits. No claim of users or traction.

## Where things live

| Need | Go to |
|---|---|
| the Scaffold protocol | `src/hooks.rs` |
| one poll, gaps, paging | `src/indexer.rs` |
| talking to the node | `src/rpc.rs` (retries, headers, `getEvents`, `getLedgerEntries`) |
| storage and migrations | `src/db.rs` |
| the API and its access rules | `src/server.rs` |
| reading specs and decoding | `src/spec.rs`, `src/decode.rs`, `src/scval.rs` |
| the TypeScript client | `src/tsgen.rs` |
| `track` and `track --from-scaffold` | `src/track.rs`, `src/scaffold.rs` |
| keeping URLs and keys out of output | `src/redact.rs` |
| commands and the poll loop | `src/main.rs` |
| the real-node checks | `scripts/e2e-local.sh`, `scripts/e2e-recovery.sh`, `scripts/e2e-scaffold.sh` |

## Known limits that shape design

One poll loop and one single-threaded server. No pruning. Events only, not state. Mainnet untried.
History older than the node's window cannot be fetched.

## Changing a decision here

State the reason in the pull request, update this file and `ARCHITECTURE.md`, and tick or add the
item in `ROADMAP.md`.
