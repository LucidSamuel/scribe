//! Frontier-training ML kernels, exact `fp64` references, adversarial input
//! generators, parameterized candidate execution, and numerical comparison.

use crate::fp::{quantize_bf16, quantize_fp16, quantize_fp8_e4m3, SplitMix64, FP8_E4M3_MAX_FINITE};
use crate::types::{InputRegime, KernelKind, NumericalDiff, TestCase, Tolerance, WorkloadShape};

/// Default RMSNorm epsilon (`1e-5`).
pub const RMSNORM_EPS: f64 = 1e-5;

/// Default gradient clipping max L2 norm (`1.0`).
pub const GRAD_CLIP_MAX_NORM: f64 = 1.0;

/// Default gradient clipping denominator epsilon (`1e-6`).
pub const GRAD_CLIP_EPS: f64 = 1e-6;

/// Recommended shape for a `(KernelKind, InputRegime)` pair.
///
/// For [`InputRegime::TailBoundaryShape`], returns non-multiple-of-`block_size`
/// dimensions so tail-masking and padded-divisor defects are exercised.
/// All other regimes use [`WorkloadShape::default_for`].
pub fn shape_for_regime(kind: KernelKind, regime: InputRegime) -> WorkloadShape {
    match regime {
        InputRegime::TailBoundaryShape => match kind {
            KernelKind::RmsNorm => WorkloadShape {
                batch: 2,
                seq_len: 5,
                hidden_dim: 19,
                block_size: 16,
                ranks: 1,
            },
            KernelKind::OnlineSoftmaxAttention => WorkloadShape {
                batch: 1,
                seq_len: 17,
                hidden_dim: 16,
                block_size: 8,
                ranks: 1,
            },
            KernelKind::BlockFp8Gemm => WorkloadShape {
                batch: 1,
                seq_len: 9,
                hidden_dim: 19,
                block_size: 16,
                ranks: 1,
            },
            KernelKind::DistributedGradClip => WorkloadShape {
                batch: 1,
                seq_len: 5,
                hidden_dim: 19,
                block_size: 8,
                ranks: 4,
            },
        },
        _ => WorkloadShape::default_for(kind),
    }
}

/// Mix a `TestCase` into a deterministic PRNG seed independent of kernel ordering.
fn derive_case_seed(case: &TestCase) -> u64 {
    let mut h = case.seed ^ 0xA076_1D64_78BD_642F;
    let tag = match case.kind {
        KernelKind::RmsNorm => 1u64,
        KernelKind::OnlineSoftmaxAttention => 2u64,
        KernelKind::BlockFp8Gemm => 3u64,
        KernelKind::DistributedGradClip => 4u64,
    };
    let regime_tag = match case.regime {
        InputRegime::StandardNormal => 11u64,
        InputRegime::TailBoundaryShape => 12u64,
        InputRegime::OutlierChannelSpike => 13u64,
        InputRegime::CancellationPairs => 14u64,
        InputRegime::SubnormalAndZeroBlock => 15u64,
        InputRegime::SkewedLogitsCausal => 16u64,
        InputRegime::AsymmetricMultiRank => 17u64,
    };
    h = h.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ tag;
    h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9) ^ regime_tag;
    h = h.wrapping_mul(0x94D0_49BB_1331_11EB)
        ^ ((case.shape.batch as u64) << 48)
        ^ ((case.shape.seq_len as u64) << 32)
        ^ ((case.shape.hidden_dim as u64) << 16)
        ^ (case.shape.block_size as u64)
        ^ ((case.shape.ranks as u64).rotate_left(7));
    h
}

// ============================================================================
// 1. RMSNorm
// ============================================================================

/// Inputs for `y = x / sqrt(mean(x^2) + eps) * weight`.
#[derive(Debug, Clone)]
pub struct RmsNormInputs {
    pub x: Vec<f64>,
    pub weight: Vec<f64>,
    pub rows: usize,
    pub hidden_dim: usize,
    pub block_size: usize,
    pub eps: f64,
}

/// Execution strategy for candidate RMSNorm kernels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RmsNormMode {
    /// Standard production fp32 variance accumulation, eps inside sqrt.
    BaselineFp32,
    /// Mathematically equivalent Kahan-compensated fp32 variance accumulation (safe).
    FusedTwoPassCompensated,
    /// Accumulates `sum(x^2)` in `bf16` instead of `fp32` (swamping defect).
    Bf16Accum,
    /// Computes `1 / (sqrt(mean(x^2)) + eps)` instead of `1 / sqrt(mean(x^2) + eps)`.
    EpsOutsideSqrt,
    /// Drops tail columns `hidden_dim % block_size` when tiling across `hidden_dim`.
    MissingTailMask,
    /// Divides `sum(x^2)` by padded `num_blocks * block_size` instead of `hidden_dim`.
    UnscaledMean,
}

/// Deterministically generate [`RmsNormInputs`] for `case`.
pub fn generate_rmsnorm_inputs(case: &TestCase) -> RmsNormInputs {
    let rows = case.shape.batch.max(1) * case.shape.seq_len.max(1);
    let hidden_dim = case.shape.hidden_dim.max(1);
    let block_size = case.shape.block_size.max(1);
    let mut rng = SplitMix64::new(derive_case_seed(case));

    let mut weight = Vec::with_capacity(hidden_dim);
    for _ in 0..hidden_dim {
        weight.push(1.0 + 0.1 * rng.next_standard_normal());
    }

    let mut x = vec![0.0; rows * hidden_dim];
    match case.regime {
        InputRegime::StandardNormal
        | InputRegime::TailBoundaryShape
        | InputRegime::SkewedLogitsCausal
        | InputRegime::AsymmetricMultiRank => {
            for v in &mut x {
                *v = rng.next_standard_normal();
            }
        }
        InputRegime::OutlierChannelSpike => {
            for r in 0..rows {
                let row = &mut x[r * hidden_dim..(r + 1) * hidden_dim];
                for (c, slot) in row.iter_mut().enumerate() {
                    let sign = if rng.next_f64() < 0.5 { -1.0 } else { 1.0 };
                    if c == 0 {
                        // 256^2 = 65536: bf16 ULP is 512 (half-ULP 256), swamping 14^2 = 196.
                        *slot = sign * 256.0;
                    } else {
                        *slot = sign * (14.0 + 0.5 * rng.next_standard_normal());
                    }
                }
            }
        }
        InputRegime::CancellationPairs => {
            for r in 0..rows {
                let row = &mut x[r * hidden_dim..(r + 1) * hidden_dim];
                for (c, slot) in row.iter_mut().enumerate() {
                    if c == 0 {
                        *slot = 256.0;
                    } else if c == 1 {
                        *slot = -256.0;
                    } else {
                        let sign = if c % 2 == 0 { 1.0 } else { -1.0 };
                        *slot = sign * (15.0 + 0.25 * rng.next_standard_normal());
                    }
                }
            }
        }
        InputRegime::SubnormalAndZeroBlock => {
            for r in 0..rows {
                let row = &mut x[r * hidden_dim..(r + 1) * hidden_dim];
                if r == 0 || r % 2 == 0 {
                    // Magnitude ~sqrt(eps) = 3.16e-3 exposes eps-outside-sqrt cleanly.
                    for slot in row.iter_mut() {
                        let sign = if rng.next_f64() < 0.5 { -1.0 } else { 1.0 };
                        *slot = sign * (3.162_277_66e-3 * (0.9 + 0.2 * rng.next_f64()));
                    }
                } else {
                    // Exact zero row tests divide-by-zero safety.
                    row.fill(0.0);
                }
            }
        }
    }

    RmsNormInputs {
        x,
        weight,
        rows,
        hidden_dim,
        block_size,
        eps: RMSNORM_EPS,
    }
}

