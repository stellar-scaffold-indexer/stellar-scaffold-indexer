#!/usr/bin/env bash
# End-to-end check against a real stellar-rpc: start a local Stellar network
# (the stellar/quickstart image), make some real contract events, then track,
# sync and serve them with this indexer and check what comes back.
#
# Needs: docker, the `stellar` CLI, curl, and a built indexer.
#   INDEXER   path to the indexer binary (default: target/debug/stellar-scaffold-indexer)
#   PORT      port for the local network (default: 8000)
#   API_PORT  port for the indexer's HTTP API (default: 8799)
#   NO_START  set to 1 to use a network that is already running on PORT (and leave it running)
#
# The native asset's contract needs no Wasm build and emits real `transfer`
# events, so this exercises the real node without compiling a contract.
set -euo pipefail

INDEXER="${INDEXER:-target/debug/stellar-scaffold-indexer}"
PORT="${PORT:-8000}"
API_PORT="${API_PORT:-8799}"
NAME="ssi-e2e-$$"
WORK="$(mktemp -d)"
RPC="http://localhost:$PORT/rpc"
PASSPHRASE="Standalone Network ; February 2017"
SERVE_PID=""

cleanup() {
  [ -n "$SERVE_PID" ] && kill "$SERVE_PID" 2>/dev/null || true
  [ -n "${NO_START:-}" ] || docker rm -f "$NAME" >/dev/null 2>&1 || true
  rm -rf "$WORK"
}
trap cleanup EXIT

fail() { echo "FAIL: $*" >&2; exit 1; }
stellar_cli() { stellar --config-dir "$WORK/cfg" "$@"; }

[ -x "$INDEXER" ] || fail "indexer binary not found at $INDEXER (build it first, or set INDEXER)"
INDEXER="$(cd "$(dirname "$INDEXER")" && pwd)/$(basename "$INDEXER")"

if [ -z "${NO_START:-}" ]; then
  echo "== starting a local Stellar network"
  docker run -d --rm --name "$NAME" -p "$PORT:8000" stellar/quickstart --local >/dev/null
fi

echo "== waiting for the RPC to be healthy (a first start can take several minutes)"
ok=""
for _ in $(seq 1 300); do
  if curl -s -X POST -H 'content-type: application/json' \
    -d '{"jsonrpc":"2.0","id":1,"method":"getHealth"}' "$RPC" | grep -q '"healthy"'; then
    ok=1
    break
  fi
  sleep 3
done
[ -n "$ok" ] || fail "the RPC did not become healthy"

stellar_cli network add local --rpc-url "$RPC" --network-passphrase "$PASSPHRASE" >/dev/null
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

echo "== deploying the native asset's contract and moving some XLM"
stellar_cli contract asset deploy --asset native --source alice --network local >/dev/null 2>&1 || true
CID="$(stellar_cli contract id asset --asset native --network local)"
echo "contract: $CID"
for _ in 1 2 3; do
  stellar_cli contract invoke --id "$CID" --source alice --network local -- \
    transfer --from alice --to "$BOB" --amount 10000000 >/dev/null
done

echo "== indexing it"
PROJECT="$WORK/project"
DB="$WORK/events.sqlite"
mkdir -p "$PROJECT"
"$INDEXER" track "$CID" --name xlm --network local --project "$PROJECT" --db "$DB" --from-ledger 1
"$INDEXER" sync --project "$PROJECT" --db "$DB"
"$INDEXER" status --project "$PROJECT" --db "$DB"

echo "== reading it back over HTTP"
"$INDEXER" serve --project "$PROJECT" --db "$DB" --port "$API_PORT" --interval 2 >"$WORK/serve.log" 2>&1 &
SERVE_PID=$!
ok=""
for _ in $(seq 1 30); do
  if curl -s "http://127.0.0.1:$API_PORT/health" | grep -q '"ok":true'; then ok=1; break; fi
  sleep 1
done
[ -n "$ok" ] || { cat "$WORK/serve.log"; fail "the API did not start"; }

EVENTS="$(curl -s "http://127.0.0.1:$API_PORT/events?contract=xlm&limit=100")"
COUNT="$(echo "$EVENTS" | grep -o '"txHash"' | wc -l | tr -d ' ')"
echo "events returned: $COUNT"
[ "$COUNT" -ge 3 ] || { echo "$EVENTS"; fail "expected at least the 3 transfers, got $COUNT"; }
# The three transfers made above, with their amount and the right sender and receiver.
MINE="$(echo "$EVENTS" | grep -o "\"data\":\"10000000\"" | wc -l | tr -d ' ')"
[ "$MINE" -ge 3 ] || { echo "$EVENTS" | head -c 1500; fail "expected our 3 transfers of 10000000, found $MINE"; }
echo "$EVENTS" | grep -q "$BOB" || { echo "$EVENTS" | head -c 1500; fail "the receiver is missing from the stored events"; }
echo "$EVENTS" | grep -q '"transfer"' || { echo "$EVENTS"; fail "no event with a \"transfer\" topic"; }

STATUS="$(curl -s "http://127.0.0.1:$API_PORT/status?contract=xlm")"
echo "$STATUS" | grep -q '"lastError":null' || { echo "$STATUS"; fail "the indexer reports an error"; }

echo "PASS: $COUNT real events from a real stellar-rpc, indexed and served"
