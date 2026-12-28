//! `stellar-scaffold-indexer`: a Scaffold Stellar extension that indexes your
//! contracts' events into SQLite and serves them over a local HTTP API, with
//! typed TypeScript queries for the frontend.

mod db;
mod decode;
mod hooks;
mod indexer;
mod redact;
mod rpc;
mod scaffold;
mod scval;
mod server;
mod spec;
mod track;
mod tsgen;

use std::collections::HashMap;
use std::io::Read;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand};

use crate::db::{ContractRow, Db};
use crate::indexer::{PollReport, poll_all, short};
use crate::rpc::{HttpRpc, PAGE_LIMIT, Rpc};

#[derive(Parser)]
#[command(
    version,
    about = "Index your Scaffold Stellar contracts' events into SQLite and serve them"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(clap::Args)]
struct Location {
    /// Project root. By default the nearest folder, from here upwards, that has a
    /// scaffold.yml or an environments.toml.
    #[arg(long)]
    project: Option<PathBuf>,
    /// Database file; defaults to <project>/.scaffold-indexer/events.sqlite.
    #[arg(long)]
    db: Option<PathBuf>,
}

impl Location {
    /// `--project` as given, else the Scaffold project the current folder is in.
    fn project(&self) -> PathBuf {
        self.project.clone().unwrap_or_else(|| {
            std::env::current_dir()
                .map_or_else(|_| PathBuf::from("."), |dir| scaffold::project_root(&dir))
        })
    }

    fn db_path(&self) -> PathBuf {
        self.db
            .clone()
            .unwrap_or_else(|| self.project().join(hooks::DEFAULT_DB))
    }
}

#[derive(Subcommand)]
#[allow(dead_code)] // `Other` only swallows hooks we do not handle.
enum Command {
    /// Print the extension manifest (called by Scaffold).
    Manifest,
    /// Register a deployed contract (called by Scaffold, JSON context on stdin).
    PostDeploy,
    /// Keep the tracked contracts' events up to date and serve them over HTTP.
    Serve {
        #[command(flatten)]
        loc: Location,
        /// Port for the HTTP API (localhost only).
        #[arg(long, default_value_t = hooks::DEFAULT_PORT)]
        port: u16,
        /// Seconds between polls.
        #[arg(long, default_value_t = 5)]
        interval: u64,
        /// Let a page from this origin read the API, for example
        /// `http://192.168.1.20:5173`. Pages on localhost and 127.0.0.1 are
        /// always allowed. Repeat the option for several origins.
        #[arg(long = "allow-origin", value_name = "ORIGIN")]
        allow_origin: Vec<String>,
        /// First track the contracts pinned by id in scaffold.yml (as
        /// `track --from-scaffold` does), so a dev script can start everything in one line.
        #[arg(long)]
        from_scaffold: bool,
        /// With --from-scaffold: the Scaffold network to read (default: what Scaffold builds for).
        #[arg(long, requires = "from_scaffold")]
        network: Option<String>,
    },
    /// Poll once, then exit.
    Sync {
        /// Track the contracts pinned by id in scaffold.yml first, and use the
        /// RPC headers from the Scaffold config (an API key, say) when polling.
        #[arg(long)]
        from_scaffold: bool,
        /// With --from-scaffold: the Scaffold network to read (default: what Scaffold builds for).
        #[arg(long, requires = "from_scaffold")]
        network: Option<String>,
        #[command(flatten)]
        loc: Location,
    },
    /// Show tracked contracts, progress and gaps.
    Status {
        #[command(flatten)]
        loc: Location,
    },
    /// Start indexing a contract Scaffold fires no deploy hook for: one pinned
    /// by `id` in scaffold.yml, or deployed before the extension was added.
    Track {
        #[command(flatten)]
        loc: Location,
        /// The contract id (C…). Not needed with --from-scaffold.
        #[arg(
            required_unless_present = "from_scaffold",
            conflicts_with = "from_scaffold"
        )]
        contract_id: Option<String>,
        /// Name to index it under; it names the TypeScript module and the `contract=` query.
        #[arg(
            long,
            required_unless_present = "from_scaffold",
            conflicts_with = "from_scaffold"
        )]
        name: Option<String>,
        /// Take every contract pinned by id in scaffold.yml (asked of
        /// `stellar-scaffold config show`), instead of naming one.
        #[arg(long)]
        from_scaffold: bool,
        /// Network. Default `testnet`, or with --from-scaffold whatever Scaffold
        /// would build for. testnet and local have default RPC URLs; mainnet and
        /// futurenet need --rpc-url; any other name needs --rpc-url and --passphrase.
        #[arg(long)]
        network: Option<String>,
        /// Stored as the contract's network label (defaults to --network). `?env=` selects by it.
        #[arg(long, conflicts_with = "from_scaffold")]
        env: Option<String>,
        #[arg(long, conflicts_with = "from_scaffold")]
        rpc_url: Option<String>,
        #[arg(long, conflicts_with = "from_scaffold")]
        passphrase: Option<String>,
        /// First ledger to index; without it, the oldest the node holds, at most 500000 back.
        #[arg(long)]
        from_ledger: Option<u32>,
        /// Read the event declarations from this Wasm file instead of the node.
        #[arg(long, conflicts_with = "from_scaffold")]
        wasm: Option<PathBuf>,
        /// Port `serve` listens on, baked into the generated TypeScript client.
        #[arg(long, default_value_t = hooks::DEFAULT_PORT)]
        port: u16,
    },
    /// Index a contract again from a given ledger (events already stored are kept).
    Rescan {
        #[command(flatten)]
        loc: Location,
        /// Contract name or id.
        contract: String,
        /// First ledger to scan.
        #[arg(long)]
        from_ledger: u32,
    },
    /// Hooks this extension does not use: ignored.
    #[command(external_subcommand)]
    Other(Vec<String>),
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Builds the RPC client for a node URL. Headers from the Scaffold config
/// (read when `--from-scaffold` is used) go only to the URL they belong to,
/// so a contract on another network never receives them.
struct Auth {
    rpc_url: String,
    headers: Vec<(String, String)>,
}