/// Exact `fp64` reference for RMSNorm.
pub fn rmsnorm_reference(inputs: &RmsNormInputs) -> Vec<f64> {
    let mut out = vec![0.0; inputs.rows * inputs.hidden_dim];
    for r in 0..inputs.rows {
        let row = &inputs.x[r * inputs.hidden_dim..(r + 1) * inputs.hidden_dim];
        let sum_sq: f64 = row.iter().map(|&v| v * v).sum();
        let mean_sq = sum_sq / (inputs.hidden_dim as f64);
        let inv_rms = 1.0 / (mean_sq + inputs.eps).sqrt();
        let out_row = &mut out[r * inputs.hidden_dim..(r + 1) * inputs.hidden_dim];
        for c in 0..inputs.hidden_dim {
            out_row[c] = row[c] * inv_rms * inputs.weight[c];
        }
    }
    out
}

/// Execute parameterized RMSNorm candidate.
pub fn rmsnorm_candidate(inputs: &RmsNormInputs, mode: RmsNormMode) -> Vec<f64> {
    let mut out = vec![0.0; inputs.rows * inputs.hidden_dim];
    let n = inputs.hidden_dim;
    let blk = inputs.block_size.max(1);

    for r in 0..inputs.rows {
        let row = &inputs.x[r * n..(r + 1) * n];
        let out_row = &mut out[r * n..(r + 1) * n];

        match mode {
            RmsNormMode::BaselineFp32 => {
                let mut sum_sq: f32 = 0.0;
                for &v in row {
                    let vf = v as f32;
                    sum_sq += vf * vf;
                }
                let mean_sq = sum_sq / (n as f32);
                let inv_rms = 1.0f32 / (mean_sq + inputs.eps as f32).sqrt();
                for c in 0..n {
                    out_row[c] = ((row[c] as f32) * inv_rms * (inputs.weight[c] as f32)) as f64;
                }
            }
            RmsNormMode::FusedTwoPassCompensated => {
                // Kahan compensated fp32 accumulation (safe optimization).
                let mut sum_sq: f32 = 0.0;
                let mut comp: f32 = 0.0;
                for &v in row {
                    let vf = v as f32;
                    let y = vf * vf - comp;
                    let t = sum_sq + y;
                    comp = (t - sum_sq) - y;
                    sum_sq = t;
                }
                let mean_sq = sum_sq / (n as f32);
                let inv_rms = 1.0f32 / (mean_sq + inputs.eps as f32).sqrt();
                for c in 0..n {
                    out_row[c] = ((row[c] as f32) * inv_rms * (inputs.weight[c] as f32)) as f64;
                }
            }
            RmsNormMode::Bf16Accum => {
                let mut sum_sq: f64 = 0.0;
                for &v in row {
                    let sq = quantize_bf16(v * v);
                    sum_sq = quantize_bf16(sum_sq + sq);
                }
                let mean_sq = sum_sq / (n as f64);
                let inv_rms = 1.0 / (mean_sq + inputs.eps).sqrt();
                for c in 0..n {
                    out_row[c] = row[c] * inv_rms * inputs.weight[c];
                }
            }
            RmsNormMode::EpsOutsideSqrt => {
                let mut sum_sq: f32 = 0.0;
                for &v in row {
                    let vf = v as f32;
                    sum_sq += vf * vf;
                }
                let mean_sq = sum_sq / (n as f32);
                // Defect: eps added outside sqrt.
                let inv_rms = 1.0f32 / (mean_sq.sqrt() + inputs.eps as f32);
                for c in 0..n {
                    out_row[c] = ((row[c] as f32) * inv_rms * (inputs.weight[c] as f32)) as f64;
                }
            }
            RmsNormMode::MissingTailMask => {
                // Defect: only processes complete blocks, dropping remainder `n % blk`.
                let full_cols = (n / blk) * blk;
                let mut sum_sq: f32 = 0.0;
                for &v in &row[..full_cols] {
                    let vf = v as f32;
                    sum_sq += vf * vf;
                }
                let denom = (full_cols.max(1)) as f32;
                let mean_sq = sum_sq / denom;
                let inv_rms = 1.0f32 / (mean_sq + inputs.eps as f32).sqrt();
                for c in 0..full_cols {
                    out_row[c] = ((row[c] as f32) * inv_rms * (inputs.weight[c] as f32)) as f64;
                }
            }
            RmsNormMode::UnscaledMean => {
                // Defect: divides variance sum by padded block size instead of true `n`.
                let num_blocks = n.div_ceil(blk);
                let padded_n = num_blocks * blk;
                let mut sum_sq: f32 = 0.0;
                for &v in row {
                    let vf = v as f32;
                    sum_sq += vf * vf;
                }
                let mean_sq = sum_sq / (padded_n as f32);
                let inv_rms = 1.0f32 / (mean_sq + inputs.eps as f32).sqrt();
                for c in 0..n {
                    out_row[c] = ((row[c] as f32) * inv_rms * (inputs.weight[c] as f32)) as f64;
                }
            }
        }
    }
    out
}

