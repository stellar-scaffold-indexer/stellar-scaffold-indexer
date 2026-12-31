//! The Scaffold extension side: `manifest` and the `post-deploy` hook.

use std::path::{Path, PathBuf};

use serde::Deserialize;
use stellar_scaffold_ext_types::{DeployContext, DeployKind, ExtensionManifest, HookName};

use crate::db::{ContractRow, Db};
use crate::indexer::short;
use crate::rpc::{Health, HttpRpc, Rpc};
use crate::{spec, tsgen};

pub const DEFAULT_DB: &str = ".scaffold-indexer/events.sqlite";
pub const DEFAULT_PORT: u16 = 8787;

/// A fresh deploy is indexed from this many ledgers (about an hour) before the
/// hook ran, so the constructor's and `after_deploy` calls' events are kept.
/// The contract did not exist earlier, so this cannot pick up anything else.
pub const FRESH_LOOKBACK: u32 = 720;

/// Per-extension settings from `scaffold.yml`:
///
/// ```yaml
/// extensions:
///   indexer:
///     db_path: .scaffold-indexer/events.sqlite
///     ts_out_dir: app-lib/indexer
///     port: 8787
/// ```
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub db_path: Option<String>,
    pub ts_out_dir: Option<String>,
    pub port: Option<u16>,
}

impl Config {
    pub fn from_value(v: Option<&serde_json::Value>) -> Result<Config, String> {
        match v {
            None | Some(serde_json::Value::Null) => Ok(Config::default()),
            Some(v) => serde_json::from_value(v.clone())
                .map_err(|e| format!("invalid indexer config in scaffold.yml: {e}")),
        }
    }

    pub fn db_path(&self, root: &Path) -> PathBuf {
        root.join(self.db_path.as_deref().unwrap_or(DEFAULT_DB))
    }

    /// Where to write the TypeScript modules: the configured directory, or
    /// `app-lib/indexer` when the project has an `app-lib` (Scaffold's
    /// frontend template). `None` for contracts-only projects.
    pub fn ts_out_dir(&self, root: &Path) -> Option<PathBuf> {
        match &self.ts_out_dir {
            Some(d) => Some(root.join(d)),
            None => root
                .join("app-lib")
                .is_dir()
                .then(|| root.join("app-lib").join("indexer")),
        }
    }
}

pub fn manifest() -> ExtensionManifest {
    ExtensionManifest {
        name: "indexer".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        hooks: vec![HookName::PostDeploy.as_str().into()],
    }
}

pub fn post_deploy(ctx: &DeployContext, rpc: &dyn Rpc) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let cfg = Config::from_value(ctx.compile.config.as_ref())?;
    let Some(id) = ctx.contract_id.clone() else {
        return Ok(out);
    };
    check_contract_name(&ctx.contract_name)?;
    let root = &ctx.compile.project_root;
    let db = Db::open(&cfg.db_path(root))?;

    let section = std::fs::read(&ctx.wasm_path)
        .map_err(|e| format!("read {}: {e}", ctx.wasm_path.display()))
        .and_then(|w| spec::spec_section(&w));
    let section = match section {
        Ok(s) => s,
        Err(e) => {
            out.push(format!(
                "indexer: could not read the contract spec ({e}); events will be stored undecoded"
            ));
            None
        }
    };
    let decls = spec::events_from_section(section.as_deref());
    let health: Option<Health> = match rpc.health() {
        Ok(h) => Some(h),
        Err(e) => {
            out.push(format!("indexer: RPC not reachable ({e}); the start ledger will be chosen on the first poll"));
            None
        }
    };

    let existing = db.contract(&id)?;
    let mut row = existing.clone().unwrap_or_else(|| ContractRow {
        contract_id: id.clone(),
        name: String::new(),
        env: String::new(),
        rpc_url: String::new(),
        network_passphrase: String::new(),
        wasm_hash: None,
        spec: None,
        start_ledger: None,
        cursor: None,
        scanned_through: None,
        active: true,
        note: None,
    });
    row.name = ctx.contract_name.clone();
    row.env = ctx.compile.env.clone();
    row.rpc_url = ctx.network.rpc_url.clone();
    row.network_passphrase = ctx.network.network_passphrase.clone();
    row.wasm_hash = Some(ctx.wasm_hash.clone());
    row.spec = section;
    row.active = true;
    row.note = None;

    let from = match &ctx.deploy_kind {
        Some(DeployKind::Fresh) => {
            if existing.is_some() {
                // The same id deployed fresh again: the network was reset, so the
                // stored events belong to a chain that no longer exists.
                let n = db.clear_history(&id)?;
                out.push(format!(
                    "indexer: {} was deployed fresh at an id it already had (network reset); cleared {n} old events",
                    ctx.contract_name
                ));
            }
            row.start_ledger = health.map(|h| {
                h.latest_ledger
                    .saturating_sub(FRESH_LOOKBACK)
                    .max(h.oldest_ledger)
            });
            row.cursor = None;
            row.scanned_through = None;
            match row.start_ledger {
                Some(l) => format!("from ledger {l}"),
                None => "from the oldest ledger the node holds (at most 500000 back)".into(),
            }
        }
        _ if existing.is_none() => {
            // Already deployed before the indexer was added: index all the
            // history the node still holds.
            row.start_ledger = None;
            "from the oldest ledger the node holds (at most 500000 back)".into()
        }
        _ => "continuing where it left off".into(),
    };
    db.upsert_contract(&row)?;
    for old in db.retire_others(&row)? {
        out.push(format!(
            "indexer: stopped tracking the previous {} deployment {}",
            row.name,
            short(&old)
        ));
    }
    out.push(format!(
        "indexer: tracking {} ({}) on {} {from}; {} event declaration{}",
        row.name,
        short(&id),
        row.env,
        decls.len(),
        if decls.len() == 1 { "" } else { "s" }
    ));

    if let Some(dir) = cfg.ts_out_dir(root) {
        write_ts(
            &dir,
            &row.name,
            row.spec.as_deref(),
            cfg.port.unwrap_or(DEFAULT_PORT),
        )?;
        let rel = dir.strip_prefix(root).unwrap_or(&dir);
        out.push(format!(
            "indexer: wrote {}/{}",
            rel.display().to_string().replace('\\', "/"),
            module_file(&row.name)
        ));
    } else {
        out.push("indexer: no app-lib folder, so no TypeScript client was written (set ts_out_dir to choose where)".to_string());
    }
    Ok(out)
}

