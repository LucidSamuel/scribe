//! 20-entry versioned ML workload mutant corpus (`workload-numerical-v1`).
//!
//! Contains **4 safe controls / optimizations** (1 per kernel family, must be ACCEPTED)
//! and **16 realistic harmful numerical defects** (4 per kernel family, must be REJECTED).

use serde::{Deserialize, Serialize};

use crate::kernels::{
    attention_candidate, fp8_gemm_candidate, generate_attention_inputs, generate_fp8_gemm_inputs,
    generate_grad_clip_inputs, generate_rmsnorm_inputs, grad_clip_candidate, rmsnorm_candidate,
    AttentionMode, Fp8GemmMode, GradClipMode, RmsNormMode,
};
use crate::types::{KernelKind, TestCase};

/// Version identifier of the ML workload numerical mutant corpus.
pub const CORPUS_VERSION: &str = "workload-numerical-v1";

/// Root-cause taxonomy for workload mutants (used by calibration reports and agentic triage).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BugClass {
    SafeControl,
    LowPrecisionAccumulation,
    EpsilonPlacement,
    TailMasking,
    PaddingNormalization,
    CausalMasking,
    OnlineRescaling,
    ZeroBlockDivision,
    ScaleClamping,
    MissingAllReduce,
    CrossRankReduction,
    ZeroNormDivision,
}

impl BugClass {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SafeControl => "safe_control",
            Self::LowPrecisionAccumulation => "low_precision_accumulation",
            Self::EpsilonPlacement => "epsilon_placement",
            Self::TailMasking => "tail_masking",
            Self::PaddingNormalization => "padding_normalization",
            Self::CausalMasking => "causal_masking",
            Self::OnlineRescaling => "online_rescaling",
            Self::ZeroBlockDivision => "zero_block_division",
            Self::ScaleClamping => "scale_clamping",
            Self::MissingAllReduce => "missing_all_reduce",
            Self::CrossRankReduction => "cross_rank_reduction",
            Self::ZeroNormDivision => "zero_norm_division",
        }
    }
}

/// 20-entry frontier-training kernel mutant corpus (4 safe controls + 16 harmful defects).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkloadMutant {
    // --- RMSNorm (1 safe + 4 harmful) ---
    /// Safe optimization: Kahan-compensated fp32 variance accumulation.
    RmsNormFusedTwoPassSafe,
    /// Harmful: accumulates `sum(x^2)` in `bf16` instead of `fp32`.
    RmsNormBf16Accum,
    /// Harmful: computes `1 / (sqrt(mean(x^2)) + eps)` instead of `1 / sqrt(mean(x^2) + eps)`.
    RmsNormEpsOutsideSqrt,
    /// Harmful: drops remainder elements `hidden_dim % block_size`.
    RmsNormMissingTailMask,
    /// Harmful: divides `sum(x^2)` by padded `num_blocks * block_size` instead of `hidden_dim`.
    RmsNormUnscaledMean,

    // --- OnlineSoftmaxAttention (1 safe + 4 harmful) ---
    /// Safe optimization: iterates K/V tiles in reverse order with exact online rescaling.
    FlashAttnReorderedTilesSafe,
    /// Harmful: omits `k < seq_len` mask on partial final K/V tile, reading padded zeros as active keys.
    FlashAttnMissingTailMask,
    /// Harmful: uses strict `k < q` instead of `k <= q`, masking out diagonal self-attention.
    FlashAttnCausalOffByOne,
    /// Harmful: stores running normalizer `l_i` and `exp(s)` in fp16 without max-shift rescaling.
    FlashAttnBf16ExpAccum,
    /// Harmful: forgets to rescale previous `o_i` when a later tile raises `m_i`.
    FlashAttnStaleMaxRescale,

    // --- BlockFp8Gemm (1 safe + 4 harmful) ---
    /// Safe optimization: 2x-unrolled inner loop with exact fp32 accumulation.
    Fp8GemmTiledReorderSafe,
    /// Harmful: divides block by `amax / 448.0` without guarding `amax == 0.0` (`0/0 = NaN`).
    Fp8GemmZeroBlockNan,
    /// Harmful: uses wrong E4M3 max constant `512.0` instead of `448.0`, saturating block peaks.
    Fp8GemmWrongScaleClamp,
    /// Harmful: drops remainder columns when `hidden_dim % block_size != 0`.
    Fp8GemmMissingTailMask,
    /// Harmful: accumulates dequantized tile dot-products in `fp16` instead of `fp32`.
    Fp8GemmFp16Accum,

    // --- DistributedGradClip (1 safe + 4 harmful) ---
    /// Safe optimization: pairwise binary-tree all-reduce in `fp64`.
    GradClipTreeReduceSafe,
    /// Harmful: clips each rank using its local shard norm instead of global all-reduced norm.
    GradClipMissingRankAllReduce,
    /// Harmful: averages per-rank norms `sum(norm_r) / ranks` instead of `sqrt(sum(norm_r^2))`.
    GradClipWrongRankDivisor,
    /// Harmful: accumulates squared gradient norm in `bf16`.
    GradClipBf16NormAccum,
    /// Harmful: normalizes `g / global_norm * min(global_norm, max_norm)` without `+ eps` (`0/0 = NaN`).
    GradClipZeroNormNan,
}

