# Project structure

The repository as it is on 20 December 2026. Update this file in the same change as any file or
folder is added, moved or removed.

```
stellar-scaffold-indexer/
  README.md                       what it is, how to install and use it, the limits
  ROADMAP.md                      the remaining work, by phase; updated by every contribution
  AGENTS.md                       the rule every coding agent follows
  CLAUDE.md                       how a coding agent works in this repository
  CONTRIBUTING.md  SECURITY.md  CODE_OF_CONDUCT.md  CHANGELOG.md  LICENSE (Apache-2.0)
  Cargo.toml  Cargo.lock          one crate, one binary: stellar-scaffold-indexer

  src/
    main.rs                       command line, the poll loop, reporting of poll errors
    hooks.rs                      the Scaffold protocol: manifest and post-deploy; writes the TypeScript
    track.rs                      `track`: register a contract Scaffold fires no hook for
    scaffold.rs                   reads the resolved config from `stellar-scaffold config show --json`
    indexer.rs                    one poll of one contract: where to start, gaps, paging, saving
    rpc.rs                        the stellar-rpc client: retries, headers, getEvents, getLedgerEntries
    db.rs                         SQLite storage, schema migrations, gap bookkeeping
    server.rs                     the localhost HTTP API and its access rules
    spec.rs  decode.rs  scval.rs  reading a contract's spec, decoding events with it, values to JSON
    tsgen.rs                      generating the TypeScript client
    redact.rs                     keeping URLs and keys out of anything printed
    (each file holds its own unit tests)

  scripts/
    e2e-local.sh                  starts a local Stellar network (docker), makes real events, runs track, sync, serve
    e2e-recovery.sh               on such a network: kills the indexer and cuts it off from the node, then counts
    e2e-scaffold.sh               on such a network: Scaffold builds and deploys a contract, which runs the hook
    scaffold-app/                 the Scaffold project it builds: one contract to deploy and one pinned by id
    local-network.sh              the local network the three scripts above share
    relay.py                      the connection to the node that the recovery run cuts
    expect_events.py              checks that each transfer is served once, page by page
    check_roadmap.py              fails CI when a change neither updates ROADMAP.md nor says why not
    test_check_roadmap.py         tests for that check, using throwaway git repositories

  docs/
    PRD.md                        what the indexer is for and what it must do
    ARCHITECTURE.md               the design in full
    ARCHITECTURE_ESSENTIALS.md    the decisions an agent must not break (one page)
    project_structure.md          this file
    LIMITATIONS.md                what has and has not been checked, and what it cannot do
    demo.svg                      the README's replay of a real testnet run
    THREAT_MODEL.md               what is protected, who attacks, what is left
    ISSUE_PLAN.md                 the phase-by-phase plan for contributor issues (none created)

  .github/
    ISSUE_TEMPLATE/               bug report, feature request
    PULL_REQUEST_TEMPLATE.md
    CODEOWNERS, dependabot.yml    who reviews; monthly version updates
    workflows/ci.yml              tests on Linux, Windows, macOS; fmt and clippy; minimum Rust build; roadmap check
    workflows/e2e.yml             against a real local node: on code changes, weekly, on demand
```

## Not in Git (by design)

`target/`, and in a user's project `.scaffold-indexer/` (the database; it writes its own
`.gitignore`) and `app-lib/indexer/` (generated TypeScript).

## Where a new thing goes

| Adding | Put it in |
|---|---|
| a new HTTP route or query option | `src/server.rs`, with a test, and the README's API section |
| a new column or table | a new entry at the end of `MIGRATIONS` in `src/db.rs`; never edit an earlier one |
| a change to how a page of events is read | `src/indexer.rs`, with a test against the fake node that follows `getEvents` rules |
| a new request to the node | `src/rpc.rs` and the `Rpc` trait, with its fake |
| a new kind of value in events | `src/scval.rs` (JSON) and `src/tsgen.rs` (type), with a `tsc --strict` check of the output |
| a new command | `src/main.rs` (and its own file if it is large, like `track.rs`) |
| anything that prints text from the network | pass it through `src/redact.rs` |