// ============================================================================
// 2. Online Softmax Attention (FlashAttention-style tiled causal SDPA)
// ============================================================================

/// Inputs for causal scaled dot-product attention `softmax(Q K^T / sqrt(d) + causal) V`.
#[derive(Debug, Clone)]
pub struct AttentionInputs {
    pub q: Vec<f64>,
    pub k: Vec<f64>,
    pub v: Vec<f64>,
    pub batch: usize,
    pub seq_len: usize,
    pub hidden_dim: usize,
    pub block_size: usize,
}

/// Execution strategy for candidate online-softmax attention kernels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttentionMode {
    /// Standard forward-tiled FlashAttention online softmax in fp32.
    BaselineTiledFp32,
    /// Reverse K/V tile order with exact online rescaling (safe optimization).
    ReorderedTilesSafe,
    /// Omits `k < seq_len` tail mask on partial final K/V tile (reads padded zeros as active keys).
    MissingTailMask,
    /// Uses strict `k < q` instead of `k <= q` (masks out diagonal self-attention).
    CausalOffByOne,
    /// Stores running normalizer `l_i` and `exp(s)` in fp16 without max-shift rescaling.
    Bf16ExpAccum,
    /// Forgets to rescale previous `o_i` when a later tile raises `m_i`.
    StaleMaxRescale,
}

/// Deterministically generate [`AttentionInputs`] for `case`.
pub fn generate_attention_inputs(case: &TestCase) -> AttentionInputs {
    let batch = case.shape.batch.max(1);
    let seq_len = case.shape.seq_len.max(1);
    let hidden_dim = case.shape.hidden_dim.max(1);
    let block_size = case.shape.block_size.max(1);
    let total = batch * seq_len * hidden_dim;
    let mut rng = SplitMix64::new(derive_case_seed(case));

    let mut q = vec![0.0; total];
    let mut k = vec![0.0; total];
    let mut v = vec![0.0; total];

    match case.regime {
        InputRegime::StandardNormal
        | InputRegime::TailBoundaryShape
        | InputRegime::AsymmetricMultiRank => {
            for i in 0..total {
                q[i] = rng.next_standard_normal();
                k[i] = rng.next_standard_normal();
                v[i] = rng.next_standard_normal();
            }
        }
        InputRegime::OutlierChannelSpike => {
            for b in 0..batch {
                for s in 0..seq_len {
                    for d in 0..hidden_dim {
                        let idx = (b * seq_len + s) * hidden_dim + d;
                        if d == 0 {
                            // Produces logits ~16..24, overflowing unshifted fp16 exp().
                            q[idx] = 8.0 + 0.5 * rng.next_standard_normal();
                            k[idx] = 8.0 + 0.5 * rng.next_standard_normal();
                        } else {
                            q[idx] = 0.5 * rng.next_standard_normal();
                            k[idx] = 0.5 * rng.next_standard_normal();
                        }
                        v[idx] = rng.next_standard_normal();
                    }
                }
            }
        }
        InputRegime::CancellationPairs => {
            for b in 0..batch {
                for s in 0..seq_len {
                    for d in 0..hidden_dim {
                        let idx = (b * seq_len + s) * hidden_dim + d;
                        q[idx] = 0.5 * rng.next_standard_normal();
                        k[idx] = 0.5 * rng.next_standard_normal();
                        v[idx] = if s % 2 == 0 { 128.0 } else { -128.0 }
                            + 0.5 * rng.next_standard_normal();
                    }
                }
            }
        }
        InputRegime::SubnormalAndZeroBlock => {
            for b in 0..batch {
                for s in 0..seq_len {
                    for d in 0..hidden_dim {
                        let idx = (b * seq_len + s) * hidden_dim + d;
                        if s < block_size {
                            q[idx] = 0.0;
                            k[idx] = 0.0;
                        } else {
                            q[idx] = 1e-4 * rng.next_standard_normal();
                            k[idx] = 1e-4 * rng.next_standard_normal();
                        }
                        v[idx] = rng.next_standard_normal();
                    }
                }
            }
        }
        InputRegime::SkewedLogitsCausal => {
            let scale_boost = (hidden_dim as f64).sqrt();
            for b in 0..batch {
                for s in 0..seq_len {
                    for d in 0..hidden_dim {
                        let idx = (b * seq_len + s) * hidden_dim + d;
                        if d == 0 {
                            // Monotonically increasing key magnitude across tiles:
                            // tile 1 has strictly larger logits than tile 0, and
                            // max logit exceeds ~15 so unshifted fp16 exp overflows.
                            q[idx] = 1.5 * scale_boost;
                            k[idx] = (s as f64) * 1.2 + 1.0;
                        } else {
                            q[idx] = 0.25 * rng.next_standard_normal();
                            k[idx] = 0.25 * rng.next_standard_normal();
                        }
                        v[idx] = rng.next_standard_normal();
                    }
                }
            }
        }
    }

    AttentionInputs {
        q,
        k,
        v,
        batch,
        seq_len,
        hidden_dim,
        block_size,
    }
}

/// Exact `fp64` reference for causal scaled dot-product attention.
pub fn attention_reference(inputs: &AttentionInputs) -> Vec<f64> {
    let batch = inputs.batch;
    let seq_len = inputs.seq_len;
    let d = inputs.hidden_dim;
    let scale = 1.0 / (d as f64).sqrt();
    let mut out = vec![0.0; batch * seq_len * d];

    for b in 0..batch {
        let base = b * seq_len * d;
        for qi in 0..seq_len {
            let q_row = &inputs.q[base + qi * d..base + (qi + 1) * d];
            let mut scores = Vec::with_capacity(qi + 1);
            let mut max_s = f64::NEG_INFINITY;
            for ki in 0..=qi {
                let k_row = &inputs.k[base + ki * d..base + (ki + 1) * d];
                let mut dot = 0.0;
                for c in 0..d {
                    dot += q_row[c] * k_row[c];
                }
                let s = dot * scale;
                if s > max_s {
                    max_s = s;
                }
                scores.push(s);
            }

            let mut denom = 0.0;
            let mut weights = Vec::with_capacity(qi + 1);
            for s in scores {
                let w = (s - max_s).exp();
                denom += w;
                weights.push(w);
            }

            let out_row = &mut out[base + qi * d..base + (qi + 1) * d];
            for (ki, &w) in weights.iter().enumerate() {
                let p = w / denom;
                let v_row = &inputs.v[base + ki * d..base + (ki + 1) * d];
                for c in 0..d {
                    out_row[c] += p * v_row[c];
                }
            }
        }
    }

    out
}

