//! `track`: start indexing a contract that Scaffold never fires a deploy hook
//! for, because it was deployed before the extension was added or is pinned
//! by `id` in `scaffold.yml`.
//!
//! The contract's event declarations come from its Wasm: read from the RPC
//! node (the contract instance entry names the code, the code entry holds the
//! Wasm), or from a local file given with `--wasm` when the node no longer
//! holds the code.

use std::path::{Path, PathBuf};
use std::str::FromStr;

use stellar_xdr::ScAddress;

use crate::db::{ContractRow, Db};
use crate::hooks::{Config, DEFAULT_PORT, module_file, write_ts};
use crate::indexer::short;
use crate::rpc::{ContractCode, Rpc};
use crate::scaffold::Resolved;
use crate::spec;

/// Where and what to track.
pub struct Target {
    pub contract_id: String,
    pub name: String,
    /// Stored as the contract's `env`, and what `?env=` selects.
    pub env: String,
    pub rpc_url: String,
    pub network_passphrase: String,
}

#[derive(Default)]
pub struct Options {
    /// First ledger to index. Without it a new contract is indexed from the
    /// oldest ledger the node still holds, and a tracked one carries on.
    pub from_ledger: Option<u32>,
    /// Wasm to read the event declarations from instead of asking the node.
    pub wasm: Option<Vec<u8>>,
    /// The project whose `app-lib` receives the TypeScript client.
    pub project_root: PathBuf,
    pub port: Option<u16>,
}

const TESTNET_RPC: &str = "https://soroban-testnet.stellar.org";
const LOCAL_RPC: &str = "http://localhost:8000/rpc";

/// The RPC URL and passphrase for a network name. The URL can be given
/// explicitly for any network, and must be for the ones without a public
/// default (mainnet and futurenet need a provider of your choice).
pub fn resolve_network(
    network: &str,
    rpc_url: Option<&str>,
    passphrase: Option<&str>,
) -> Result<(String, String), String> {
    let (default_rpc, default_passphrase): (Option<&str>, Option<&str>) = match network {
        "testnet" => (Some(TESTNET_RPC), Some("Test SDF Network ; September 2015")),
        "local" => (Some(LOCAL_RPC), Some("Standalone Network ; February 2017")),
        "mainnet" => (None, Some("Public Global Stellar Network ; September 2015")),
        "futurenet" => (None, Some("Test SDF Future Network ; October 2022")),
        _ => (None, None),
    };
    let rpc = rpc_url.or(default_rpc).ok_or_else(|| {
        format!("there is no default RPC URL for {network:?}: pass --rpc-url (a provider of your choice)")
    })?;
    let passphrase = passphrase.or(default_passphrase).ok_or_else(|| {
        format!("{network:?} is not a network name this tool knows: pass --passphrase")
    })?;
    Ok((rpc.to_string(), passphrase.to_string()))
}

