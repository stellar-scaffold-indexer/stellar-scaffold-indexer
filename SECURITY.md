# Security

## Reporting a vulnerability

Please do not open a public issue for a security problem. Use GitHub's private reporting instead: on the repository page, open the **Security** tab and choose **Report a vulnerability**. Include what you found, how to reproduce it, and which version you used.

This is a small, volunteer-run project. I will try to acknowledge a report within a few days, but I cannot promise a fixed timeline.

## What is in scope

The indexer is a development tool and is designed to run on your own machine:

- The HTTP API binds to `127.0.0.1` only and has no authentication. It refuses requests whose `Host` is not localhost on its own port (against DNS rebinding) and only lets pages from localhost origins, or origins you list with `--allow-origin`, read its answers. A web page on another site cannot read it. Another program on your machine still can, as with any local service, so do not put secrets in contract events, and do not expose the port beyond localhost (for example by forwarding it).
- RPC URLs: some providers put the API key in the URL. The indexer never prints a URL's path, query or credentials; messages show only the host (`https://rpc.example/…?…`). The full URL is stored in the local database, because polling needs it, so keep `.scaffold-indexer/` out of git and out of backups you share. Prefer `--from-scaffold` with a key in `rpc-headers` over a key in the URL.
- RPC headers (such as an API key) are read from the Scaffold config each time `serve` or `sync` is started with `--from-scaffold`. They are sent only to that network's RPC URL, and they are not written to the database or the log. A report that shows otherwise is a vulnerability.
- The database is a plain SQLite file in `.scaffold-indexer/`. It holds public on-chain data and the RPC URLs you used. It does not hold keys.

Things that are not vulnerabilities in this project: problems in the Stellar RPC node you point it at, problems in the Scaffold CLI itself, and missing events caused by the node's retention window (these are reported as gaps).

## Supported versions

Only the latest release gets fixes.