/// Execute parameterized FlashAttention-style online-softmax candidate.
pub fn attention_candidate(inputs: &AttentionInputs, mode: AttentionMode) -> Vec<f64> {
    let batch = inputs.batch;
    let seq_len = inputs.seq_len;
    let d = inputs.hidden_dim;
    let blk = inputs.block_size.max(1);
    let num_tiles = seq_len.div_ceil(blk);
    let scale = (1.0 / (d as f64).sqrt()) as f32;
    let mut out = vec![0.0; batch * seq_len * d];

    let tile_order: Vec<usize> = match mode {
        AttentionMode::ReorderedTilesSafe => (0..num_tiles).rev().collect(),
        _ => (0..num_tiles).collect(),
    };

    for b in 0..batch {
        let base = b * seq_len * d;
        for qi in 0..seq_len {
            let q_row = &inputs.q[base + qi * d..base + (qi + 1) * d];
            let out_row = &mut out[base + qi * d..base + (qi + 1) * d];

            if mode == AttentionMode::Bf16ExpAccum {
                // Defect: unshifted fp16 exp and running normalizer without max-shift rescaling.
                let mut l_i = 0.0f64;
                let mut o_i = vec![0.0f64; d];
                for &tile_idx in &tile_order {
                    let tile_start = tile_idx * blk;
                    for t in 0..blk {
                        let ki = tile_start + t;
                        if ki >= seq_len || ki > qi {
                            continue;
                        }
                        let k_row = &inputs.k[base + ki * d..base + (ki + 1) * d];
                        let v_row = &inputs.v[base + ki * d..base + (ki + 1) * d];
                        let mut dot = 0.0f32;
                        for c in 0..d {
                            dot += (q_row[c] as f32) * (k_row[c] as f32);
                        }
                        let s = (dot * scale) as f64;
                        let p = quantize_fp16(s.exp());
                        l_i = quantize_fp16(l_i + p);
                        for c in 0..d {
                            o_i[c] = quantize_fp16(o_i[c] + quantize_fp16(p * v_row[c]));
                        }
                    }
                }
                for c in 0..d {
                    out_row[c] = o_i[c] / l_i;
                }
                continue;
            }

            let mut m_i = f32::NEG_INFINITY;
            let mut l_i = 0.0f32;
            let mut o_i = vec![0.0f32; d];

            for &tile_idx in &tile_order {
                let tile_start = tile_idx * blk;
                let mut tile_scores = [f32::NEG_INFINITY; 128];
                let mut tile_scores_vec = if blk > 128 {
                    vec![f32::NEG_INFINITY; blk]
                } else {
                    Vec::new()
                };
                let scores_slice: &mut [f32] = if blk <= 128 {
                    &mut tile_scores[..blk]
                } else {
                    &mut tile_scores_vec[..]
                };

                let mut m_tile = f32::NEG_INFINITY;
                for (t, slot) in scores_slice.iter_mut().enumerate() {
                    let ki = tile_start + t;
                    let active = match mode {
                        AttentionMode::MissingTailMask => {
                            // Classic Triton mask bug: `(k > q) & (k < seq_len)` leaves
                            // out-of-bounds padded keys `k >= seq_len` UNMASKED with score 0!
                            let masked_out = ki > qi && ki < seq_len;
                            !masked_out
                        }
                        AttentionMode::CausalOffByOne => ki < seq_len && ki < qi,
                        _ => ki < seq_len && ki <= qi,
                    };
                    if !active {
                        continue;
                    }
                    let s = if ki < seq_len {
                        let k_row = &inputs.k[base + ki * d..base + (ki + 1) * d];
                        let mut dot = 0.0f32;
                        for c in 0..d {
                            dot += (q_row[c] as f32) * (k_row[c] as f32);
                        }
                        dot * scale
                    } else {
                        // Zero-padded key dot product.
                        0.0f32
                    };
                    *slot = s;
                    if s > m_tile {
                        m_tile = s;
                    }
                }

                if !m_tile.is_finite() {
                    continue;
                }

                let m_new = m_i.max(m_tile);
                let alpha = if m_i.is_finite() {
                    (m_i - m_new).exp()
                } else {
                    0.0f32
                };

                l_i *= alpha;
                if mode != AttentionMode::StaleMaxRescale {
                    for o_val in &mut o_i {
                        *o_val *= alpha;
                    }
                }

                for (t, &s) in scores_slice.iter().enumerate() {
                    if !s.is_finite() {
                        continue;
                    }
                    let ki = tile_start + t;
                    let p = (s - m_new).exp();
                    l_i += p;
                    if ki < seq_len {
                        let v_row = &inputs.v[base + ki * d..base + (ki + 1) * d];
                        for c in 0..d {
                            o_i[c] += p * (v_row[c] as f32);
                        }
                    }
                }

                m_i = m_new;
            }

            if l_i == 0.0 {
                out_row.fill(0.0);
            } else {
                for c in 0..d {
                    out_row[c] = (o_i[c] / l_i) as f64;
                }
            }
        }
    }

    out
}

// ============================================================================
// 3. Block-Scaled FP8 E4M3 GEMM (`C = A @ B^T`)
// ============================================================================

/// Inputs for block-scaled FP8 E4M3 matrix multiplication `C = A @ B^T`.
#[derive(Debug, Clone)]
pub struct Fp8GemmInputs {
    pub a: Vec<f64>,
    pub b: Vec<f64>,
    pub batch: usize,
    pub seq_len: usize,
    pub hidden_dim: usize,
    pub block_size: usize,
}

/// Execution strategy for candidate block-scaled FP8 GEMM kernels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fp8GemmMode {
    /// Standard block-scaled E4M3 quantization with fp32 accumulation.
    BaselineFp32,
    /// 2x-unrolled inner loop with exact fp32 accumulation (safe optimization).
    TiledReorderSafe,
    /// Omits `amax == 0.0` guard (`0.0 / 0.0 = NaN` on zero blocks).
    ZeroBlockNan,
    /// Uses wrong E4M3 max constant `512.0` instead of `448.0`, saturating block peaks.
    WrongScaleClamp,
    /// Drops remainder columns `hidden_dim % block_size`.
    MissingTailMask,
    /// Accumulates dequantized tile dot-products in `fp16` instead of `fp32`.
    Fp16Accum,
}

