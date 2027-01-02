# Roadmap

Everything that remains before the indexer can be called finished for what it sets out to do, in
order. Sizes: **S** (an hour or two), **M** (a day), **L** (several days). `[x]` means done and dated.

**Every contribution updates this file** (see [`CLAUDE.md`](CLAUDE.md)): tick what you finished, add
what you discovered, move what you deferred. A change that touches no item says why in a commit
message: `Roadmap: none - <reason>`. CI checks it.

The rest of the documentation: [`PRD`](docs/PRD.md), [`ARCHITECTURE`](docs/ARCHITECTURE.md),
[`ESSENTIALS`](docs/ARCHITECTURE_ESSENTIALS.md), [`structure`](docs/project_structure.md),
[`LIMITATIONS`](docs/LIMITATIONS.md), [`THREAT_MODEL`](docs/THREAT_MODEL.md).

## Where it stands (2 January 2027)

Built and tested: the Scaffold hook, durable polling with gap reporting, the decoder, the HTTP API, the TypeScript
generator, `track`, retries, schema migrations, and three end-to-end runs against a local node: one indexes real
events, one kills the indexer and cuts it off from the node, and one has Scaffold build and deploy a contract so that
the deploy hook runs. Version 0.2.4 is released. The fixes made since, two dependency security updates among them, are
not in a release yet: see the [changelog](CHANGELOG.md). Never run on mainnet. No outside user yet.

## Phase 0: the project is easy to enter

Documents, checks and housekeeping. Nothing here changes behaviour.

- [x] 0.1 PRD, architecture, essentials, project structure, limitations, threat model (S, 2026-12-20)
- [x] 0.2 AGENTS.md and CLAUDE.md, including the rule that every contribution updates this file (S, 2026-12-20)
- [x] 0.3 CI fails when a change neither updates this file nor says why (S, 2026-12-20)
- [x] 0.4 The pull request template and CONTRIBUTING ask about this file; the README links the documents (S, 2026-12-20)
- [x] 0.5 CODEOWNERS (S, 2026-12-24)
- [x] 0.6 Dependabot for Cargo and the GitHub Actions pins. Its pull requests will not touch this file, so decide how the roadmap check treats them (S, 2026-12-24)
- [x] 0.7 Pin the GitHub Actions to commit hashes instead of tags (S, 2026-12-24)
- [x] 0.8 Turn on GitHub's private vulnerability reporting, which SECURITY.md tells people to use (S, 2026-12-24)
- [x] 0.9 Add topics to the repository (there is no website yet to link) (S, 2026-12-24)

## Phase 1: it survives a long-running project

Problems found by reading the code, all described in [`LIMITATIONS`](docs/LIMITATIONS.md).

- [ ] 1.1 Limits on slow or oversized local requests: a read timeout, a cap on the request line and headers, and answers that do not block the poll (M)
- [ ] 1.2 A way to prune: `prune --keep-ledgers N` or `--older-than`, never touching the scan position, with a test that a prune does not create a gap (M)
- [ ] 1.3 Show the database's size and event count in `status` and `/status` (S)
- [ ] 1.4 Decide what to do with the three value kinds that are stored as unsupported: decode them, or say in the README why they will not be (S)
- [ ] 1.5 An `untrack` command for contracts that were removed from `scaffold.yml` (M)
- [x] 1.6 Release 0.2.3 with the fix for the browser preflight headers (S, 2026-12-24)
- [x] 1.7 A gap is cleared once its ledgers have been read, for example after a `rescan` against a node that keeps more (S, 2026-12-26)
- [x] 1.8 Ledgers a node drops while it is answering are recorded as a gap (S, 2026-12-26)
- [x] 1.9 The first scan of a contract goes back at most 500,000 ledgers and records the rest as not read, so a node with all history is not read from its first ledger (S, 2026-12-26)
- [x] 1.10 Release 0.2.4 with the three history fixes (S, 2026-12-26)
- [x] 1.11 A command run from a folder inside the project finds the project, as Scaffold does (S, 2026-12-28)
- [x] 1.12 A contract named `client` no longer overwrites the shared `client.ts` (S, 2026-12-31)
- [x] 1.13 A contract type named like one TypeScript or the module uses (`Record`, `Array`) no longer breaks the generated file (S, 2026-12-31)
- [x] 1.14 An empty map that is not keyed by text is stored as an empty list, as the generated types say (S, 2026-12-31)
- [x] 1.15 `next` is null on the last page, also when that page is exactly full (S, 2026-12-31)