fn rpc_with(auth: Option<&Auth>) -> impl Fn(&str) -> Box<dyn Rpc> + '_ {
    move |url: &str| Box::new(HttpRpc::new(url).with_headers(headers_for(auth, url)))
}

/// The headers that may be sent to `url`: only those of the network they were read for.
fn headers_for(auth: Option<&Auth>, url: &str) -> Vec<(String, String)> {
    match auth {
        Some(a) if a.rpc_url == url => a.headers.clone(),
        _ => Vec::new(),
    }
}

fn run(cli: Cli) -> Result<(), String> {
    match cli.command {
        Command::Manifest => {
            println!(
                "{}",
                serde_json::to_string(&hooks::manifest()).map_err(|e| e.to_string())?
            );
        }
        Command::PostDeploy => {
            let mut input = String::new();
            std::io::stdin()
                .read_to_string(&mut input)
                .map_err(|e| e.to_string())?;
            for line in hooks::run_post_deploy(&input)? {
                println!("{line}");
            }
        }
        Command::Other(_) => {
            let mut sink = String::new();
            let _ = std::io::stdin().read_to_string(&mut sink);
        }
        Command::Sync {
            loc,
            from_scaffold,
            network,
        } => {
            let mut db = Db::open(&loc.db_path())?;
            let auth = if from_scaffold {
                prepare_from_scaffold(
                    &db,
                    &loc.project(),
                    network.as_deref(),
                    None,
                    hooks::DEFAULT_PORT,
                )
            } else {
                None
            };
            let failed = sync_once(&mut db, &mut Reporter::default(), &rpc_with(auth.as_ref()));
            if failed > 0 {
                return Err(format!(
                    "{failed} contract(s) could not be polled; `status` shows why"
                ));
            }
        }
        Command::Status { loc } => print_status(&Db::open(&loc.db_path())?)?,
        Command::Track {
            loc,
            contract_id,
            name,
            from_scaffold,
            network,
            env,
            rpc_url,
            passphrase,
            from_ledger,
            wasm,
            port,
        } => {
            let db = Db::open(&loc.db_path())?;
            if from_scaffold {
                return match track_from_scaffold(
                    &db,
                    &loc.project(),
                    network.as_deref(),
                    from_ledger,
                    port,
                ) {
                    (_, 0) => Ok(()),
                    (_, failed) => Err(format!("{failed} pinned contract(s) could not be tracked")),
                };
            }
            let network = network.unwrap_or_else(|| "testnet".into());
            let (rpc_url, network_passphrase) =
                track::resolve_network(&network, rpc_url.as_deref(), passphrase.as_deref())?;
            let wasm = match wasm {
                Some(p) => {
                    Some(std::fs::read(&p).map_err(|e| format!("read {}: {e}", p.display()))?)
                }
                None => None,
            };
            let rpc = HttpRpc::new(&rpc_url);
            let target = track::Target {
                contract_id: contract_id.ok_or("a contract id is required")?,
                name: name.ok_or("--name is required")?,
                env: env.unwrap_or(network),
                rpc_url,
                network_passphrase,
            };
            let options = track::Options {
                from_ledger,
                wasm,
                project_root: loc.project(),
                port: Some(port),
            };
            for line in track::track(&db, &rpc, &target, &options)? {
                println!("{line}");
            }
        }
        Command::Rescan {
            loc,
            contract,
            from_ledger,
        } => {
            let db = Db::open(&loc.db_path())?;
            let rows: Vec<_> = db
                .contracts(false)?
                .into_iter()
                .filter(|c| c.contract_id == contract || (c.name == contract && c.active))
                .collect();
            if rows.is_empty() {
                return Err(format!("no tracked contract named or with id {contract:?}"));
            }
            for c in rows {
                db.set_position(&c.contract_id, Some(from_ledger), None)?;
                println!(
                    "{} ({}) will be read again from ledger {from_ledger} by the next `sync`, or by a running `serve`",
                    c.name,
                    short(&c.contract_id)
                );
            }
        }
        Command::Serve {
            loc,
            port,
            interval,
            allow_origin,
            from_scaffold,
            network,
        } => {
            let path = loc.db_path();
            let mut poll_db = Db::open(&path)?;
            // A problem reading the Scaffold config must not stop contracts that are already tracked.
            let auth = if from_scaffold {
                prepare_from_scaffold(&poll_db, &loc.project(), network.as_deref(), None, port)
            } else {
                None
            };
            let rpc_for = rpc_with(auth.as_ref());
            let http_db = Db::open(&path)?;
            let server = tiny_http::Server::http(("127.0.0.1", port))
                .map_err(|e| format!("cannot listen on 127.0.0.1:{port}: {e}"))?;
            println!("indexer: database {}", path.display());
            println!("indexer: serving http://127.0.0.1:{port} (GET /events, /status)");
            if poll_db.contracts(true)?.is_empty() {
                println!(
                    "indexer: no contracts tracked yet. Add `indexer:` under `extensions:` in scaffold.yml and run `stellar scaffold build`."
                );
            }
            std::thread::spawn(move || server::serve(server, http_db, allow_origin));
            let mut reporter = Reporter {
                retrying: true,
                ..Default::default()
            };
            let mut failed_rounds = 0u32;
            loop {
                let failed = sync_once(&mut poll_db, &mut reporter, &rpc_for);
                failed_rounds = if failed > 0 {
                    failed_rounds.saturating_add(1)
                } else {
                    0
                };
                std::thread::sleep(next_wait(interval, failed_rounds));
            }
        }
    }
    Ok(())
}

