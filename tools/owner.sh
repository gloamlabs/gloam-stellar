#!/usr/bin/env bash
# The account that will own the mainnet vault: any two of its three keys act, none alone. The owner is
# fixed for the life of the vault, so every key signs a harmless transaction before the vault is
# given it (tools/deploy.sh checks that on mainnet).
#
#   tools/owner.sh testnet|mainnet create <payer> <first key> <second key's G address> [<spare key's G address>]
#   tools/owner.sh testnet|mainnet prove  <first key> [<another of its keys>]
#   tools/owner.sh testnet|mainnet check  <owner's G address>
#   tools/owner.sh testnet|mainnet close  <first key> <vault> <asset> [<another of its keys>]
#
# `close` stops deposits of an asset at once, for an emergency. Payments and cash outs go on. Opening
# them again is a limit change, three days in public first.
#
# <payer> and <first key> are `stellar keys` identities; nothing here holds or prints a secret.
# Keep the second and the spare somewhere else: another device, a hardware wallet. A key made with
# --secure-store has no phrase and cannot be backed up, and with two keys losing either one locks the
# owner for good, so mainnet asks for the spare. The owner's address is the first key's. `prove` signs
# with the first key, then hands the transaction over for Stellar Lab (or signs with <another of its
# keys>, an identity, to rehearse on testnet): once with the second key, once with the spare.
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
  *) sed -n '2,23p' "$0" >&2; exit 2 ;;
esac
# Up to 0.01 XLM a transaction, so a busy network does not leave one behind.
export STELLAR_INCLUSION_FEE=${STELLAR_INCLUSION_FEE:-100000}
address() { stellar keys address "$1" 2>/dev/null || die "no identity called $1 (stellar keys generate $1 --secure-store)"; }
status() { curl -s -o /dev/null -w '%{http_code}' "$HORIZON/accounts/$1"; }

# sign <transaction> <first key> [<another key>]: both sign and it is sent, or the first signs and it is printed.
sign() {
  local tx
  tx=$(stellar tx sign "$1" --sign-with-key "$2" "${NETARGS[@]}")
  if [ -n "${3:-}" ]; then
    tx=$(stellar tx sign "$tx" --sign-with-key "$3" "${NETARGS[@]}")
    stellar tx send "$tx" "${NETARGS[@]}" >/dev/null
    say "signed and sent"
  else
    say "The first key has signed. Open https://lab.stellar.org/transaction/sign on $NET, paste this, sign with the"
    say "wallet that has another of its keys, and submit."
    echo "$tx"
  fi
}

