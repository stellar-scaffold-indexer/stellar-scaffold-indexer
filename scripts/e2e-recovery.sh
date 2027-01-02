#!/usr/bin/env bash
# Recovery check against a real stellar-rpc: kill the indexer while transfers are made, then cut it off from the node
# while more are made, and check that every transfer is stored once and only once. Each is paid with its own amount,
# so one that is lost or doubled is named.
#
# Not covered here: history the node has already dropped. A local node keeps all of it, so that is covered by the
# unit tests, which answer as a node does whose window has moved on.
#
# Needs: curl, python3, a built indexer, and what local-network.sh says, which also lists the settings.
#   RELAY_PORT  port the indexer reaches the node through, so that it can be cut (default: 8798)
set -euo pipefail

SCRIPTS="$(cd "$(dirname "$0")" && pwd)"
source "$SCRIPTS/local-network.sh"
RELAY_PORT="${RELAY_PORT:-8798}"
API="http://127.0.0.1:$API_PORT"
PROJECT="$WORK/project"
DB="$WORK/events.sqlite"
SERVE_PID=""
RELAY_PID=""
MADE=()

cleanup() {
  local status=$?
  [ "$status" -eq 0 ] || { echo "--- the indexer's log:"; tail -40 "$WORK/serve.log" 2>/dev/null; } >&2
  [ -n "$SERVE_PID" ] && kill "$SERVE_PID" 2>/dev/null || true
  [ -n "$RELAY_PID" ] && kill "$RELAY_PID" 2>/dev/null || true
  remove_network
}
trap cleanup EXIT

connect() {
  python3 "$SCRIPTS/relay.py" "$RELAY_PORT" "$PORT" &
  RELAY_PID=$!
  for _ in $(seq 1 30); do
    (exec 3<>"/dev/tcp/127.0.0.1/$RELAY_PORT") 2>/dev/null && return
    sleep 1
  done
  fail "the relay did not start"
}

cut_connection() {
  kill "$RELAY_PID"
  wait "$RELAY_PID" 2>/dev/null || true
  RELAY_PID=""
}

start_serving() {
  "$INDEXER" serve --project "$PROJECT" --db "$DB" --port "$API_PORT" --interval 2 >>"$WORK/serve.log" 2>&1 &
  SERVE_PID=$!
  for _ in $(seq 1 30); do
    curl -s "$API/health" | grep -q '"ok":true' && return
    sleep 1
  done
  fail "the API did not start"
}

kill_indexer() {
  kill -9 "$SERVE_PID"
  wait "$SERVE_PID" 2>/dev/null || true
  SERVE_PID=""
}

# pay <how many>: that many transfers, each of an amount not used before.
pay() {
  local amount
  for _ in $(seq 1 "$1"); do
    amount=$((11000001 + ${#MADE[@]}))
    transfer "$amount"
    MADE+=("$amount")
  done
}

all_stored_once() { python3 "$SCRIPTS/expect_events.py" "$API" xlm "${MADE[@]}"; }

# wait_for_status <pattern> <what it means>
wait_for_status() {
  for _ in $(seq 1 90); do
    curl -s "$API/status?contract=xlm" | grep -q "$1" && return
    sleep 2
  done
  curl -s "$API/status?contract=xlm" >&2
  fail "$2"
}

find_indexer
start_network
make_accounts_and_contract
mkdir -p "$PROJECT"
connect

echo "== indexing three transfers"
pay 3
# Without --from-ledger the first scan starts at the oldest ledger the node holds. Asking for an earlier one records a
# gap, rightly, and this run ends by requiring that there is none.
"$INDEXER" track "$CID" --name xlm --network local --rpc-url "http://localhost:$RELAY_PORT/rpc" \
  --project "$PROJECT" --db "$DB"
start_serving
all_stored_once

echo "== killing the indexer, paying three more, and starting it again"
kill_indexer
pay 3
start_serving
all_stored_once

echo "== cutting the connection to the node, and paying three more while it is cut"
cut_connection
pay 3
wait_for_status '"lastError":"' "the indexer does not say that it cannot reach the node"
[ "$(curl -s "$API/events?contract=xlm&limit=1000" | grep -o '"transfer"' | wc -l | tr -d ' ')" -ge 6 ] ||
  fail "what was stored is not served while the node cannot be reached"
echo "   it says so, and still serves what it has"
connect
all_stored_once
wait_for_status '"lastError":null' "the error stays after the connection is back"

echo "== no gap may be left behind"
curl -s "$API/status?contract=xlm" | grep -q '"gaps":\[\]' || fail "a gap is recorded: $(curl -s "$API/status?contract=xlm")"

echo "PASS: ${#MADE[@]} transfers stored once each, through a killed indexer and a cut connection"
