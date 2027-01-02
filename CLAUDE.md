# CLAUDE.md

How a coding agent works in this repository. Read `AGENTS.md` first (one rule about how to build),
then this file, then `docs/ARCHITECTURE_ESSENTIALS.md` before changing any code.

## What this is

A Scaffold Stellar extension that indexes a project's contract events into SQLite, serves them over
a localhost HTTP API, generates typed TypeScript, and reports gaps in history. What it must do:
`docs/PRD.md`. How it is built: `docs/ARCHITECTURE.md`. Where files go: `docs/project_structure.md`.

## Keep ROADMAP.md up to date (every contribution, no exception)

`ROADMAP.md` lists all remaining work to reach 100% readiness, by phase. **Every change that
completes, starts, adds, removes or re-scopes a roadmap item must update `ROADMAP.md` in the same
commit or pull request.** Tick the item and date it, add the item you discovered, move what you
deferred. A change that touches no roadmap item says why on a line of its own in a commit message:
`Roadmap: none - <reason>`. CI enforces this with `scripts/check_roadmap.py`. If you change a file or
folder, update `docs/project_structure.md`; if you change a design decision, update
`docs/ARCHITECTURE_ESSENTIALS.md` and `docs/ARCHITECTURE.md`; if you change behaviour, update the
README, `CHANGELOG.md` and `docs/PRD.md`.

## Commands

```bash
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked                      # about 110 tests, no network needed
cargo +1.89.0 check --all-targets --locked   # the minimum supported Rust

# ROADMAP.md updated, or a commit says why not (CI runs both)
python3 scripts/check_roadmap.py origin/main
python3 -m unittest discover -s scripts

# against a real local Stellar network (needs docker and the stellar CLI; slow)
INDEXER=target/debug/stellar-scaffold-indexer bash scripts/e2e-local.sh
# the same, with Scaffold building and deploying (also needs stellar-scaffold and wasm32v1-none)
INDEXER=target/debug/stellar-scaffold-indexer bash scripts/e2e-scaffold.sh
```

On the author's Windows machine run cargo in WSL with a separate `CARGO_TARGET_DIR` and a low job
count (`-j 2`), through a login shell (`wsl bash -lc "..."`). Do not run several builds or test
suites at once; this machine slows to a crawl.

## Rules that do not bend

1. **Never lose silently.** A missing range is a recorded gap that `/status`, the log and the typed client all show.
2. **Events and the scan position are saved in one transaction.**
3. **Keys stay home.** Headers go only to that network's RPC URL, are never stored or printed, and redirects are not followed. URLs print as host only.
4. **Text from nodes, Scaffold and contract specs is untrusted:** escape it where it lands, strip control characters before printing, keep the XDR depth limit.
5. **Never edit or reorder an existing migration.** Add a new one at the end.
6. **Do not weaken the API's Host and Origin checks.** There is no `*`.
7. **Prove tests can fail.** Write the test first and see it fail, or break the code on purpose and watch the test notice. Run the whole suite, not a filter, before trusting a result.
8. **A change to how events are fetched, paged or decoded** adds a test against the fake node and, where it touches the real node, says what it was run against.
9. **Honest wording:** no claim of users, partners or traction; mainnet is untried; say so.
10. **No release, tag or publish without the owner's yes.** Nothing that costs money.

## How to work

- **Understand before you build.** Read the code that does something similar and follow its patterns.
- **Small, single-purpose commits** with a message that says what and why. No trailers that name an AI tool as author or co-author. Chain commands with `&&`, never `;`, so a failed test blocks the commit. Push after each commit.
- **Do not add a dependency** without a reason written in the pull request.
- **Wait for CI** before pushing again when its result matters.
- **Stop only the processes you started,** by id.

## When a feature does not fit

If you cannot build something cleanly in the existing structure, stop before writing it and say so,
with the refactor you would recommend (see `AGENTS.md`). Do not bolt it on.