/// What is printed when RPC headers are in use: their names (never their
/// values) and the node's address without credentials, path or query.
fn header_notice(auth: &Auth) -> Option<String> {
    if auth.headers.is_empty() {
        return None;
    }
    let names: Vec<&str> = auth.headers.iter().map(|(k, _)| k.as_str()).collect();
    Some(format!(
        "indexer: using the RPC header(s) {} from the Scaffold config for {}",
        names.join(", "),
        redact::url(&auth.rpc_url)
    ))
}

/// Reads the Scaffold network, tracks the contracts it pins, and returns the
/// RPC credentials for polling. `None` if the config could not be read.
fn prepare_from_scaffold(
    db: &Db,
    project: &std::path::Path,
    network: Option<&str>,
    from_ledger: Option<u32>,
    port: u16,
) -> Option<Auth> {
    track_from_scaffold(db, project, network, from_ledger, port).0
}

/// Tracks the contracts pinned by id on a Scaffold network and prints what
/// happened. Returns the RPC credentials (if the config was read) and how
/// many contracts failed.
fn track_from_scaffold(
    db: &Db,
    project: &std::path::Path,
    network: Option<&str>,
    from_ledger: Option<u32>,
    port: u16,
) -> (Option<Auth>, usize) {
    let resolved = match scaffold::load(project, network) {
        Ok(r) => r,
        Err(e) => {
            println!("indexer: {e}");
            return (None, 1);
        }
    };
    let auth = Auth {
        rpc_url: resolved.rpc_url.clone(),
        headers: resolved.headers.clone(),
    };
    if let Some(line) = header_notice(&auth) {
        println!("{line}");
    }
    if resolved.pinned.is_empty() {
        println!(
            "indexer: no contracts are pinned by id on the Scaffold network {:?}",
            resolved.network
        );
        return (Some(auth), 0);
    }
    let options = track::Options {
        from_ledger,
        project_root: project.to_path_buf(),
        port: Some(port),
        ..Default::default()
    };
    let mut failed = 0;
    let outcomes = track::track_pinned(db, &rpc_with(Some(&auth)), &resolved, &options);
    for outcome in outcomes {
        match outcome.result {
            Ok(lines) => lines.iter().for_each(|l| println!("{l}")),
            Err(e) => {
                failed += 1;
                println!("indexer: {}: {e}", outcome.name);
            }
        }
    }
    (Some(auth), failed)
}

