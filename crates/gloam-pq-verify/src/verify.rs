//! The gloam-pq v1 verifier. Same checks, in the same order, as `verifier.rs` in
//! packages/pq-prover and `PQVerifier.sol`. Every word of the proof is read in place: the
//! transcript absorbs the proof's own words (decoding is canonical, so a word and the field
//! element it decodes to are interchangeable), and a leaf is hashed straight from the proof.

use crate::field::{dot_idx, dot_raw, eq_eval, eq_table_into, horner, is_canonical, Fr, Raw};
use crate::Hasher;
use alloc::vec;
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Circuit {
    Shield,
    Transfer,
    Unshield,
    Transfer2,
    /// The Stellar vault's private send: the transfer statement plus the payment message's
    /// word as a fifth public input (circuits/transfer_memo.circom).
    TransferMemo,
    /// Payroll: one note into up to 25 payments and the change (experiments/payroll).
    Payroll,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Params {
    pub mu: usize,
    pub nu: usize,
    pub log_m: usize,
    pub log_k: usize,
    pub t: usize,
    pub log_n: usize,
    pub grind: u32,
    pub n_pub: usize,
}

impl Params {
    pub fn m(&self) -> usize {
        1 << self.log_m
    }
    pub fn k(&self) -> usize {
        1 << self.log_k
    }
    pub fn kk(&self) -> usize {
        self.k() + self.t
    }
    pub fn n(&self) -> usize {
        1 << self.log_n
    }
    pub fn rows(&self) -> usize {
        self.m() + 4
    }
    pub fn row_g(&self) -> usize {
        self.m()
    }
    pub fn row_r(&self) -> usize {
        self.m() + 1
    }
    pub fn row_m0(&self) -> usize {
        self.m() + 2
    }
    pub fn row_m1(&self) -> usize {
        self.m() + 3
    }
    pub fn lq(&self) -> usize {
        2 * self.k() + self.t
    }
    pub fn lg(&self) -> usize {
        4 * self.mu + 3 * (self.nu + 1)
    }
    /// Words before the query section.
    pub fn fixed_words(&self) -> usize {
        1 + 1 + 1 + 4 * self.mu + 4 + 1 + 3 * (self.nu + 1) + 2 + self.kk() + self.lq() + 1
    }
}

impl Circuit {
    pub fn id(self) -> u8 {
        match self {
            Circuit::Shield => 1,
            Circuit::Transfer => 2,
            Circuit::Unshield => 3,
            Circuit::Transfer2 => 6,
            Circuit::TransferMemo => 5,
            Circuit::Payroll => 7,
        }
    }
    pub fn from_id(id: u32) -> Option<Circuit> {
        match id {
            1 => Some(Circuit::Shield),
            2 => Some(Circuit::Transfer),
            3 => Some(Circuit::Unshield),
            6 => Some(Circuit::Transfer2),
            5 => Some(Circuit::TransferMemo),
            7 => Some(Circuit::Payroll),
            _ => None,
        }
    }
    pub fn params(self) -> Params {
        match self {
            Circuit::Shield => Params { mu: 9, nu: 9, log_m: 2, log_k: 7, t: 86, log_n: 13, grind: 20, n_pub: 3 },
            Circuit::Transfer => Params { mu: 13, nu: 13, log_m: 5, log_k: 8, t: 85, log_n: 14, grind: 20, n_pub: 4 },
            Circuit::Transfer2 => Params { mu: 14, nu: 14, log_m: 6, log_k: 8, t: 85, log_n: 14, grind: 20, n_pub: 6 },
            Circuit::Unshield => Params { mu: 13, nu: 13, log_m: 5, log_k: 8, t: 85, log_n: 14, grind: 20, n_pub: 5 },
            Circuit::TransferMemo => Params { mu: 13, nu: 13, log_m: 5, log_k: 8, t: 85, log_n: 14, grind: 20, n_pub: 5 },
            Circuit::Payroll => Params { mu: 14, nu: 14, log_m: 6, log_k: 8, t: 85, log_n: 14, grind: 20, n_pub: 29 },
        }
    }
    /// Keccak of the circuit blob (packages/pq-prover/artifacts/digests.txt, the same value as
    /// each Solidity verifier's CIRCUIT_DIGEST).
    pub fn digest(self) -> [u8; 32] {
        match self {
            Circuit::Shield => hex32(b"92504eb73b56dade906b2bc961ecffb2bc615d2a959f386001a8aadee770e217"),
            Circuit::Transfer => hex32(b"07b1e92ba8e16ddc12847601879e27e890366db6183d189044fd8189f880103f"),
            Circuit::Transfer2 => hex32(b"b88ffaa3917702a7c3fe33c7cbcf6ebcec04f0cc77520f068042c9388908ae1d"),
            Circuit::Unshield => hex32(b"a17d4bb3ba1fc736adb9a4203d263c3ccb23e2b1d764d3b5e85a6afeffe0b2ea"),
            // circuits/result.json, blob_keccak256
            Circuit::TransferMemo => hex32(b"d28b3ef13851b4f02db4f911b9b381fd5a15bb0ada564659cd800886d9d16eac"),
            // experiments/payroll/result.json, blob_keccak256
            Circuit::Payroll => hex32(b"34555ffdc10549bae16911712e70544b3ef3347852eb59358000eb13a104e358"),
        }
    }
    /// The blob's size in bytes (fixes how many storage entries it takes).
    pub fn blob_len(self) -> usize {
        match self {
            Circuit::Shield => 54_464,
            Circuit::Transfer => 100_672,
            Circuit::Unshield => 103_168,
            Circuit::Transfer2 => 118880,
            Circuit::TransferMemo => 100_704,
            Circuit::Payroll => 144864,
        }
    }
}

const fn hexval(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        _ => 0,
    }
}