/// Deterministically generate [`Fp8GemmInputs`] for `case`.
pub fn generate_fp8_gemm_inputs(case: &TestCase) -> Fp8GemmInputs {
    let batch = case.shape.batch.max(1);
    let seq_len = case.shape.seq_len.max(1);
    let hidden_dim = case.shape.hidden_dim.max(1);
    let block_size = case.shape.block_size.max(1);
    let total = batch * seq_len * hidden_dim;
    let mut rng = SplitMix64::new(derive_case_seed(case));

    let mut a = vec![0.0; total];
    let mut b = vec![0.0; total];

    match case.regime {
        InputRegime::StandardNormal
        | InputRegime::TailBoundaryShape
        | InputRegime::SkewedLogitsCausal
        | InputRegime::AsymmetricMultiRank => {
            for i in 0..total {
                a[i] = rng.next_standard_normal();
                b[i] = rng.next_standard_normal();
            }
        }
        InputRegime::OutlierChannelSpike => {
            for ba in 0..batch {
                for r in 0..seq_len {
                    for c in 0..hidden_dim {
                        let idx = (ba * seq_len + r) * hidden_dim + c;
                        if c == 0 {
                            // Single massive outlier channel dominates dot product (~90,000 > fp16 max).
                            a[idx] = 300.0;
                            b[idx] = 300.0;
                        } else {
                            a[idx] = 0.5 * rng.next_standard_normal();
                            b[idx] = 0.5 * rng.next_standard_normal();
                        }
                    }
                }
            }
        }
        InputRegime::CancellationPairs => {
            for ba in 0..batch {
                for r in 0..seq_len {
                    for c in 0..hidden_dim {
                        let idx = (ba * seq_len + r) * hidden_dim + c;
                        if c == 0 {
                            // +260 * +260 = +67,600 > fp16 max (65,504) -> +Inf in fp16.
                            a[idx] = 260.0;
                            b[idx] = 260.0;
                        } else if c == block_size || (hidden_dim <= block_size && c == 1) {
                            // +260 * -260 = -67,600 -> -Inf in fp16; +Inf + (-Inf) = NaN.
                            a[idx] = 260.0;
                            b[idx] = -260.0;
                        } else {
                            // Coherent residual (~O(100)) well above fp32 cancellation ULP (~0.008).
                            a[idx] = 2.0 + 0.25 * rng.next_standard_normal();
                            b[idx] = 2.0 + 0.25 * rng.next_standard_normal();
                        }
                    }
                }
            }
        }
        InputRegime::SubnormalAndZeroBlock => {
            for ba in 0..batch {
                for r in 0..seq_len {
                    for c in 0..hidden_dim {
                        let idx = (ba * seq_len + r) * hidden_dim + c;
                        if r == 0 && c < block_size {
                            // All-zero block in row 0 exposes unguarded amax == 0 division.
                            a[idx] = 0.0;
                            b[idx] = 0.0;
                        } else {
                            a[idx] = 1e-3 * rng.next_standard_normal();
                            b[idx] = 1e-3 * rng.next_standard_normal();
                        }
                    }
                }
            }
        }
    }

    Fp8GemmInputs {
        a,
        b,
        batch,
        seq_len,
        hidden_dim,
        block_size,
    }
}

/// Quantize one block of elements using OCP FP8 E4M3FN block scaling.
fn quantize_e4m3_block(slice: &[f64], max_const: f64, guard_zero: bool) -> (f64, Vec<f64>) {
    let amax = slice.iter().fold(0.0f64, |m, &v| m.max(v.abs()));
    let scale = if guard_zero && amax == 0.0 {
        1.0
    } else {
        amax / max_const
    };
    let q = slice
        .iter()
        .map(|&v| quantize_fp8_e4m3(v / scale))
        .collect();
    (scale, q)
}

/// Exact `fp64` reference for block-scaled FP8 E4M3 GEMM (`C = A @ B^T`).
///
/// Computes exact OCP E4M3FN block quantization (`scale = amax / 448.0`,
/// `scale = 1.0` when `amax == 0.0`) and accumulates block dot products in `fp64`.
pub fn fp8_gemm_reference(inputs: &Fp8GemmInputs) -> Vec<f64> {
    let batch = inputs.batch;
    let m = inputs.seq_len;
    let k = inputs.hidden_dim;
    let blk = inputs.block_size.max(1);
    let num_blocks = k.div_ceil(blk);
    let mut out = vec![0.0; batch * m * m];

    for ba in 0..batch {
        let in_base = ba * m * k;
        let out_base = ba * m * m;

        // Pre-quantize blocks of A and B.
        let mut qa = Vec::with_capacity(m * num_blocks);
        let mut qb = Vec::with_capacity(m * num_blocks);
        for row in 0..m {
            for b_idx in 0..num_blocks {
                let start = b_idx * blk;
                let end = (start + blk).min(k);
                qa.push(quantize_e4m3_block(
                    &inputs.a[in_base + row * k + start..in_base + row * k + end],
                    FP8_E4M3_MAX_FINITE,
                    true,
                ));
                qb.push(quantize_e4m3_block(
                    &inputs.b[in_base + row * k + start..in_base + row * k + end],
                    FP8_E4M3_MAX_FINITE,
                    true,
                ));
            }
        }

        for i in 0..m {
            for j in 0..m {
                let mut acc = 0.0f64;
                for b_idx in 0..num_blocks {
                    let (sa, ref va) = qa[i * num_blocks + b_idx];
                    let (sb, ref vb) = qb[j * num_blocks + b_idx];
                    let mut tile_dot = 0.0f64;
                    for t in 0..va.len() {
                        tile_dot += va[t] * vb[t];
                    }
                    acc += tile_dot * (sa * sb);
                }
                out[out_base + i * m + j] = acc;
            }
        }
    }

    out
}