pub fn track(
    db: &Db,
    rpc: &dyn Rpc,
    target: &Target,
    options: &Options,
) -> Result<Vec<String>, String> {
    crate::hooks::check_contract_name(&target.name)?;
    match ScAddress::from_str(&target.contract_id) {
        Ok(ScAddress::Contract(_)) => {}
        _ => {
            return Err(format!(
                "{:?} is not a contract id (it starts with C and has 56 characters)",
                target.contract_id
            ));
        }
    }
    let mut out = Vec::new();

    let code = match &options.wasm {
        Some(bytes) => ContractCode::Wasm(bytes.clone()),
        None => rpc
            .contract_code(&target.contract_id)
            .map_err(|e| e.to_string())?,
    };
    let section = match code {
        ContractCode::Wasm(wasm) => match spec::spec_section(&wasm) {
            Ok(Some(s)) => Some(s),
            Ok(None) => {
                out.push("indexer: this contract's Wasm has no spec, so its events will be stored undecoded".into());
                None
            }
            Err(e) => {
                out.push(format!("indexer: could not read the contract spec ({e}); events will be stored undecoded"));
                None
            }
        },
        ContractCode::StellarAsset => {
            out.push("indexer: this is a Stellar Asset Contract: it has no spec, so its events will be stored undecoded".into());
            None
        }
        ContractCode::Other(what) => {
            out.push(format!("indexer: this contract runs {what}, which has no spec this tool can read; its events will be stored undecoded"));
            None
        }
    };
    let decls = spec::events_from_section(section.as_deref());

    let existing = db.contract(&target.contract_id)?;
    let mut row = existing.clone().unwrap_or_else(|| ContractRow {
        contract_id: target.contract_id.clone(),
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
    row.name = target.name.clone();
    row.env = target.env.clone();
    row.rpc_url = target.rpc_url.clone();
    row.network_passphrase = target.network_passphrase.clone();
    row.spec = section;
    row.active = true;
    row.note = None;
    let from = match (options.from_ledger, existing.is_some()) {
        (Some(l), _) => {
            row.start_ledger = Some(l);
            row.cursor = None;
            format!("from ledger {l}")
        }
        (None, false) => {
            row.start_ledger = None;
            "from the oldest ledger the node holds (at most 500000 back)".into()
        }
        (None, true) => "continuing where it left off".into(),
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
        short(&row.contract_id),
        row.env,
        decls.len(),
        if decls.len() == 1 { "" } else { "s" }
    ));

    match Config::default().ts_out_dir(&options.project_root) {
        Some(dir) => {
            write_ts(
                &dir,
                &row.name,
                row.spec.as_deref(),
                options.port.unwrap_or(DEFAULT_PORT),
            )?;
            let rel = dir.strip_prefix(&options.project_root).unwrap_or(&dir);
            out.push(format!(
                "indexer: wrote {}/{}",
                display(rel),
                module_file(&row.name)
            ));
        }
        None => out.push(
            "indexer: no app-lib folder in this project, so no TypeScript client was written"
                .into(),
        ),
    }
    Ok(out)
}

/// What happened to one pinned contract.
pub struct PinnedOutcome {
    pub name: String,
    pub result: Result<Vec<String>, String>,
}

/// Tracks every contract the Scaffold config pins by id on `network`. One
/// failing contract does not stop the others; each outcome is reported.
pub fn track_pinned(
    db: &Db,
    rpc_for: &dyn Fn(&str) -> Box<dyn Rpc>,
    network: &Resolved,
    options: &Options,
) -> Vec<PinnedOutcome> {
    let rpc = rpc_for(&network.rpc_url);
    // One contract id is stored once. If several names are pinned to the same
    // id (the Scaffold template does this with its placeholder id), the first
    // keeps it; saying so beats letting the last one silently replace it.
    let mut first_name_of: std::collections::HashMap<&str, &str> = std::collections::HashMap::new();
    network
        .pinned
        .iter()
        .map(|p| {
            if let Some(first) = first_name_of.get(p.contract_id.as_str()) {
                return PinnedOutcome {
                    name: p.name.clone(),
                    result: Ok(vec![format!(
                        "indexer: {} is pinned to the same contract id as {first}, so it is tracked once, as {first}. Query it as {first:?}",
                        p.name
                    )]),
                };
            }
            first_name_of.insert(&p.contract_id, &p.name);
            let target = Target {
                contract_id: p.contract_id.clone(),
                name: p.name.clone(),
                env: network.network.clone(),
                rpc_url: network.rpc_url.clone(),
                network_passphrase: network.passphrase.clone(),
            };
            let options = Options {
                from_ledger: options.from_ledger,
                wasm: None,
                project_root: options.project_root.clone(),
                port: options.port,
            };
            PinnedOutcome {
                name: p.name.clone(),
                result: track(db, rpc.as_ref(), &target, &options),
            }
        })
        .collect()
}

fn display(p: &Path) -> String {
    p.display().to_string().replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::tests::transfer_decl;
    use crate::indexer::poll_contract;
    use crate::indexer::tests::{CID, FakeNode, transfer_event};
    use crate::rpc::Rpc;
    use stellar_xdr::{Limits, ScSpecEntry, WriteXdr};

    fn leb(mut n: usize) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let byte = (n & 0x7f) as u8;
            n >>= 7;
            if n == 0 {
                out.push(byte);
                return out;
            }
            out.push(byte | 0x80);
        }
    }

    /// A minimal Wasm module whose only content is a `contractspecv0`
    /// section declaring the SEP-41 `Transfer` event.
    pub(crate) fn wasm_with_transfer_spec() -> Vec<u8> {
        let spec = ScSpecEntry::EventV0(transfer_decl())
            .to_xdr(Limits::none())
            .unwrap();
        let name = spec::SPEC_SECTION.as_bytes();
        let mut payload = leb(name.len());
        payload.extend_from_slice(name);
        payload.extend_from_slice(&spec);
        let mut wasm = b"\0asm\x01\0\0\0".to_vec();
        wasm.push(0); // custom section
        wasm.extend(leb(payload.len()));
        wasm.extend(payload);
        wasm
    }

    fn target() -> Target {
        Target {
            contract_id: CID.into(),
            name: "token".into(),
            env: "testnet".into(),
            rpc_url: "fake".into(),
            network_passphrase: "Test SDF Network ; September 2015".into(),
        }
    }

    fn project(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ssi-track-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("app-lib")).unwrap();
        d
    }

    fn node_with_code(code: Option<ContractCode>) -> FakeNode {
        let events = (0..4)
            .map(|i| transfer_event(1_000 + i * 10, 1, i as i64))
            .collect();
        let mut node = FakeNode::new(events, 500, 2_000);
        node.code = code;
        node
    }

    #[test]
    fn a_contract_name_that_is_not_a_file_name_is_refused_before_anything_is_stored() {
        let root = project("badname");
        let node = node_with_code(Some(ContractCode::Wasm(wasm_with_transfer_spec())));
        let db = Db::memory();
        let mut t = target();
        t.name = "../evil".into();
        let err = track(
            &db,
            &node,
            &t,
            &Options {
                project_root: root.clone(),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(err.contains("not a usable contract name"), "{err}");
        assert!(db.contract(CID).unwrap().is_none());
        assert!(!root.join("app-lib/evil.ts").exists());
    }

    #[test]
    fn a_pinned_contract_is_tracked_from_the_nodes_code_and_its_events_are_decoded() {
        let root = project("pinned");
        let node = node_with_code(Some(ContractCode::Wasm(wasm_with_transfer_spec())));
        let db = Db::memory();

        let out = track(
            &db,
            &node,
            &target(),
            &Options {
                project_root: root.clone(),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(
            out.iter().any(|l| l.contains(
                "from the oldest ledger the node holds (at most 500000 back); 1 event declaration"
            )),
            "{out:?}"
        );
        assert!(root.join("app-lib/indexer/token.ts").is_file());

        // Indexing then works like for a contract the hook registered.
        let mut db = db;
        poll_contract(
            &mut db,
            &node,
            node.health().unwrap(),
            CID,
            100,
            &mut |_| {},
        )
        .unwrap();
        let events = db
            .events(&crate::db::EventQuery {
                contract_ids: vec![CID.into()],
                limit: 100,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(events.len(), 4);
        assert_eq!(events[0].name.as_deref(), Some("Transfer"));
    }

    #[test]
    fn a_local_wasm_file_is_used_when_the_node_cannot_supply_the_code() {
        let node = node_with_code(None);
        let db = Db::memory();
        let options = Options {
            wasm: Some(wasm_with_transfer_spec()),
            project_root: project("localwasm"),
            ..Default::default()
        };
        let out = track(&db, &node, &target(), &options).unwrap();
        assert!(
            out.iter().any(|l| l.contains("1 event declaration")),
            "{out:?}"
        );
        assert!(db.contract(CID).unwrap().unwrap().spec.is_some());
    }

    #[test]
    fn from_ledger_sets_the_start_and_tracking_again_keeps_progress() {
        let node = node_with_code(Some(ContractCode::Wasm(wasm_with_transfer_spec())));
        let mut db = Db::memory();
        let root = project("positions");
        let with = |from_ledger| Options {
            from_ledger,
            project_root: root.clone(),
            ..Default::default()
        };

        track(&db, &node, &target(), &with(Some(900))).unwrap();
        assert_eq!(db.contract(CID).unwrap().unwrap().start_ledger, Some(900));

        poll_contract(
            &mut db,
            &node,
            node.health().unwrap(),
            CID,
            100,
            &mut |_| {},
        )
        .unwrap();
        let done = db.contract(CID).unwrap().unwrap();
        assert!(done.scanned_through.unwrap() >= 1_030);

        // Tracking the same contract again (say to rename it) must not rewind.
        let mut renamed = target();
        renamed.name = "usdc".into();
        let out = track(&db, &node, &renamed, &with(None)).unwrap();
        assert!(
            out.iter()
                .any(|l| l.contains("continuing where it left off")),
            "{out:?}"
        );
        let again = db.contract(CID).unwrap().unwrap();
        assert_eq!(again.name, "usdc");
        assert_eq!(again.start_ledger, done.start_ledger);
        assert_eq!(again.scanned_through, done.scanned_through);

        // An explicit --from-ledger does rewind, and keeps events already stored.
        track(&db, &node, &renamed, &with(Some(700))).unwrap();
        assert_eq!(db.contract(CID).unwrap().unwrap().start_ledger, Some(700));
        assert_eq!(db.event_count(CID).unwrap(), 4);
    }

    #[test]
    fn a_stellar_asset_contract_is_tracked_undecoded_and_says_so() {
        let node = node_with_code(Some(ContractCode::StellarAsset));
        let db = Db::memory();
        let out = track(
            &db,
            &node,
            &target(),
            &Options {
                project_root: project("sac"),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(
            out.iter().any(|l| l.contains("Stellar Asset Contract")),
            "{out:?}"
        );
        assert!(
            out.iter().any(|l| l.contains("0 event declarations")),
            "{out:?}"
        );
        assert!(db.contract(CID).unwrap().unwrap().spec.is_none());
    }

    #[test]
    fn an_unknown_contract_is_an_error_and_stores_nothing() {
        let node = node_with_code(None);
        let db = Db::memory();
        let err = track(
            &db,
            &node,
            &target(),
            &Options {
                project_root: project("nope"),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(err.contains("not found"), "{err}");
        assert!(db.contract(CID).unwrap().is_none());
    }

    #[test]
    fn something_that_is_not_a_contract_id_is_refused_up_front() {
        let node = node_with_code(None);
        let db = Db::memory();
        for bad in [
            "",
            "nonsense",
            "GAAZI4TCR3TY5OJHCTJC2A4QSY6CJWJH5IAJTGKIN2ER7LBNVKOCCWN7",
        ] {
            let mut t = target();
            t.contract_id = bad.into();
            let err = track(&db, &node, &t, &Options::default()).unwrap_err();
            assert!(err.contains("not a contract id"), "{bad}: {err}");
        }
    }

    #[test]
    fn no_app_lib_means_no_typescript_and_a_notice() {
        let root = project("noapplib");
        std::fs::remove_dir_all(root.join("app-lib")).unwrap();
        let node = node_with_code(Some(ContractCode::Wasm(wasm_with_transfer_spec())));
        let db = Db::memory();
        let out = track(
            &db,
            &node,
            &target(),
            &Options {
                project_root: root.clone(),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(
            out.iter()
                .any(|l| l.contains("no TypeScript client was written")),
            "{out:?}"
        );
        assert!(!root.join("app-lib").exists());
    }

    #[test]
    fn contracts_a_scaffold_network_pins_are_all_tracked_and_one_failure_does_not_stop_the_rest() {
        use crate::indexer::tests::Shared;
        use crate::scaffold::Pinned;
        let node = std::rc::Rc::new(node_with_code(Some(ContractCode::Wasm(
            wasm_with_transfer_spec(),
        ))));
        let db = Db::memory();
        let shared = node.clone();
        let rpc_for = move |_: &str| -> Box<dyn Rpc> { Box::new(Shared(shared.clone())) };
        let network = Resolved {
            network: "testnet".into(),
            rpc_url: "fake".into(),
            passphrase: "Test SDF Network ; September 2015".into(),
            headers: vec![],
            pinned: vec![
                Pinned {
                    name: "token".into(),
                    contract_id: CID.into(),
                },
                Pinned {
                    name: "broken".into(),
                    contract_id: "not-an-id".into(),
                },
            ],
        };
        let options = Options {
            project_root: project("pinned-set"),
            ..Default::default()
        };

        let outcomes = track_pinned(&db, &rpc_for, &network, &options);
        assert_eq!(outcomes.len(), 2);
        assert!(outcomes[0].result.is_ok());
        assert!(
            outcomes[1]
                .result
                .as_ref()
                .unwrap_err()
                .contains("not a contract id")
        );

        // The good one is stored under the Scaffold network's name, so the
        // hook-registered and pinned contracts of one network share an `env`.
        let row = db.contract(CID).unwrap().unwrap();
        assert_eq!((row.name.as_str(), row.env.as_str()), ("token", "testnet"));
        assert!(
            options
                .project_root
                .join("app-lib/indexer/token.ts")
                .is_file()
        );

        // Running it again is harmless: progress is kept.
        let again = track_pinned(&db, &rpc_for, &network, &options);
        assert!(
            again[0]
                .result
                .as_ref()
                .unwrap()
                .iter()
                .any(|l| l.contains("continuing where it left off"))
        );
    }

    #[test]
    fn two_names_pinned_to_one_contract_id_track_it_once_under_the_first_name() {
        use crate::indexer::tests::Shared;
        use crate::scaffold::Pinned;
        let node = std::rc::Rc::new(node_with_code(Some(ContractCode::Wasm(
            wasm_with_transfer_spec(),
        ))));
        let db = Db::memory();
        let shared = node.clone();
        let rpc_for = move |_: &str| -> Box<dyn Rpc> { Box::new(Shared(shared.clone())) };
        let network = Resolved {
            network: "testnet".into(),
            rpc_url: "fake".into(),
            passphrase: "Test SDF Network ; September 2015".into(),
            headers: vec![],
            pinned: vec![
                Pinned {
                    name: "first".into(),
                    contract_id: CID.into(),
                },
                Pinned {
                    name: "second".into(),
                    contract_id: CID.into(),
                },
            ],
        };
        let options = Options {
            project_root: project("same-id"),
            ..Default::default()
        };

        let outcomes = track_pinned(&db, &rpc_for, &network, &options);
        assert_eq!(outcomes.len(), 2);
        assert!(outcomes.iter().all(|o| o.result.is_ok()));
        let note = outcomes[1].result.as_ref().unwrap().join(" ");
        assert!(note.contains("same contract id as first"), "{note}");
        // The id belongs to the first name, and only its client was written.
        assert_eq!(db.contract(CID).unwrap().unwrap().name, "first");
        assert!(
            options
                .project_root
                .join("app-lib/indexer/first.ts")
                .is_file()
        );
        assert!(
            !options
                .project_root
                .join("app-lib/indexer/second.ts")
                .exists()
        );
    }

    #[test]
    fn network_names_resolve_to_urls_and_passphrases() {
        let (rpc, pass) = resolve_network("testnet", None, None).unwrap();
        assert_eq!(rpc, "https://soroban-testnet.stellar.org");
        assert_eq!(pass, "Test SDF Network ; September 2015");
        assert_eq!(
            resolve_network("local", None, None).unwrap().0,
            "http://localhost:8000/rpc"
        );
        // An explicit URL wins over the default.
        assert_eq!(
            resolve_network("testnet", Some("https://x"), None)
                .unwrap()
                .0,
            "https://x"
        );
        // No public default for these: the user must choose a provider.
        let err = resolve_network("mainnet", None, None).unwrap_err();
        assert!(err.contains("--rpc-url"), "{err}");
        assert_eq!(
            resolve_network("mainnet", Some("https://p"), None)
                .unwrap()
                .1,
            "Public Global Stellar Network ; September 2015"
        );
        assert!(resolve_network("futurenet", None, None).is_err());
        // A custom network needs both.
        assert!(
            resolve_network("testnet-dev", Some("https://x"), None)
                .unwrap_err()
                .contains("--passphrase")
        );
        assert!(resolve_network("testnet-dev", Some("https://x"), Some("My Net")).is_ok());
    }
}
