# Changelog

## Unreleased

- A contract named `client` wrote its module over the shared `client.ts`, so no generated file worked. Its module is now `client.contract.ts`.
- A contract type named `Record`, `Array`, `IndexerOptions` or like the module's events type made the generated TypeScript fail to compile. Such a type is now written with `Type` after its name.
- An empty map keyed by addresses, numbers or a contract type was stored as `{}` although the generated types say it is a list of pairs, so code such as `.map(...)` on it failed. It is now `[]`, also inside the contract's own types. Events stored before this are left as they were, `rescan` included.
- When the last page of `/events` was exactly full, `next` was still set although there was nothing more to read. It is now `null`.
- Security: the local server library, `tiny_http`, is updated to 0.12.2 (RUSTSEC-2026-0729 and -0730).
- Security: the bundled SQLite is updated (RUSTSEC-2026-0459). This needs Rust 1.89 or newer (was 1.88).
- A command run from a folder inside the project (such as `contracts/`) took that folder for the project: `status` showed nothing and `track` made a second database there. It now finds the project the way Scaffold does, by the nearest `scaffold.yml` or `environments.toml` above. `--project` still wins. A database an earlier version made inside a subfolder is no longer picked up from there; pass `--db` to read it.
- Tried with Scaffold CLI 0.0.35: the deploy hook, a project whose Cargo workspace is in `contracts/`, and a project with pinned contracts only.

## 0.2.4 - 2026-12-26

- On a node that keeps all history, a newly tracked contract was read from the first ledger ever. The first scan now goes back at most 500,000 ledgers (about a month) and records the older ledgers as not read, with the `rescan` command that reads them.
- If a node stopped holding ledgers between the check and its answer, they were counted as read without a warning. They are now recorded as a gap.
- A gap stayed in `status` after `rescan` had read the missing ledgers. Ledgers that are read now leave the gap, which shrinks, splits or goes. A gap left behind by an earlier version goes when you rescan it again.
- `rescan` only moves the position; the next `sync` or a running `serve` does the reading. Its output, the warning about skipped ledgers and the README now say so.

## 0.2.3 - 2026-12-24

- A browser page that sent a request header of its own (such as `Content-Type: application/json`) was refused by the browser, because the answer to its preflight request did not list the header. The server now allows the headers the page asks for. Found by testing from a real browser page on another port.

## 0.2.2 - 2026-12-13

Fixes from an independent security review of 0.2.1.

- Security: names from a contract's spec (enum and error-enum cases, unresolved type names) and the contract name were written into `/* */` comments of the generated TypeScript without escaping `*/`, so a contract author could write code into `app-lib/indexer/<name>.ts`. They are now escaped.
- Security: the HTTP client followed redirects and sent custom RPC headers (an API key) on to the redirect target. Redirects are no longer followed; a 3xx answer is reported as an error.
- Security: XDR from the network and from contract specs is now read with a depth limit (500), so deeply nested hostile data is an error and not a stack overflow.
- Corrected documentation: SECURITY.md said the database holds no keys (a key in the RPC URL is stored with it), that URLs are never printed with a key (the filter covers lowercase `http://` and `https://` only), and did not say that generated TypeScript comes from untrusted spec data.
- Security: URLs with an uppercase or mixed-case scheme (`HTTPS://host/KEY`) were not redacted in error text; they are now.
- Security: control characters in text from an RPC node or from Scaffold are removed before they are printed, so a node cannot send terminal escape sequences.
- Security: a contract name is checked before it becomes a file name (`<name>.ts`): letters, digits, `_` and `-` only, so `track --name ../../x` can no longer write outside the client folder.
- The default `.scaffold-indexer/` folder now contains a `.gitignore` that ignores everything in it, because the database holds the RPC URLs you used, including any key in them. A `.gitignore` you wrote yourself is not overwritten.
- Known and not yet fixed: the HTTP server has no limits on slow or oversized local requests.

## 0.2.1

Security fixes, and two bugs found by checking against real contracts on testnet and a fresh Scaffold app.

- Error enums: an event field of a `#[contracterror]` type arrives as an error value, `{"error": "Contract(2)", "code": 2}`, not as the enum's number. Contract errors now carry `code`, and the generated TypeScript types error enums that way (before, they were typed as a number union, which was wrong). Events already stored keep the JSON they were saved with (without `code`); nothing re-decodes them. To get the new shape for old events, delete `.scaffold-indexer/` and index again, which only works for history the node still holds.
- `track --from-scaffold`: when several names are pinned to the same contract id (the Scaffold template does this with its placeholder id), the id is tracked once under the first name and the others are reported, instead of the last name silently replacing it.
- Security: the API no longer answers `Access-Control-Allow-Origin: *`. It refuses requests whose `Host` is not localhost on its port (DNS rebinding) and echoes only local or `--allow-origin` origins. New option `serve --allow-origin`. A page that was served from a non-local hostname, such as a Codespaces URL, is now refused.
- Security: RPC URLs are never printed with their path, query or credentials, in error messages, `status`, `/status`, the startup notice or Scaffold's error output.
- Security: database schema 3 clears poll errors stored by earlier versions, which could contain an RPC URL with a key. A database upgraded to schema 3 cannot be opened by 0.2.0.

## 0.2.0

Fixes found by auditing 0.1.0 file by file, plus the ability to track contracts Scaffold does not deploy.

- A contract name tracked on several networks is no longer mixed: `/events` answers 409 and asks for `env=` (also an `env` option in the TypeScript client).
- `/status`, the `status` command and the TypeScript client show whether polling is failing (`lastError`, `lastOkAt`) and how far the stored history trails the node (`lagLedgers`). `sync` exits with an error when a contract cannot be polled.
- RPC requests are retried with backoff (rate limiting with `Retry-After`, 5xx, connection failures, and responses cut off while being read). A repeating error is printed once, recovery is announced, and the loop waits longer while failing.
- The database is versioned and migrates older files. Overlapping gaps are merged instead of stored twice.
- New `track` command for contracts that fire no deploy hook (pinned by `id`, or deployed before the extension was added). `track --from-scaffold`, `serve --from-scaffold` and `sync --from-scaffold` read pinned contracts and RPC headers (an API key) from `stellar-scaffold config show`.
- User-defined types (structs, enums, unions) used by events are typed in the generated TypeScript.
- The minimum Rust version is now stated correctly as 1.88. CI runs the tests on Linux, Windows and macOS.

Known limits are listed in the README.

## 0.1.0

First version: a Scaffold `post-deploy` extension that indexes a contract's events into SQLite, reports gaps in history, serves them over a localhost HTTP API, and generates a typed TypeScript client.
