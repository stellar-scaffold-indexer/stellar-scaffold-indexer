//! Reading the project's Scaffold configuration through Scaffold itself.
//!
//! `stellar-scaffold config show --json` prints the configuration of one
//! network with everything already resolved: `extends` applied, `${env.X}`
//! substituted, the RPC URL and passphrase filled in. Asking Scaffold means
//! this tool never parses `scaffold.yml` (whose rules are Scaffold's to
//! change) and never has to store its RPC auth headers: they are read from
//! Scaffold when they are needed, not kept in the database. (A key that is
//! part of the RPC URL is stored with the URL.)

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

/// One network's configuration, as far as the indexer needs it.
#[derive(Debug, Clone, PartialEq)]
pub struct Resolved {
    /// The Scaffold network's name, e.g. `testnet`. It is also the `env`
    /// that contracts registered by the deploy hook are stored under.
    pub network: String,
    pub rpc_url: String,
    pub passphrase: String,
    /// Extra HTTP headers for RPC requests (an API key, for instance).
    pub headers: Vec<(String, String)>,
    /// Contracts pinned by id on this network (`type: contract`).
    pub pinned: Vec<Pinned>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Pinned {
    /// The key under `contracts:` in `scaffold.yml`.
    pub name: String,
    pub contract_id: String,
}

/// The Scaffold project `start` is in: the nearest folder at or above it with a
/// `scaffold.yml` or an `environments.toml`, which is how Scaffold finds it.
/// Without one, `start` itself.
pub fn project_root(start: &Path) -> PathBuf {
    start
        .ancestors()
        .find(|dir| dir.join("scaffold.yml").is_file() || dir.join("environments.toml").is_file())
        .unwrap_or(start)
        .to_path_buf()
}

/// Parses the JSON printed by `stellar-scaffold config show --json`.
pub fn parse(json: &str) -> Result<Resolved, String> {
    // Anything before the JSON object (a log line, say) is not part of it.
    let start = json
        .find('{')
        .ok_or("the Scaffold config output has no JSON in it")?;
    let v: Value = serde_json::from_str(&json[start..])
        .map_err(|e| format!("unreadable Scaffold config output: {e}"))?;
    let network = v
        .get("network")
        .ok_or("the Scaffold config has no network section")?;
    let text = |key: &str| -> Result<String, String> {
        network
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| format!("the Scaffold config's network has no {key}"))
    };