impl WorkloadMutant {
    /// Complete 20-entry corpus (4 safe controls + 16 harmful defects).
    pub const ALL: [Self; 20] = [
        // RMSNorm
        Self::RmsNormFusedTwoPassSafe,
        Self::RmsNormBf16Accum,
        Self::RmsNormEpsOutsideSqrt,
        Self::RmsNormMissingTailMask,
        Self::RmsNormUnscaledMean,
        // OnlineSoftmaxAttention
        Self::FlashAttnReorderedTilesSafe,
        Self::FlashAttnMissingTailMask,
        Self::FlashAttnCausalOffByOne,
        Self::FlashAttnBf16ExpAccum,
        Self::FlashAttnStaleMaxRescale,
        // BlockFp8Gemm
        Self::Fp8GemmTiledReorderSafe,
        Self::Fp8GemmZeroBlockNan,
        Self::Fp8GemmWrongScaleClamp,
        Self::Fp8GemmMissingTailMask,
        Self::Fp8GemmFp16Accum,
        // DistributedGradClip
        Self::GradClipTreeReduceSafe,
        Self::GradClipMissingRankAllReduce,
        Self::GradClipWrongRankDivisor,
        Self::GradClipBf16NormAccum,
        Self::GradClipZeroNormNan,
    ];