const fn hex32(h: &[u8; 64]) -> [u8; 32] {
    let mut out = [0u8; 32];
    let mut i = 0;
    while i < 32 {
        out[i] = hexval(h[2 * i]) * 16 + hexval(h[2 * i + 1]);
        i += 1;
    }
    out
}

/// Generator of the order-2^13 and order-2^14 subgroups and their inverses (the standard
/// 2-adic root of unity of the BN254 scalar field, as arkworks and the Solidity verifier use).
fn omega(log_n: usize) -> (Fr, Fr) {
    match log_n {
        13 => (
            fr(b"006fab49b869ae62001deac878b2667bd31bf3e28e3a2d764aa49b8d9bbdd310"),
            fr(b"1670ed58bfac610408e124db6a1cb6c8c8df74fa978188ca3b0b205aabd95dc9"),
        ),
        _ => (
            fr(b"2d965651cdd9e4811f4e51b80ddca8a8b4a93ee17420aae6adaa01c2617c6e85"),
            fr(b"281c036f06e7e9e911680d42558e6e8cf40976b0677771c0f8eee934641c8410"),
        ),
    }
}

fn fr(h: &[u8; 64]) -> Fr {
    Fr::reduce_be(&hex32(h))
}

/// Why a proof was refused (for tests and diagnostics; the contract answers true or false).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reject {
    PublicInputCount,
    PublicInputNotCanonical,
    Length,
    Header,
    NotCanonical,
    OuterRound,
    OuterFinal,
    InnerRound,
    InnerFinal,
    Blob,
    Opening,
    Grinding,
    QueryCheck,
    Merkle,
}