/// Polls every tracked contract once and prints what changed. Returns how
/// many contracts could not be polled.
fn sync_once(
    db: &mut Db,
    reporter: &mut Reporter,
    rpc_for: &dyn Fn(&str) -> Box<dyn Rpc>,
) -> usize {
    let mut log = |l: String| println!("indexer: {l}");
    match poll_all(db, rpc_for, PAGE_LIMIT, &mut log) {
        Ok(results) => {
            let mut failed = 0;
            for (c, r) in &results {
                failed += usize::from(r.is_err());
                if let Some(line) = reporter.line(c, r) {
                    println!("indexer: {line}");
                }
            }
            failed
        }
        Err(e) => {
            println!("indexer: {e}");
            1
        }
    }
}

/// Decides what the poll loop prints, so a node that is down for an hour
/// produces one line instead of hundreds, and coming back produces one more.
#[derive(Default)]
struct Reporter {
    /// The error each failing contract was last reported with.
    failing: HashMap<String, String>,
    /// True in the long-running loop, where a failed contract is tried again.
    retrying: bool,
}

impl Reporter {
    fn line(&mut self, c: &ContractRow, result: &Result<PollReport, String>) -> Option<String> {
        let who = format!("{} ({})", c.name, short(&c.contract_id));
        match result {
            Ok(r) => {
                let recovered = self.failing.remove(&c.contract_id).is_some();
                let added = if r.inserted > 0 {
                    format!("+{} events", r.inserted)
                } else {
                    String::new()
                };
                match (recovered, added.is_empty()) {
                    (true, true) => Some(format!("{who}: polling works again")),
                    (true, false) => Some(format!("{who}: polling works again, {added}")),
                    (false, false) => Some(format!("{who}: {added}")),
                    (false, true) => None,
                }
            }
            Err(e) => {
                if self.failing.get(&c.contract_id) == Some(e) {
                    return None;
                }
                self.failing.insert(c.contract_id.clone(), e.clone());
                let note = if self.retrying {
                    " (still retrying; the same error is not repeated)"
                } else {
                    ""
                };
                Some(format!("{who}: {e}{note}"))
            }
        }
    }
}