    /// Stable machine-readable identifier for corpus instances and reports.
    pub fn id(self) -> &'static str {
        match self {
            Self::RmsNormFusedTwoPassSafe => "rmsnorm-fused-two-pass-safe",
            Self::RmsNormBf16Accum => "rmsnorm-bf16-accum",
            Self::RmsNormEpsOutsideSqrt => "rmsnorm-eps-outside-sqrt",
            Self::RmsNormMissingTailMask => "rmsnorm-missing-tail-mask",
            Self::RmsNormUnscaledMean => "rmsnorm-unscaled-mean",
            Self::FlashAttnReorderedTilesSafe => "flash-attn-reordered-tiles-safe",
            Self::FlashAttnMissingTailMask => "flash-attn-missing-tail-mask",
            Self::FlashAttnCausalOffByOne => "flash-attn-causal-off-by-one",
            Self::FlashAttnBf16ExpAccum => "flash-attn-bf16-exp-accum",
            Self::FlashAttnStaleMaxRescale => "flash-attn-stale-max-rescale",
            Self::Fp8GemmTiledReorderSafe => "fp8-gemm-tiled-reorder-safe",
            Self::Fp8GemmZeroBlockNan => "fp8-gemm-zero-block-nan",
            Self::Fp8GemmWrongScaleClamp => "fp8-gemm-wrong-scale-clamp",
            Self::Fp8GemmMissingTailMask => "fp8-gemm-missing-tail-mask",
            Self::Fp8GemmFp16Accum => "fp8-gemm-fp16-accum",
            Self::GradClipTreeReduceSafe => "grad-clip-tree-reduce-safe",
            Self::GradClipMissingRankAllReduce => "grad-clip-missing-rank-all-reduce",
            Self::GradClipWrongRankDivisor => "grad-clip-wrong-rank-divisor",
            Self::GradClipBf16NormAccum => "grad-clip-bf16-norm-accum",
            Self::GradClipZeroNormNan => "grad-clip-zero-norm-nan",
        }
    }

    /// Look up a mutant by its stable [`id`](Self::id).
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.id() == id)
    }

    /// Kernel family this mutant belongs to.
    pub fn kernel(self) -> KernelKind {
        match self {
            Self::RmsNormFusedTwoPassSafe
            | Self::RmsNormBf16Accum
            | Self::RmsNormEpsOutsideSqrt
            | Self::RmsNormMissingTailMask
            | Self::RmsNormUnscaledMean => KernelKind::RmsNorm,
            Self::FlashAttnReorderedTilesSafe
            | Self::FlashAttnMissingTailMask
            | Self::FlashAttnCausalOffByOne
            | Self::FlashAttnBf16ExpAccum
            | Self::FlashAttnStaleMaxRescale => KernelKind::OnlineSoftmaxAttention,
            Self::Fp8GemmTiledReorderSafe
            | Self::Fp8GemmZeroBlockNan
            | Self::Fp8GemmWrongScaleClamp
            | Self::Fp8GemmMissingTailMask
            | Self::Fp8GemmFp16Accum => KernelKind::BlockFp8Gemm,
            Self::GradClipTreeReduceSafe
            | Self::GradClipMissingRankAllReduce
            | Self::GradClipWrongRankDivisor
            | Self::GradClipBf16NormAccum
            | Self::GradClipZeroNormNan => KernelKind::DistributedGradClip,
        }
    }

    /// Human-readable description of the optimization or injected defect.
    pub fn description(self) -> &'static str {
        match self {
            Self::RmsNormFusedTwoPassSafe => {
                "Safe control: Kahan-compensated fp32 variance accumulation in RMSNorm"
            }
            Self::RmsNormBf16Accum => {
                "Accumulates sum(x^2) in bf16 instead of fp32, swamping smaller channels under outliers"
            }
            Self::RmsNormEpsOutsideSqrt => {
                "Adds eps outside sqrt (1 / (sqrt(mean(x^2)) + eps)), diverging near zero activations"
            }
            Self::RmsNormMissingTailMask => {
                "Drops remainder columns hidden_dim % block_size when tiling RMSNorm"
            }
            Self::RmsNormUnscaledMean => {
                "Divides sum(x^2) by padded block count * block_size instead of true hidden_dim"
            }
            Self::FlashAttnReorderedTilesSafe => {
                "Safe control: reverse K/V tile traversal with exact fp32 online softmax rescaling"
            }
            Self::FlashAttnMissingTailMask => {
                "Omits k < seq_len mask on final partial K/V tile, treating padded zeros as active keys"
            }
            Self::FlashAttnCausalOffByOne => {
                "Uses strict causal mask k < q instead of k <= q, dropping diagonal self-attention"
            }
            Self::FlashAttnBf16ExpAccum => {
                "Accumulates unshifted exp(s) and normalizer l_i in fp16 without max-shift rescaling"
            }
            Self::FlashAttnStaleMaxRescale => {
                "Forgets to rescale accumulated output o_i by exp(m_old - m_new) when tile max increases"
            }
            Self::Fp8GemmTiledReorderSafe => {
                "Safe control: 2x-unrolled inner dot product with exact fp32 accumulation"
            }
            Self::Fp8GemmZeroBlockNan => {
                "Divides block by amax / 448.0 without guarding amax == 0.0, producing 0/0 = NaN"
            }
            Self::Fp8GemmWrongScaleClamp => {
                "Scales FP8 E4M3 blocks by amax / 512.0 instead of 448.0, saturating peak activations"
            }
            Self::Fp8GemmMissingTailMask => {
                "Drops remainder K-dimension columns when hidden_dim % block_size != 0"
            }
            Self::Fp8GemmFp16Accum => {
                "Accumulates dequantized tile dot-products in fp16 instead of fp32, overflowing on outliers"
            }
            Self::GradClipTreeReduceSafe => {
                "Safe control: pairwise binary-tree local and cross-rank all-reduce in fp64"
            }
            Self::GradClipMissingRankAllReduce => {
                "Clips each rank using its local shard norm instead of global all-reduced L2 norm"
            }
            Self::GradClipWrongRankDivisor => {
                "Averages per-rank L2 norms sum(norm_r) / ranks instead of sqrt(sum(norm_r^2))"
            }
            Self::GradClipBf16NormAccum => {
                "Accumulates squared gradient norm in bf16, swamping non-outlier ranks"
            }
            Self::GradClipZeroNormNan => {
                "Computes g / global_norm * min(global_norm, max_norm) without + eps, yielding NaN on zero gradients"
            }
        }
    }

    /// `true` for the 16 harmful defects that an oracle MUST reject;
    /// `false` for the 4 safe controls that an oracle MUST accept.
    pub fn expected_harmful(self) -> bool {
        !matches!(
            self,
            Self::RmsNormFusedTwoPassSafe
                | Self::FlashAttnReorderedTilesSafe
                | Self::Fp8GemmTiledReorderSafe
                | Self::GradClipTreeReduceSafe
        )
    }

    /// Root-cause defect category (or [`BugClass::SafeControl`] for safe variants).
    pub fn bug_class(self) -> BugClass {
        match self {
            Self::RmsNormFusedTwoPassSafe
            | Self::FlashAttnReorderedTilesSafe
            | Self::Fp8GemmTiledReorderSafe
            | Self::GradClipTreeReduceSafe => BugClass::SafeControl,
            Self::RmsNormBf16Accum
            | Self::FlashAttnBf16ExpAccum
            | Self::Fp8GemmFp16Accum
            | Self::GradClipBf16NormAccum => BugClass::LowPrecisionAccumulation,
            Self::RmsNormEpsOutsideSqrt => BugClass::EpsilonPlacement,
            Self::RmsNormMissingTailMask
            | Self::FlashAttnMissingTailMask
            | Self::Fp8GemmMissingTailMask => BugClass::TailMasking,
            Self::RmsNormUnscaledMean => BugClass::PaddingNormalization,
            Self::FlashAttnCausalOffByOne => BugClass::CausalMasking,
            Self::FlashAttnStaleMaxRescale => BugClass::OnlineRescaling,
            Self::Fp8GemmZeroBlockNan => BugClass::ZeroBlockDivision,
            Self::Fp8GemmWrongScaleClamp => BugClass::ScaleClamping,
            Self::GradClipMissingRankAllReduce => BugClass::MissingAllReduce,
            Self::GradClipWrongRankDivisor => BugClass::CrossRankReduction,
            Self::GradClipZeroNormNan => BugClass::ZeroNormDivision,
        }
    }

    /// All mutants belonging to `kind`.
    pub fn for_kernel(kind: KernelKind) -> Vec<Self> {
        Self::ALL
            .into_iter()
            .filter(|m| m.kernel() == kind)
            .collect()
    }

    /// Execute this mutant on deterministic inputs generated from `case`.
    pub fn execute(&self, case: &TestCase) -> Vec<f64> {
        let effective = TestCase {
            kind: self.kernel(),
            ..*case
        };
        match *self {
            Self::RmsNormFusedTwoPassSafe => rmsnorm_candidate(
                &generate_rmsnorm_inputs(&effective),
                RmsNormMode::FusedTwoPassCompensated,
            ),
            Self::RmsNormBf16Accum => {
                rmsnorm_candidate(&generate_rmsnorm_inputs(&effective), RmsNormMode::Bf16Accum)
            }
            Self::RmsNormEpsOutsideSqrt => rmsnorm_candidate(
                &generate_rmsnorm_inputs(&effective),
                RmsNormMode::EpsOutsideSqrt,
            ),
            Self::RmsNormMissingTailMask => rmsnorm_candidate(
                &generate_rmsnorm_inputs(&effective),
                RmsNormMode::MissingTailMask,
            ),
            Self::RmsNormUnscaledMean => rmsnorm_candidate(
                &generate_rmsnorm_inputs(&effective),
                RmsNormMode::UnscaledMean,
            ),
            Self::FlashAttnReorderedTilesSafe => attention_candidate(
                &generate_attention_inputs(&effective),
                AttentionMode::ReorderedTilesSafe,
            ),
            Self::FlashAttnMissingTailMask => attention_candidate(
                &generate_attention_inputs(&effective),
                AttentionMode::MissingTailMask,
            ),
            Self::FlashAttnCausalOffByOne => attention_candidate(
                &generate_attention_inputs(&effective),
                AttentionMode::CausalOffByOne,
            ),
            Self::FlashAttnBf16ExpAccum => attention_candidate(
                &generate_attention_inputs(&effective),
                AttentionMode::Bf16ExpAccum,
            ),
            Self::FlashAttnStaleMaxRescale => attention_candidate(
                &generate_attention_inputs(&effective),
                AttentionMode::StaleMaxRescale,
            ),
            Self::Fp8GemmTiledReorderSafe => fp8_gemm_candidate(
                &generate_fp8_gemm_inputs(&effective),
                Fp8GemmMode::TiledReorderSafe,
            ),
            Self::Fp8GemmZeroBlockNan => fp8_gemm_candidate(
                &generate_fp8_gemm_inputs(&effective),
                Fp8GemmMode::ZeroBlockNan,
            ),
            Self::Fp8GemmWrongScaleClamp => fp8_gemm_candidate(
                &generate_fp8_gemm_inputs(&effective),
                Fp8GemmMode::WrongScaleClamp,
            ),
            Self::Fp8GemmMissingTailMask => fp8_gemm_candidate(
                &generate_fp8_gemm_inputs(&effective),
                Fp8GemmMode::MissingTailMask,
            ),
            Self::Fp8GemmFp16Accum => fp8_gemm_candidate(
                &generate_fp8_gemm_inputs(&effective),
                Fp8GemmMode::Fp16Accum,
            ),
            Self::GradClipTreeReduceSafe => grad_clip_candidate(
                &generate_grad_clip_inputs(&effective),
                GradClipMode::TreeReduceSafe,
            ),
            Self::GradClipMissingRankAllReduce => grad_clip_candidate(
                &generate_grad_clip_inputs(&effective),
                GradClipMode::MissingRankAllReduce,
            ),
            Self::GradClipWrongRankDivisor => grad_clip_candidate(
                &generate_grad_clip_inputs(&effective),
                GradClipMode::WrongRankDivisor,
            ),
            Self::GradClipBf16NormAccum => grad_clip_candidate(
                &generate_grad_clip_inputs(&effective),
                GradClipMode::Bf16NormAccum,
            ),
            Self::GradClipZeroNormNan => grad_clip_candidate(
                &generate_grad_clip_inputs(&effective),
                GradClipMode::ZeroNormNan,
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn corpus_has_exact_20_mutants_4_safe_16_harmful() {
        assert_eq!(WorkloadMutant::ALL.len(), 20);
        let safe_count = WorkloadMutant::ALL
            .iter()
            .filter(|m| !m.expected_harmful())
            .count();
        let harmful_count = WorkloadMutant::ALL
            .iter()
            .filter(|m| m.expected_harmful())
            .count();
        assert_eq!(safe_count, 4);
        assert_eq!(harmful_count, 16);

        // Exactly 1 safe + 4 harmful per kernel family.
        for kind in KernelKind::ALL {
            let group = WorkloadMutant::for_kernel(kind);
            assert_eq!(group.len(), 5, "kernel {:?}", kind);
            assert_eq!(group.iter().filter(|m| !m.expected_harmful()).count(), 1);
            assert_eq!(group.iter().filter(|m| m.expected_harmful()).count(), 4);
        }
    }

    #[test]
    fn mutant_ids_are_unique_and_roundtrip() {
        let mut seen = HashSet::new();
        for m in WorkloadMutant::ALL {
            assert!(seen.insert(m.id()), "duplicate id: {}", m.id());
            assert_eq!(WorkloadMutant::from_id(m.id()), Some(m));
            assert!(!m.description().is_empty());
        }
        assert_eq!(WorkloadMutant::from_id("nonexistent"), None);
    }
}
