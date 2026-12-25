#!/usr/bin/env bash
# The account that will own the mainnet vault: two keys, neither able to act alone. The owner is
# fixed for the life of the vault, so both keys sign one harmless transaction before the vault is
# given it (tools/deploy.sh checks that on mainnet).
#
#   tools/owner.sh testnet|mainnet create <payer> <first key> <second key's G address>
#   tools/owner.sh testnet|mainnet prove  <first key> [<second key>]
#   tools/owner.sh testnet|mainnet check  <owner's G address>
#
# <payer> and <first key> are `stellar keys` identities; nothing here holds or prints a secret.
# Keep the second key somewhere else: another device, or a hardware wallet. The owner's address is
# the first key's. `prove` signs with the first key, then opens Stellar Lab for the second (or uses
# <second key>, an identity, to rehearse on testnet).
#
# Mainnet needs GLOAM_MAINNET_RPC in the environment.
set -euo pipefail
cd "$(dirname "$0")/.."
. tools/owner-check.sh

die() { echo "Stopped: $*" >&2; exit 1; }
say() { echo "$*" >&2; }
NET=${1:-} DO=${2:-}
case "$NET" in
  testnet) NETARGS=(--network testnet) HORIZON=https://horizon-testnet.stellar.org ;;
  mainnet)
    [ -n "${GLOAM_MAINNET_RPC:-}" ] || die "set GLOAM_MAINNET_RPC"
    NETARGS=(--rpc-url "$GLOAM_MAINNET_RPC" --network-passphrase "Public Global Stellar Network ; September 2015")
    HORIZON=${GLOAM_MAINNET_HORIZON:-https://horizon.stellar.org} ;;
  *) sed -n '2,17p' "$0" >&2; exit 2 ;;
esac
address() { stellar keys address "$1" 2>/dev/null || die "no identity called $1 (stellar keys generate $1 --secure-store)"; }
status() { curl -s -o /dev/null -w '%{http_code}' "$HORIZON/accounts/$1"; }

case "$DO" in
  create)
    [ $# = 5 ] || die "usage: tools/owner.sh $NET create <payer> <first key> <second key's G address>"
    PAYER=$3 FIRST=$4 SECOND=$5
    OWNER=$(address "$FIRST")
    [[ "$SECOND" =~ ^G[A-Z2-7]{55}$ ]] || die "the second key is not a G address"
    [ "$SECOND" != "$OWNER" ] || die "the second key is the first one"
    [ "$SECOND" != "$(address "$PAYER")" ] || die "the second key is the payer's: use one kept somewhere else"
    case "$(status "$OWNER")" in
      404) # 5 XLM: the reserve for the account and its second key is 1.5, the rest pays its fees
        stellar tx new create-account --source-account "$PAYER" "${NETARGS[@]}" --destination "$OWNER" --starting-balance 50000000 >/dev/null
        say "opened $OWNER" ;;
      200) say "$OWNER is open already" ;;
      *) die "Horizon did not answer" ;;
    esac
    if owner_rule "$OWNER" "$HORIZON" 2>/dev/null; then
      say "its keys are set already"
    else
      # One transaction: the second key and the thresholds arrive together, or neither does.
      stellar tx new set-options --source-account "$FIRST" "${NETARGS[@]}" --signer "$SECOND" --signer-weight 1 \
        --master-weight 1 --low-threshold 2 --med-threshold 2 --high-threshold 2 >/dev/null
    fi
    for _ in 1 2 3 4 5 6; do owner_rule "$OWNER" "$HORIZON" 2>/dev/null && break; sleep 3; done
    owner_rule "$OWNER" "$HORIZON" || die "the owner's keys are not set as they should be"
    say "next: tools/owner.sh $NET prove $FIRST"
    echo "$OWNER" ;;
  prove)
    [ $# = 3 ] || [ $# = 4 ] || die "usage: tools/owner.sh $NET prove <first key> [<second key>]"
    OWNER=$(address "$3")
    owner_rule "$OWNER" "$HORIZON" || die "set its keys first: tools/owner.sh $NET create"
    # Naming the site on the account moves nothing, and takes the medium threshold: what the vault asks of its owner.
    TX=$(stellar tx new set-options --source-account "$OWNER" "${NETARGS[@]}" --home-domain gloam.trade --build-only)
    TX=$(stellar tx sign "$TX" --sign-with-key "$3" "${NETARGS[@]}")
    if [ $# = 4 ]; then
      TX=$(stellar tx sign "$TX" --sign-with-key "$4" "${NETARGS[@]}")
      stellar tx send "$TX" "${NETARGS[@]}" >/dev/null
    else
      say "The first key has signed. Open https://lab.stellar.org/transaction/sign on $NET, paste this, sign with the"
      say "wallet that has the second key, and submit. Then: tools/owner.sh $NET check $OWNER"
      echo "$TX"
      exit 0
    fi
    for _ in 1 2 3 4 5 6; do owner_proved "$OWNER" "$HORIZON" 2>/dev/null && break; sleep 3; done
    owner_proved "$OWNER" "$HORIZON" ;;
  check)
    [ $# = 3 ] || die "usage: tools/owner.sh $NET check <owner's G address>"
    owner_rule "$3" "$HORIZON" && owner_proved "$3" "$HORIZON" ;;
  *) sed -n '2,17p' "$0" >&2; exit 2 ;;
esac