type R<T> = Result<T, Reject>;

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    #[inline]
    fn word(&mut self) -> R<&'a [u8; 32]> {
        let s = self.buf.get(self.pos..self.pos + 32).ok_or(Reject::Length)?;
        self.pos += 32;
        Ok(s.try_into().unwrap())
    }
    #[inline]
    fn field(&mut self) -> R<Fr> {
        Fr::from_be(self.word()?).ok_or(Reject::NotCanonical)
    }
    /// `n` canonical fields; returns them and the byte range they came from.
    fn fields(&mut self, out: &mut [Fr]) -> R<(usize, usize)> {
        let start = self.pos;
        for o in out.iter_mut() {
            *o = self.field()?;
        }
        Ok((start, self.pos))
    }
    #[inline]
    fn raw(&mut self) -> R<Raw> {
        Raw::from_be(self.word()?).ok_or(Reject::NotCanonical)
    }
    fn raws(&mut self, out: &mut [Raw]) -> R<()> {
        for o in out.iter_mut() {
            *o = self.raw()?;
        }
        Ok(())
    }
    fn remaining_words(&self) -> usize {
        (self.buf.len() - self.pos) / 32
    }
}

struct Transcript<'h, H: Hasher> {
    h: [u8; 32],
    hasher: &'h H,
}

impl<'h, H: Hasher> Transcript<'h, H> {
    fn absorb(&mut self, bytes: &[u8]) {
        self.h = self.hasher.keccak(&[&self.h, bytes]);
    }
    fn challenge(&mut self) -> Fr {
        self.h = self.hasher.keccak(&[&self.h]);
        Fr::reduce_be(&self.h)
    }
    fn query_index(&mut self, n: usize) -> usize {
        self.h = self.hasher.keccak(&[&self.h]);
        let low = u32::from_be_bytes([self.h[28], self.h[29], self.h[30], self.h[31]]) as usize;
        low & (n - 1)
    }
}

fn leading_zero_bits(w: &[u8; 32]) -> u32 {
    let mut n = 0;
    for b in w {
        if *b == 0 {
            n += 8;
        } else {
            n += b.leading_zeros();
            break;
        }
    }
    n
}

/// Number of siblings a multiproof for sorted unique `idx` in a tree of `depth` levels needs.
pub fn multiproof_len(idx: &[usize], depth: usize) -> usize {
    let mut count = 0;
    let mut cur: Vec<usize> = idx.to_vec();
    for _ in 0..depth {
        let mut w = 0;
        let mut i = 0;
        while i < cur.len() {
            let x = cur[i];
            if x % 2 == 0 && i + 1 < cur.len() && cur[i + 1] == x + 1 {
                i += 2;
            } else {
                count += 1;
                i += 1;
            }
            cur[w] = x / 2;
            w += 1;
        }
        cur.truncate(w);
    }
    count
}

/// Root from sorted unique `(index, leaf)` pairs and the siblings (`sib` bytes, 32 per sibling).
fn fold_multiproof<H: Hasher>(hasher: &H, leaves: &mut Vec<(usize, [u8; 32])>, sib: &[u8], depth: usize) -> R<[u8; 32]> {
    let mut s = 0usize;
    for _ in 0..depth {
        let mut w = 0;
        let mut i = 0;
        let n = leaves.len();
        while i < n {
            let (x, h) = leaves[i];
            let parent;
            if x % 2 == 0 && i + 1 < n && leaves[i + 1].0 == x + 1 {
                parent = hasher.keccak(&[&h, &leaves[i + 1].1]);
                i += 2;
            } else {
                let sw = sib.get(32 * s..32 * s + 32).ok_or(Reject::Merkle)?;
                s += 1;
                parent = if x % 2 == 0 { hasher.keccak(&[&h, sw]) } else { hasher.keccak(&[sw, &h]) };
                i += 1;
            }
            leaves[w] = (x / 2, parent);
            w += 1;
        }
        leaves.truncate(w);
    }
    if 32 * s != sib.len() || leaves.len() != 1 || leaves[0].0 != 0 {
        return Err(Reject::Merkle);
    }
    Ok(leaves[0].1)
}

fn ensure(b: bool, r: Reject) -> R<()> {
    if b {
        Ok(())
    } else {
        Err(r)
    }
}