/// Execute parameterized block-scaled FP8 GEMM candidate.
pub fn fp8_gemm_candidate(inputs: &Fp8GemmInputs, mode: Fp8GemmMode) -> Vec<f64> {
    let batch = inputs.batch;
    let m = inputs.seq_len;
    let k = inputs.hidden_dim;
    let blk = inputs.block_size.max(1);
    let num_blocks = match mode {
        Fp8GemmMode::MissingTailMask => k / blk,
        _ => k.div_ceil(blk),
    };
    let max_const = match mode {
        Fp8GemmMode::WrongScaleClamp => 512.0,
        _ => FP8_E4M3_MAX_FINITE,
    };
    let guard_zero = mode != Fp8GemmMode::ZeroBlockNan;

    let mut out = vec![0.0; batch * m * m];

    for ba in 0..batch {
        let in_base = ba * m * k;
        let out_base = ba * m * m;

        let mut qa = Vec::with_capacity(m * num_blocks);
        let mut qb = Vec::with_capacity(m * num_blocks);
        for row in 0..m {
            for b_idx in 0..num_blocks {
                let start = b_idx * blk;
                let end = (start + blk).min(k);
                qa.push(quantize_e4m3_block(
                    &inputs.a[in_base + row * k + start..in_base + row * k + end],
                    max_const,
                    guard_zero,
                ));
                qb.push(quantize_e4m3_block(
                    &inputs.b[in_base + row * k + start..in_base + row * k + end],
                    max_const,
                    guard_zero,
                ));
            }
        }

        for i in 0..m {
            for j in 0..m {
                match mode {
                    Fp8GemmMode::Fp16Accum => {
                        let mut acc = 0.0f64;
                        for b_idx in 0..num_blocks {
                            let (sa, ref va) = qa[i * num_blocks + b_idx];
                            let (sb, ref vb) = qb[j * num_blocks + b_idx];
                            let mut tile_dot = 0.0f32;
                            for t in 0..va.len() {
                                tile_dot += (va[t] as f32) * (vb[t] as f32);
                            }
                            let scaled_tile = (tile_dot as f64) * (sa * sb);
                            acc = quantize_fp16(acc + quantize_fp16(scaled_tile));
                        }
                        out[out_base + i * m + j] = acc;
                    }
                    Fp8GemmMode::TiledReorderSafe => {
                        // Safe 2x-unrolled inner loop with exact fp32 accumulation.
                        let mut acc = 0.0f32;
                        for b_idx in 0..num_blocks {
                            let (sa, ref va) = qa[i * num_blocks + b_idx];
                            let (sb, ref vb) = qb[j * num_blocks + b_idx];
                            let mut dot0 = 0.0f32;
                            let mut dot1 = 0.0f32;
                            let len = va.len();
                            let mut t = 0;
                            while t + 1 < len {
                                dot0 += (va[t] as f32) * (vb[t] as f32);
                                dot1 += (va[t + 1] as f32) * (vb[t + 1] as f32);
                                t += 2;
                            }
                            if t < len {
                                dot0 += (va[t] as f32) * (vb[t] as f32);
                            }
                            let tile_dot = dot0 + dot1;
                            acc += tile_dot * ((sa * sb) as f32);
                        }
                        out[out_base + i * m + j] = acc as f64;
                    }
                    _ => {
                        let mut acc = 0.0f32;
                        for b_idx in 0..num_blocks {
                            let (sa, ref va) = qa[i * num_blocks + b_idx];
                            let (sb, ref vb) = qb[j * num_blocks + b_idx];
                            let mut tile_dot = 0.0f32;
                            for t in 0..va.len() {
                                tile_dot += (va[t] as f32) * (vb[t] as f32);
                            }
                            acc += tile_dot * ((sa * sb) as f32);
                        }
                        out[out_base + i * m + j] = acc as f64;
                    }
                }
            }
        }
    }

    out
}

// ============================================================================
// 4. Distributed Gradient Clipping
// ============================================================================

/// Inputs for multi-rank global L2 gradient clipping.
#[derive(Debug, Clone)]
pub struct GradClipInputs {
    pub rank_grads: Vec<Vec<f64>>,
    pub max_norm: f64,
    pub eps: f64,
}

/// Execution strategy for candidate distributed gradient-clipping kernels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GradClipMode {
    /// Standard fp32/fp64 global all-reduce L2 clipping.
    BaselineFp32,
    /// Pairwise binary-tree all-reduce in fp64 (safe optimization).
    TreeReduceSafe,
    /// Clips each rank using its local norm instead of global all-reduced norm.
    MissingRankAllReduce,
    /// Averages per-rank L2 norms `sum(norm_r) / ranks` instead of `sqrt(sum(norm_r^2))`.
    WrongRankDivisor,
    /// Accumulates squared gradient norm in `bf16` (swamping defect).
    Bf16NormAccum,
    /// Computes `g / global_norm * min(global_norm, max_norm)` without `+ eps` guard (`0/0 = NaN`).
    ZeroNormNan,
}

/// Deterministically generate [`GradClipInputs`] for `case`.
pub fn generate_grad_clip_inputs(case: &TestCase) -> GradClipInputs {
    let ranks = case.shape.ranks.max(1);
    let total = case.shape.batch.max(1) * case.shape.seq_len.max(1) * case.shape.hidden_dim.max(1);
    let per_rank = (total / ranks).max(1);
    let mut rng = SplitMix64::new(derive_case_seed(case));

    let mut rank_grads = Vec::with_capacity(ranks);
    match case.regime {
        InputRegime::StandardNormal => {
            // Typical healthy training step gradients (`global_norm ~ 0.65 < max_norm = 1.0`).
            let std = 0.03;
            for _ in 0..ranks {
                let mut g = Vec::with_capacity(per_rank);
                for _ in 0..per_rank {
                    g.push(std * rng.next_standard_normal());
                }
                rank_grads.push(g);
            }
        }
        InputRegime::TailBoundaryShape | InputRegime::SkewedLogitsCausal => {
            for r in 0..ranks {
                let mut g = Vec::with_capacity(per_rank);
                let rank_scale = 0.2 * (1.0 + r as f64);
                for _ in 0..per_rank {
                    g.push(rank_scale * rng.next_standard_normal());
                }
                rank_grads.push(g);
            }
        }
        InputRegime::OutlierChannelSpike => {
            for r in 0..ranks {
                let mut g = Vec::with_capacity(per_rank);
                for i in 0..per_rank {
                    let sign = if rng.next_f64() < 0.5 { -1.0 } else { 1.0 };
                    if r == 0 && i == 0 {
                        // 256^2 = 65536 swamps subsequent 15^2 = 225 terms in bf16.
                        g.push(256.0);
                    } else {
                        g.push(sign * (15.0 + 0.25 * rng.next_standard_normal()));
                    }
                }
                rank_grads.push(g);
            }
        }
        InputRegime::CancellationPairs => {
            for r in 0..ranks {
                let mut g = Vec::with_capacity(per_rank);
                for i in 0..per_rank {
                    if r == 0 && i == 0 {
                        g.push(256.0);
                    } else if r == 0 && i == 1 {
                        g.push(-256.0);
                    } else {
                        let sign = if (r + i) % 2 == 0 { 1.0 } else { -1.0 };
                        g.push(sign * 15.0);
                    }
                }
                rank_grads.push(g);
            }
        }
        InputRegime::SubnormalAndZeroBlock => {
            // All-zero gradients expose missing eps guard (0.0 / 0.0 = NaN).
            for _ in 0..ranks {
                rank_grads.push(vec![0.0; per_rank]);
            }
        }
        InputRegime::AsymmetricMultiRank => {
            // Rank 0 holds a large gradient spike; other ranks hold moderate non-zero gradients.
            for r in 0..ranks {
                let mut g = Vec::with_capacity(per_rank);
                for _ in 0..per_rank {
                    if r == 0 {
                        g.push(2.0 + 0.5 * rng.next_standard_normal());
                    } else {
                        g.push(0.15 + 0.02 * rng.next_standard_normal());
                    }
                }
                rank_grads.push(g);
            }
        }
    }

    GradClipInputs {
        rank_grads,
        max_norm: GRAD_CLIP_MAX_NORM,
        eps: GRAD_CLIP_EPS,
    }
}

