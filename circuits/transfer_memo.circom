pragma circom 2.1.6;

/**
 * Gloam private transfer for the Stellar vault, with the payment message bound into the proof.
 *
 * The statement of the monorepo's transfer circuit (contracts/circuits/transfer/transfer.circom),
 * unchanged, plus one public input: `memo`, the field word of the payment message. build.py
 * checks that every line of the monorepo's template appears here in the same order.
 *
 * Public inputs: [root, nullifier, newCommitment0, newCommitment1, memo]
 *
 * memo = Keccak-256 of the exact message bytes the vault posts, with the top three bits of the
 * first byte cleared (a 253-bit big-endian word, below the field order). The vault computes it
 * from the message it receives, so a copied proof only lands with the message it was made for.
 * The witness does not use the message: the square below keeps `memo` in a constraint, the
 * same way Tornado binds its relayer fields.
 */

include "circomlib/circuits/poseidon.circom";
include "circomlib/circuits/comparators.circom"; // IsZero + (via bitify) Num2Bits
include "merkle_poseidon.circom";

// Kensho C2: bound every amount to < 2^128 so amountIn/amountPay/amountChange
// cannot wrap the BN254 field. 128 bits is far above any real amount and far
// below r (~2^253), so a two-output conservation sum can never overflow.
function MAX_AMOUNT_BITS() { return 128; }

template TransferMemo(levels) {
    // ── public ──
    signal input root;
    signal input nullifier;
    signal input newCommitment0;
    signal input newCommitment1;
    signal input memo;

    // ── private ──
    signal input secretIn;
    signal input amountIn;
    signal input asset;
    signal input pathElements[levels];
    signal input pathIndices[levels];
    signal input secretPay;
    signal input amountPay;
    signal input secretChange;
    signal input amountChange;

    // 1) Open spent note
    component commitIn = Poseidon(3);
    commitIn.inputs[0] <== secretIn;
    commitIn.inputs[1] <== amountIn;
    commitIn.inputs[2] <== asset;

    // 2) Nullifier
    component nullH = Poseidon(2);
    nullH.inputs[0] <== secretIn;
    nullH.inputs[1] <== commitIn.out;
    nullifier === nullH.out;

    // 3) Merkle membership of spent note
    component tree = MerkleTreeChecker(levels);
    tree.leaf <== commitIn.out;
    tree.root <== root;
    for (var i = 0; i < levels; i++) {
        tree.pathElements[i] <== pathElements[i];
        tree.pathIndices[i] <== pathIndices[i];
    }

    // 4) Value conservation — with range checks so the sum cannot wrap the field.
    component rcIn = Num2Bits(MAX_AMOUNT_BITS());
    rcIn.in <== amountIn;
    component rcPay = Num2Bits(MAX_AMOUNT_BITS());
    rcPay.in <== amountPay;
    component rcChange = Num2Bits(MAX_AMOUNT_BITS());
    rcChange.in <== amountChange;
    amountIn === amountPay + amountChange;

    // 5) New payment note
    component commitPay = Poseidon(3);
    commitPay.inputs[0] <== secretPay;
    commitPay.inputs[1] <== amountPay;
    commitPay.inputs[2] <== asset;
    newCommitment0 === commitPay.out;

    // 6) New change note
    component commitChg = Poseidon(3);
    commitChg.inputs[0] <== secretChange;
    commitChg.inputs[1] <== amountChange;
    commitChg.inputs[2] <== asset;
    newCommitment1 === commitChg.out;

    // 7) Secrets non-zero
    component z0 = IsZero();
    z0.in <== secretIn;
    z0.out === 0;
    component z1 = IsZero();
    z1.in <== secretPay;
    z1.out === 0;
    component z2 = IsZero();
    z2.in <== secretChange;
    z2.out === 0;

    // 8) The payment message
    signal memoSquare;
    memoSquare <== memo * memo;
}

component main {public [root, nullifier, newCommitment0, newCommitment1, memo]} = TransferMemo(20);