/// Verify `proof` for `circuit` against `public_inputs` (32-byte big-endian words, each `< p`),
/// with `blob` the circuit blob whose Keccak is `circuit.digest()` (the caller pins it).
pub fn verify<H: Hasher>(hasher: &H, circuit: Circuit, blob: &[u8], proof: &[u8], public_inputs: &[[u8; 32]]) -> R<()> {
    #[cfg(feature = "profile")]
    if crate::profile::here(100) {
        return Ok(());
    }
    let p = circuit.params();
    let (m, k, kk, n, t) = (p.m(), p.k(), p.kk(), p.n(), p.t);
    let rows_n = p.rows();
    ensure(public_inputs.len() == p.n_pub, Reject::PublicInputCount)?;
    let mut pubs = vec![Fr::ZERO; p.n_pub];
    for (i, w) in public_inputs.iter().enumerate() {
        ensure(is_canonical(w), Reject::PublicInputNotCanonical)?;
        pubs[i] = Fr::from_be(w).ok_or(Reject::PublicInputNotCanonical)?;
    }
    ensure(proof.len() % 32 == 0 && proof.len() / 32 >= p.fixed_words(), Reject::Length)?;
    let mut rd = Reader { buf: proof, pos: 0 };
    let head = rd.word()?;
    ensure(&head[..4] == b"GPQ1" && head[4] == circuit.id() && head[5] == 1 && head[6..].iter().all(|b| *b == 0), Reject::Header)?;
    let root = *rd.word()?;

    // h0 = H("gloam-pq-v1" || digest || public inputs), then absorb the root
    let mut tag = [0u8; 32];
    tag[..11].copy_from_slice(b"gloam-pq-v1");
    let digest = circuit.digest();
    let mut pubbytes = vec![0u8; 32 * p.n_pub];
    for (i, w) in public_inputs.iter().enumerate() {
        pubbytes[32 * i..32 * i + 32].copy_from_slice(w);
    }
    let mut tr = Transcript { h: hasher.keccak(&[&tag, &digest, &pubbytes[..]]), hasher };
    tr.absorb(&root);

    // outer sumcheck
    let mut tau = [Fr::ZERO; 16];
    for x in tau[..p.mu].iter_mut() {
        *x = tr.challenge();
    }
    let g1_at = rd.pos;
    let g1sum = rd.field()?;
    tr.absorb(&proof[g1_at..rd.pos]);
    let rho1 = tr.challenge();
    let mut claim = rho1.mul(&g1sum);
    let mut rx = [Fr::ZERO; 16];
    for r_i in rx[..p.mu].iter_mut() {
        let mut cf = [Fr::ZERO; 4];
        let (a, b) = rd.fields(&mut cf)?;
        // s(0) + s(1) = 2 c0 + c1 + c2 + c3
        let s = cf[0].double().add(&cf[1]).add(&cf[2]).add(&cf[3]);
        ensure(s.eq(&claim), Reject::OuterRound)?;
        tr.absorb(&proof[a..b]);
        let r = tr.challenge();
        claim = horner(&cf, &r);
        *r_i = r;
    }
    let rx = &rx[..p.mu];
    let mut fin = [Fr::ZERO; 4];
    let (a, b) = rd.fields(&mut fin)?;
    let (va, vb, vc, e1) = (fin[0], fin[1], fin[2], fin[3]);
    let want = eq_eval(&tau[..p.mu], rx).mul(&va.mul(&vb).sub(&vc)).add(&rho1.mul(&e1));
    ensure(claim.eq(&want), Reject::OuterFinal)?;
    tr.absorb(&proof[a..b]);

    #[cfg(feature = "profile")]
    if crate::profile::here(1) {
        return Ok(());
    }
    // inner sumcheck
    let gamma = tr.challenge();
    let g2_at = rd.pos;
    let g2sum = rd.field()?;
    tr.absorb(&proof[g2_at..rd.pos]);
    let rho2 = tr.challenge();
    let gamma2 = gamma.square();
    let mut claim = va.add(&gamma.mul(&vb)).add(&gamma2.mul(&vc)).add(&rho2.mul(&g2sum));
    let mut ry = [Fr::ZERO; 17];
    for r_i in ry[..=p.nu].iter_mut() {
        let mut cf = [Fr::ZERO; 3];
        let (a, b) = rd.fields(&mut cf)?;
        let s = cf[0].double().add(&cf[1]).add(&cf[2]);
        ensure(s.eq(&claim), Reject::InnerRound)?;
        tr.absorb(&proof[a..b]);
        let r = tr.challenge();
        claim = horner(&cf, &r);
        *r_i = r;
    }
    let ry = &ry[..=p.nu];
    let mut fin2 = [Fr::ZERO; 2];
    let (a2, b2) = rd.fields(&mut fin2)?;
    let (vw, e2) = (fin2[0], fin2[1]);
    // Z~(ry) from vw and the public block: X~ over the first n_pub + 1 positions
    let mut xpub = Fr::ZERO;
    for i in 0..=p.n_pub {
        let mut e = Fr::ONE;
        for (bit, rb) in ry[..p.nu].iter().enumerate() {
            e = if (i >> bit) & 1 == 1 { e.mul(rb) } else { e.mul(&Fr::ONE.sub(rb)) };
        }
        xpub = xpub.add(&if i == 0 { e } else { e.mul(&pubs[i - 1]) });
    }
    let top = ry[p.nu];
    let zry = Fr::ONE.sub(&top).mul(&vw).add(&top.mul(&xpub));
    #[cfg(feature = "profile")]
    if crate::profile::here(2) {
        return Ok(());
    }
    let mx = eval_matrix(blob, &p, rx, ry, &gamma, &gamma2).ok_or(Reject::Blob)?.to_mont();
    ensure(claim.eq(&mx.mul(&zry).add(&rho2.mul(&e2))), Reject::InnerFinal)?;
    tr.absorb(&proof[a2..b2]);

    #[cfg(feature = "profile")]
    if crate::profile::here(3) {
        return Ok(());
    }
    // opening
    let lam = [tr.challenge(), tr.challenge(), tr.challenge()];
    let mut beta = vec![Fr::ONE; rows_n];
    for (i, b) in beta[..rows_n].iter_mut().enumerate() {
        if i != p.row_r() {
            *b = tr.challenge();
        }
    }
    let cq_at = rd.pos;
    let mut hpoly = vec![Raw::ZERO; p.lq()];
    let mut cp = vec![Raw::ZERO; kk];
    rd.raws(&mut cp)?;
    rd.raws(&mut hpoly)?;
    let target = lam[0].mul(&vw).add(&lam[1].mul(&e1)).add(&lam[2].mul(&e2));
    ensure(hpoly[k - 1].eq(&target.to_raw()), Reject::Opening)?;
    tr.absorb(&proof[cq_at..rd.pos]);
    let z = tr.challenge();
    // H = Q + z cp: one evaluation per query instead of two
    for (h, c) in hpoly.iter_mut().zip(cp.iter()) {
        *h = z.mul_add_raw(c, h);
    }
    drop(cp);

    // grinding
    let nonce = rd.word()?;
    let next = hasher.keccak(&[&tr.h, nonce]);
    ensure(leading_zero_bits(&next) >= p.grind, Reject::Grinding)?;
    tr.h = next;

    // queries
    let mut idx: Vec<usize> = (0..t).map(|_| tr.query_index(n)).collect();
    idx.sort_unstable();
    idx.dedup();
    let sib_len = multiproof_len(&idx, p.log_n);
    ensure(rd.remaining_words() == idx.len() * (rows_n + 1) + sib_len, Reject::Length)?;

    #[cfg(feature = "profile")]
    if crate::profile::here(4) {
        return Ok(());
    }
    // a_i = lambda1 eq(ry_hi, i); bg (only the first lg entries are nonzero)
    let mut a_w = vec![Fr::ZERO; m];
    eq_table_into(&ry[p.log_k..p.nu], &mut a_w);
    for x in a_w.iter_mut() {
        *x = lam[0].mul(x);
    }
    let lg = p.lg();
    let mut bg = vec![Fr::ZERO; lg];
    for i in 0..p.mu {
        let mut pw = lam[1];
        for d in 0..4 {
            bg[4 * i + d] = pw;
            pw = pw.mul(&rx[i]);
        }
    }
    for i in 0..=p.nu {
        let mut pw = lam[2];
        for d in 0..3 {
            bg[4 * p.mu + 3 * i + d] = pw;
            pw = pw.mul(&ry[i]);
        }
    }
    // w^e for any e < n from two tables: w^(e mod 2^h) w^(2^h (e >> h))
    let (w, _) = omega(p.log_n);
    let h = (p.log_n + 1) / 2;
    let mut w_lo = vec![Fr::ONE; 1 << h];
    for i in 1..w_lo.len() {
        w_lo[i] = w_lo[i - 1].mul(&w);
    }
    let w_step = w_lo[w_lo.len() - 1].mul(&w);
    let mut w_hi = vec![Fr::ONE; 1 << (p.log_n - h)];
    for i in 1..w_hi.len() {
        w_hi[i] = w_hi[i - 1].mul(&w_step);
    }
    let wpow = |e: usize| -> Fr {
        let e = e & (n - 1);
        w_lo[e & ((1 << h) - 1)].mul(&w_hi[e >> h])
    };
    let r_lo = &ry[..p.log_k];
    let mut one_minus = [Fr::ZERO; 16];
    for (o, rb) in one_minus.iter_mut().zip(r_lo) {
        *o = Fr::ONE.sub(rb);
    }
    #[cfg(feature = "profile")]
    if crate::profile::here(5) {
        return Ok(());
    }
    let mut leaves: Vec<(usize, [u8; 32])> = Vec::with_capacity(idx.len());
    let mut col = vec![Raw::ZERO; rows_n];
    for &j in &idx {
        let leaf_at = rd.pos;
        rd.word()?; // salt
        rd.raws(&mut col[..rows_n])?;
        leaves.push((j, hasher.keccak(&[&proof[leaf_at..rd.pos]])));
        // eta = w^j, eta^-1 = w^(n - j), eta^k and eta^(k-1)
        let eta = wpow(j);
        let eta_inv = wpow(n - j);
        let eta_k = wpow(j << p.log_k);
        let eta_k1 = wpow(j * (k - 1));
        // proximity row and linear check
        let comb = dot_raw(&beta[..rows_n], &col[..rows_n]);
        let wsum = dot_raw(&a_w, &col[..m]);
        // E*(eta) = eta^(k-1) prod_b ((1 - r_b) + r_b eta^(-2^b))
        let mut prod = Fr::ONE;
        let mut pw = eta_inv;
        for (rb, om) in r_lo.iter().zip(one_minus.iter()) {
            prod = prod.mul(&rb.mul_add(&pw, om));
            pw = pw.square();
        }
        // BG*(eta) = sum_j bg_j eta^(k-1-j) = eta^(k-1) sum_j bg_j eta^-j
        let bgs = Fr::eval(&bg, &eta_inv);
        let inner = bgs.mul_add_raw(&col[p.row_g()], &prod.mul_raw(&wsum));
        let rhs = eta_k.mul_add_raw(&col[p.row_m1()], &eta_k1.mul_add_raw(&inner, &col[p.row_m0()]));
        // H(eta) = rhs + z comb
        ensure(Raw::eval(&hpoly, &eta).eq(&z.mul_add_raw(&comb, &rhs)), Reject::QueryCheck)?;
    }
    #[cfg(feature = "profile")]
    if crate::profile::here(6) {
        return Ok(());
    }
    let sib = &proof[rd.pos..];
    ensure(sib.len() == 32 * sib_len, Reject::Length)?;
    let got = fold_multiproof(hasher, &mut leaves, sib, p.log_n)?;
    ensure(got == root, Reject::Merkle)?;
    Ok(())
}

