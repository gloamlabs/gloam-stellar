#!/usr/bin/env bash
# Mainnet rehearsal on testnet: the exact mainnet build, real proofs, every payment flow.
#
#   tools/rehearse-testnet.sh            (or: make rehearse-testnet)
#
# 1. Build the mainnet vault and verifier (tools/mainnet_build.py: no direct transfer2).
# 2. Deploy one verifier per circuit from that verifier build and load its blob
#    (tools/testnet.sh rehearse), with a new throwaway CLI identity funded by Friendbot.
# 3. One-input run (tools/client src/cli.ts): deploy the mainnet vault build, shield, private
#    send, secure, take back, cash out, collect fees.
# 4. Two-input run (src/experiment-two-input.ts, prepared path): deploy the vault build again,
#    two deposits, prepare2 and settle2, both outputs cashed out. Needs the two-input prover
#    build (experiments/two-input/run.py, or GLOAM_TWO_INPUT_BUILD).
# 5. Payroll run (src/experiment-payroll.ts): one note pays 25 people in one proof, each opens
#    their own line, one cashes out. Needs experiments/payroll/run.py's build.
#
# Each client run checks that it deployed the vault in build.json. Everything goes to
# testnet/rehearsal/<time>/ and the client runs' own folders. Testnet only; no key is printed
# or kept beyond the CLI's throwaway identity.
set -euo pipefail
cd "$(dirname "$0")/.."

STAMP=$(date -u +%Y-%m-%dT%H-%M-%SZ)
OUT=testnet/rehearsal/$STAMP
mkdir -p "$OUT"

python3 tools/mainnet_build.py
cp deploy/mainnet/build.json "$OUT/build.json"
read -r VAULT_SHA VERIFIER_SHA DIRTY < <(python3 -c "import json; d=json.load(open('$OUT/build.json')); print(d['vault']['sha256'], d['verifier']['sha256'], d['dirty'])")
[ "$DIRTY" = False ] || echo "Rehearsing uncommitted changes: commit, then rehearse again before a deploy." >&2

GLOAM_TESTNET_OUT=$OUT GLOAM_TESTNET_ALIAS=rehearsal-$STAMP GLOAM_STELLAR_ID=gloam-rehearsal-$STAMP \
  tools/testnet.sh rehearse
python3 - "$OUT/verifiers.json" "$VERIFIER_SHA" <<'EOF'
import json, sys
d = json.load(open(sys.argv[1]))
assert d["verifier_code_hash"] == sys.argv[2], "the deployed verifiers are not the mainnet build"
EOF

VERIFIERS=$PWD/$OUT/verifiers.json
cd tools/client
GLOAM_EXPECT_VAULT_SHA=$VAULT_SHA node src/cli.ts testnet "${GLOAM_REHEARSAL_ASSET:-usdc}" --verifiers "$VERIFIERS" \
  | tee "../../$OUT/one-input.log"
GLOAM_EXPECT_VAULT_SHA=$VAULT_SHA node src/experiment-two-input.ts testnet xlm --verifiers "$VERIFIERS" \
  | tee "../../$OUT/two-input.log"
GLOAM_EXPECT_VAULT_SHA=$VAULT_SHA node src/experiment-payroll.ts testnet "$VERIFIERS" \
  | tee "../../$OUT/payroll.log"
echo "Rehearsal complete: $OUT (vault $VAULT_SHA, verifier $VERIFIER_SHA)"
