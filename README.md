<p align="center"><img src="https://raw.githubusercontent.com/stellar-scaffold-indexer/.github/main/profile/logo.svg" alt="Scaffold indexer logo" width="128"></p>

# stellar-scaffold-indexer: your Stellar contracts' events, kept and queryable

[![Built for Stellar](https://img.shields.io/badge/built%20for-Stellar-000000?logo=stellar&logoColor=white)](https://stellar.org)
[![Soroban](https://img.shields.io/badge/reads-Soroban%20events-7B61FF)](https://developers.stellar.org/docs/build/guides/events)
![Rust](https://img.shields.io/badge/written%20in-Rust-b7410e)
[![CI](https://github.com/stellar-scaffold-indexer/stellar-scaffold-indexer/actions/workflows/ci.yml/badge.svg)](https://github.com/stellar-scaffold-indexer/stellar-scaffold-indexer/actions/workflows/ci.yml)
[![End-to-end (real RPC)](https://github.com/stellar-scaffold-indexer/stellar-scaffold-indexer/actions/workflows/e2e.yml/badge.svg)](https://github.com/stellar-scaffold-indexer/stellar-scaffold-indexer/actions/workflows/e2e.yml)
[![Release](https://img.shields.io/github/v/release/stellar-scaffold-indexer/stellar-scaffold-indexer)](https://github.com/stellar-scaffold-indexer/stellar-scaffold-indexer/releases/latest)
![Status](https://img.shields.io/badge/status-early%2C%20not%20audited-orange)
[![Licence](https://img.shields.io/badge/licence-Apache--2.0-lightgrey)](LICENSE)

**Documentation:** [Why this exists](#why-this-exists) · [What you get](#what-you-get) · [What it is and isn't](#what-it-is-and-what-it-isnt) · [See it work](#see-it-work) · [Install](#install) · [Use](#use) · [HTTP API](#http-api) · [Architecture](docs/ARCHITECTURE.md) ·
[Limitations](docs/LIMITATIONS.md) · [Roadmap](ROADMAP.md) · [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md)

**Built for Stellar. Local Soroban event indexing for [Scaffold Stellar](https://github.com/stellar-scaffold/cli) projects.**

An extension, written in Rust, that collects your contracts' events from Stellar RPC, keeps them in a SQLite database
on your machine, and serves them to your app over a local HTTP API, with TypeScript types generated from each
contract's own event declarations. Tried on a local network, testnet and futurenet; mainnet is untried. Not audited.

## Why this exists

A Soroban contract tells the outside world what happened by emitting events: a payment, a vote, a move in a game. Apps
need to show them.

**By default, a Stellar RPC server keeps only about 7 days of events. After that, your app can't ask it for them.**
Providers can keep more, but an app that wants its own history has to save it. Doing that by hand means writing the
polling, paging, decoding, storage and restart handling yourself, and that code has a quiet way to fail: resume after
downtime from a position older than the server keeps, and events are missed with no signal
([js-stellar-sdk#1618](https://github.com/stellar/js-stellar-sdk/issues/1618)).

Scaffold Stellar's own tracker asks for indexing as an extension
([stellar-scaffold/cli#164](https://github.com/stellar-scaffold/cli/issues/164), still open). This project is an answer
to it: it does that job once, inside the Scaffold workflow you already run.

Run it at least once inside the server's window and it carries on where it stopped. If it was off for longer, it tells
you which ledgers it could not read.

<p align="center"><img src="docs/demo.svg" alt="A contract is called and the indexer saves the event. The indexer is stopped, the contract is called again, and after a restart both events are there." width="860"></p>

A replay of a real run on testnet, 1 January 2027, with output shortened. [The first call](https://stellar.expert/explorer/testnet/tx/fd8d5c344e272bd93e0282072a99f80e41b5857cda6e8056a951688f103f8bd2) was made while the indexer was running, [the second](https://stellar.expert/explorer/testnet/tx/8004593f8c9a808a3ae8861001158351feca64f3a1f4b283cef3ed431daae095) while it was off.

## What you get

- **No setup per contract.** After each deploy, Scaffold hands the extension the contract id, its Wasm and the RPC URL. The extension starts tracking the contract and reads the event declarations from its spec. CI does this for real: [Scaffold builds and deploys a contract](scripts/e2e-scaffold.sh), its hook registers it, and the events are read back (with Scaffold CLI 0.0.35).
- **Resumes after a restart.** Events and the scan position are saved together in one transaction, so a restart carries on from what was really saved. Restarts, a cut connection and a killed `serve` have been tested with nothing lost or stored twice, and [a script](scripts/e2e-recovery.sh) repeats that against a real node in CI ([what it does and does not show](docs/LIMITATIONS.md#what-has-and-has-not-been-checked)).
- **Gaps are reported.** Before every request the indexer checks the oldest ledger the node still holds. If its position is older, the skipped ledger range is stored as a gap, logged as a warning, and returned by `/status` until those ledgers are read (after a `rescan`, against a node that still has them). This also catches providers that answer an out-of-range request with an empty success instead of an error.
- **Decoded with the contract's own spec.** Events are matched to the contract's `#[contractevent]` declarations using the same rules as `parseEvent` in js-stellar-sdk, and stored with their params by name. Events that match no declaration are kept raw, never dropped.
- **Follows redeploys.** A fresh deploy replaces the previous deployment of the same contract; a network reset (restarted local quickstart, testnet reset) is detected and the stale contract is no longer polled.
- **Typed frontend queries.** Each deploy writes `app-lib/indexer/<contract>.ts` with an interface per event and a small client for the local API. (A contract named `client` gets `client.contract.ts`, because `client.ts` is that shared client.)

## What makes it different

- **It is part of the Scaffold project.** You add two lines to `scaffold.yml`; each contract Scaffold deploys is
  tracked from then on. There is no database server, container or account to set up: you run one command beside your
  dev server.
- **What it has collected stays with you,** in one SQLite file, after the RPC server has dropped it.
- **Missing history is said,** not hidden: as a gap in `/status`, in the log and in the generated client.
- **You read stored events with types.** The Stellar SDK's generated bindings can also type and parse an event, but
  they do not keep it. Here the types describe what you query back from the database.

## What it is, and what it isn't

It is a development tool for apps built with Scaffold Stellar, sized for one developer's machine and small apps.

It is **not**:

- a replacement for general-purpose indexers (for example [SoroTrail](https://github.com/sorotrail/SoroTrail)), hosted
  indexing services or production data infrastructure;
- an index of contract state, balances or transaction history: only events;
- a way to recover events the RPC server has already dropped;
- proven on mainnet.

You may not need it if you only show events from the last few days, which `getEvents` already gives you, or if your app
can use an archival RPC provider's longer history (the Stellar SDK has a beta `queryEvents` method for it).

## See it work

A real run on Stellar testnet, 28 December 2026. The contract ([`CB5KL…YZKP`](https://stellar.expert/explorer/testnet/contract/CB5KLO2SGUSOCJJQMYHC4UOHAEJJ2ZHHV5KAYFNTP6SUEVN6WIMOYZKP)) declares one event:

```rust
#[contractevent]
pub struct Pinged {
    #[topic]
    pub from: Address,
    pub n: u32,
}
```

It was called once with `7`: [the transaction](https://stellar.expert/explorer/testnet/tx/656221952276e7bcbad11841cbfa7fd7b4d13005f59612882648931d769d9b33). Then the indexer was pointed at the contract:

```console
$ stellar-scaffold-indexer track CB5KLO2SGUSOCJJQMYHC4UOHAEJJ2ZHHV5KAYFNTP6SUEVN6WIMOYZKP --name evtest --network testnet --project . --from-ledger 6490997 --port 8798
indexer: tracking evtest (CB5KL…YZKP) on testnet from ledger 6490997; 1 event declaration
indexer: wrote app-lib/indexer/evtest.ts
$ stellar-scaffold-indexer sync --project .
indexer: evtest (CB5KL…YZKP): +1 events
$ stellar-scaffold-indexer serve --project . --port 8798
```

`GET http://127.0.0.1:8798/events?contract=evtest` returned:

```json
{
  "events": [
    {
      "id": "0027878628423495680-0000000000",
      "contractName": "evtest",
      "contractId": "CB5KLO2SGUSOCJJQMYHC4UOHAEJJ2ZHHV5KAYFNTP6SUEVN6WIMOYZKP",
      "name": "Pinged",
      "fields": { "from": "GCKWMAUNRSDYOBM43ODD3ZTTW5JAJJRM5XP4BW2AUWVS644SVUQFBPTL", "n": 7 },
      "topics": ["pinged", "GCKWMAUNRSDYOBM43ODD3ZTTW5JAJJRM5XP4BW2AUWVS644SVUQFBPTL"],
      "data": { "n": 7 },
      "ledger": 6490999,
      "ledgerClosedAt": "2026-12-28T17:24:16Z",
      "successful": true,
      "txHash": "656221952276e7bcbad11841cbfa7fd7b4d13005f59612882648931d769d9b33"
    }
  ],
  "next": null
}
```

And the generated `app-lib/indexer/evtest.ts`, shortened, gives your frontend the types:

```ts
export interface PingedEvent {
  /** topic, address (strkey) */
  from: string;
  /** data, U32 */
  n: number;
}

export function evtestEvents(options?: IndexerOptions) {
  return createIndexerClient<EvtestEvents>(contractName, options);
}
```

In a Scaffold project you don't run `track` yourself: the deploy hook does it. Testnet is reset from time to time, and the links above stop working when that happens.

## Install

```sh
cargo install --git https://github.com/stellar-scaffold-indexer/stellar-scaffold-indexer --tag v0.2.4 --locked
```

This installs the latest release, with the dependency versions it was tested with. Fixes made since, including two
dependency security updates, are listed under "Unreleased" in the [changelog](CHANGELOG.md). It puts `stellar-scaffold-indexer` on your `PATH`, where Scaffold finds it. It compiles from source, which took between 5.5 and 12 minutes on a modest machine (Linux, 2 build jobs; the longer time was with other builds running).

## Use

1. Register the extension in `scaffold.yml`:

   ```yaml
   extensions:
     indexer:
   ```

   Projects still on `environments.toml` add `extensions = ["indexer"]` under the environment instead.

2. Build or watch as usual. After each contract is deployed you will see:

   ```
   indexer: tracking guess-the-number (CDTB…X2QA) on testnet from ledger 1234567; 2 event declarations
   indexer: wrote app-lib/indexer/guess-the-number.ts
   ```

3. Run the indexer next to `stellar scaffold watch` (for example in the same `concurrently` script as the dev server):

   ```sh
   stellar-scaffold-indexer serve
   ```

4. Query from the frontend. The generated file is plain TypeScript in `app-lib/indexer/`. In a fresh Scaffold app that folder is not exported by `app-lib`'s `package.json`, so either import it by relative path (`../../../app-lib/indexer/guess-the-number` from `templates/react/src`) or add one line to the `exports` of `app-lib/package.json`: `"./indexer/*": "./indexer/*.ts"`. With that line, this type-checks in the React template:

   ```ts
   import { guessTheNumberEvents } from "@stellar-scaffold/app-lib/indexer/guess-the-number";

   const events = guessTheNumberEvents();
   const { events: guesses, next } = await events.listByName("Guessed", { order: "desc", limit: 20 });
   guesses[0].fields; // typed from the contract's event declaration

   const [status] = await events.status();
   if (status.gaps.length) console.warn("history is incomplete", status.gaps);
   ```

   Only events the contract declares are indexed. The `guess-the-number` contract in a fresh `stellar-scaffold init` app declares none (the `Guessed` event above is one you add with `#[contractevent]`), so out of the box the indexer reports "0 event declarations" and stores nothing.

## Configuration

All optional, under the extension's entry in `scaffold.yml`:

| Key | Default | Meaning |
| --- | --- | --- |
| `db_path` | `.scaffold-indexer/events.sqlite` | Database file, relative to the project root. Pass the same path to `serve --db` if you change it. |
| `ts_out_dir` | `app-lib/indexer` (only if `app-lib/` exists) | Where the TypeScript modules are written. |
| `port` | `8787` | The port written into the generated client. Pass the same port to `serve --port`. |

The default folder `.scaffold-indexer/` writes its own `.gitignore` (it holds the database, and the RPC URLs with any key in them). If you change `db_path`, add that folder to your `.gitignore` yourself.

## Commands

| Command | What it does |
| --- | --- |
| `serve [--port 8787] [--interval 5] [--allow-origin ORIGIN]` | Poll every tracked contract and serve the HTTP API on `127.0.0.1`. |
| `sync` | Poll once and exit. |
| `serve --from-scaffold` / `sync --from-scaffold` `[--network N]` | First track the contracts pinned in `scaffold.yml`, and poll with the RPC headers from the Scaffold config (see below). |
| `status` | Tracked contracts, event counts, how far each is scanned, and gaps. |
| `track <contract-id> --name N [--network testnet] [--from-ledger L] [--wasm file]` | Start indexing a contract Scaffold fires no hook for (see below). |
| `rescan <name-or-id> --from-ledger N` | Move a contract back to ledger `N`. The next `sync`, or a running `serve`, reads from there; `rescan` itself fetches nothing. One `sync` covers at most about 500,000 ledgers, so repeat it for a longer range. Stored events are kept and duplicates ignored. |
| `manifest`, `post-deploy` | Called by Scaffold. |

All accept `--project <dir>` and `--db <path>`. Without `--project`, the project is the nearest folder, from where you run the command upwards, that has a `scaffold.yml` or an `environments.toml`, so a command run inside `contracts/` uses the same database as one run at the top. This is newer than v0.2.4, which the install command above uses: with that version, run commands from the project's top folder, or pass `--project`.

## Contracts Scaffold does not deploy

Scaffold calls the extension only for contracts it deploys itself. A contract pinned by `id` in `scaffold.yml`, or one deployed before you added the extension, is tracked with one command:

```sh
stellar-scaffold-indexer track CB2PW…ASAY --name token --network testnet
```

The event declarations are read from the contract's code on the RPC node, the same TypeScript client is written to `app-lib/indexer`, and `serve` or `sync` indexes it from the oldest ledger the node holds, at most 500,000 ledgers back (or from `--from-ledger`). Notes:

- `testnet` and `local` have default RPC URLs. `mainnet` and `futurenet` need `--rpc-url` (a provider of your choice); any other network name needs `--rpc-url` and `--passphrase`. `--env` sets the label stored for the contract if it should differ from `--network`.
- If the node no longer holds the contract's code, pass the Wasm yourself with `--wasm path/to/contract.wasm`.
- A Stellar Asset Contract has no spec: it is tracked, and its events are stored undecoded (raw topics and data stay queryable).
- `track --from-scaffold [--network N]` registers every contract pinned by `id` on that Scaffold network in one go. It asks `stellar-scaffold config show --json` for the resolved configuration, so `scaffold.yml` is never parsed here and the Scaffold CLI must be on your `PATH`. Without `--network` it uses the network Scaffold would build for (`STELLAR_NETWORK`, then `stellar network use`, then `local`).
- Running `track` again for the same id updates its name and network and keeps its progress, unless you pass `--from-ledger`.

## RPC providers that need an API key

If the `rpc-headers` of your Scaffold network carry a key (for example `Authorization: Bearer ${env.RPC_TOKEN}`), start with `serve --from-scaffold` or `sync --from-scaffold`. The headers are read from Scaffold each time the command starts, sent only to that network's RPC URL, and never written to the database or the log (only the header names are printed). Without the flag nothing is sent.

Limit: Scaffold does not pass `rpc-headers` to extension hooks, so a deploy hook on an authenticated network cannot read the node's Wasm itself. Run `track --from-scaffold` (or `serve --from-scaffold`) after the build to register pinned contracts, and use the testnet's public RPC or `--wasm` for the rest.

## HTTP API

Localhost only, JSON. Who may use it:

- A request must be addressed to `localhost`, `127.0.0.1` or `[::1]` on the server's port (its `Host` header). Anything else gets 403. This is what stops a malicious web page from reaching the API through DNS rebinding.
- A browser page may read the answers only if its origin is on this machine (`localhost`, `127.0.0.1`, `[::1]` or `*.localhost`, any port, so a Vite or Next dev server works), or if you list it with `serve --allow-origin http://192.168.1.20:5173` (repeatable). Such a page may send its own request headers (`Content-Type`, an API key of its own). The matching origin is echoed in `Access-Control-Allow-Origin`; there is no `*`. Other origins get 403, including `null` (sandboxed pages, `file://`).
- Requests with no `Origin` header (curl, scripts, the generated client under Node) are answered normally.
- A frontend served under another hostname (a Codespaces or tunnel URL) is refused, because the Host check also applies to what the browser sends. There is no option to relax that yet.

- `GET /events?contract=<name or id>` with optional `name=<declaration>` (the event struct's name, matched without regard to case), `after=<event id>`, `limit=<1-1000, default 100>`, `order=asc|desc`, `all=true` (include earlier deployments of that name), `env=<network>`. Returns `{ events, next }`; pass `next` as `after` for the next page. If the same contract name is tracked on several networks (for example `local` and `testnet`), the answer is `409` until you pass `env` (the generated client takes it as the `env` option) or use the contract id, so events of different chains are never mixed.
- `GET /status[?contract=<name or id>]` returns each deployment's progress, event count and gaps, and whether the indexer is healthy: `lastError` (null when the latest poll worked), `lastOkAt` and `lastPollAt` (unix seconds), `nodeLatestLedger` and `lagLedgers` (how far the stored history trails the node). A non-null `lastError`, a growing `lagLedgers` or any entry in `gaps` means the history you are reading may be incomplete or stale.
- `GET /health`

Each event:

```json
{
  "id": "0005302318116790272-0000000001",
  "ledger": 1234567,
  "ledgerClosedAt": "2026-12-12T10:00:00Z",
  "txHash": "…",
  "contractId": "C…",
  "contractName": "fungible_token",
  "successful": true,
  "name": "Transfer",
  "fields": { "from": "G…", "to": "G…", "amount": "2500000" },
  "topics": ["transfer", "G…", "G…"],
  "data": "2500000"
}
```

Integers wider than 32 bits are decimal strings, bytes are hex, addresses are strkeys.

## How it decides where to start

| Situation | Start |
| --- | --- |
| Fresh deploy | 720 ledgers (about an hour) before the hook ran, to keep events from the constructor and `after_deploy` calls. |
| Contract already deployed when the extension was added | The oldest ledger the RPC node holds, but at most 500,000 ledgers back (about a month). Older ledgers the node holds are recorded as not read; `rescan` reads them. |
| Upgrade, or an unchanged contract already tracked | Where it left off. |

## Limits

- History older than the RPC node's retention window cannot be fetched; the indexer records it as a gap instead of pretending it is complete. A provider with longer retention gives a longer backfill.
- Scaffold fires no hook for contracts pinned by `id`, so they are not tracked automatically: register each one with `track`. The extension does not read `scaffold.yml` to find them.
- User-defined types inside events are written into the TypeScript client when the contract's spec defines them: structs become interfaces (tuple structs, arrays), enums a union of their numbers, unions `["Case", ...values]` tuples. A type the spec does not define stays `unknown`.
- Events are stored as decoded when they were indexed. A newer version does not re-decode them; to get a new decoding, delete `.scaffold-indexer/` and index again (only possible for history the node still holds).
- One poll loop and a single-threaded HTTP server: sized for development and small apps. The server has no limits yet
  on slow or oversized local requests, and no authentication.
- The database only grows: nothing prunes it yet.
- Mainnet has never been run. What has and has not been checked is listed in [docs/LIMITATIONS.md](docs/LIMITATIONS.md).

## Develop

```sh
cargo test
cargo fmt --check
cargo clippy --all-targets -- -D warnings
```

Rust 1.89 or newer is required. See [CONTRIBUTING.md](CONTRIBUTING.md).

The tests run the poll loop against a fake RPC node that follows stellar-rpc's `getEvents` window and cursor rules, including the retention edge cases.

## Documentation

| | |
|---|---|
| [PRD](docs/PRD.md) | what it is for, who for, and what is built and not |
| [Architecture](docs/ARCHITECTURE.md) and [essentials](docs/ARCHITECTURE_ESSENTIALS.md) | how it works, and the decisions not to break |
| [Project structure](docs/project_structure.md) | where every file lives and where a new one goes |
| [Limitations](docs/LIMITATIONS.md) and [threat model](docs/THREAT_MODEL.md) | what has and has not been checked, and who could attack what |
| [Roadmap](ROADMAP.md) | all the work that remains, by phase |
| [Issue plan](docs/ISSUE_PLAN.md) | how the remaining work is cut into small tasks |

## License

Apache-2.0
