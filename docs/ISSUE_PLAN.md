# Issue plan

A plan for contributor issues, by roadmap phase. **No issue has been created.** Each is
independent of the others, small, and says exactly what done looks like. Issues are opened when
there are people to work on them, a few at a time, so that none sits stale.

Each issue, when it is written, has: the phase, why it matters in one sentence, the files to touch,
what "done" means, and the check to run (`cargo test --locked`, `cargo clippy`, `cargo fmt`).
Template:

> **Phase N: title.** What is wrong or missing, in plain words, and who it affects.
> **Where:** the files. **Done when:** a test that fails before the change and passes after.
> **Not part of this:** what to leave alone. **Roadmap:** the item to tick.

## Counts

| Phase | Items | Issues to open | Good first issues |
|---|---|---|---|
| 0 Easy to enter | 9 | 2 | 2 |
| 1 Long-running projects | 6 | 4 | 2 |
| 2 Scaffold and the node move | 5 | 3 | 1 |
| 3 Beyond a local network | 2 | 0 | 0 |
| 4 Easy to install | 5 | 3 | 2 |
| 5 Proof | 3 | 3 | 2 |
| 6 Coordination | 1 | 0 | 0 |
| **Total** | | **15** | **9** |

## Phase 0: easy to enter (2)

1. **A CODEOWNERS file** (S). *Good first issue.*
2. **Dependabot for Cargo and Actions, and pin the Actions to commit hashes** (S). Done when the roadmap check treats a Dependabot pull request the way CONTRIBUTING says. *Good first issue.*

## Phase 1: long-running projects (4)

3. **Show the database size in `status` and `/status`** (S). Test: a populated database reports its page count times page size. *Good first issue.*
4. **Decode or explain the three unsupported value kinds** (S). Docs and a test of what is stored. *Good first issue.*
5. **A `prune` command** (M). Test: after pruning, the scan position is unchanged and no gap appears.
6. **Limits on slow or oversized local requests** (M). Test with a client that sends one byte a second.

(`untrack`, 1.5, needs a decision on what happens to a contract's stored events; it is written up
as a discussion first.)

## Phase 2: Scaffold and the node move (3)

7. **Check the generated TypeScript with `tsc --strict` in CI** (M). Needs Node in the job; the files come from the existing generator tests.
8. **A contract upgrade that changes an event** (M). Test what is stored, served and typed.
9. **Record the versions the end-to-end run covers, and print them in the log** (S). *Good first issue.*

(2.1, a real Scaffold build in CI, is large and needs a decision about pinning first; 2.5 needs the
provider findings from 3.1.)

## Phase 4: easy to install (3)

10. **A quickstart guide from a fresh `stellar scaffold init`** (S). Docs only; the author of the guide has to run it. *Good first issue.*
11. **`cargo binstall` metadata** (S), after prebuilt binaries exist. *Good first issue.*
12. **Prebuilt binaries in the release workflow, tried on three systems** (L).

## Phase 5: proof (3)

13. **One command that runs the story on a local network and prints what happened** (M).
14. **Generate the test counts in the README** (S). *Good first issue.*
15. **State which Scaffold, node and CLI versions each release was tried with** (S). *Good first issue.*

## Held back

| Item | Why it waits |
|---|---|
| 1.5, 1.6 | a decision first; a release needs the owner's yes |
| 2.1, 2.5 | a decision about pinning, and provider findings |
| Phase 3 | needs a provider chosen by the owner |
| 4.3, 4.5 | crates.io needs the owner's yes; the recording is the maintainer's |
| Phase 6 | the owner's decision |

## Rules for issues

- One thing per issue; an issue that needs another issue first is not ready.
- Never an issue to change how a page of events is read, or what the API allows, without a maintainer writing the test first.
- No issue asks for anything that costs money.