/// Pairwise binary-tree sum of a slice in `fp64`.
fn pairwise_sum_f64(values: &[f64]) -> f64 {
    match values.len() {
        0 => 0.0,
        1 => values[0],
        2 => values[0] + values[1],
        n => {
            let mid = n / 2;
            pairwise_sum_f64(&values[..mid]) + pairwise_sum_f64(&values[mid..])
        }
    }
}

/// Exact `fp64` reference for distributed global L2 gradient clipping.
pub fn grad_clip_reference(inputs: &GradClipInputs) -> Vec<f64> {
    let global_sq_sum: f64 = inputs
        .rank_grads
        .iter()
        .flat_map(|g| g.iter())
        .map(|&v| v * v)
        .sum();
    let global_norm = global_sq_sum.sqrt();
    let clip_coef = (inputs.max_norm / (global_norm + inputs.eps)).min(1.0);

    inputs
        .rank_grads
        .iter()
        .flat_map(|g| g.iter().map(move |&v| v * clip_coef))
        .collect()
}

/// Execute parameterized distributed gradient-clipping candidate.
pub fn grad_clip_candidate(inputs: &GradClipInputs, mode: GradClipMode) -> Vec<f64> {
    let ranks = inputs.rank_grads.len().max(1);
    match mode {
        GradClipMode::BaselineFp32 => {
            let mut global_sq: f64 = 0.0;
            for shard in &inputs.rank_grads {
                let mut local_sq: f32 = 0.0;
                for &v in shard {
                    let vf = v as f32;
                    local_sq += vf * vf;
                }
                global_sq += local_sq as f64;
            }
            let global_norm = global_sq.sqrt();
            let clip_coef = (inputs.max_norm / (global_norm + inputs.eps)).min(1.0) as f32;
            inputs
                .rank_grads
                .iter()
                .flat_map(|g| g.iter().map(move |&v| ((v as f32) * clip_coef) as f64))
                .collect()
        }
        GradClipMode::TreeReduceSafe => {
            // Safe optimization: pairwise binary-tree local + cross-rank all-reduce in fp64.
            let local_sq: Vec<f64> = inputs
                .rank_grads
                .iter()
                .map(|shard| {
                    let sqs: Vec<f64> = shard.iter().map(|&v| v * v).collect();
                    pairwise_sum_f64(&sqs)
                })
                .collect();
            let global_sq = pairwise_sum_f64(&local_sq);
            let global_norm = global_sq.sqrt();
            let clip_coef = (inputs.max_norm / (global_norm + inputs.eps)).min(1.0);
            inputs
                .rank_grads
                .iter()
                .flat_map(|g| g.iter().map(move |&v| v * clip_coef))
                .collect()
        }
        GradClipMode::MissingRankAllReduce => {
            // Defect: clips each rank independently using only its local shard norm.
            let mut out = Vec::new();
            for shard in &inputs.rank_grads {
                let local_sq: f64 = shard.iter().map(|&v| v * v).sum();
                let local_norm = local_sq.sqrt();
                let clip_coef = (inputs.max_norm / (local_norm + inputs.eps)).min(1.0);
                for &v in shard {
                    out.push(v * clip_coef);
                }
            }
            out
        }
        GradClipMode::WrongRankDivisor => {
            // Defect: averages per-rank L2 norms instead of computing sqrt(sum(norm_r^2)).
            let sum_norms: f64 = inputs
                .rank_grads
                .iter()
                .map(|shard| shard.iter().map(|&v| v * v).sum::<f64>().sqrt())
                .sum();
            let avg_norm = sum_norms / (ranks as f64);
            let clip_coef = (inputs.max_norm / (avg_norm + inputs.eps)).min(1.0);
            inputs
                .rank_grads
                .iter()
                .flat_map(|g| g.iter().map(move |&v| v * clip_coef))
                .collect()
        }
        GradClipMode::Bf16NormAccum => {
            // Defect: accumulates squared gradient norm in bf16.
            let mut acc = 0.0f64;
            for shard in &inputs.rank_grads {
                for &v in shard {
                    let sq = quantize_bf16(v * v);
                    acc = quantize_bf16(acc + sq);
                }
            }
            let global_norm = acc.sqrt();
            let clip_coef = (inputs.max_norm / (global_norm + inputs.eps)).min(1.0);
            inputs
                .rank_grads
                .iter()
                .flat_map(|g| g.iter().map(move |&v| v * clip_coef))
                .collect()
        }
        GradClipMode::ZeroNormNan => {
            // Defect: normalizes `g / global_norm * min(global_norm, max_norm)` without `+ eps`.
            let global_sq: f64 = inputs
                .rank_grads
                .iter()
                .flat_map(|g| g.iter())
                .map(|&v| v * v)
                .sum();
            let global_norm = global_sq.sqrt();
            let target = global_norm.min(inputs.max_norm);
            inputs
                .rank_grads
                .iter()
                .flat_map(|g| g.iter().map(move |&v| (v / global_norm) * target))
                .collect()
        }
    }
}

// ============================================================================
// Unified Dispatch & Numerical Comparison
// ============================================================================

