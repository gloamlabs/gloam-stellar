#!/usr/bin/env bash
# Deploy the vault and its five verifiers from the recorded build (deploy/mainnet/build.json),
# with the owner, fee and deposit limits from a config file, then check the result read-only.
#
#   tools/deploy.sh testnet [config]     a throwaway CLI identity funded by Friendbot
#   tools/deploy.sh mainnet [config]     the deployer's own CLI identity; nothing here holds a key
#
# Mainnet needs, in the environment:
#   GLOAM_MAINNET_RPC       an RPC endpoint (https://developers.stellar.org/docs/data/rpc/rpc-providers)
#   GLOAM_DEPLOY_SOURCE     the paying account: a `stellar keys` identity, or a G address with
#                           GLOAM_DEPLOY_SIGN=--sign-with-ledger (or --sign-with-lab)
#   GLOAM_MAINNET_CONFIRM   "deploy <vault sha256, first 8> <verifier sha256, first 8> <config sha256, first 8>"
#                           The config holds what can never be changed (the owner) and the fee and
#                           limits, so the confirmation names it too; the script prints it all first.
#
# The payer only pays: the vault's owner and fee recipient come from the config, and the
# verifiers have no owner at all. On mainnet the owner must be an account no single key can
# act for or take over (two or more signers, each below the medium and the high threshold) or a
# contract account.
#
# Resumable: every finished step writes its result to the output folder (GLOAM_DEPLOY_OUT,
# default deploy/<network>/run-<time>); run again with the same folder to carry on.
set -euo pipefail
cd "$(dirname "$0")/.."

NET=${1:-}
case "$NET" in
  testnet|mainnet) ;;
  *) echo "usage: $0 testnet|mainnet [config.json]" >&2; exit 2 ;;
esac
CONFIG=${2:-deploy/$NET/config.json}
BUILD=deploy/mainnet/build.json
VAULT_WASM=target/wasm32v1-none/release/gloam_vault.wasm
VERIFIER_WASM=target/wasm32v1-none/release/gloam_pq_verifier.wasm
EXIT_WASM=target/wasm32v1-none/release/gloam_exit.wasm
FACTORY_WASM=target/wasm32v1-none/release/gloam_exit_factory.wasm
PUBLIC="Public Global Stellar Network ; September 2015"
OUT=${GLOAM_DEPLOY_OUT:-deploy/$NET/run-$(date -u +%Y-%m-%dT%H-%M-%SZ)}
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
mkdir -p "$OUT"
OUT=$(cd "$OUT" && pwd)

say() { echo "$*" >&2; }
die() { echo "Stopped: $*" >&2; exit 1; }
cfg() { python3 -c "import json,sys; d=json.load(open(sys.argv[1])); v=eval(sys.argv[2]); print('' if v is None else v)" "$CONFIG" "$1"; }

[ -f "$CONFIG" ] || die "no config at $CONFIG"
[ "$(cfg "d['network']")" = "$NET" ] || die "$CONFIG is not for $NET"

# ---------------------------------------------------------------- the build
read -r VAULT_SHA VERIFIER_SHA DIRTY < <(python3 -c "import json; d=json.load(open('$BUILD')); print(d['vault']['sha256'], d['verifier']['sha256'], d['dirty'])")
[ "$DIRTY" = False ] || die "build.json records uncommitted changes"
[ "$VAULT_SHA" = "$(cfg "d['build']['vault_sha256']")" ] || die "build.json's vault is not the one the config pins"
[ "$VERIFIER_SHA" = "$(cfg "d['build']['verifier_sha256']")" ] || die "build.json's verifier is not the one the config pins"
[ -f "$VAULT_WASM" ] && [ -f "$VERIFIER_WASM" ] || die "build first: make mainnet"
[ "$(shasum -a 256 "$VAULT_WASM" | cut -d' ' -f1)" = "$VAULT_SHA" ] || die "the vault file is not the recorded build (make mainnet, then compare)"
[ "$(shasum -a 256 "$VERIFIER_WASM" | cut -d' ' -f1)" = "$VERIFIER_SHA" ] || die "the verifier file is not the recorded build (make mainnet, then compare)"
python3 -c "import json; d=json.load(open('$BUILD')); assert 'transfer2' not in d['vault']['functions'], 'not the mainnet build'" \
  || die "the recorded vault has a direct two-input send: not the mainnet build"
