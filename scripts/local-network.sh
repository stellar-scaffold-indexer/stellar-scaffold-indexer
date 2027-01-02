# A local Stellar network for the end-to-end scripts: a real stellar-rpc with two funded accounts and the native
# asset's contract, which needs no Wasm build and emits real `transfer` events. Sourced, not run.
#
# Needs: docker and the `stellar` CLI.
#   INDEXER   path to the indexer binary (default: target/debug/stellar-scaffold-indexer)
#   PORT      port for the local network (default: 8000)
#   API_PORT  port for the indexer's HTTP API (default: 8799)
#   NO_START  set to 1 to use a network that is already running on PORT (and leave it running)

INDEXER="${INDEXER:-target/debug/stellar-scaffold-indexer}"
PORT="${PORT:-8000}"
API_PORT="${API_PORT:-8799}"
NAME="ssi-e2e-$$"
WORK="$(mktemp -d)"
RPC="http://localhost:$PORT/rpc"
PASSPHRASE="Standalone Network ; February 2017"

fail() { echo "FAIL: $*" >&2; exit 1; }
stellar_cli() { stellar --config-dir "$WORK/cfg" "$@"; }

find_indexer() {
  [ -x "$INDEXER" ] || fail "indexer binary not found at $INDEXER (build it first, or set INDEXER)"
  INDEXER="$(cd "$(dirname "$INDEXER")" && pwd)/$(basename "$INDEXER")"
}

remove_network() {
  [ -n "${NO_START:-}" ] || docker rm -f "$NAME" >/dev/null 2>&1 || true
  rm -rf "$WORK"
}

start_network() {
  if [ -z "${NO_START:-}" ]; then
    echo "== starting a local Stellar network"
    docker run -d --rm --name "$NAME" -p "$PORT:8000" stellar/quickstart --local >/dev/null
  fi

  echo "== waiting for the RPC to be healthy (a first start can take several minutes)"
  local ok=""
  for _ in $(seq 1 300); do
    if curl -s -X POST -H 'content-type: application/json' \
      -d '{"jsonrpc":"2.0","id":1,"method":"getHealth"}' "$RPC" | grep -q '"healthy"'; then
      ok=1
      break
    fi
    sleep 3
  done
  [ -n "$ok" ] || fail "the RPC did not become healthy"
}

# Sets ALICE, BOB and CID.
make_accounts_and_contract() {
  stellar_cli network add local --rpc-url "$RPC" --network-passphrase "$PASSPHRASE" >/dev/null
  local who addr ok reply
  for who in alice bob; do
    stellar_cli keys generate "$who" --network local >/dev/null
  done
  ALICE="$(stellar_cli keys address alice)"
  BOB="$(stellar_cli keys address bob)"

  echo "== funding the accounts (friendbot may need a moment)"
  for addr in "$ALICE" "$BOB"; do
    ok=""
    for _ in $(seq 1 100); do
      reply="$(curl -s -w ' HTTP %{http_code}' "http://localhost:$PORT/friendbot?addr=$addr")"
      # 200 is funded now; "already funded" means an earlier try worked.
      if echo "$reply" | grep -q 'HTTP 200\|already funded'; then
        ok=1
        break
      fi
      sleep 3
    done
    [ -n "$ok" ] || fail "could not fund $addr"
  done

  echo "== deploying the native asset's contract"
  stellar_cli contract asset deploy --asset native --source alice --network local >/dev/null 2>&1 || true
  CID="$(stellar_cli contract id asset --asset native --network local)"
  echo "contract: $CID"
}

# transfer <amount>: Alice pays Bob, which makes one `transfer` event with that amount.
transfer() {
  stellar_cli contract invoke --id "$CID" --source alice --network local -- \
    transfer --from alice --to "$BOB" --amount "$1" >/dev/null
}
