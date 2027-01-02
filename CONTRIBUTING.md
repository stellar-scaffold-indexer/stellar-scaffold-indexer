# Contributing

Thanks for looking at stellar-scaffold-indexer. This is a small project and changes are easiest to review when they are small too.

## Set up

You need Rust 1.89 or newer.

```sh
git clone https://github.com/stellar-scaffold-indexer/stellar-scaffold-indexer
cd stellar-scaffold-indexer
cargo test
```

Before opening a pull request, run what CI runs:

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
```

CI runs the tests on Linux, Windows and macOS, and checks that the code builds on Rust 1.89.

## How the code is laid out

| File | What it does |
| --- | --- |
| `src/main.rs` | Command line, the poll loop, reporting of poll errors. |
| `src/hooks.rs` | The Scaffold extension protocol: `manifest` and `post-deploy`. |
| `src/track.rs` | `track`: register a contract Scaffold fires no hook for. |
| `src/scaffold.rs` | Reads the resolved network config from `stellar-scaffold config show --json`. |
| `src/indexer.rs` | One poll of one contract: where to start, gaps, paging, saving. |
| `src/rpc.rs` | The stellar-rpc client: retries, headers, `getEvents`, `getLedgerEntries`. |
| `src/db.rs` | SQLite storage, schema migrations, gap bookkeeping. |
| `src/server.rs` | The localhost HTTP API (`/events`, `/status`). |
| `src/spec.rs`, `src/decode.rs`, `src/scval.rs` | Reading a contract's spec and decoding events with it. |
| `src/tsgen.rs` | Generating the TypeScript client. |

## Tests

Most behaviour is tested without a network. `src/indexer.rs` has a fake RPC node that follows stellar-rpc's `getEvents` window and cursor rules, and `src/rpc.rs` tests the real HTTP client against a local socket. If you change how events are fetched, saved or decoded, add a test that fails without your change.

Changes to the generated TypeScript should be checked with `tsc --strict` against the generated files, since the unit tests only compare text.

`scripts/e2e-local.sh` checks the whole thing against a real stellar-rpc: it starts the `stellar/quickstart` image, makes real contract events, then runs `track`, `sync` and `serve` and checks what comes back. It needs docker, the `stellar` CLI and a built indexer (`INDEXER=path/to/binary bash scripts/e2e-local.sh`); a first start of the network can take several minutes, and `NO_START=1` reuses a network that is already running.

`scripts/e2e-recovery.sh` needs the same and `python3`. It kills the indexer while transfers are made, then cuts it off
from the node while more are made, and fails unless each transfer is stored once and only once.

`scripts/e2e-scaffold.sh` needs the same, `stellar-scaffold` on your `PATH` and Rust's `wasm32v1-none` target. Scaffold
builds and deploys the project in `scripts/scaffold-app/`, which runs the deploy hook, and the test reads the events back.

If you change behaviour that talks to a real node or to the Scaffold CLI, please also say in the pull request what you ran it against (testnet, local quickstart, which Scaffold version). If you could not run it, say that instead.

## Pull requests

- Keep one change per pull request, with a message that says what changes for the user.
- Do not mix formatting changes with other changes.
- Update [ROADMAP.md](ROADMAP.md) in the same pull request: tick what you finished, add what you found. If the change touches no roadmap item, put `Roadmap: none - <reason>` on a line of its own in a commit message. CI checks this.
- If you add, move or remove a file, update [docs/project_structure.md](docs/project_structure.md). If you change a design decision, update [docs/ARCHITECTURE_ESSENTIALS.md](docs/ARCHITECTURE_ESSENTIALS.md).
- Update the README if a command, option or limit changes, and add a line to `CHANGELOG.md`.
- Be honest about limits. If something is untested or only works in some cases, the README should say so.

## Reporting problems

Bugs and ideas go in issues; there are templates. For a security problem, see [SECURITY.md](SECURITY.md) and do not open a public issue.
