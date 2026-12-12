# Security

## Reporting a vulnerability

Please do not open a public issue for a security problem. Use GitHub's private reporting instead: on the repository page, open the **Security** tab and choose **Report a vulnerability**. Include what you found, how to reproduce it, and which version you used.

This is a small, volunteer-run project. I will try to acknowledge a report within a few days, but I cannot promise a fixed timeline.

## What is in scope

The indexer is a development tool and is designed to run on your own machine:

- The HTTP API binds to `127.0.0.1` only and has no authentication. It answers with `Access-Control-Allow-Origin: *` so a frontend on another local port can read it. Any web page you open can therefore also read it while it runs. Do not put secrets in contract events you would not show in a browser, and do not expose the port beyond localhost.
- RPC headers (such as an API key) are read from the Scaffold config each time `serve` or `sync` is started with `--from-scaffold`. They are sent only to that network's RPC URL, and they are not written to the database or the log. A report that shows otherwise is a vulnerability.
- The database is a plain SQLite file in `.scaffold-indexer/`. It holds public on-chain data and the RPC URLs you used. It does not hold keys.

Things that are not vulnerabilities in this project: problems in the Stellar RPC node you point it at, problems in the Scaffold CLI itself, and missing events caused by the node's retention window (these are reported as gaps).

## Supported versions

Only the latest release gets fixes.