/// How long to wait before the next round: the interval, doubled for each
/// round in a row that had a failure, but never more than a minute (or the
/// interval itself, if that is longer).
fn next_wait(interval: u64, failed_rounds: u32) -> Duration {
    let base = interval.max(1);
    Duration::from_secs(
        base.saturating_mul(1u64 << failed_rounds.min(6))
            .min(60.max(base)),
    )
}

fn ago(secs: u64) -> String {
    match secs {
        0..=89 => format!("{secs}s"),
        90..=5399 => format!("{}m", secs / 60),
        5400..=172_799 => format!("{}h", secs / 3600),
        _ => format!("{}d", secs / 86_400),
    }
}

fn print_status(db: &Db) -> Result<(), String> {
    let rows = db.contracts(false)?;
    if rows.is_empty() {
        println!("No contracts tracked yet.");
        return Ok(());
    }
    for c in rows {
        let gaps = db.gaps(&c.contract_id)?;
        println!(
            "{} {} [{}] {} — {} events, scanned through {}",
            if c.active { "●" } else { "○" },
            c.name,
            c.env,
            c.contract_id,
            db.event_count(&c.contract_id)?,
            c.scanned_through
                .map(|l| l.to_string())
                .unwrap_or_else(|| "nothing yet".into()),
        );
        if let Some(n) = &c.note {
            println!("    {n}");
        }
        let poll = db.poll_status(&c.contract_id)?;
        if let Some(err) = &poll.last_error {
            println!("    POLLING FAILS: {err}");
            match poll.last_ok_at {
                Some(t) => println!(
                    "    last good poll: {} ago, so the data may be stale",
                    ago(db::now().saturating_sub(t))
                ),
                None => println!("    no poll has worked yet"),
            }
        } else if let (Some(node), Some(done)) = (poll.node_latest_ledger, c.scanned_through) {
            let lag = node.saturating_sub(done);
            if lag > 0 {
                println!("    {lag} ledgers behind the node (it was at {node} at the last poll)");
            }
        }
        for g in gaps {
            println!(
                "    GAP ledgers {}-{}: {}",
                g.from_ledger, g.to_ledger, g.reason
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_given_by_hand_is_used_as_it_is() {
        let loc = Location {
            project: Some(PathBuf::from("somewhere/else")),
            db: None,
        };
        assert_eq!(loc.project(), PathBuf::from("somewhere/else"));
        assert!(loc.db_path().starts_with("somewhere/else"));
    }

    fn contract(id: &str) -> ContractRow {
        ContractRow {
            contract_id: id.into(),
            name: "token".into(),
            env: "testnet".into(),
            rpc_url: "u".into(),
            network_passphrase: "p".into(),
            wasm_hash: None,
            spec: None,
            start_ledger: None,
            cursor: None,
            scanned_through: None,
            active: true,
            note: None,
        }
    }

    fn ok(inserted: usize) -> Result<PollReport, String> {
        Ok(PollReport {
            inserted,
            ..Default::default()
        })
    }

    #[test]
    fn a_repeating_error_is_printed_once_and_recovery_is_announced() {
        let (mut r, c) = (Reporter::default(), contract("CAAAAAAAAAAAAAAAAAAAAAAAA"));
        let down: Result<PollReport, String> =
            Err("getHealth to https://rpc: connection refused".into());

        let first = r.line(&c, &down).unwrap();
        assert!(first.contains("connection refused"));
        // A one-shot run does not retry, so it must not claim to.
        assert!(!first.contains("retrying"), "{first}");
        assert_eq!(r.line(&c, &down), None);
        assert_eq!(r.line(&c, &down), None);
        // A different problem is news again.
        let other: Result<PollReport, String> = Err("getEvents: HTTP 500".into());
        assert!(r.line(&c, &other).unwrap().contains("HTTP 500"));
        // Back up: said once, then quiet when nothing new arrives.
        assert!(r.line(&c, &ok(0)).unwrap().contains("works again"));
        assert_eq!(r.line(&c, &ok(0)), None);
        assert!(r.line(&c, &ok(3)).unwrap().contains("+3 events"));
        // The same error after recovery is reported again.
        assert!(r.line(&c, &down).is_some());
    }

    #[test]
    fn the_header_notice_names_the_headers_but_not_their_values_or_the_urls_key() {
        let auth = Auth {
            rpc_url: "https://rpc.example/v1/PATHKEY123?apikey=QUERYKEY456".into(),
            headers: vec![("Authorization".into(), "Bearer HEADERVALUE789".into())],
        };
        let line = header_notice(&auth).unwrap();
        assert_eq!(
            line,
            "indexer: using the RPC header(s) Authorization from the Scaffold config for https://rpc.example/…?…"
        );
        for secret in ["PATHKEY123", "QUERYKEY456", "HEADERVALUE789"] {
            assert!(!line.contains(secret), "{secret} leaked: {line}");
        }
        let none = Auth {
            rpc_url: auth.rpc_url.clone(),
            headers: vec![],
        };
        assert!(header_notice(&none).is_none());
    }

    #[test]
    fn rpc_headers_go_only_to_the_node_they_were_configured_for() {
        let auth = Auth {
            rpc_url: "https://mainnet.example/rpc".into(),
            headers: vec![("Authorization".into(), "Bearer k".into())],
        };
        assert_eq!(
            headers_for(Some(&auth), "https://mainnet.example/rpc").len(),
            1
        );
        assert!(headers_for(Some(&auth), "https://soroban-testnet.stellar.org").is_empty());
        assert!(headers_for(None, "https://mainnet.example/rpc").is_empty());
    }

    #[test]
    fn the_long_running_loop_says_it_keeps_retrying() {
        let mut r = Reporter {
            retrying: true,
            ..Default::default()
        };
        let line = r
            .line(&contract("CAAAAAAAAAAAAAAAAAAAAAAAA"), &Err("boom".into()))
            .unwrap();
        assert!(line.contains("still retrying"), "{line}");
    }

    #[test]
    fn each_contract_is_tracked_separately() {
        let mut r = Reporter::default();
        let (a, b) = (
            contract("CAAAAAAAAAAAAAAAAAAAAAAAA"),
            contract("CBBBBBBBBBBBBBBBBBBBBBBBB"),
        );
        let down: Result<PollReport, String> = Err("boom".into());
        assert!(r.line(&a, &down).is_some());
        assert!(r.line(&b, &down).is_some());
        assert_eq!(r.line(&a, &down), None);
    }

    #[test]
    fn waiting_grows_with_failures_is_capped_and_resets() {
        assert_eq!(next_wait(5, 0), Duration::from_secs(5));
        assert_eq!(next_wait(5, 1), Duration::from_secs(10));
        assert_eq!(next_wait(5, 2), Duration::from_secs(20));
        assert_eq!(next_wait(5, 3), Duration::from_secs(40));
        assert_eq!(next_wait(5, 4), Duration::from_secs(60));
        assert_eq!(next_wait(5, 50), Duration::from_secs(60));
        // An interval above a minute is respected, never shortened.
        assert_eq!(next_wait(120, 3), Duration::from_secs(120));
        // Zero is not a busy loop.
        assert_eq!(next_wait(0, 0), Duration::from_secs(1));
    }
}