// ─────────────────────────────────────────────────────────────── the circuit blob

const BLOB_NUM_WORDS: usize = 16;
const BLOB_HEADER_WORDS: usize = 17;
const CHUNK_BYTES: usize = 24_544;

#[inline]
fn be32(b: &[u8], o: usize) -> Option<u32> {
    b.get(o..o + 4).map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

#[inline]
fn be16(b: &[u8], o: usize) -> Option<usize> {
    b.get(o..o + 2).map(|s| u16::from_be_bytes([s[0], s[1]]) as usize)
}

/// Header words of a blob, after checking they match `p`. `None` for any other blob.
pub fn blob_header(blob: &[u8], p: &Params) -> Option<[usize; BLOB_NUM_WORDS]> {
    let mut head = [0usize; BLOB_NUM_WORDS];
    for (i, h) in head.iter_mut().enumerate() {
        let w = blob.get(32 * i..32 * i + 32)?;
        if w[..28].iter().any(|b| *b != 0) {
            return None;
        }
        *h = be32(w, 28)? as usize;
    }
    let want = [p.mu, p.nu, p.m(), p.k(), p.t, p.n(), p.grind as usize, p.n_pub];
    if head[..8] != want {
        return None;
    }
    Some(head)
}

/// `A~ + gamma B~ + gamma^2 C~` at (rx, ry) from the blob, walking the row stream in place
/// (circuit.rs `eval_matrix`). The blob is pinned by its Keccak, so this reads the layout
/// `parse_blob` checks, and still refuses (None) anything out of range rather than panic.
pub fn eval_matrix(blob: &[u8], p: &Params, rx: &[Fr], ry: &[Fr], gamma: &Fr, gamma2: &Fr) -> Option<Raw> {
    let head = blob_header(blob, p)?;
    let (mu, nu, l) = (head[0], head[1], head[9]);
    let (nv, nr, nt, ns) = (head[10], head[11], head[12], head[13]);
    let nres = head[14];
    let n_wires = head[8];
    if l == 0 || l > mu.min(nu) || n_wires < 1 + p.n_pub {
        return None;
    }
    let slot = 1usize << l;
    let vb = slot + 1 + nr;
    let n_comp = n_wires - 1 - p.n_pub + 7;

    // value table, as is
    let mut vals = Vec::with_capacity(nv);
    for i in 0..nv {
        let o = 32 * (BLOB_HEADER_WORDS + i);
        vals.push(Raw::from_be(blob.get(o..o + 32)?.try_into().ok()?)?);
    }
    let mut pos = 32 * (BLOB_HEADER_WORDS + nv);
    let res_at = pos;
    pos = (pos + 2 * nr + 31) / 32 * 32;
    let td_at = pos;
    pos = (pos + 2 * (2 * nt + ns) + 31) / 32 * 32;
    pos = (pos + 2 * n_comp + 31) / 32 * 32;

    let mut r_lo = vec![Fr::ZERO; slot];
    eq_table_into(&rx[..l], &mut r_lo);
    let mut r_hi = vec![Fr::ZERO; 1 << (mu - l)];
    eq_table_into(&rx[l..mu], &mut r_hi);
    let mut c_lo = vec![Fr::ZERO; slot];
    eq_table_into(&ry[..l], &mut c_lo);
    let top = ry[nu];
    let one_minus_top = Fr::ONE.sub(&top);
    let mut hi = vec![Fr::ZERO; (1 << (nu - l)) + 1];
    eq_table_into(&ry[l..nu], &mut hi[..1 << (nu - l)]);
    hi[1 << (nu - l)] = hi[0].mul(&top);
    for h in hi[..1 << (nu - l)].iter_mut() {
        *h = one_minus_top.mul(h);
    }
    let colw = |c: usize| -> Option<Fr> { Some(c_lo[c & (slot - 1)].mul(hi.get(c >> l)?)) };

    // one row of the stream: its position (residual rows) and its A, B and C sums against `tbl`
    let mut items = [(0u32, 0u32); 255];
    let mut read_row = |pos: &mut usize, with_pos: bool, col_lo: usize, tbl: &[Fr]| -> Option<(usize, [Raw; 3])> {
        loop {
            let chunk_end = (*pos / CHUNK_BYTES + 1) * CHUNK_BYTES;
            let h = if *pos + 4 <= chunk_end { be32(blob, *pos)? } else { 0 };
            if h == 0 {
                if chunk_end >= blob.len() {
                    return None;
                }
                *pos = chunk_end;
                continue;
            }
            if h >> 24 != 0xff {
                return None;
            }
            let counts = [((h >> 16) & 0xff) as usize, ((h >> 8) & 0xff) as usize, (h & 0xff) as usize];
            let used = 1 + with_pos as usize + counts[0] + counts[1] + counts[2];
            let len = (used + 3) / 4 * 4;
            let row_end = *pos + 4 * len;
            *pos += 4;
            let mut rp = 0;
            if with_pos {
                rp = be32(blob, *pos)? as usize;
                *pos += 4;
            }
            let mut sums = [Raw::ZERO; 3];
            for (mi, cnt) in counts.iter().enumerate() {
                let lo = vb + mi * nv;
                for slot in items[..*cnt].iter_mut() {
                    let it = be32(blob, *pos)? as usize;
                    *pos += 4;
                    let (c, vf) = (it >> 16, it & 0xffff);
                    if vf < lo || vf >= lo + nv || c < col_lo || c - col_lo >= tbl.len() {
                        return None;
                    }
                    *slot = ((c - col_lo) as u32, (vf - lo) as u32);
                }
                sums[mi] = dot_idx(tbl, &vals, &items[..*cnt]);
            }
            *pos = row_end;
            return Some((rp, sums));
        }
    };
    // row weights and row sums, combined at the end: sum_rows w (A + gamma B + gamma^2 C)
    let mut wts: Vec<Fr> = Vec::new();
    let mut sums: [Vec<Raw>; 3] = [Vec::new(), Vec::new(), Vec::new()];

    // templates: each evaluated once, weighted by its slots
    let mut di = td_at;
    let mut tbl = vec![Fr::ZERO; slot + 1];
    for _ in 0..nt {
        let rows = be16(blob, di)?;
        let cnt = be16(blob, di + 2)?;
        di += 4;
        let mut s1 = Fr::ZERO;
        let mut s_r = Fr::ZERO;
        for _ in 0..cnt {
            let s = be16(blob, di)?;
            di += 2;
            s1 = s1.add(&r_hi.get(s)?.mul(hi.get(s)?));
            s_r = s_r.add(r_hi.get(s)?);
        }
        let s2 = colw(1 << nu)?.mul(&s_r);
        for (tv, c) in tbl.iter_mut().zip(c_lo.iter()) {
            *tv = s1.mul(c);
        }
        tbl[slot] = s2;
        for j in 0..rows {
            let (_, row) = read_row(&mut pos, false, 0, &tbl)?;
            wts.push(*r_lo.get(j)?);
            for (v, r) in sums.iter_mut().zip(row) {
                v.push(r);
            }
        }
    }
    // residual rows
    let mut rtbl = Vec::with_capacity(nr);
    for i in 0..nr {
        rtbl.push(colw(be16(blob, res_at + 2 * i)?)?);
    }
    for _ in 0..nres {
        let (rp, row) = read_row(&mut pos, true, slot + 1, &rtbl)?;
        wts.push(r_lo[rp & (slot - 1)].mul(r_hi.get(rp >> l)?));
        for (v, r) in sums.iter_mut().zip(row) {
            v.push(r);
        }
    }
    let [a, b, c] = [dot_raw(&wts, &sums[0]), dot_raw(&wts, &sums[1]), dot_raw(&wts, &sums[2])];
    Some(gamma2.mul_add_raw(&c, &gamma.mul_add_raw(&b, &a)))
}
