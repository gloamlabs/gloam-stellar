#!/usr/bin/env bash
# Deploy the three verifiers on Stellar testnet, load their blobs and verify the real proofs
# there: shield in one transaction, transfer and unshield in two (stage, then verify_staged).
# Testnet only. Uses a throwaway CLI identity (friendbot-funded), never a real key.
#
#   make build && tools/testnet.sh            # everything
#   tools/testnet.sh verify                   # only the proofs, on contracts already deployed
#   tools/testnet.sh rehearse                 # one verifier per vault circuit (1, 5, 3, 6) from the
#                                             # current build, IDs to $OUT/verifiers.json
#                                             # (tools/rehearse-testnet.sh)
#
# Each transaction's hash, resources and fee go to testnet/<step>.json (from the network).
set -euo pipefail
cd "$(dirname "$0")/.."

NET=testnet
ID=${GLOAM_STELLAR_ID:-gloam-stellar-pq-probe}
WASM=target/wasm32v1-none/release/gloam_pq_verifier.wasm
OUT=${GLOAM_TESTNET_OUT:-testnet}
ALIAS=${GLOAM_TESTNET_ALIAS:-pq}
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
mkdir -p "$OUT"

if ! stellar keys address "$ID" >/dev/null 2>&1; then
  stellar keys generate "$ID" --network "$NET" --fund
fi
ME=$(stellar keys address "$ID")
echo "account $ME"

# run a sending command; retry on a dropped connection, record the transaction from the network
send() {
  local step=$1; shift
  local log="$TMP/$step.log" try hash=""
  for try in 1 2 3; do
    if "$@" >"$OUT/$step.out" 2>"$log"; then break; fi
    hash=$(grep -o 'Signing transaction: [0-9a-f]*' "$log" | tail -1 | cut -d' ' -f3 || true)
    if [ -n "$hash" ] && stellar tx fetch result --hash "$hash" --network "$NET" 2>/dev/null | grep -q 'tx_success'; then
      break
    fi
    echo "  $step: try $try failed: $(tail -1 "$log")" >&2
    [ "$try" = 3 ] && return 1
  done
  hash=$(grep -o 'Signing transaction: [0-9a-f]*' "$log" | tail -1 | cut -d' ' -f3 || true)
  echo "  $step: $(tail -1 "$OUT/$step.out") tx ${hash:-none}" >&2
  [ -n "$hash" ] || return 0
  echo "$hash" >"$OUT/$step.hash"
  for _ in 1 2 3 4 5; do
    if stellar tx fetch --hash "$hash" --network "$NET" --output json >"$OUT/$step.envelope.json" 2>/dev/null \
      && stellar tx fetch fee --hash "$hash" --network "$NET" --output json >"$OUT/$step.fee.json" 2>/dev/null; then
      return 0
    fi
  done
  echo "  $step: could not fetch $hash" >&2
}

deploy() {
  local id=$1 name=$2 code
  code=$(shasum -a 256 "$WASM" | cut -d' ' -f1)
  send upload stellar contract upload --wasm "$WASM" --source "$ID" --network "$NET"
  send "deploy-$name" stellar contract deploy --wasm-hash "$code" --source "$ID" --network "$NET" \
    --alias "$ALIAS-$name" -- --circuit "$id"
  split -b 60000 -a 1 "fixtures/$name.pqc" "$TMP/$name.part."
  local i=0 f
  for f in "$TMP/$name.part."*; do
    send "load-$name-$i" stellar contract invoke --id "$ALIAS-$name" --source "$ID" --network "$NET" \
      -- load --index "$i" --part-file-path "$f"
    i=$((i + 1))
  done
}

pubs() {
  python3 -c "import json,sys; b=open(sys.argv[1],'rb').read(); print(json.dumps([b[i:i+32].hex() for i in range(0,len(b),32)]))" "fixtures/$1.pub"
}

verify() {
  echo "shield: one transaction"
  send verify-shield stellar contract invoke --id pq-shield --source "$ID" --network "$NET" --send yes \
    -- verify --proof-file-path fixtures/shield.proof --public_inputs "$(pubs shield)"
  local name len cut hash
  for name in transfer unshield; do
    len=$(wc -c <"fixtures/$name.proof" | tr -d ' ')
    cut=$((len - 120000))
    hash=$(python3 tools/keccak.py "fixtures/$name.proof")
    echo "$name: stage $cut B, then verify_staged with the last 120,000 B"
    head -c "$cut" "fixtures/$name.proof" >"$TMP/$name.head"
    tail -c 120000 "fixtures/$name.proof" >"$TMP/$name.tail"
    send "stage-$name" stellar contract invoke --id "pq-$name" --source "$ID" --network "$NET" \
      -- stage --sender "$ME" --proof_hash "$hash" --index 0 --part-file-path "$TMP/$name.head"
    send "verify-staged-$name" stellar contract invoke --id "pq-$name" --source "$ID" --network "$NET" --send yes \
      -- verify_staged --sender "$ME" --proof_hash "$hash" --parts 1 --tail-file-path "$TMP/$name.tail" \
      --public_inputs "$(pubs "$name")"
  done
}

case "${1:-all}" in
  all)
    deploy 1 shield
    deploy 2 transfer
    deploy 3 unshield
    verify
    ;;
  verify) verify ;;
  rehearse)
    deploy 1 shield
    deploy 5 transfer_memo
    deploy 3 unshield
    deploy 6 transfer2
    deploy 7 payroll
    {
      printf '{\n  "network": "testnet",\n  "verifier_code_hash": "%s",\n' "$(shasum -a 256 "$WASM" | cut -d' ' -f1)"
      printf '  "shield": "%s",\n' "$(stellar contract alias show "$ALIAS-shield" --network "$NET")"
      printf '  "transfer": "%s",\n' "$(stellar contract alias show "$ALIAS-transfer_memo" --network "$NET")"
      printf '  "unshield": "%s",\n' "$(stellar contract alias show "$ALIAS-unshield" --network "$NET")"
      printf '  "combine": "%s",\n' "$(stellar contract alias show "$ALIAS-transfer2" --network "$NET")"
      printf '  "payroll": "%s"\n}\n' "$(stellar contract alias show "$ALIAS-payroll" --network "$NET")"
    } >"$OUT/verifiers.json"
    cat "$OUT/verifiers.json"
    exit 0
    ;;
  *) echo "usage: $0 [all|verify|rehearse]" >&2; exit 2 ;;
esac
python3 tools/testnet_report.py "$OUT"
