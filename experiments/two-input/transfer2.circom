pragma circom 2.1.6;

// Experimental two-input transfer (circuit id 6). Testnet only.
// Both notes belong to one asset and one root. Every amount fits Stellar i128;
// the sum of two inputs is < 2^128, so conservation cannot wrap the field.
// `memo` is the payment message's word (Keccak-256 of its bytes, top three bits
// cleared), which the vault computes from the message it posts: a copied proof
// only settles with the message it was made for. The first version of this
// statement (id 4, deployed on testnet on 16 December) had no memo input.
include "circomlib/circuits/poseidon.circom";
include "circomlib/circuits/comparators.circom";
include "merkle_poseidon.circom";

template Transfer2(levels) {
    signal input root;
    signal input nullifiers[2];
    signal input newCommitment0;
    signal input newCommitment1;
    signal input memo;

    signal input secretIn[2];
    signal input amountIn[2];
    signal input asset;
    signal input pathElements[2][levels];
    signal input pathIndices[2][levels];
    signal input secretPay;
    signal input amountPay;
    signal input secretChange;
    signal input amountChange;

    component commits[2];
    component nulls[2];
    component trees[2];
    component ranges[2];
    component zeroSecrets[2];
    component zeroAmounts[2];
    for (var i = 0; i < 2; i++) {
        commits[i] = Poseidon(3);
        commits[i].inputs[0] <== secretIn[i];
        commits[i].inputs[1] <== amountIn[i];
        commits[i].inputs[2] <== asset;
        nulls[i] = Poseidon(2);
        nulls[i].inputs[0] <== secretIn[i];
        nulls[i].inputs[1] <== commits[i].out;
        nullifiers[i] === nulls[i].out;
        trees[i] = MerkleTreeChecker(levels);
        trees[i].leaf <== commits[i].out;
        trees[i].root <== root;
        for (var j = 0; j < levels; j++) {
            trees[i].pathElements[j] <== pathElements[i][j];
            trees[i].pathIndices[j] <== pathIndices[i][j];
        }
        ranges[i] = Num2Bits(127);
        ranges[i].in <== amountIn[i];
        zeroSecrets[i] = IsZero();
        zeroSecrets[i].in <== secretIn[i];
        zeroSecrets[i].out === 0;
        zeroAmounts[i] = IsZero();
        zeroAmounts[i].in <== amountIn[i];
        zeroAmounts[i].out === 0;
    }
    // The same note cannot count twice, even if the tree contained its leaf twice.
    component duplicate = IsEqual();
    duplicate.in[0] <== nullifiers[0];
    duplicate.in[1] <== nullifiers[1];
    duplicate.out === 0;

    component rangePay = Num2Bits(127);
    rangePay.in <== amountPay;
    component rangeChange = Num2Bits(127);
    rangeChange.in <== amountChange;
    amountIn[0] + amountIn[1] === amountPay + amountChange;
    component zeroPay = IsZero();
    zeroPay.in <== amountPay;
    zeroPay.out === 0;

    component payment = Poseidon(3);
    payment.inputs[0] <== secretPay;
    payment.inputs[1] <== amountPay;
    payment.inputs[2] <== asset;
    newCommitment0 === payment.out;
    component change = Poseidon(3);
    change.inputs[0] <== secretChange;
    change.inputs[1] <== amountChange;
    change.inputs[2] <== asset;
    newCommitment1 === change.out;
    component zeroPaySecret = IsZero();
    zeroPaySecret.in <== secretPay;
    zeroPaySecret.out === 0;
    component zeroChangeSecret = IsZero();
    zeroChangeSecret.in <== secretChange;
    zeroChangeSecret.out === 0;
    component sameOutput = IsEqual();
    sameOutput.in[0] <== newCommitment0;
    sameOutput.in[1] <== newCommitment1;
    sameOutput.out === 0;

    // Keep the message word in a constraint (the witness does not otherwise use it).
    signal memoSquare;
    memoSquare <== memo * memo;
}

component main {public [root, nullifiers, newCommitment0, newCommitment1, memo]} = Transfer2(20);