/// The file a contract's module is written to. `client.ts` is the shared
/// client, so a contract of that name (in any case, as Windows and macOS do
/// not tell them apart) gets a name with a dot, which no contract can have.
pub fn module_file(name: &str) -> String {
    if name.eq_ignore_ascii_case("client") {
        format!("{name}.contract.ts")
    } else {
        format!("{name}.ts")
    }
}

/// Writes `client.ts` and the contract's module (see [`module_file`]), typed
/// from the contract's spec section.
pub fn write_ts(
    dir: &Path,
    name: &str,
    spec_section: Option<&[u8]>,
    port: u16,
) -> Result<(), String> {
    check_contract_name(name)?;
    let entries = spec::entries_from_section(spec_section);
    let decls = spec::events(&entries);
    std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    let write = |file: &str, body: String| {
        let p = dir.join(file);
        std::fs::write(&p, body).map_err(|e| format!("write {}: {e}", p.display()))
    };
    write(
        "client.ts",
        tsgen::client_module(&format!("http://127.0.0.1:{port}")),
    )?;
    write(
        &module_file(name),
        tsgen::contract_module(name, &decls, &entries),
    )
}

/// A contract name becomes a file name (`<name>.ts`) and a TypeScript
/// identifier, so it may hold only letters, digits, `_` and `-`. Without this a
/// name such as `../../x` would write outside the client folder.
pub fn check_contract_name(name: &str) -> Result<(), String> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if ok {
        Ok(())
    } else {
        Err(format!(
            "{name:?} is not a usable contract name: use letters, digits, '_' and '-' (at most 64 characters, starting with a letter or digit)"
        ))
    }
}