## Phase 2: it keeps working when Scaffold and the node move

- [x] 2.1 Run a real Scaffold build in the end-to-end workflow, pinned to a Scaffold version, so a change in the extension protocol is seen (L, 2027-01-02: Scaffold CLI 0.0.35; a newer release is seen when the pin is moved)
- [ ] 2.2 Check the generated TypeScript with `tsc --strict` in CI (M)
- [ ] 2.3 A test for a contract upgrade that changes an event declaration: what is stored, what is served, what the types say (M)
- [ ] 2.4 Keep the end-to-end run's node image and CLI versions current and say which ones it covers (S)
- [ ] 2.5 Spread polls across contracts and honour `Retry-After` for all of them together when one provider rate-limits (M)

## Phase 3: beyond a local network

- [ ] 3.1 Run it against a mainnet RPC provider that has a free tier, and write down its retention window, its limits and how it answers out-of-range requests (M, the owner chooses the provider)
- [ ] 3.2 An option for a frontend served under another hostname (a tunnel or a Codespace), if somebody needs it. It must keep the Host check by default (M)

## Phase 4: easy to install and try

Today `cargo install` compiles for 5 to 12 minutes.

- [ ] 4.1 Prebuilt binaries for Linux, macOS and Windows in the release workflow, tried on three systems before the release is created (L)
- [ ] 4.2 Metadata so `cargo binstall` finds those binaries (S)
- [ ] 4.3 Publish the crate to crates.io (S, needs the owner's yes)
- [ ] 4.4 A guide that starts from a fresh `stellar scaffold init`, adds an event to the example contract, and reads it from the frontend (S)
- [ ] 4.5 A short recording of that workflow (S, made by the maintainer)
- [x] 4.6 The README opens with why it matters and a replay of a real testnet run: an event saved while the indexer runs, and one sent while it is off (S, 2027-01-01)
- [x] 4.7 The README says near the top why the extension exists, what it offers, how it differs and what it is not (S, 2027-01-02)

## Phase 5: proof anyone can repeat

- [ ] 5.1 One command that runs the whole story on a local network and prints what happened (M)
- [ ] 5.2 Publish the test counts in the README, generated so they cannot go stale (S)
- [ ] 5.3 Say in the README which Scaffold, node and CLI versions each release was tried with (S)
- [x] 5.4 The killed indexer and the cut connection can be repeated by anyone against a real node, and CI runs it (2 January 2027)

## Phase 6: coordination

- [x] 6.1 Tell the Scaffold issue that asks for an indexer extension that this one exists (the owner's decision: it is a public comment on someone else's project, made 2026-12-30)

## Waits for a real need

Not on the list because nobody has hit the problem: filtering by an event's field value, a push
channel to the browser, a React hook, GraphQL, other languages than TypeScript, contract state,
other chains.

## Not planned

- A hosted service.
- Indexing anything but events.
- Making the API reachable from other machines without a Host check.

## Change log

| Date | Change |
|---|---|
| 2026-12-31 | Found by deploying a fresh app to testnet: 1.12 added and done |
| 2026-12-31 | Also from that deploy: 1.13 added and done |
| 2026-12-31 | And 1.14 added and done |
| 2027-01-01 | The README shows the problem and a real run first: 4.6 added and done |
| 2026-12-31 | Calling the generated client against `serve`: 1.15 added and done |
| 2026-12-31 | The Scaffold issue was told on 30 December: 6.1 done |
| 2026-12-26 | Version 0.2.4 released; the README installs that tag: 1.10 done |
| 2026-12-26 | Version 0.2.4 prepared, with a test from a skipped first scan to the old events arriving: 1.10 added |
| 2026-12-26 | The first scan is bounded: 1.9 done |
| 2026-12-26 | Ledgers dropped during a request are recorded: 1.8 done |
| 2026-12-26 | A gap is cleared once its ledgers are read: 1.7 done |
| 2026-12-24 | Version 0.2.3 released with the browser preflight fix: 1.6 done |
| 2026-12-24 | Private vulnerability reporting and topics switched on: 0.8 and 0.9 done |
| 2026-12-24 | GitHub Actions pinned to commit hashes: 0.7 done |
| 2026-12-24 | Monthly Dependabot updates added, and the roadmap check lets its commits through: 0.6 done |
| 2026-12-24 | CODEOWNERS added: 0.5 done |
| 2026-12-20 | Roadmap created; 0.1 to 0.4 done |