case "$DO" in
  create)
    [ $# = 5 ] || [ $# = 6 ] || die "usage: tools/owner.sh $NET create <payer> <first key> <second key's G address> [<spare key's G address>]"
    PAYER=$3 FIRST=$4 SECOND=$5 SPARE=${6:-}
    [ -n "$SPARE" ] || [ "$NET" = testnet ] || die "give a spare key too: with two keys, losing either one locks the owner for good"
    OWNER=$(address "$FIRST") PAYS=$(address "$PAYER")
    for KEY in "$SECOND" ${SPARE:+"$SPARE"}; do
      [[ "$KEY" =~ ^G[A-Z2-7]{55}$ ]] || die "$KEY is not a G address"
      [ "$KEY" != "$OWNER" ] || die "$KEY is the first key"
      [ "$KEY" != "$PAYS" ] || die "$KEY is the payer's: use a key kept somewhere else"
    done
    [ "$SECOND" != "$SPARE" ] || die "the spare is the second key"
    case "$(status "$OWNER")" in
      404) # 5 XLM: the reserve for the account and its two other keys is 2, the rest pays its fees
        stellar tx new create-account --source-account "$PAYER" "${NETARGS[@]}" --destination "$OWNER" --starting-balance 50000000 >/dev/null
        say "opened $OWNER" ;;
      200) say "$OWNER is open already" ;;
      *) die "Horizon did not answer" ;;
    esac
    if owner_rule "$OWNER" "$HORIZON" 2>/dev/null; then
      say "its keys are set already"
    else
      # One transaction: the other keys and the thresholds arrive together, or none of them does.
      RULE=(--signer "$SECOND" --signer-weight 1 --master-weight 1 --low-threshold 2 --med-threshold 2 --high-threshold 2)
      if [ -n "$SPARE" ]; then
        TX=$(stellar tx new set-options --source-account "$FIRST" "${NETARGS[@]}" --signer "$SPARE" --signer-weight 1 --build-only)
        TX=$(stellar tx operation add set-options "$TX" --source-account "$FIRST" "${NETARGS[@]}" "${RULE[@]}")
        TX=$(stellar tx sign "$TX" --sign-with-key "$FIRST" "${NETARGS[@]}")
        stellar tx send "$TX" "${NETARGS[@]}" >/dev/null
      else
        stellar tx new set-options --source-account "$FIRST" "${NETARGS[@]}" "${RULE[@]}" >/dev/null
      fi
    fi
    for _ in 1 2 3 4 5 6; do owner_rule "$OWNER" "$HORIZON" 2>/dev/null && break; sleep 3; done
    owner_rule "$OWNER" "$HORIZON" || die "the owner's keys are not set as they should be"
    owner_keys "$OWNER" "$HORIZON" "$OWNER" "$SECOND" ${SPARE:+"$SPARE"} || die "$OWNER has other keys than the ones given"
    say "next: tools/owner.sh $NET prove $FIRST"
    echo "$OWNER" ;;
  prove)
    [ $# = 3 ] || [ $# = 4 ] || die "usage: tools/owner.sh $NET prove <first key> [<another of its keys>]"
    OWNER=$(address "$3")
    owner_rule "$OWNER" "$HORIZON" || die "set its keys first: tools/owner.sh $NET create"
    # Naming the site on the account moves nothing, and takes the medium threshold: what the vault asks of its owner.
    TX=$(stellar tx new set-options --source-account "$OWNER" "${NETARGS[@]}" --home-domain gloam.trade --build-only)
    sign "$TX" "$3" "${4:-}"
    if [ $# = 3 ]; then
      say "Then: tools/owner.sh $NET check $OWNER. With a spare key, run this once more and sign with the spare."
      exit 0
    fi
    for _ in 1 2 3; do owner_proved "$OWNER" "$HORIZON" 2>/dev/null && break; sleep 3; done
    owner_proved "$OWNER" "$HORIZON" || say "prove once more, with that key" ;;
  check)
    [ $# = 3 ] || die "usage: tools/owner.sh $NET check <owner's G address>"
    owner_rule "$3" "$HORIZON" && owner_proved "$3" "$HORIZON" ;;
  close)
    [ $# = 5 ] || [ $# = 6 ] || die "usage: tools/owner.sh $NET close <first key> <vault> <asset> [<another of its keys>]"
    OWNER=$(address "$3") VAULT=$4 ASSET=$5
    ask() { stellar contract invoke --id "$VAULT" --source-account "$OWNER" "${NETARGS[@]}" --send no -- "$@" 2>/dev/null; }
    [ "$(ask owner | tr -d '"')" = "$OWNER" ] || die "$OWNER does not own $VAULT"
    TX=$(stellar contract invoke --id "$VAULT" --source-account "$OWNER" "${NETARGS[@]}" --build-only -- \
      lower_deposit_limit --asset "$ASSET" --per_deposit 0 --total 0)
    TX=$(stellar tx simulate "$TX" --source-account "$OWNER" "${NETARGS[@]}")
    sign "$TX" "$3" "${6:-}"
    [ $# = 5 ] || say "the vault now says: $(ask asset --asset "$ASSET")" ;;
  *) sed -n '2,23p' "$0" >&2; exit 2 ;;
esac
