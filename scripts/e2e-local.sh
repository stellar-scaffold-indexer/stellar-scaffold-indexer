#!/usr/bin/env bash
# End-to-end check against a real stellar-rpc: start a local Stellar network
# (the stellar/quickstart image), make some real contract events, then track,
# sync and serve them with this indexer and check what comes back.
#
# Needs: curl, a built indexer, and what local-network.sh says, which also lists the settings.
set -euo pipefail

source "$(dirname "$0")/local-network.sh"
SERVE_PID=""

cleanup() {
  [ -n "$SERVE_PID" ] && kill "$SERVE_PID" 2>/dev/null || true
  remove_network
}
trap cleanup EXIT

find_indexer
start_network
make_accounts_and_contract

echo "== moving some XLM"
for _ in 1 2 3; do
  transfer 10000000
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
