//! The note tree: an incremental Merkle tree of depth 20 with Poseidon(left, right), the same
//! tree the circuits prove membership in (`MerkleTreeChecker(20)`) and the EVM vaults keep
//! (`IncrementalMerkleTreePoseidon`). An empty leaf is 0 and an empty subtree of height i hashes
//! to `ZEROS[i]`.
//!
//! The EVM vault inserts the two new notes of a private send one after the other, hashing 20
//! times each. Here both go in together: where their paths meet the parent is hashed once, so
//! a pair whose first leaf has an even index costs 20 hashes instead of 40 (an odd one costs 20
//! plus the number of levels before the paths meet). The resulting root and stored subtrees are
//! the same as two single inserts; only the root between the two is never formed, so it is not
//! a known root. A payroll puts up to `MAX_LEAVES` notes in the same way.
//!
//! The tree's entry also holds the last `RECENT_ROOTS` roots, the roots a proof may be made
//! against. They live in this one entry rather than one entry per root so that every insert
//! writes the same ledger keys whatever the tree looks like when it lands. How much hashing it
//! does depends on the index it gets, so a transaction simulated before someone else's deposit or
//! payment applies after it only if it declares some instructions to spare.

use crate::poseidon::{u256, Poseidon};
use crate::poseidon_consts::ZEROS;
use soroban_sdk::{contracttype, Bytes, Env, Vec, U256};

pub const DEPTH: u32 = 20;
pub const CAPACITY: u32 = 1 << DEPTH;
/// How many roots stay valid: the current one and the 255 before it. Each deposit or private
/// send makes one root, so a proof stays usable until 255 others have landed after the root it
/// was made against: hours of ordinary use, about a minute if someone prepared 256 two-note sends
/// first and settled them all at once, for 60 XLM or more. A proof made too late is made again and
/// nothing is lost (tools/fees.py has the cost of the entry's size).
pub const RECENT_ROOTS: u32 = 256;
/// The most leaves one insert takes: a payroll's payments and its change.
pub const MAX_LEAVES: usize = 26;

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Tree {
    /// Index the next leaf goes to.
    pub next: u32,
    /// The current root.
    pub root: U256,
    /// filled[i]: the last left node written at height i (the subtree a later right node pairs with).
    pub filled: Vec<U256>,
    /// The last `RECENT_ROOTS` roots, 32 bytes each, oldest overwritten first. Slots not yet
    /// used are zero, which is never a root.
    pub recent: Bytes,
    /// The slot holding the current root.
    pub latest: u32,
}

impl Tree {
    pub fn empty(env: &Env) -> Tree {
        let mut filled = Vec::new(env);
        for i in 0..DEPTH as usize {
            filled.push_back(u256(env, &ZEROS[i]));
        }
        let mut recent = Bytes::from_array(env, &ZEROS[DEPTH as usize]);
        recent.extend_from_array(&[0u8; 32 * (RECENT_ROOTS as usize - 1)]);
        Tree { next: 0, root: u256(env, &ZEROS[DEPTH as usize]), filled, recent, latest: 0 }
    }

    /// Record the current root as the latest known root, overwriting the oldest.
    pub fn remember_root(&mut self) {
        self.latest = (self.latest + 1) % RECENT_ROOTS;
        let mut w = [0u8; 32];
        self.root.to_be_bytes().copy_into_slice(&mut w);
        self.recent.copy_from_slice(self.latest * 32, &w);
    }

    /// Whether `root` is one of the last `RECENT_ROOTS` roots.
    pub fn knows_root(&self, root: &[u8; 32]) -> bool {
        if root.iter().all(|b| *b == 0) {
            return false;
        }
        let mut ring = [0u8; 32 * RECENT_ROOTS as usize];
        self.recent.copy_into_slice(&mut ring);
        ring.chunks_exact(32).any(|r| r == root)
    }

