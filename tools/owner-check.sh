# Sourced by tools/deploy.sh and tools/owner.sh. Read-only, from Horizon.

# owner_rule <G address> <horizon>: nobody holding one key can act as the owner or become it. Two or
# more signers, each below the medium threshold (what Soroban checks for an account's authorization)
# and below the high one (what changing the signers takes), and together able to reach both, so the
# owner can still sign.
owner_rule() {
  curl -sf "$2/accounts/$1" | python3 -c '
import json, sys
try:
    a = json.load(sys.stdin)
except ValueError:
    sys.exit("owner: the account was not found")
t = a["thresholds"]
med, high = t["med_threshold"], t["high_threshold"]
signers = [s for s in a["signers"] if s["weight"] > 0]
top = max((s["weight"] for s in signers), default=0)
total = sum(s["weight"] for s in signers)
print(f"owner: {len(signers)} signers, weights {total} in all (largest {top}), thresholds medium {med} high {high}", file=sys.stderr)
if total < max(med, high):
    sys.exit("owner: its signers together cannot reach its thresholds, so it could never sign")
if med <= top or high <= top:
    sys.exit("owner: one of its keys alone reaches a threshold (medium: act as the owner, high: change its signers)")
sys.exit(0 if len(signers) >= 2 else 1)'
}

# owner_keys <G address> <horizon> <key>...: the account's keys are exactly these.
owner_keys() {
  curl -sf "$2/accounts/$1" | python3 -c '
import json, sys
has = {s["key"] for s in json.load(sys.stdin)["signers"] if s["weight"] > 0}
sys.exit(0 if has == set(sys.argv[1:]) else 1)' "${@:3}"
}

# owner_proved <G address> <horizon>: every key it has now has signed a transaction of its own, in
# company that could act for it, so none of them is mistyped or lost.
owner_proved() {
  local account
  account=$(curl -sf "$2/accounts/$1") || { echo "owner: the account was not found" >&2; return 1; }
  curl -sf "$2/accounts/$1/transactions?order=desc&limit=200" | ACCOUNT="$account" python3 -c '
import base64, json, os, sys
a = json.loads(os.environ["ACCOUNT"])
# A signature names its key by the last 4 of its 32 bytes.
tail4 = lambda k: base64.b32decode(k)[29:33]
keys = {s["key"]: s["weight"] for s in a["signers"] if s["type"] == "ed25519_public_key" and s["weight"] > 0}
weight = {tail4(k): w for k, w in keys.items()}
need = max(a["thresholds"]["med_threshold"], 1)
signed = set()
for tx in json.load(sys.stdin)["_embedded"]["records"]:
    n = len(tx["signatures"])
    if not tx["successful"] or tx["source_account"] != a["id"] or n < 2:
        continue
    tail = base64.b64decode(tx["envelope_xdr"])[-72 * n:]  # each: 4 bytes of key, 4 of length, 64 of signature
    here = {tail[72 * i:72 * i + 4] for i in range(n)} & set(weight)
    if sum(weight[k] for k in here) >= need:
        signed |= here
        print("owner: " + str(len(here)) + " of its keys signed together in " + tx["hash"], file=sys.stderr)
missing = [k for k in keys if tail4(k) not in signed]
if missing or not signed:
    sys.exit("owner: has not signed with another of its keys yet: " + ", ".join(missing) + " (tools/owner.sh prove)")'
}
