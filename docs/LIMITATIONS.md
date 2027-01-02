# Limitations

What the indexer does not do, and what it does not prove. Written 20 December 2026, last checked 2 January 2027. The README
lists the day-to-day limits; this file adds what has and has not been checked.

## What has and has not been checked

| Claim | Evidence | Not shown |
|---|---|---|
| No duplicates and no misses across restarts | unit tests against a fake node that follows `getEvents` window and cursor rules, an end-to-end run against a real local node in CI that kills `serve` and cuts it off from the node while transfers are made ([`e2e-recovery.sh`](../scripts/e2e-recovery.sh)), and on testnet (2026-12-31) a cut connection and a killed `serve` with nothing lost or doubled | a node that behaves differently from the fake in a way nobody has seen |
| Gaps are reported when history is gone | tested with the retention edge cases, including providers that answer out of range with an empty success | any real provider's behaviour on mainnet |
| It works inside Scaffold | CI has Scaffold CLI 0.0.35 build and deploy a contract, and checks that the hook registers it, writes the TypeScript file and that the events come back ([`e2e-scaffold.sh`](../scripts/e2e-scaffold.sh)); by hand also the dev workflow and a project with pinned contracts only | the version is pinned, so a newer Scaffold release is **not** tried until the pin is moved; `watch`, and a deploy on testnet, are not in CI |
| The generated TypeScript compiles | checked with `tsc --strict` by hand against real output | not in CI; the unit tests compare text only |
| Keys and URLs stay out of output | redaction tests, a test that a redirect does not carry headers | every possible future print statement |
| It is secure | a review of v0.2.1 whose findings were fixed in v0.2.2, each with a failing test first | **no independent audit** |

## Product limits

- **Events only.** No contract state, no balances, no transaction history that did not emit an event.
- **History older than the node's window is gone.** Public networks keep about seven days. A late start, or a pause longer than the window, leaves a recorded gap that cannot be filled except from a provider with longer retention.
- **Local use.** One poll loop, a single-threaded HTTP server bound to `127.0.0.1`, no authentication. Not a production indexer.
- **No limits on slow or oversized local requests** (known, in the changelog).
- **No pruning.** The database only grows. Each event is stored decoded and as raw XDR.
- **Events keep the decoding they were stored with.** A newer decoder, or an upgraded contract, does not rewrite old rows; re-decoding means deleting the database and re-fetching, possible only inside the node's window.
- **Three value kinds are not decoded** (`contract_instance`, `ledger_key_contract_instance`, `ledger_key_nonce`); they appear as `{"unsupported": …}`.
- **Types the spec does not define stay `unknown`** in the TypeScript.
- **Only events the contract declares are decoded.** A contract with no `#[contractevent]` declarations stores nothing decoded (undeclared events are kept raw).
- **Scaffold fires no hook for contracts pinned by id;** each needs `track`.
- **A frontend served under another hostname** (a Codespaces or tunnel URL) is refused by the Host check, and there is no option to relax it.
- **Install compiles from source** (5.5 to 12 minutes); there are no prebuilt binaries.
- **Mainnet has never been run.**

## What the indexer cannot do

- It cannot recover events the node no longer holds.
- It cannot tell whether a provider's answer is complete; it can only compare positions with the node's reported range.
- It cannot protect events from other programs on the same machine, which can read the API and the database file.
- It cannot hide a key that a provider puts inside the RPC URL from the local database, where the full URL is stored because polling needs it.

## Evidence and use

- **No developer has used it or asked for it.** The need is inferred from Scaffold's own tracker and from the Stellar SDK issue about silent loss.
- Scaffold's issue asking for an indexer extension had one comment when checked on 2 January 2027: this project's own introduction, with no reply.
- The extension depends on a pre-1.0 Scaffold extension crate (0.0.5).
