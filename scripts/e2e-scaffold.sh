#!/usr/bin/env bash
# End-to-end check inside Scaffold: `stellar-scaffold build` builds and deploys a one-event contract on a local
# network and calls this indexer's deploy hook, as it does in a developer's project. Then the contract is called
# and the values are read back. It fails if a Scaffold release changes the extension protocol or the config.
#
# Needs: curl, a built indexer, `stellar-scaffold` on PATH, Rust with the wasm32v1-none target, and what
# local-network.sh says, which also lists the settings.
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
source "$HERE/local-network.sh"
SERVE_PID=""

cleanup() {
  [ -n "$SERVE_PID" ] && kill "$SERVE_PID" 2>/dev/null || true
  remove_network
}
trap cleanup EXIT

find_indexer
command -v stellar-scaffold >/dev/null || fail "stellar-scaffold is not on PATH"
start_network
# Scaffold and the stellar CLI read the same keys.
export STELLAR_CONFIG_HOME="$WORK/cfg"
make_accounts_and_contract

APP="$WORK/app"
cp -r "$HERE/scaffold-app" "$APP"
# Scaffold's frontend template has an app-lib; with one, the indexer writes its TypeScript there.
mkdir "$APP/app-lib"
sed -i "s/XLM_CONTRACT_ID/$CID/; s/localhost:8000/localhost:$PORT/" "$APP/scaffold.yml"

echo "== stellar-scaffold build"
# Scaffold finds an extension by the name of its program on PATH.
PATH="$(dirname "$INDEXER"):$PATH"
(cd "$APP" && stellar-scaffold build --network local) 2>&1 | tee "$WORK/build.log" ||
  fail "stellar-scaffold build failed"
grep -q "indexer: tracking evtest" "$WORK/build.log" || fail "the deploy hook did not register the contract"

echo "== the TypeScript the hook wrote"
TS="$APP/app-lib/indexer/evtest.ts"
[ -f "$TS" ] || fail "the hook wrote no app-lib/indexer/evtest.ts"
for want in "export interface PingedEvent" "from: string" "n: number"; do
  grep -q "$want" "$TS" || { cat "$TS"; fail "evtest.ts has no \"$want\""; }
done

echo "== registering the contract pinned in scaffold.yml"
"$INDEXER" track --from-scaffold --network local --project "$APP"

"$INDEXER" serve --project "$APP" --port "$API_PORT" --interval 2 >"$WORK/serve.log" 2>&1 &
SERVE_PID=$!
api() { curl -s "http://127.0.0.1:$API_PORT/$1"; }
ok=""
for _ in $(seq 1 30); do
  if api health | grep -q '"ok":true'; then ok=1; break; fi
  sleep 1
done
[ -n "$ok" ] || { cat "$WORK/serve.log"; fail "the API did not start"; }

EVTEST="$(api "status?contract=evtest" | grep -o '"contractId":"C[A-Z0-9]*"' | cut -d'"' -f4)"
[ -n "$EVTEST" ] || { api status; fail "no deployed evtest contract in /status"; }

echo "== calling $EVTEST and the pinned contract"
for n in 7 41; do
  stellar_cli contract invoke --id "$EVTEST" --source alice --network local -- \
    ping --from alice --n "$n" >/dev/null
done
transfer 10000000

# The event the contract declares, decoded into its fields, with the caller and both numbers.
ok=""
for _ in $(seq 1 60); do
  PINGS="$(api "events?contract=evtest&name=Pinged")"
  XLM="$(api "events?contract=xlm&limit=1000")"
  if echo "$PINGS" | grep -qF "\"fields\":{\"from\":\"$ALICE\",\"n\":7}" &&
    echo "$PINGS" | grep -qF "\"fields\":{\"from\":\"$ALICE\",\"n\":41}" &&
    echo "$XLM" | grep -qF '"data":"10000000"'; then
    ok=1
    break
  fi
  sleep 2
done
[ -n "$ok" ] || {
  echo "evtest: $PINGS"
  echo "xlm: ${XLM:0:1500}"
  cat "$WORK/serve.log"
  fail "the events did not come back as called"
}

echo "PASS: $(stellar-scaffold --version | head -n 1) built, deployed and ran the hook; both contracts indexed"