    /// Insert up to `MAX_LEAVES` leaves at `next` onwards. Returns the first leaf's index, or
    /// None when they do not fit. The caller checks each leaf is a canonical, non-zero word.
    pub fn insert(&mut self, env: &Env, h: &Poseidon, leaves: &[U256]) -> Option<u32> {
        let n = leaves.len();
        if n == 0 || n > MAX_LEAVES || self.next.checked_add(n as u32)? > CAPACITY {
            return None;
        }
        let first = self.next;
        // the nodes written at the current height: `count` of them, side by side from index `at`
        let mut nodes: [Option<U256>; MAX_LEAVES] = core::array::from_fn(|i| leaves.get(i).cloned());
        let (mut at, mut count) = (first, n);
        for level in 0..DEPTH {
            let (mut i, mut k) = (0, 0);
            while i < count {
                let node = nodes[i].take().unwrap();
                let parent = if (at + i as u32) % 2 == 1 {
                    // only the first node can be a right one here: its left was stored before
                    h.hash(&self.filled.get_unchecked(level), &node)
                } else if i + 1 < count {
                    let right = nodes[i + 1].take().unwrap();
                    // the last left node at this height is what a later right node pairs with
                    if i + 2 == count {
                        self.filled.set(level, node.clone());
                    }
                    i += 1;
                    h.hash(&node, &right)
                } else {
                    self.filled.set(level, node.clone());
                    h.hash(&node, &u256(env, &ZEROS[level as usize]))
                };
                nodes[k] = Some(parent);
                k += 1;
                i += 1;
            }
            at /= 2;
            count = k;
        }
        self.root = nodes[0].take().unwrap();
        self.next = first + n as u32;
        Some(first)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::Env;

    /// The root of the tree holding `leaves`, computed from scratch level by level.
    fn reference_root(env: &Env, h: &Poseidon, leaves: &[U256]) -> U256 {
        let mut level: std::vec::Vec<U256> = leaves.to_vec();
        for i in 0..DEPTH as usize {
            let zero = u256(env, &ZEROS[i]);
            let mut up = std::vec::Vec::new();
            for pair in level.chunks(2) {
                let right = pair.get(1).cloned().unwrap_or(zero.clone());
                up.push(h.hash(&pair[0], &right));
            }
            if up.is_empty() {
                return u256(env, &ZEROS[DEPTH as usize]);
            }
            level = up;
        }
        level[0].clone()
    }

    extern crate std;

    #[test]
    fn single_and_pair_inserts_match_a_full_rebuild() {
        let env = Env::default();
        env.cost_estimate().budget().reset_unlimited();
        let h = Poseidon::new(&env);
        let mut t = Tree::empty(&env);
        assert_eq!(t.root, reference_root(&env, &h, &[]));
        let mut leaves = std::vec::Vec::new();
        let mut v = 1u32;
        // singles and pairs at even and odd indices, across several subtree boundaries
        for batch in [1usize, 2, 1, 2, 2, 1, 1, 2, 2, 2, 1, 2, 1, 3, 26, 1, 25, 7, 2, 26, 16, 5, 26] {
            let new: std::vec::Vec<U256> = (0..batch).map(|j| U256::from_u32(&env, 1000 + v + j as u32)).collect();
            v += batch as u32;
            let at = t.insert(&env, &h, &new).unwrap();
            assert_eq!(at as usize, leaves.len());
            leaves.extend(new);
            assert_eq!(t.next as usize, leaves.len());
            assert_eq!(t.root, reference_root(&env, &h, &leaves), "after {} leaves", leaves.len());
        }
        // pair inserts leave the same subtrees as two single inserts
        let mut one_by_one = Tree::empty(&env);
        for l in &leaves {
            one_by_one.insert(&env, &h, core::slice::from_ref(l)).unwrap();
        }
        assert_eq!(one_by_one, t);
    }

    fn word(_env: &Env, x: &U256) -> [u8; 32] {
        let mut w = [0u8; 32];
        x.to_be_bytes().copy_into_slice(&mut w);
        w
    }

    #[test]
    fn keeps_exactly_the_recent_roots() {
        let env = Env::default();
        env.cost_estimate().budget().reset_unlimited();
        let h = Poseidon::new(&env);
        let mut t = Tree::empty(&env);
        assert_eq!(t.recent.len(), 32 * RECENT_ROOTS);
        let empty = word(&env, &t.root);
        assert!(t.knows_root(&empty));
        assert!(!t.knows_root(&[0u8; 32]));
        let mut roots = std::vec![empty];
        for i in 0..RECENT_ROOTS + 3 {
            t.insert(&env, &h, &[U256::from_u32(&env, 5000 + i)]).unwrap();
            t.remember_root();
            roots.push(word(&env, &t.root));
            assert_eq!(t.recent.len(), 32 * RECENT_ROOTS);
            let n = roots.len();
            // the current root and the RECENT_ROOTS - 1 before it, and nothing older
            for (k, r) in roots.iter().enumerate() {
                assert_eq!(t.knows_root(r), k + (RECENT_ROOTS as usize) >= n, "root {k} of {n}");
            }
        }
        assert!(!t.knows_root(&[0u8; 32]));
        let mut other = roots[roots.len() - 1];
        other[31] ^= 1;
        assert!(!t.knows_root(&other));
    }

    #[test]
    fn refuses_empty_oversized_and_full() {
        let env = Env::default();
        env.cost_estimate().budget().reset_unlimited();
        let h = Poseidon::new(&env);
        let mut t = Tree::empty(&env);
        let x = U256::from_u32(&env, 7);
        assert_eq!(t.insert(&env, &h, &[]), None);
        let many: std::vec::Vec<U256> = (0..MAX_LEAVES + 1).map(|_| x.clone()).collect();
        assert_eq!(t.insert(&env, &h, &many), None);
        t.next = CAPACITY - 25;
        assert_eq!(t.insert(&env, &h, &many[..26]), None);
        assert_eq!(t.insert(&env, &h, &many[..25]), Some(CAPACITY - 25));
        t.next = CAPACITY - 1;
        assert_eq!(t.insert(&env, &h, &[x.clone(), x.clone()]), None);
        assert_eq!(t.insert(&env, &h, &[x.clone()]), Some(CAPACITY - 1));
        assert_eq!(t.insert(&env, &h, &[x]), None);
    }
}