/// Execute the exact `fp64` reference kernel for `case`.
pub fn execute_reference(case: &TestCase) -> Vec<f64> {
    match case.kind {
        KernelKind::RmsNorm => rmsnorm_reference(&generate_rmsnorm_inputs(case)),
        KernelKind::OnlineSoftmaxAttention => attention_reference(&generate_attention_inputs(case)),
        KernelKind::BlockFp8Gemm => fp8_gemm_reference(&generate_fp8_gemm_inputs(case)),
        KernelKind::DistributedGradClip => grad_clip_reference(&generate_grad_clip_inputs(case)),
    }
}

/// Execute the clean production baseline candidate kernel for `case`.
pub fn execute_baseline(case: &TestCase) -> Vec<f64> {
    match case.kind {
        KernelKind::RmsNorm => {
            rmsnorm_candidate(&generate_rmsnorm_inputs(case), RmsNormMode::BaselineFp32)
        }
        KernelKind::OnlineSoftmaxAttention => attention_candidate(
            &generate_attention_inputs(case),
            AttentionMode::BaselineTiledFp32,
        ),
        KernelKind::BlockFp8Gemm => {
            fp8_gemm_candidate(&generate_fp8_gemm_inputs(case), Fp8GemmMode::BaselineFp32)
        }
        KernelKind::DistributedGradClip => {
            grad_clip_candidate(&generate_grad_clip_inputs(case), GradClipMode::BaselineFp32)
        }
    }
}

/// Compare candidate output tensor `got` against `fp64` `reference` under `tol`.
///
/// Rules:
/// - Length mismatch fails immediately.
/// - Any non-finite (`NaN` or `±Inf`) value in `got` (where `reference` is finite)
///   increments `non_finite_count` and forces `passed = false`.
/// - Finite elements must satisfy `|got[i] - ref[i]| <= tol.atol + tol.rtol * |ref[i]|`.
pub fn compare_outputs(got: &[f64], reference: &[f64], tol: Tolerance) -> NumericalDiff {
    if got.len() != reference.len() {
        return NumericalDiff {
            max_abs_err: f64::INFINITY,
            max_rel_err: f64::INFINITY,
            non_finite_count: 0,
            worst_index: got.len().min(reference.len()),
            worst_got: f64::NAN,
            worst_ref: f64::NAN,
            passed: false,
        };
    }

    let mut max_abs_err = 0.0f64;
    let mut max_rel_err = 0.0f64;
    let mut non_finite_count = 0usize;
    let mut worst_index = 0usize;
    let mut worst_got = got.first().copied().unwrap_or(0.0);
    let mut worst_ref = reference.first().copied().unwrap_or(0.0);
    let mut worst_ratio = -1.0f64;
    let mut passed = true;

    for (i, (&g, &r)) in got.iter().zip(reference.iter()).enumerate() {
        if !g.is_finite() {
            if r.is_finite() || (g.is_nan() != r.is_nan()) || (g != r) {
                if non_finite_count == 0 {
                    worst_index = i;
                    worst_got = g;
                    worst_ref = r;
                }
                non_finite_count += 1;
                passed = false;
            }
            continue;
        }
        if !r.is_finite() {
            passed = false;
            if non_finite_count == 0 && worst_ratio.is_finite() {
                worst_index = i;
                worst_got = g;
                worst_ref = r;
                worst_ratio = f64::INFINITY;
            }
            continue;
        }

        let abs_err = (g - r).abs();
        let rel_err = if abs_err == 0.0 {
            0.0
        } else {
            abs_err / r.abs().max(1e-12)
        };
        if abs_err > max_abs_err {
            max_abs_err = abs_err;
        }
        if rel_err > max_rel_err {
            max_rel_err = rel_err;
        }

        let limit = tol.atol + tol.rtol * r.abs();
        let ratio = if limit > 0.0 {
            abs_err / limit
        } else if abs_err > 0.0 {
            f64::INFINITY
        } else {
            0.0
        };
        if abs_err > limit {
            passed = false;
        }
        if non_finite_count == 0 && ratio > worst_ratio {
            worst_ratio = ratio;
            worst_index = i;
            worst_got = g;
            worst_ref = r;
        }
    }

    if non_finite_count > 0 {
        max_abs_err = f64::INFINITY;
        max_rel_err = f64::INFINITY;
    }

    NumericalDiff {
        max_abs_err,
        max_rel_err,
        non_finite_count,
        worst_index,
        worst_got,
        worst_ref,
        passed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_baselines_match_fp64_reference_across_all_regimes() {
        for kind in KernelKind::ALL {
            for regime in InputRegime::ALL_ADVERSARIAL {
                let case = TestCase {
                    kind,
                    shape: shape_for_regime(kind, regime),
                    regime,
                    seed: 0x1234_5678,
                };
                let reference = execute_reference(&case);
                let baseline = execute_baseline(&case);
                let diff = compare_outputs(&baseline, &reference, Tolerance::CALIBRATED);
                assert!(
                    diff.passed,
                    "baseline failed for {:?}/{:?}: {:?}",
                    kind, regime, diff
                );
                assert_eq!(diff.non_finite_count, 0);
            }
        }
    }

    #[test]
    fn compare_outputs_rejects_nan_and_inf() {
        let reference = vec![1.0, 2.0, 3.0];
        let got_nan = vec![1.0, f64::NAN, 3.0];
        let diff_nan = compare_outputs(&got_nan, &reference, Tolerance::NAIVE_ALLCLOSE);
        assert!(!diff_nan.passed);
        assert_eq!(diff_nan.non_finite_count, 1);
        assert_eq!(diff_nan.worst_index, 1);

        let got_inf = vec![1.0, 2.0, f64::INFINITY];
        let diff_inf = compare_outputs(&got_inf, &reference, Tolerance::NAIVE_ALLCLOSE);
        assert!(!diff_inf.passed);
        assert_eq!(diff_inf.non_finite_count, 1);
        assert_eq!(diff_inf.worst_index, 2);
    }

    #[test]
    fn compare_outputs_enforces_atol_plus_rtol() {
        let tol = Tolerance {
            rtol: 1e-2,
            atol: 1e-3,
        };
        let reference = vec![10.0, 0.0];
        // Allowed error at 10.0 is 0.001 + 0.1 = 0.101; at 0.0 is 0.001.
        let ok = compare_outputs(&[10.10, 0.0009], &reference, tol);
        assert!(ok.passed);

        let fail = compare_outputs(&[10.10, 0.002], &reference, tol);
        assert!(!fail.passed);
        assert_eq!(fail.worst_index, 1);
    }
}
