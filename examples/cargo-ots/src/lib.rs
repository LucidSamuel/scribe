//! Minimal, zero-dependency WOTS+C / domain-separated hash-based OTS example
//! for Scribe's `scribe cargo calibrate`.
//!
//! Educational model only — NOT a production cryptographic implementation.
//! Demonstrates why single-key functional sign/verify tests catch gross logic bugs
//! while missing multi-target `pk_seed` binding bugs unless calibrated with mutants.

/// Truncated 160-bit (20-byte) digest width.
pub const N: usize = 20;
/// Number of WOTS+C base-8 hash chains (small scaled-down count for fast offline tests).
pub const CHAINS: usize = 8;
/// Maximum chain step (`w - 1 = 7` for base-8 Winternitz digits `0..=7`).
pub const MAX_STEP: u8 = 7;
/// Fixed WOTS+C digit sum invariant across all chains (no checksum chains).
pub const TARGET_DIGIT_SUM: u16 = 28;
/// Canonical signature size: `CHAINS * N` bytes.
pub const SIG_LEN: usize = CHAINS * N;

/// Domain-separation address (ADRS) identifying layer, tree, keypair, chain, and step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Adrs {
    pub layer: u8,
    pub tree: u32,
    pub keypair: u16,
    pub chain: u8,
    pub hash_step: u8,
}

impl Adrs {
    pub fn to_bytes(&self) -> [u8; 9] {
        let mut out = [0u8; 9];
        out[0] = self.layer;
        out[1..5].copy_from_slice(&self.tree.to_be_bytes());
        out[5..7].copy_from_slice(&self.keypair.to_be_bytes());
        out[7] = self.chain;
        out[8] = self.hash_step;
        out
    }
}

/// Deterministic, dependency-free 160-bit toy sponge/compression function for offline testing.
/// (A real scheme would use a standard cryptographic hash here.)
fn compress_160(domain: u8, pk_seed: &[u8; N], adrs: &[u8; 9], input: &[u8]) -> [u8; N] {
    let mut state: [u64; 4] = [
        0x243f_6a88_85a3_08d3 ^ (domain as u64),
        0x1319_8a2e_0370_7344,
        0xa409_3822_299f_31d0,
        0x082e_fa98_ec4e_6c89,
    ];
    let absorb = |st: &mut [u64; 4], bytes: &[u8]| {
        for (i, &b) in bytes.iter().enumerate() {
            let lane = i % 4;
            st[lane] = st[lane]
                .wrapping_mul(0x9e37_79b9_7f4a_7c15)
                .wrapping_add((b as u64).wrapping_add((i as u64).wrapping_mul(17)))
                .rotate_left(13);
            st[(lane + 1) % 4] ^= st[lane].rotate_right(7);
        }
    };
    absorb(&mut state, pk_seed);
    absorb(&mut state, adrs);
    absorb(&mut state, input);
    for _ in 0..4 {
        state[0] = state[0].wrapping_add(state[1]).rotate_left(19);
        state[2] = state[2].wrapping_add(state[3]).rotate_left(29);
        state[1] ^= state[2];
        state[3] ^= state[0];
    }
    let mut out = [0u8; N];
    out[0..8].copy_from_slice(&state[0].to_be_bytes());
    out[8..16].copy_from_slice(&state[1].to_be_bytes());
    out[16..20].copy_from_slice(&state[2].to_be_bytes()[0..4]);
    out
}

/// Tweakable chain hash `F(pk_seed, adrs, x)`.
/// Binding `pk_seed` prevents multi-target preimage attacks across keys.
pub fn tweak_f(pk_seed: &[u8; N], adrs: &Adrs, x: &[u8; N]) -> [u8; N] {
    let adrs_bytes = adrs.to_bytes();
    compress_160(0x01, pk_seed, &adrs_bytes, x)
}

/// Advance a WOTS+C chain from `start` for `steps` iterations.
pub fn chain(pk_seed: &[u8; N], mut adrs: Adrs, mut val: [u8; N], start: u8, steps: u8) -> [u8; N] {
    for step in start..start.saturating_add(steps) {
        adrs.hash_step = step;
        val = tweak_f(pk_seed, &adrs, &val);
    }
    val
}

/// Verify that base-8 digits are each `<= MAX_STEP` and satisfy the WOTS+C
/// fixed digit-sum invariant (`sum == TARGET_DIGIT_SUM`).
pub fn valid_wots_c_digits(digits: &[u8; CHAINS]) -> bool {
    if digits.iter().any(|&d| d > MAX_STEP) {
        return false;
    }
    let sum: u16 = digits.iter().map(|&d| d as u16).sum();
    sum == TARGET_DIGIT_SUM
}

/// Derive a WOTS+C public key from `sk_seed` and `pk_seed`.
pub fn keygen(sk_seed: &[u8; N], pk_seed: &[u8; N], base_adrs: Adrs) -> [[u8; N]; CHAINS] {
    let mut pk = [[0u8; N]; CHAINS];
    for i in 0..CHAINS {
        let mut adrs = base_adrs;
        adrs.chain = i as u8;
        let sk_i = compress_160(0x00, sk_seed, &adrs.to_bytes(), &[i as u8]);
        pk[i] = chain(pk_seed, adrs, sk_i, 0, MAX_STEP);
    }
    pk
}

