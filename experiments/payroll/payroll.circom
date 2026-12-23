pragma circom 2.1.6;

// Payroll (circuit id 7): one note pays up to N people and keeps the change, in one proof.
//
// Public inputs: [root, nullifier, payments[N], change, memo]
//
// payments[i] is a person's new note, or 0 for a slot that is not used (an unused slot moves
// nothing). The vault refuses a payroll whose used slots are not first, repeat a note or
// reuse one. `memo` is the word of the encrypted messages (Keccak-256 of the exact bytes,
// top three bits cleared), which the vault computes from the messages it posts, so a copied
// proof only settles with the messages it was made for.
//
// Everything about the spent note and the change is the one-input transfer
// (circuits/transfer_memo.circom). A payment is below 2^64 units: Stellar's own assets are
// 64-bit, and N such amounts and the change cannot wrap the field.
include "circomlib/circuits/poseidon.circom";
include "circomlib/circuits/comparators.circom";
include "merkle_poseidon.circom";

// Four amounts below 2^64. One component for four, so the verifier's circuit data holds the
// block once (the layout gives a repeated block 256 rows; packages/pq-prover layout.rs).
template Range64x4() {
    signal input in[4];
    signal bits[4][64];
    for (var i = 0; i < 4; i++) {
        var sum = 0;
        for (var b = 0; b < 64; b++) {
            bits[i][b] <-- (in[i] >> b) & 1;
            bits[i][b] * (bits[i][b] - 1) === 0;
            sum += bits[i][b] * (1 << b);
        }
        sum === in[i];
    }
}

template Payroll(levels, N) {
    // public
    signal input root;
    signal input nullifier;
    signal input payments[N];
    signal input change;
    signal input memo;

    // private
    signal input secretIn;
    signal input amountIn;
    signal input asset;
    signal input pathElements[levels];
    signal input pathIndices[levels];
    signal input used[N];
    signal input secretPay[N];
    signal input amountPay[N];
    signal input secretChange;
    signal input amountChange;

    // 1) the spent note: its commitment, its nullifier, its place in the tree
    component commitIn = Poseidon(3);
    commitIn.inputs[0] <== secretIn;
    commitIn.inputs[1] <== amountIn;
    commitIn.inputs[2] <== asset;
    component nullH = Poseidon(2);
    nullH.inputs[0] <== secretIn;
    nullH.inputs[1] <== commitIn.out;
    nullifier === nullH.out;
    component tree = MerkleTreeChecker(levels);
    tree.leaf <== commitIn.out;
    tree.root <== root;
    for (var i = 0; i < levels; i++) {
        tree.pathElements[i] <== pathElements[i];
        tree.pathIndices[i] <== pathIndices[i];
    }
    component zeroIn = IsZero();
    zeroIn.in <== secretIn;
    zeroIn.out === 0;
    component rangeIn = Num2Bits(128);
    rangeIn.in <== amountIn;

    // 2) each person's note
    component commitPay[N];
    component zeroPay[N];
    var groups = (N + 3) \ 4;
    component ranges[groups];
    for (var g = 0; g < groups; g++) {
        ranges[g] = Range64x4();
        for (var i = 0; i < 4; i++) {
            ranges[g].in[i] <== 4 * g + i < N ? amountPay[4 * g + i] : 0;
        }
    }
    var paid = 0;
    for (var i = 0; i < N; i++) {
        used[i] * (used[i] - 1) === 0;
        // an unused slot is worth nothing
        (1 - used[i]) * amountPay[i] === 0;
        // a used one has a secret that is not zero
        zeroPay[i] = IsZero();
        zeroPay[i].in <== secretPay[i];
        zeroPay[i].out * used[i] === 0;
        commitPay[i] = Poseidon(3);
        commitPay[i].inputs[0] <== secretPay[i];
        commitPay[i].inputs[1] <== amountPay[i];
        commitPay[i].inputs[2] <== asset;
        payments[i] === used[i] * commitPay[i].out;
        paid += amountPay[i];
    }

    // 3) the change, and nothing made or lost
    component commitChange = Poseidon(3);
    commitChange.inputs[0] <== secretChange;
    commitChange.inputs[1] <== amountChange;
    commitChange.inputs[2] <== asset;
    change === commitChange.out;
    component zeroChange = IsZero();
    zeroChange.in <== secretChange;
    zeroChange.out === 0;
    component rangeChange = Num2Bits(128);
    rangeChange.in <== amountChange;
    amountIn === paid + amountChange;

    // 4) keep the messages' word in a constraint (the witness does not otherwise use it)
    signal memoSquare;
    memoSquare <== memo * memo;
}
