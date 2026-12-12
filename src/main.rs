//! `stellar-scaffold-indexer`: a Scaffold Stellar extension that indexes your
//! contracts' events into SQLite and serves them over a local HTTP API, with
//! typed TypeScript queries for the frontend.

mod db;
mod decode;
mod hooks;
mod indexer;
mod rpc;
mod scval;
mod server;
mod spec;
mod tsgen;

use std::io::Read;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand};

use crate::db::Db;
use crate::indexer::{poll_all, short};
use crate::rpc::{HttpRpc, PAGE_LIMIT, Rpc};

#[derive(Parser)]
#[command(version, about = "Index your Scaffold Stellar contracts' events into SQLite and serve them")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(clap::Args)]
struct Location {
    /// Project root (where scaffold.yml lives).
    #[arg(long, default_value = ".")]
    project: PathBuf,
    /// Database file; defaults to <project>/.scaffold-indexer/events.sqlite.
    #[arg(long)]
    db: Option<PathBuf>,
}

impl Location {
    fn db_path(&self) -> PathBuf {
        self.db.clone().unwrap_or_else(|| self.project.join(hooks::DEFAULT_DB))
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
    },
    /// Poll once, then exit.
    Sync {
        #[command(flatten)]
        loc: Location,
    },
    /// Show tracked contracts, progress and gaps.
    Status {
        #[command(flatten)]
        loc: Location,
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

fn rpc_for(url: &str) -> Box<dyn Rpc> {
    Box::new(HttpRpc::new(url))
}

fn run(cli: Cli) -> Result<(), String> {
    match cli.command {
        Command::Manifest => {
            println!("{}", serde_json::to_string(&hooks::manifest()).map_err(|e| e.to_string())?);
        }
        Command::PostDeploy => {
            let mut input = String::new();
            std::io::stdin().read_to_string(&mut input).map_err(|e| e.to_string())?;
            for line in hooks::run_post_deploy(&input)? {
                println!("{line}");
            }
        }
        Command::Other(_) => {
            let mut sink = String::new();
            let _ = std::io::stdin().read_to_string(&mut sink);
        }
        Command::Sync { loc } => {
            let mut db = Db::open(&loc.db_path())?;
            sync_once(&mut db);
        }
        Command::Status { loc } => print_status(&Db::open(&loc.db_path())?)?,
        Command::Rescan { loc, contract, from_ledger } => {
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
                println!("{} ({}) will be scanned again from ledger {from_ledger}", c.name, short(&c.contract_id));
            }
        }
        Command::Serve { loc, port, interval } => {
            let path = loc.db_path();
            let mut poll_db = Db::open(&path)?;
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
            std::thread::spawn(move || server::serve(server, http_db));
            loop {
                sync_once(&mut poll_db);
                std::thread::sleep(Duration::from_secs(interval.max(1)));
            }
        }
    }
    Ok(())
}

fn sync_once(db: &mut Db) {
    let mut log = |l: String| println!("indexer: {l}");
    match poll_all(db, &rpc_for, PAGE_LIMIT, &mut log) {
        Ok(results) => {
            for (c, r) in results {
                match r {
                    Ok(r) if r.inserted > 0 => {
                        println!("indexer: {} ({}): +{} events", c.name, short(&c.contract_id), r.inserted)
                    }
                    Ok(_) => {}
                    Err(e) => println!("indexer: {} ({}): {e}", c.name, short(&c.contract_id)),
                }
            }
        }
        Err(e) => println!("indexer: {e}"),
    }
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
            c.scanned_through.map(|l| l.to_string()).unwrap_or_else(|| "nothing yet".into()),
        );
        if let Some(n) = &c.note {
            println!("    {n}");
        }
        let poll = db.poll_status(&c.contract_id)?;
        if let Some(err) = &poll.last_error {
            println!("    POLLING FAILS: {err}");
            match poll.last_ok_at {
                Some(t) => println!("    last good poll: {} ago, so the data may be stale", ago(db::now().saturating_sub(t))),
                None => println!("    no poll has worked yet"),
            }
        } else if let (Some(node), Some(done)) = (poll.node_latest_ledger, c.scanned_through) {
            let lag = node.saturating_sub(done);
            if lag > 0 {
                println!("    {lag} ledgers behind the node (it was at {node} at the last poll)");
            }
        }
        for g in gaps {
            println!("    GAP ledgers {}-{}: {}", g.from_ledger, g.to_ledger, g.reason);
        }
    }
    Ok(())
}