# Cash outs to other chains, when the config has them: the exit and its factory, pinned the same way.
MESSENGER=$(cfg "d.get('exit',{}).get('messenger')")
EXIT_USDC=$(cfg "d.get('exit',{}).get('usdc')")
EXIT_SHA="" FACTORY_SHA=""
if [ -n "$MESSENGER" ]; then
  read -r EXIT_SHA FACTORY_SHA < <(python3 -c "import json; d=json.load(open('$BUILD')); print(d['exit']['sha256'], d['exit_factory']['sha256'])")
  [ "$EXIT_SHA" = "$(cfg "d['build'].get('exit_sha256')")" ] || die "build.json's exit is not the one the config pins"
  [ "$FACTORY_SHA" = "$(cfg "d['build'].get('exit_factory_sha256')")" ] || die "build.json's exit factory is not the one the config pins"
  [ "$(shasum -a 256 "$EXIT_WASM" | cut -d' ' -f1)" = "$EXIT_SHA" ] || die "the exit file is not the recorded build (make mainnet, then compare)"
  [ "$(shasum -a 256 "$FACTORY_WASM" | cut -d' ' -f1)" = "$FACTORY_SHA" ] || die "the exit factory file is not the recorded build (make mainnet, then compare)"
  [ "$(cfg "any(l['asset'] == d['exit']['usdc'] for l in d['limits'])")" = True ] || die "the exit's USDC is not an asset the vault lists"
fi
say "build: vault ${VAULT_SHA:0:12} verifier ${VERIFIER_SHA:0:12}${EXIT_SHA:+ exit ${EXIT_SHA:0:12} factory ${FACTORY_SHA:0:12}}"

# ---------------------------------------------------------------- network and payer
if [ "$NET" = mainnet ]; then
  [ -n "${GLOAM_MAINNET_RPC:-}" ] || die "set GLOAM_MAINNET_RPC"
  [ -n "${GLOAM_DEPLOY_SOURCE:-}" ] || die "set GLOAM_DEPLOY_SOURCE"
  [ -z "$(git status --porcelain -- "$CONFIG" "$BUILD")" ] || die "$CONFIG or $BUILD has uncommitted changes"
  CONFIG_SHA=$(shasum -a 256 "$CONFIG" | cut -c1-8)
  python3 - "$CONFIG" <<'EOF' >&2
import json, sys
d = json.load(open(sys.argv[1]))
print(f"\nWhat this deploys, from {sys.argv[1]}:")
print(f"  owner          {d['owner'] or '(empty)'}   fixed for the life of the vault")
print(f"  fee            {d['fee_bps']} basis points of a cash out, to {d['fee_recipient'] or '(empty)'}")
for l in d["limits"]:
    print(f"  {l['symbol']:<14} {l['asset']} ({l['name']})")
    print(f"                 per deposit {l['per_deposit']}, in all {l['total']}")