pub fn run_post_deploy(input: &str) -> Result<Vec<String>, String> {
    let ctx: DeployContext = serde_json::from_str(input)
        .map_err(|e| format!("indexer: unreadable post-deploy input: {e}"))?;
    let rpc = HttpRpc::new(&ctx.network.rpc_url);
    post_deploy(&ctx, &rpc)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::indexer::tests::{CID, FakeNode};
    use serde_json::json;

    fn ctx(root: &Path, kind: &str, id: &str) -> DeployContext {
        serde_json::from_value(json!({
            "config": { "port": 9000 },
            "project_root": root,
            "env": "testnet",
            "wasm_out_dir": root,
            "source_dirs": [],
            "wasm_paths": {},
            "network": { "rpc_url": "fake", "network_passphrase": "Test SDF Network ; September 2015", "network_name": "testnet" },
            "contract_name": "token",
            "wasm_path": root.join("missing.wasm"),
            "wasm_hash": "ab",
            "contract_id": id,
            "deploy_kind": kind,
        }))
        .unwrap()
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ssi-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("app-lib")).unwrap();
        d
    }

    #[test]
    fn a_contract_name_that_could_leave_the_folder_is_refused() {
        for bad in [
            "../../evil",
            "a/b",
            "a\\b",
            "..",
            ".hidden",
            "",
            "has space",
            &"x".repeat(65),
        ] {
            assert!(
                check_contract_name(bad).is_err(),
                "{bad:?} should be refused"
            );
        }
        for good in ["token", "my-token_2", "A1", &"x".repeat(64)] {
            assert!(
                check_contract_name(good).is_ok(),
                "{good:?} should be accepted"
            );
        }
        // the deploy hook refuses before it opens or writes anything
        let root = tmp("badname");
        let mut c = ctx(&root, "fresh", CID);
        c.contract_name = "../../evil".into();
        let node = FakeNode::new(vec![], 1_000, 200_000);
        let err = post_deploy(&c, &node).unwrap_err();
        assert!(err.contains("not a usable contract name"), "{err}");
        assert!(!root.join(DEFAULT_DB).exists());
        // and the writer itself refuses, whoever calls it
        let dir = root.join("app-lib/indexer");
        assert!(write_ts(&dir, "../escape", None, 9000).is_err());
        assert!(!root.join("app-lib/escape.ts").exists());
    }

    #[test]
    fn fresh_deploy_tracks_from_recent_ledgers_and_writes_typescript() {
        let root = tmp("fresh");
        let node = FakeNode::new(vec![], 1_000, 200_000);
        let out = post_deploy(&ctx(&root, "fresh", CID), &node).unwrap();
        assert!(out.iter().any(|l| l.contains("tracking token")), "{out:?}");
        let db = Db::open(&root.join(DEFAULT_DB)).unwrap();
        let c = db.contract(CID).unwrap().unwrap();
        assert_eq!(c.start_ledger, Some(200_000 - FRESH_LOOKBACK));
        let client = std::fs::read_to_string(root.join("app-lib/indexer/client.ts")).unwrap();
        assert!(client.contains("\"http://127.0.0.1:9000\""));
        assert!(root.join("app-lib/indexer/token.ts").is_file());
    }

    /// Every contract module imports the shared `client.ts`, so a contract
    /// called `client` must not be written over it.
    #[test]
    fn a_contract_named_client_does_not_overwrite_the_shared_client() {
        for (name, file) in [
            ("client", "client.contract.ts"),
            ("Client", "Client.contract.ts"),
        ] {
            let dir = tmp(&format!("named-{name}")).join("app-lib/indexer");
            write_ts(&dir, name, None, 9000).unwrap();
            let shared = std::fs::read_to_string(dir.join("client.ts")).unwrap();
            assert!(
                shared.contains("export function createIndexerClient"),
                "{shared}"
            );
            let module = std::fs::read_to_string(dir.join(file)).unwrap();
            assert!(module.contains("from \"./client\";"), "{module}");
        }
    }

    #[test]
    fn says_so_when_there_is_no_place_to_write_typescript() {
        let root = tmp("no-applib");
        std::fs::remove_dir_all(root.join("app-lib")).unwrap();
        let node = FakeNode::new(vec![], 1_000, 200_000);
        let out = post_deploy(&ctx(&root, "fresh", CID), &node).unwrap();
        assert!(
            out.iter()
                .any(|l| l.contains("no TypeScript client was written")),
            "{out:?}"
        );
        assert!(!root.join("app-lib").exists());
    }

    #[test]
    fn existing_deploy_backfills_retained_history_and_redeploy_retires_old_id() {
        let root = tmp("redeploy");
        let node = FakeNode::new(vec![], 1_000, 200_000);
        post_deploy(&ctx(&root, "unchanged", CID), &node).unwrap();
        let db = Db::open(&root.join(DEFAULT_DB)).unwrap();
        assert_eq!(db.contract(CID).unwrap().unwrap().start_ledger, None);
        let new_id = "CBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB";
        let out = post_deploy(&ctx(&root, "fresh", new_id), &node).unwrap();
        assert!(
            out.iter()
                .any(|l| l.contains("stopped tracking the previous token")),
            "{out:?}"
        );
        let old = db.contract(CID).unwrap().unwrap();
        assert!(!old.active);
        assert_eq!(db.contracts(true).unwrap().len(), 1);
    }

    #[test]
    fn rejects_unknown_config_keys() {
        assert!(Config::from_value(Some(&json!({ "dbpath": "x" }))).is_err());
        assert!(Config::from_value(None).is_ok());
    }
}
