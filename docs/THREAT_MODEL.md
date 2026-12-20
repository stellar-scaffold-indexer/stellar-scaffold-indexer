# Threat model

Written 20 December 2026. It names what the indexer protects, who could attack it, and what
happens for each attack. It describes the code as built. It is our own analysis, not an
independent audit.

## What is protected

| Asset | Why it matters |
|---|---|
| **RPC API keys** (in `rpc-headers`, or inside an RPC URL) | a key costs money or grants access |
| **The developer's project files** | the generated TypeScript lands inside the project and is built into the app |
| **The developer's machine** | the tool runs next to a dev server and parses data from the network |
| **The integrity of the history** | a frontend trusts what it reads to be complete, or to say it is not |

## Who attacks

| Attacker | Can do |
|---|---|
| A web page on another site | tries to read the local API from the developer's browser (CORS, DNS rebinding) |
| A malicious contract author | chooses the contract's spec, event names and event data, which become TypeScript and JSON |
| A malicious or compromised RPC node | sends hostile XDR, redirects, terminal escape sequences, incomplete history |
| Another program on the machine | reads the API, the database file, or the process environment |
| A supply-chain attacker | changes a dependency or a GitHub Action |
| A careless user | commits the database or exposes the port |

## What happens for each

| Threat | Defence | What is left |
|---|---|---|
| A web page reads the API | the Host header must be localhost on the server's port (rebinding); a browser origin must be local or listed; the answer echoes one origin, never `*`; `null` and `file://` are refused | another local program is not stopped, and nothing is authenticated |
| A contract name or enum case closes a comment or string in the TypeScript | names are escaped; cases are quoted; a contract name becomes a file name only if it is letters, digits, `_` and `-` | a future generator change that skips the escape; the user is told to read the generated file for a contract they do not trust |
| Hostile or deeply nested XDR | read with a depth limit of 500 | memory use on very large events |
| A node redirects to steal headers | redirects are not followed; a 3xx answer is an error | a provider that needs its final URL |
| A key in an error message or log | URLs print as host only; header names are printed, never values; redaction covers `http://` and `https://` in any case | other secrets inside text from the node that are not URLs |
| Terminal escape sequences from a node | control characters are removed from node and Scaffold text before it is printed | none known |
| A key in the database | headers are never stored; the full RPC URL is (a key in the URL path or query is kept) | prefer `--from-scaffold` with headers; the folder ignores itself in Git |
| The database is committed | the default folder writes a `.gitignore` that ignores everything in it | a custom `db_path` needs the user's own ignore rule |
| The port is exposed | bound to `127.0.0.1` by default | forwarding it (a tunnel, a Codespace) exposes unauthenticated data |
| A slow or oversized request holds the server | none | the server is single-threaded and has no limits: a stuck dev tool |
| A node reports incomplete history | positions are compared with the node's oldest ledger before every request, and a gap is recorded | a node that lies about its range |
| Dependency or Action swapped | `Cargo.lock` is committed and CI builds with `--locked` | Actions are pinned to tags, not commit hashes; no Dependabot yet |
| A newer database opened by an older binary | refused with a clear message | none |

## Out of scope

- **The security of the RPC node** you point it at, and of the Scaffold CLI.
- **The contracts' own behaviour,** and whether their events are true.
- **Production use.** This is a development tool.
- **Mainnet.** Nothing here has been assessed for it.

## Reporting a problem

See [`SECURITY.md`](../SECURITY.md).