x = d.get("exit")
print(f"  other chains   " + (f"through Circle's {x['messenger']}" if x else "none"))
print()
EOF
  CONFIRM="deploy ${VAULT_SHA:0:8} ${VERIFIER_SHA:0:8} $CONFIG_SHA"
  [ "${GLOAM_MAINNET_CONFIRM:-}" = "$CONFIRM" ] \
    || die "set GLOAM_MAINNET_CONFIRM=\"$CONFIRM\" once the review and the settings above are signed off"
  NETARGS=(--rpc-url "$GLOAM_MAINNET_RPC" --network-passphrase "$PUBLIC")
  SRC=$GLOAM_DEPLOY_SOURCE
  # shellcheck disable=SC2206
  SIGN=(${GLOAM_DEPLOY_SIGN:-})
  HORIZON=${GLOAM_MAINNET_HORIZON:-https://horizon.stellar.org}
else
  NETARGS=(--network testnet)
  SRC=${GLOAM_DEPLOY_SOURCE:-gloam-deploy-kit-$(basename "$OUT")}
  SIGN=()
  HORIZON=https://horizon-testnet.stellar.org
  stellar keys address "$SRC" >/dev/null 2>&1 || stellar keys generate "$SRC" --network testnet --fund >/dev/null
fi
PASS=$([ "$NET" = mainnet ] && echo "$PUBLIC" || echo "Test SDF Network ; September 2015")

# ---------------------------------------------------------------- the config
OWNER=$(cfg "d['owner']")
FEE_BPS=$(cfg "d['fee_bps']")
FEE_TO=$(cfg "d['fee_recipient']")
[[ "$OWNER" =~ ^[GC][A-Z2-7]{55}$ ]] || die "config: owner is not a Stellar address"
[[ "$FEE_TO" =~ ^[GC][A-Z2-7]{55}$ ]] || die "config: fee_recipient is not a Stellar address"
[[ "$FEE_BPS" =~ ^[0-9]+$ ]] && [ "$FEE_BPS" -le 100 ] || die "config: fee_bps must be 0 to 100"
LIMITS=$(python3 - "$CONFIG" <<'EOF'
import json, sys
from decimal import Decimal, getcontext
getcontext().prec = 60
d = json.load(open(sys.argv[1]))
out = []
for l in d["limits"]:
    scale = Decimal(10) ** int(l["decimals"])
    # "none": the largest amount the contract's i128 holds. It has no other way to say "no limit" (0 is closed).
    units = lambda v: Decimal(2 ** 127 - 1) if v == "none" else Decimal(v) * scale
    per, total = units(l["per_deposit"]), units(l["total"])
    assert per == per.to_integral() and total == total.to_integral(), "a limit has more decimals than the token"
    assert 0 < per <= total, l["symbol"] + ": need 0 < per_deposit <= total"
    out.append({"asset": l["asset"], "per_deposit": str(int(per)), "total": str(int(total))})
assert out, "no assets listed"
print(json.dumps(out, separators=(",", ":")))
EOF
) || die "config: bad limits"

# Each listed asset is the Stellar asset contract of the code:issuer the config names (its id is
# derived from that, so no other contract can stand in), with the decimals the token reports.
python3 - "$CONFIG" <<'EOF2' >"$TMP/assets"
import json, sys
for l in json.load(open(sys.argv[1]))["limits"]:
    print(l["asset"], l["name"], l["decimals"])
EOF2
while read -r ASSET NAME DECIMALS; do
  WANT=$(stellar contract id asset --asset "$NAME" "${NETARGS[@]}" 2>/dev/null) || die "cannot derive the asset contract for $NAME"
  [ "$ASSET" = "$WANT" ] || die "asset $ASSET is not the asset contract of $NAME ($WANT)"
  GOT=$(stellar contract invoke --id "$ASSET" --source-account "$SRC" "${NETARGS[@]}" --send no -- name 2>/dev/null | tr -d '"')
  [ "$GOT" = "$NAME" ] || die "asset $ASSET is \"$GOT\", the config says \"$NAME\""
  GOT=$(stellar contract invoke --id "$ASSET" --source-account "$SRC" "${NETARGS[@]}" --send no -- decimals 2>/dev/null)
  [ "$GOT" = "$DECIMALS" ] || die "asset $NAME has $GOT decimals, the config says $DECIMALS"
done <"$TMP/assets"

# Nobody holding one key can act as the owner or become it: two or more signers, each below the
# medium threshold (what Soroban checks for an account's authorization) and below the high one
# (what changing the signers takes), and together able to reach
# the medium and high thresholds, so the owner can still sign. A contract owner is a smart
# account and is checked by whoever reviews its code.
owner_check() {
  [[ "$OWNER" == C* ]] && { say "owner is a contract account: review its signing rules separately"; return 0; }
  curl -sf "$HORIZON/accounts/$OWNER" -o "$TMP/owner.json" || { say "owner account $OWNER not found on $NET"; return 1; }
  python3 - "$TMP/owner.json" <<'EOF'
import json, sys
a = json.load(open(sys.argv[1]))
t = a["thresholds"]
med, high = t["med_threshold"], t["high_threshold"]
signers = [s for s in a["signers"] if s["weight"] > 0]
top = max(s["weight"] for s in signers)
total = sum(s["weight"] for s in signers)
print(f"owner: {len(signers)} signers, weights {total} in all (largest {top}), thresholds medium {med} high {high}", file=sys.stderr)
if total < max(med, high):
    print("owner: its signers together cannot reach its thresholds, so it could never sign", file=sys.stderr)
    sys.exit(1)
if med <= top or high <= top:
    print("owner: one of its keys alone reaches a threshold (medium: act as the owner, high: change its signers)", file=sys.stderr)
sys.exit(0 if len(signers) >= 2 and top < min(med, high) else 1)
EOF
}
if ! owner_check; then
  if [ "$NET" = testnet ] && [ "${GLOAM_ALLOW_SINGLE_KEY_OWNER:-}" = 1 ]; then
    say "owner is a single key: allowed on testnet only"
  else
    die "the owner $OWNER must need two or more of its keys, and be able to sign (set up its signers first)"
  fi
fi

# The fee recipient can hold every listed asset, or collect_fees fails until it can.
while read -r ASSET NAME DECIMALS; do
  OK=$(stellar contract invoke --id "$ASSET" --source-account "$SRC" "${NETARGS[@]}" --send no -- authorized --id "$FEE_TO" 2>/dev/null) || OK=""
  [ "$OK" = true ] && continue
  [ "$NET" = mainnet ] && die "the fee recipient $FEE_TO cannot hold $NAME yet (open the account and add its trustline)"
  say "note: the fee recipient cannot hold $NAME yet, so fees cannot be collected until it can"
done <"$TMP/assets"

# Circle's contract takes this USDC (0 is a token it does not know). The factory keeps both for good.
if [ -n "$MESSENGER" ]; then
  MOST=$(stellar contract invoke --id "$MESSENGER" --source-account "$SRC" "${NETARGS[@]}" --send no -- get_max_burn_amount_per_message --local_token "$EXIT_USDC" 2>/dev/null | tr -d '"') || MOST=""
  [[ "$MOST" =~ ^[1-9][0-9]*$ ]] || die "the exit's messenger $MESSENGER does not burn $EXIT_USDC"
fi

# ---------------------------------------------------------------- sending, recorded
send() {
  local step=$1; shift
  local log="$TMP/$step.log" hash="" try
  for try in 1 2 3; do
    if "$@" >"$OUT/$step.out" 2>"$log"; then break; fi
    hash=$(grep -o 'Signing transaction: [0-9a-f]*' "$log" | tail -1 | cut -d' ' -f3 || true)
    if [ -n "$hash" ]; then
      # It was signed and maybe submitted: wait until it has landed or can no longer land
      # (past its time bound) before sending again, so a slow deploy is never made twice.
      local wait landed=""
      for wait in $(seq 1 18); do
        if stellar tx fetch result --hash "$hash" "${NETARGS[@]}" >"$TMP/result" 2>/dev/null; then landed=1; break; fi
        sleep 5
      done
      if [ -n "$landed" ] && grep -q 'tx_success' "$TMP/result"; then break; fi
    fi
    say "  $step: try $try failed: $(tail -1 "$log")"
    cp "$log" "$OUT/$step.err"
    [ "$try" = 3 ] && die "$step did not go through (see $OUT/$step.err)"
    sleep 5
  done
  hash=$(grep -o 'Signing transaction: [0-9a-f]*' "$log" | tail -1 | cut -d' ' -f3 || true)
  say "  $step: $(tail -1 "$OUT/$step.out") ${hash:+tx $hash}"
  [ -n "$hash" ] && echo "$hash" >"$OUT/$step.hash"
  [ -z "$hash" ] || stellar tx fetch fee --hash "$hash" "${NETARGS[@]}" --output json >"$OUT/$step.fee.json" 2>/dev/null || true
}
run() { stellar contract "$1" --source-account "$SRC" ${SIGN[@]+"${SIGN[@]}"} "${NETARGS[@]}" "${@:2}"; }
# A read right after a write can miss it (the RPC is a ledger behind), so an empty answer is retried.
read_call() {
  local out="" try
  for try in 1 2 3 4 5; do
    out=$(stellar contract invoke --id "$1" --source-account "$SRC" "${NETARGS[@]}" --send no -- "${@:2}" 2>/dev/null | tr -d '"') || true
    [ -n "$out" ] && break
    sleep 3
  done
  echo "$out"
}

# ---------------------------------------------------------------- verifiers
[ -f "$OUT/verifier-code" ] || { send upload-verifier run upload --wasm "$VERIFIER_WASM"; echo "$VERIFIER_SHA" >"$OUT/verifier-code"; }
verifier() {
  local circuit=$1 name=$2 id
  if [ ! -s "$OUT/$name.id" ]; then
    send "deploy-$name" run deploy --wasm-hash "$VERIFIER_SHA" -- --circuit "$circuit"
    id=$(tail -1 "$OUT/deploy-$name.out")
    [[ "$id" =~ ^C[A-Z2-7]{55}$ ]] || die "deploy-$name gave no contract id"
    echo "$id" >"$OUT/$name.id"
  fi
  id=$(cat "$OUT/$name.id")
  if [ "$(read_call "$id" ready)" != true ]; then
    split -b 60000 -a 1 "fixtures/$name.pqc" "$TMP/$name.part."
    local i=0 f
    for f in "$TMP/$name.part."*; do
      [ -f "$OUT/load-$name-$i.done" ] || { send "load-$name-$i" stellar contract invoke --id "$id" --source-account "$SRC" ${SIGN[@]+"${SIGN[@]}"} "${NETARGS[@]}" -- load --index "$i" --part-file-path "$f"; touch "$OUT/load-$name-$i.done"; }
      i=$((i + 1))
    done
  fi
  stellar contract fetch --id "$id" "${NETARGS[@]}" -o "$TMP/$name.wasm" 2>/dev/null || die "cannot fetch the code of $name ($id)"
  [ "$(shasum -a 256 "$TMP/$name.wasm" | cut -d' ' -f1)" = "$VERIFIER_SHA" ] || die "$name ($id) does not run the recorded verifier build"
  [ "$(read_call "$id" circuit)" = "$circuit" ] || die "$name is not circuit $circuit"
  [ "$(read_call "$id" ready)" = true ] || die "$name is not fully loaded"
  say "verifier $name (circuit $circuit): $id, loaded"
}
verifier 1 shield
verifier 5 transfer_memo
verifier 3 unshield
verifier 6 transfer2
verifier 7 payroll

# ---------------------------------------------------------------- vault
if [ ! -s "$OUT/vault.id" ]; then
  [ -f "$OUT/vault-code" ] || { send upload-vault run upload --wasm "$VAULT_WASM"; echo "$VAULT_SHA" >"$OUT/vault-code"; }
  VERIFIERS=$(printf '{"shield":"%s","transfer":"%s","unshield":"%s"}' "$(cat "$OUT/shield.id")" "$(cat "$OUT/transfer_memo.id")" "$(cat "$OUT/unshield.id")")
  send deploy-vault run deploy --wasm-hash "$VAULT_SHA" -- \
    --owner "$OWNER" --verifiers "$VERIFIERS" --fee_bps "$FEE_BPS" --fee_recipient "$FEE_TO" \
    --limits "$LIMITS" --combine_verifier "$(cat "$OUT/transfer2.id")" \
    --payroll_verifier "$(cat "$OUT/payroll.id")"
  id=$(tail -1 "$OUT/deploy-vault.out")
  [[ "$id" =~ ^C[A-Z2-7]{55}$ ]] || die "deploy-vault gave no contract id"
  echo "$id" >"$OUT/vault.id"
fi

# ---------------------------------------------------------------- cash outs to other chains
if [ -n "$MESSENGER" ]; then
  if [ ! -s "$OUT/exit-factory.id" ]; then
    [ -f "$OUT/exit-code" ] || { send upload-exit run upload --wasm "$EXIT_WASM"; echo "$EXIT_SHA" >"$OUT/exit-code"; }
    [ -f "$OUT/exit-factory-code" ] || { send upload-exit-factory run upload --wasm "$FACTORY_WASM"; echo "$FACTORY_SHA" >"$OUT/exit-factory-code"; }
    send deploy-exit-factory run deploy --wasm-hash "$FACTORY_SHA" -- \
      --messenger "$MESSENGER" --usdc "$EXIT_USDC" --exit_code "$EXIT_SHA"
    id=$(tail -1 "$OUT/deploy-exit-factory.out")
    [[ "$id" =~ ^C[A-Z2-7]{55}$ ]] || die "deploy-exit-factory gave no contract id"
    echo "$id" >"$OUT/exit-factory.id"
  fi
  say "exit factory: $(cat "$OUT/exit-factory.id")"
fi

python3 - "$OUT" "$NET" "$PASS" "$VAULT_SHA" "$VERIFIER_SHA" "$OWNER" "$FEE_BPS" "$FEE_TO" "$LIMITS" "$(git rev-parse HEAD)" "$MESSENGER" "$EXIT_USDC" "$EXIT_SHA" "$FACTORY_SHA" <<'EOF'
import json, sys, os
out, net, passphrase, vault_sha, verifier_sha, owner, bps, fee_to, limits, commit, messenger, exit_usdc, exit_sha, factory_sha = sys.argv[1:]
rd = lambda n: open(os.path.join(out, n)).read().strip()
tx = lambda n: rd(n + ".hash") if os.path.exists(os.path.join(out, n + ".hash")) else None
d = {
    "network": net, "passphrase": passphrase, "contract": rd("vault.id"),
    "verifiers": {"shield": rd("shield.id"), "transfer": rd("transfer_memo.id"), "unshield": rd("unshield.id")},
    "combine": rd("transfer2.id"), "payroll": rd("payroll.id"),
    "code_hash": vault_sha, "verifier_code_hash": verifier_sha,
    "owner": owner, "fee": {"bps": int(bps), "recipient": fee_to}, "limits": json.loads(limits),
    "tx": tx("deploy-vault"), "deployed_from": commit,
}
if messenger:
    d["exit"] = {"factory": rd("exit-factory.id"), "factory_code_hash": factory_sha, "exit_code_hash": exit_sha,
                 "messenger": messenger, "usdc": exit_usdc}
json.dump(d, open(os.path.join(out, "deployment.json"), "w"), indent=2)
print(json.dumps(d, indent=2))
EOF
# Mainnet gives a new entry 120 days; testnet gives the factory 7, so extend what is low first.
[ "$NET" = mainnet ] || ( cd tools/client && node src/keeper.ts "$OUT/deployment.json" --renew >/dev/null )
say "Checking the deployment read-only"
( cd tools/client && node src/check-deployment.ts "$OUT/deployment.json" ${GLOAM_MAINNET_RPC:+--rpc "$GLOAM_MAINNET_RPC"} )
say "Deployed: $OUT/deployment.json"
