# Changelog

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