/// Sign a valid WOTS+C digit vector (requires `valid_wots_c_digits(digits)`).
pub fn sign(
    sk_seed: &[u8; N],
    pk_seed: &[u8; N],
    base_adrs: Adrs,
    digits: &[u8; CHAINS],
) -> Option<[u8; SIG_LEN]> {
    if !valid_wots_c_digits(digits) {
        return None;
    }
    let mut sig = [0u8; SIG_LEN];
    for (i, &d) in digits.iter().enumerate() {
        let mut adrs = base_adrs;
        adrs.chain = i as u8;
        let sk_i = compress_160(0x00, sk_seed, &adrs.to_bytes(), &[i as u8]);
        let node = chain(pk_seed, adrs, sk_i, 0, d);
        sig[i * N..(i + 1) * N].copy_from_slice(&node);
    }
    Some(sig)
}

/// Verify a canonical WOTS+C signature slice against `pk`, `pk_seed`, `base_adrs`, and `digits`.
pub fn verify(
    pk: &[[u8; N]; CHAINS],
    pk_seed: &[u8; N],
    base_adrs: Adrs,
    digits: &[u8; CHAINS],
    sig_bytes: &[u8],
) -> bool {
    if sig_bytes.len() != SIG_LEN {
        return false;
    }
    if !valid_wots_c_digits(digits) {
        return false;
    }
    let mut recovered = [[0u8; N]; CHAINS];
    for (i, &d) in digits.iter().enumerate() {
        let mut adrs = base_adrs;
        adrs.chain = i as u8;
        let mut node = [0u8; N];
        node.copy_from_slice(&sig_bytes[i * N..(i + 1) * N]);
        let remaining = MAX_STEP - d;
        recovered[i] = chain(pk_seed, adrs, node, d, remaining);
    }
    recovered == *pk
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_adrs() -> Adrs {
        Adrs {
            layer: 1,
            tree: 42,
            keypair: 7,
            chain: 0,
            hash_step: 0,
        }
    }

    #[test]
    fn roundtrip_valid_wots_c_signature_verifies() {
        let sk = [0x11u8; N];
        let pk_seed = [0x22u8; N];
        let adrs = fixture_adrs();
        let digits = [4, 4, 3, 4, 3, 3, 4, 3]; // sum = 28
        let pk = keygen(&sk, &pk_seed, adrs);
        let sig = sign(&sk, &pk_seed, adrs, &digits).expect("valid digit sum");
        assert!(verify(&pk, &pk_seed, adrs, &digits, &sig));
    }

    #[test]
    fn rejects_wrong_digit_sum_even_with_forged_chain_advance() {
        let sk = [0x11u8; N];
        let pk_seed = [0x22u8; N];
        let adrs = fixture_adrs();
        let digits = [4, 4, 3, 4, 3, 3, 4, 3];
        let pk = keygen(&sk, &pk_seed, adrs);
        let mut sig = sign(&sk, &pk_seed, adrs, &digits).unwrap();
        // Advance chain 0 by one step without decreasing another chain (sum becomes 29).
        let mut chain0_adrs = adrs;
        chain0_adrs.chain = 0;
        let mut node0 = [0u8; N];
        node0.copy_from_slice(&sig[0..N]);
        let advanced = chain(&pk_seed, chain0_adrs, node0, 4, 1);
        sig[0..N].copy_from_slice(&advanced);
        let forged_digits = [5, 4, 3, 4, 3, 3, 4, 3]; // sum = 29 != 28
        assert!(!verify(&pk, &pk_seed, adrs, &forged_digits, &sig));
    }

    #[test]
    fn rejects_trailing_bytes_and_tampered_node() {
        let sk = [0x33u8; N];
        let pk_seed = [0x44u8; N];
        let adrs = fixture_adrs();
        let digits = [7, 0, 7, 0, 7, 0, 7, 0]; // sum = 28
        let pk = keygen(&sk, &pk_seed, adrs);
        let sig = sign(&sk, &pk_seed, adrs, &digits).unwrap();

        let mut extended = sig.to_vec();
        extended.push(0x00);
        assert!(!verify(&pk, &pk_seed, adrs, &digits, &extended));

        let mut tampered = sig;
        tampered[5] ^= 0x01;
        assert!(!verify(&pk, &pk_seed, adrs, &digits, &tampered));
    }

    #[test]
    fn rejects_wrong_layer_or_keypair_adrs() {
        let sk = [0x55u8; N];
        let pk_seed = [0x66u8; N];
        let adrs = fixture_adrs();
        let digits = [3, 4, 3, 4, 3, 4, 3, 4];
        let pk = keygen(&sk, &pk_seed, adrs);
        let sig = sign(&sk, &pk_seed, adrs, &digits).unwrap();

        let mut other_adrs = adrs;
        other_adrs.layer = 2;
        assert!(!verify(&pk, &pk_seed, other_adrs, &digits, &sig));
    }
}