    let headers = network
        .get("rpc-headers")
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.to_string())))
                .collect()
        })
        .unwrap_or_default();

    let pinned = v
        .get("contracts")
        .and_then(Value::as_object)
        .map(|contracts| {
            contracts
                .iter()
                .filter(|(_, c)| c.get("type").and_then(Value::as_str) == Some("contract"))
                .filter_map(|(name, c)| {
                    let id = c.get("source")?.as_str()?;
                    Some(Pinned {
                        name: name.clone(),
                        contract_id: id.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    Ok(Resolved {
        network: text("name")?,
        rpc_url: text("rpc-url")?,
        passphrase: text("network-passphrase")?,
        headers,
        pinned,
    })
}

/// Runs `stellar-scaffold config show --json` in `project`. Without
/// `network`, Scaffold picks it the way `build` does (`STELLAR_NETWORK`,
/// then `stellar network use`, then `local`).
pub fn load(project: &Path, network: Option<&str>) -> Result<Resolved, String> {
    let mut cmd = Command::new("stellar-scaffold");
    cmd.args(["config", "show", "--json"]).current_dir(project);
    if let Some(n) = network {
        cmd.args(["--network", n]);
    }
    let out = cmd.output().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            "could not run `stellar-scaffold`: is the Scaffold CLI installed and on your PATH?"
                .to_string()
        } else {
            format!("could not run `stellar-scaffold`: {e}")
        }
    })?;
    if !out.status.success() {
        return Err(failure_message(
            project,
            &String::from_utf8_lossy(&out.stderr),
        ));
    }
    parse(&String::from_utf8_lossy(&out.stdout))
}

/// The error for a failed `config show`. Scaffold's own text may repeat the
/// RPC URL, key included, so any URL in it is shown without credentials,
/// path or query.
fn failure_message(project: &Path, stderr: &str) -> String {
    format!(
        "`stellar-scaffold config show` failed in {}: {}",
        project.display(),
        crate::redact::in_text(stderr).trim()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_project_is_the_nearest_folder_with_a_scaffold_config() {
        let base = std::env::temp_dir().join(format!("ssi-root-{}", std::process::id()));
        let app = base.join("app");
        let inner = app.join("contracts").join("evtest");
        std::fs::create_dir_all(&inner).unwrap();
        assert_eq!(project_root(&inner), inner, "no config: stay where we are");

        std::fs::write(app.join("scaffold.yml"), "version: 2\n").unwrap();
        assert_eq!(project_root(&inner), app, "found from a folder inside");
        assert_eq!(project_root(&app), app);

        std::fs::write(app.join("contracts").join("environments.toml"), "").unwrap();
        assert_eq!(
            project_root(&inner),
            app.join("contracts"),
            "the nearest wins"
        );
        std::fs::remove_dir_all(&base).unwrap();
    }

    /// Captured from `stellar-scaffold config show --network testnet-dev --json`
    /// (Scaffold CLI 0.0.34), with `TOKEN=abc123` set.
    const TESTNET_DEV: &str = r#"{
  "network": {
    "name": "testnet-dev",
    "extends": ["testnet"],
    "rpc-url": "https://soroban-testnet.stellar.org",
    "network-passphrase": "Test SDF Network ; September 2015",
    "rpc-headers": { "Authorization": "Bearer abc123" },
    "accounts": ["deployer"],
    "default-account": "deployer",
    "start-container": false,
    "allow-deploy": true,
    "allow-http": false
  },
  "contracts": {
    "evtest": { "type": "workspace", "source": "evtest", "deploy": true, "client": false, "signer": "deployer" },
    "pinned-token": {
      "type": "contract",
      "source": "CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC",
      "deploy": false,
      "client": false
    }
  }
}"#;

    #[test]
    fn reads_the_network_headers_and_only_the_pinned_contracts() {
        let r = parse(TESTNET_DEV).unwrap();
        assert_eq!(r.network, "testnet-dev");
        assert_eq!(r.rpc_url, "https://soroban-testnet.stellar.org");
        assert_eq!(r.passphrase, "Test SDF Network ; September 2015");
        assert_eq!(
            r.headers,
            vec![("Authorization".to_string(), "Bearer abc123".to_string())]
        );
        // `evtest` is built and deployed by Scaffold (the hook covers it); only
        // the contract pinned by id is returned.
        assert_eq!(
            r.pinned,
            vec![Pinned {
                name: "pinned-token".into(),
                contract_id: "CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC".into()
            }]
        );
    }

    #[test]
    fn a_failure_from_scaffold_does_not_repeat_the_urls_key() {
        let msg = failure_message(
            Path::new("proj"),
            "Error: cannot reach https://rpc.example/v1/PATHKEY123?apikey=QUERYKEY456\n",
        );
        assert!(msg.contains("https://rpc.example/…?…"), "{msg}");
        assert!(
            !msg.contains("PATHKEY123") && !msg.contains("QUERYKEY456"),
            "{msg}"
        );
    }

    #[test]
    fn a_network_without_headers_or_contracts_is_fine() {
        let r = parse(
            r#"{"network":{"name":"local","rpc-url":"http://localhost:8000/rpc","network-passphrase":"Standalone Network ; February 2017"}}"#,
        )
        .unwrap();
        assert!(r.headers.is_empty() && r.pinned.is_empty());
    }

    #[test]
    fn output_with_a_log_line_in_front_is_still_read() {
        let r = parse(&format!("ℹ️  Using network testnet\n{TESTNET_DEV}")).unwrap();
        assert_eq!(r.network, "testnet-dev");
    }

    #[test]
    fn missing_pieces_are_named_in_the_error() {
        assert!(parse("not json at all").unwrap_err().contains("no JSON"));
        assert!(
            parse(r#"{"contracts":{}}"#)
                .unwrap_err()
                .contains("no network section")
        );
        let err = parse(r#"{"network":{"name":"x","network-passphrase":"p"}}"#).unwrap_err();
        assert!(err.contains("rpc-url"), "{err}");
    }
}
