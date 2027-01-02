# Product requirements (PRD)

Written 20 December 2026, eight days after the first commit. It says what the indexer is for, who
it is for and what it must do, and marks honestly what is built and what is not. The remaining
work is in [`ROADMAP.md`](../ROADMAP.md).

## 1. What we are building

**stellar-scaffold-indexer is a [Scaffold Stellar](https://github.com/stellar-scaffold/cli)
extension that keeps a project's contract events in a local SQLite database, serves them to the
frontend, and says plainly when history is missing.**

Stellar RPC keeps only about seven days of events and has no push channel. A dapp that shows event
history either polls from the browser (and sees only what happens while the tab is open) or writes
its own poll loop with cursor bookkeeping. That loop fails silently: resume after downtime with a
position older than the node's window and events are lost with no signal
([js-stellar-sdk#1618](https://github.com/stellar/js-stellar-sdk/issues/1618)).

The extension does that job once, inside the Scaffold build. It has five parts:

1. **A Scaffold hook** (`manifest`, `post-deploy`): after each deploy Scaffold hands over the contract id, its Wasm and the RPC URL, and tracking starts with no setup.
2. **A poller** that reads `getEvents` with a durable cursor, saving events and the scan position in one transaction, and records a **gap** whenever the node no longer holds what it needs.
3. **A decoder** that reads event declarations from the contract's own spec and stores each event with named fields (unmatched events are kept raw).
4. **A localhost HTTP API** (`/events`, `/status`, `/health`).
5. **A TypeScript generator** that writes `app-lib/indexer/<contract>.ts`: an interface per event and a small typed client.

It answers [stellar-scaffold/cli#164](https://github.com/stellar-scaffold/cli/issues/164),
"Collaborate with indexing solution to implement as an extension".

## 2. Who it is for

**Primary user (a stated need, not a confirmed customer):** a developer building a Stellar dapp
with Scaffold who needs to show contract event history in the frontend during development and in a
small app.

Be honest about the evidence:

- Scaffold's own tracker asks for it: the open issue #164 and an epic that lists "Incorporate an indexer". Both are written by the Scaffold maintainers, not by users, and #164 had no comments when checked on 20 December 2026.
- The RPC retention limit and the silent-loss failure are documented by the Stellar SDK's own issue above.
- Other event indexers exist (for example SoroTrail). This one's difference is Scaffold-native tracking, typed TypeScript from the contract's spec, and gap reporting.
- **No named developer has used it or asked for it.** Everything about the user is an assumption until a real project depends on it.
- It has not been run against mainnet.

### How the user works today, and what that means

| Today | What the product must do |
|---|---|
| Scaffold deploys a contract on every build or watch | start tracking without any setup, and follow the redeploy instead of duplicating |
| The dapp reads events from the browser, or from a script that was written once | keep working after the laptop sleeps or the node restarts, and say so when it could not |
| Contracts come from many places: Scaffold deploys some, others are pinned by id | `track` covers the ones Scaffold fires no hook for |
| An RPC provider needs an API key | send it only to that network's RPC and never store or print it |
| The frontend is TypeScript | give typed events from the contract's own declarations, so the types cannot drift |
| The network is reset (local quickstart restarts) | notice and stop polling the stale contract |

## 3. Goals and non-goals

**Goals**

1. No events lost or duplicated across restarts; a missing range is always reported.
2. Zero setup per contract inside a Scaffold project.
3. Typed queries from the frontend, matching the contract's declarations.
4. Keys and URLs stay out of the database's visible output, logs and Git.
5. Everything claimed in the README can be repeated by a stranger on a local network.

**Non-goals**

A hosted service, a database server, indexing contract *state* (only events), a GraphQL layer,
other frontends than TypeScript, other chains, a push channel to the browser, anything that costs
money.

## 4. The flow that must be perfect

1. The developer adds `extensions: indexer:` to `scaffold.yml`.
2. `stellar scaffold build` (or `watch`) deploys a contract; Scaffold calls the extension's `post-deploy` with the contract id, Wasm and RPC URL.
3. The extension reads the spec, registers the contract, writes `app-lib/indexer/<contract>.ts` and says what it did.
4. The developer runs `stellar-scaffold-indexer serve` next to the dev server. It polls every few seconds and serves `127.0.0.1:8787`.
5. The frontend imports the generated client and calls `listByName("Guessed", …)`; the answer is typed from the contract's declaration.
6. If the machine slept longer than the node keeps events, `/status` shows the gap, the log warns once, and the typed client exposes it.
7. A redeploy replaces the previous deployment of the same name; a network reset stops the stale contract being polled.

## 5. Functional requirements

Status: **Built** (code, tests, and a run against a real local node), **Partial**, **Not built**.

| ID | Requirement | Status |
|---|---|---|
| FR-1 | `manifest` and `post-deploy` hooks for Scaffold | Built; run against a real Scaffold app once, not in CI |
| FR-2 | Durable polling: events and cursor saved in one transaction | Built (unit tests against a fake RPC that follows `getEvents` window rules) |
| FR-3 | Gaps recorded, logged and returned by `/status`, including providers that answer out-of-range requests with an empty success | Built |
| FR-4 | Decode events with the contract spec; keep unmatched events raw | Built; three value kinds are stored as `{"unsupported": …}` |
| FR-5 | Localhost HTTP API with Host and Origin checks | Built |
| FR-6 | Typed TypeScript client with structs, enums, unions and error enums | Built; checked with `tsc --strict` by hand, not in CI |
| FR-7 | `track`, `rescan`, `track --from-scaffold`, `--from-scaffold` for RPC headers | Built |
| FR-8 | Retries with backoff and a visible health state (`lastError`, `lagLedgers`) | Built |
| FR-9 | Database versioning and migration | Built (schema 3) |
| FR-10 | End-to-end run against a real stellar-rpc in CI (weekly and on code changes) | Built (`scripts/e2e-local.sh`, local quickstart; `scripts/e2e-scaffold.sh` runs it through `stellar-scaffold build`) |
| FR-11 | Limits on slow or oversized local requests | **Not built** (documented known gap) |
| FR-12 | Pruning an old database | **Not built** |
| FR-13 | Run against Scaffold in CI | **Not built** |
| FR-14 | Run against mainnet | **Not built**, never tried |
| FR-15 | Prebuilt binaries (today `cargo install` compiles for 5 to 12 minutes) | **Not built** |
| FR-16 | Query by an event's field value | **Not built** |

## 6. Rules that do not bend

- **Never lose silently.** A missing range is a recorded gap, shown on `/status`, in the log and in the typed client.
- **Events and the scan position move together** or not at all.
- **Keys never leave the right host.** RPC headers go only to that network's RPC URL, are never stored or printed (header names only), and redirects are not followed.
- **URLs are printed without path, query or credentials.**
- **Text from the network and from specs is untrusted:** escaped before it becomes TypeScript, stripped of control characters before it is printed, read with a depth limit.
- **The API answers only requests addressed to localhost** and only lets local or listed origins read the answer.
- **Events are never dropped;** an event that matches no declaration is kept raw.
- **No claim of users or traction that does not exist.**

## 7. Non-functional requirements

| Area | Requirement | Where it stands |
|---|---|---|
| Correctness | no duplicates, no misses across restarts | tested against a fake node that follows `getEvents` rules, and against a real local node |
| Cost | zero: a local file, a local server, no service | holds |
| Security | see section 6 | reviewed once from a brief (v0.2.2), not an audit |
| Portability | Linux, Windows, macOS; Rust 1.89 | CI runs all three, plus a minimum-version build |
| Install | `cargo install --git …` | compiles from source (5.5 to 12 minutes on a modest machine) |

## 8. Decisions that look like gaps

- **SQLite, not a server.** One file per project is the right size for development and small apps.
- **A single poll loop and a single-threaded server.** Sized for one developer's machine.
- **Only events, not state.** State indexing is a different product.
- **Events are stored as decoded when indexed;** a newer decoder does not rewrite them.

## 9. Acceptance scenarios

| | Scenario | Result |
|---|---|---|
| A | Fresh deploy on a local network, then events are made | stored with named fields, served by `/events`, typed in `app-lib/indexer` |
| B | The indexer is stopped, the node keeps running, it is restarted | resumes with no duplicates and no misses |
| C | The indexer is stopped for longer than the node's window | the skipped range is a gap on `/status`, with a warning |
| D | The local network is reset | the stale contract is no longer polled |
| E | A page on another origin asks for `/events` | refused, unless the origin is listed |

## 10. Hard questions

### What do you think would break?

1. **The database grows without limit.** Nothing prunes it; every event is stored three ways (named fields, readable topics and data, and the raw XDR). A busy contract over months is a large file, and the only remedy is to delete `.scaffold-indexer/` and lose what the node no longer holds.
2. **One slow request can block the API.** The HTTP server handles one request at a time and sets no limits on slow or oversized requests (written in the changelog as "known and not yet fixed"). It is bound to localhost, so the damage is a stuck dev tool, not an outage.
3. **Scaffold's extension protocol is young.** The hook crate is version 0.0.5. A change in what Scaffold sends or expects breaks the hook, and nothing in CI runs against Scaffold itself.
4. **Public RPC providers rate-limit,** and one request per contract per poll interval adds up with many contracts. Retries with backoff exist; a long outage means gaps.
5. **History cannot be recovered after the node forgets it.** A project that adds the extension late starts from the oldest ledger the node holds, and everything before that is a gap by design.
6. **Mainnet is untried.** Providers differ in retention, rate limits and how they answer out-of-range requests.
7. **Events keep the decoding they were stored with.** After a contract upgrade that changes an event, old and new rows differ, and re-decoding needs the history to be re-fetched, which may no longer be possible.

### What edge cases are we missing?

- A contract with many events in one ledger (page sizes against the node's limit).
- A contract whose code or instance has been archived by the network (`--wasm` is the workaround).
- Two projects on one machine sharing port 8787.
- A contract name that appears on several networks (answered with 409 until `env` is given; the generated client takes `env`).
- A very large event payload.
- The hook and `serve` opening the same old database at once (each migration step takes a write lock and re-reads the version first).
- Contracts removed from `scaffold.yml` but still in the database.
- Events whose fields use value kinds the decoder reports as unsupported.
- Clocks: gap and health times use the machine's clock.

### What is overengineered?

- **Schema migrations for a database that can be deleted.** Three migrations exist. They protect a user who upgraded with months of history, so they stay, but no more should be added without a need.
- **Network flexibility in `track`** (any network name with its own RPC URL and passphrase). Useful for local and testnet; for anything else nobody has asked.
- **The origin allow-list** (`--allow-origin`) for a localhost tool. It came from a security finding about DNS rebinding, so it stays.

Not overengineered although it looks heavy: the TypeScript generator (it is the reason to choose this over a plain poller), the gap logic, and the redaction code.
