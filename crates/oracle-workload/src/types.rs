//! Shared domain types for ML workload validation (numerical, perf, scheduling, triage).
use serde::{Deserialize, Serialize};

/// Supported frontier-training kernel families.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KernelKind {
    RmsNorm,
    OnlineSoftmaxAttention,
    BlockFp8Gemm,
    DistributedGradClip,
}

impl KernelKind {
    pub const ALL: [Self; 4] = [
        Self::RmsNorm,
        Self::OnlineSoftmaxAttention,
        Self::BlockFp8Gemm,
        Self::DistributedGradClip,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::RmsNorm => "rmsnorm",
            Self::OnlineSoftmaxAttention => "online_softmax_attention",
            Self::BlockFp8Gemm => "block_fp8_gemm",
            Self::DistributedGradClip => "distributed_grad_clip",
        }
    }
}

/// Low-precision formats used in frontier training workloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DType {
    Fp32,
    Bf16,
    Fp16,
    Fp8E4m3,
    Fp8E5m2,
}

/// Concrete tensor/workload dimensions used for differential testing and shrinking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WorkloadShape {
    pub batch: usize,
    pub seq_len: usize,
    pub hidden_dim: usize,
    pub block_size: usize,
    pub ranks: usize,
}

impl WorkloadShape {
    pub fn default_for(kind: KernelKind) -> Self {
        match kind {
            KernelKind::RmsNorm => Self {
                batch: 2,
                seq_len: 16,
                hidden_dim: 64,
                block_size: 16,
                ranks: 1,
            },
            KernelKind::OnlineSoftmaxAttention => Self {
                batch: 1,
                seq_len: 16,
                hidden_dim: 16,
                block_size: 8,
                ranks: 1,
            },
            KernelKind::BlockFp8Gemm => Self {
                batch: 1,
                seq_len: 16,
                hidden_dim: 32,
                block_size: 16,
                ranks: 1,
            },
            KernelKind::DistributedGradClip => Self {
                batch: 2,
                seq_len: 8,
                hidden_dim: 32,
                block_size: 8,
                ranks: 4,
            },
        }
    }
}

/// Input distribution / adversarial numerical regime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputRegime {
    /// Standard unit-normal Gaussian inputs (`torch.randn` baseline).
    StandardNormal,
    /// Non-multiple-of-block-size shapes (`seq_len = block + 1`, `hidden_dim = block + 3`).
    TailBoundaryShape,
    /// Heavy-tailed outlier channel spikes (1e2..1e3) alongside normal activations.
    OutlierChannelSpike,
    /// Catastrophic cancellation pairs (`+M, -M, small`) exposing low-precision accumulators.
    CancellationPairs,
    /// Subnormal / near-zero inputs & zero-blocks exposing `eps` and `amax == 0` bugs.
    SubnormalAndZeroBlock,
    /// Causal / skewed logit magnitudes exposing online-softmax rescaling & causal mask bugs.
    SkewedLogitsCausal,
    /// Asymmetric cross-rank gradient norms exposing distributed all-reduce / clipping bugs.
    AsymmetricMultiRank,
}

impl InputRegime {
    pub const ALL_ADVERSARIAL: [Self; 7] = [
        Self::StandardNormal,
        Self::TailBoundaryShape,
        Self::OutlierChannelSpike,
        Self::CancellationPairs,
        Self::SubnormalAndZeroBlock,
        Self::SkewedLogitsCausal,
        Self::AsymmetricMultiRank,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::StandardNormal => "standard_normal",
            Self::TailBoundaryShape => "tail_boundary_shape",
            Self::OutlierChannelSpike => "outlier_channel_spike",
            Self::CancellationPairs => "cancellation_pairs",
            Self::SubnormalAndZeroBlock => "subnormal_and_zero_block",
            Self::SkewedLogitsCausal => "skewed_logits_causal",
            Self::AsymmetricMultiRank => "asymmetric_multi_rank",
        }
    }
}

/// Numerical tolerance policy (`|got - ref| <= atol + rtol * |ref|`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Tolerance {
    pub rtol: f64,
    pub atol: f64,
}

impl Tolerance {
    pub const NAIVE_ALLCLOSE: Self = Self {
        rtol: 1e-2,
        atol: 1e-2,
    };

    pub const CALIBRATED: Self = Self {
        rtol: 5e-3,
        atol: 1e-3,
    };
}

/// Summary of numerical divergence between a candidate kernel and the fp64 reference.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NumericalDiff {
    pub max_abs_err: f64,
    pub max_rel_err: f64,
    pub non_finite_count: usize,
    pub worst_index: usize,
    pub worst_got: f64,
    pub worst_ref: f64,
    pub passed: bool,
}

/// Deterministic input case (used by oracles, scheduler, and delta-debug shrinker).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TestCase {
    pub kind: KernelKind,
    pub shape: WorkloadShape,
    pub regime: InputRegime,
    pub seed: u64,
}
