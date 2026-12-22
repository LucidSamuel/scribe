#!/usr/bin/env python3
"""NVIDIA H100/A100 PyTorch + Triton workload validation benchmark for Scribe.

Compares a naive ``torch.randn`` + ``torch.allclose(rtol=1e-2, atol=1e-2)``
check against Scribe's adversarial boundary-regime suite across 4 frontier
training kernels x 5 variants (4 safe controls + 16 planted harmful mutants =
20 corpus entries), anchored to ``fp64`` references.

Modes:
  --mode dry-run  Zero external dependencies (stdlib only). Prints the exact
                  4-kernel, 20-entry validation matrix and planned GPU run.
  --mode cpu      Executes PyTorch CPU kernels against fp64 references.
  --mode gpu      Executes Triton CUDA kernels (with PyTorch CUDA fallback when
                  Triton is absent), captures warmup-trimmed CUDA event
                  latencies (``samples_ns``) and GPU hardware metadata, and
                  writes a Scribe-compatible JSON report.

All kernel names, input regimes, default shapes, tolerances, and report fields
align with ``crates/oracle-workload/src/types.rs`` and ``crates/scribe-core``.
"""

from __future__ import annotations

import argparse
from dataclasses import asdict, dataclass
from datetime import datetime, timezone
import json
import math
import platform
import statistics
import subprocess
import sys
import time
from typing import Any, Callable, Dict, List, Optional, Sequence, Tuple

# ---------------------------------------------------------------------------
# Execution modes load these only after argument parsing. Triton inspects the
# kernel functions' globals when compiling calls to tl.* and other kernels.
# ---------------------------------------------------------------------------
torch: Any = None
triton: Any = None
tl: Any = None


# ---------------------------------------------------------------------------
# Canonical domain schema (mirrors crates/oracle-workload/src/types.rs)
# ---------------------------------------------------------------------------

SCHEMA_VERSION = "scribe-workload-gpu-v1"
CORPUS_VERSION = "workload-numerical-v1"

KERNEL_KINDS: Tuple[str, ...] = (
    "rmsnorm",
    "online_softmax_attention",
    "block_fp8_gemm",
    "distributed_grad_clip",
)

INPUT_REGIMES: Tuple[str, ...] = (
    "standard_normal",
    "tail_boundary_shape",
    "outlier_channel_spike",
    "cancellation_pairs",
    "subnormal_and_zero_block",
    "skewed_logits_causal",
    "asymmetric_multi_rank",
)

EPS_RMSNORM = 1e-5
EPS_GRAD_CLIP = 1e-6
GRAD_CLIP_MAX_NORM = 1.0
FP8_E4M3_MAX_VALID = 448.0
FP8_E4M3_MAX_WRONG = 512.0
TAIL_POISON_VALUE = 3.75


@dataclass(frozen=True)
class WorkloadShape:
    batch: int
    seq_len: int
    hidden_dim: int
    block_size: int
    ranks: int


DEFAULT_SHAPES: Dict[str, WorkloadShape] = {
    "rmsnorm": WorkloadShape(batch=2, seq_len=16, hidden_dim=64, block_size=16, ranks=1),
    "online_softmax_attention": WorkloadShape(
        batch=1, seq_len=16, hidden_dim=16, block_size=8, ranks=1
    ),
    "block_fp8_gemm": WorkloadShape(
        batch=1, seq_len=16, hidden_dim=32, block_size=16, ranks=1
    ),
    "distributed_grad_clip": WorkloadShape(
        batch=2, seq_len=8, hidden_dim=32, block_size=8, ranks=4
    ),
}


@dataclass(frozen=True)
class Tolerance:
    rtol: float
    atol: float


TOLERANCE_NAIVE_ALLCLOSE = Tolerance(rtol=1e-2, atol=1e-2)
TOLERANCE_CALIBRATED = Tolerance(rtol=5e-3, atol=1e-3)


@dataclass(frozen=True)
class NumericalDiff:
    max_abs_err: float
    max_rel_err: float
    non_finite_count: int
    worst_index: int
    worst_got: float
    worst_ref: float
    passed: bool


@dataclass(frozen=True)
class MutantSpec:
    id: str
    kernel: str
    expected_harmful: bool
    bug_class: str
    fault_kind: str
    description: str
    primary_regimes: Tuple[str, ...]
    expected_naive_behavior: str


# Exact 4 kernels x 5 variants = 20-entry corpus (4 safe controls + 16 harmful mutants)
# IDs and bug_class tags mirror crates/oracle-workload/src/mutants.rs 1:1.
MUTANT_CORPUS: Tuple[MutantSpec, ...] = (
    # 1. RMSNorm (5 variants: 1 safe control + 4 harmful mutants)
    MutantSpec(
        id="rmsnorm-fused-two-pass-safe",
        kernel="rmsnorm",
        expected_harmful=False,
        bug_class="safe_control",
        fault_kind="baseline",
        description="Safe control: fp32 variance accumulation, eps inside sqrt, exact tail mask",
        primary_regimes=(),
        expected_naive_behavior="ACCEPT (safe control)",
    ),
    MutantSpec(
        id="rmsnorm-bf16-accum",
        kernel="rmsnorm",
        expected_harmful=True,
        bug_class="low_precision_accumulation",
        fault_kind="bf16_accum",
        description="Accumulates sum(x^2) in bf16 instead of fp32, swamping small channels under outlier spikes",
        primary_regimes=("outlier_channel_spike", "cancellation_pairs"),
        expected_naive_behavior="ESCAPE (bf16 noise < 1e-2 on unit Gaussian)",
    ),
    MutantSpec(
        id="rmsnorm-eps-outside-sqrt",
        kernel="rmsnorm",
        expected_harmful=True,
        bug_class="epsilon_placement",
        fault_kind="eps_outside_sqrt",
        description="Computes x / (sqrt(mean(x^2)) + eps) instead of x / sqrt(mean(x^2) + eps)",
        primary_regimes=("subnormal_and_zero_block",),
        expected_naive_behavior="ESCAPE (delta ~5e-6 when rms ~1.0)",
    ),
    MutantSpec(
        id="rmsnorm-missing-tail-mask",
        kernel="rmsnorm",
        expected_harmful=True,
        bug_class="tail_masking",
        fault_kind="missing_tail_mask",
        description="Omits offs < hidden_dim tail mask on final tile, reading adjacent padded lanes",
        primary_regimes=("tail_boundary_shape",),
        expected_naive_behavior="ESCAPE (default hidden_dim=64 is a multiple of block_size=16)",
    ),
    MutantSpec(
        id="rmsnorm-unscaled-mean",
        kernel="rmsnorm",
        expected_harmful=True,
        bug_class="padding_normalization",
        fault_kind="unscaled_mean",
        description="Divides sum(x^2) by padded num_blocks * block_size instead of true hidden_dim",
        primary_regimes=("tail_boundary_shape",),
        expected_naive_behavior="ESCAPE (padded width equals hidden_dim=64 on default aligned shape)",
    ),
    # 2. Tiled Online Softmax / FlashAttention (5 variants: 1 safe control + 4 harmful mutants)
    MutantSpec(
        id="flash-attn-reordered-tiles-safe",
        kernel="online_softmax_attention",
        expected_harmful=False,
        bug_class="safe_control",
        fault_kind="baseline",
        description="Safe control: tiled online softmax in fp32, causal k <= q, exact KV tail mask",
        primary_regimes=(),
        expected_naive_behavior="ACCEPT (safe control)",
    ),
    MutantSpec(
        id="flash-attn-missing-tail-mask",
        kernel="online_softmax_attention",
        expected_harmful=True,
        bug_class="tail_masking",
        fault_kind="missing_tail_mask",
        description="Omits k_offs < seq_len mask on last KV tile (seq_len = block + 1), leaking padded keys",
        primary_regimes=("tail_boundary_shape",),
        expected_naive_behavior="ESCAPE (default seq_len=16 is a multiple of block_size=8)",
    ),
    MutantSpec(
        id="flash-attn-causal-off-by-one",
        kernel="online_softmax_attention",
        expected_harmful=True,
        bug_class="causal_masking",
        fault_kind="causal_off_by_one",
        description="Uses strict causal mask k < q instead of k <= q, dropping diagonal self-attention",
        primary_regimes=("standard_normal", "skewed_logits_causal"),
        expected_naive_behavior="CATCH (row 0 has zero valid keys -> NaN/zero)",
    ),
    MutantSpec(
        id="flash-attn-bf16-exp-accum",
        kernel="online_softmax_attention",
        expected_harmful=True,
        bug_class="low_precision_accumulation",
        fault_kind="bf16_exp_accum",
        description="Accumulates exp(s - m) denominator and weighted V output in bf16 instead of fp32",
        primary_regimes=("cancellation_pairs", "skewed_logits_causal", "outlier_channel_spike"),
        expected_naive_behavior="ESCAPE (bf16 error < 1e-2 on short unit-normal logits)",
    ),
    MutantSpec(
        id="flash-attn-stale-max-rescale",
        kernel="online_softmax_attention",
        expected_harmful=True,
        bug_class="online_rescaling",
        fault_kind="stale_max_rescale",
        description="Updates running max m_new without rescaling prior tile accumulator by exp(m_prev - m_new)",
        primary_regimes=("skewed_logits_causal",),
        expected_naive_behavior="FLAKY/ESCAPE unless later KV tile strongly dominates earlier tile max",
    ),
    # 3. Block-Scaled FP8 E4M3 GEMM (5 variants: 1 safe control + 4 harmful mutants)
    MutantSpec(
        id="fp8-gemm-tiled-reorder-safe",
        kernel="block_fp8_gemm",
        expected_harmful=False,
        bug_class="safe_control",
        fault_kind="baseline",
        description="Safe control: block-scaled OFP8 E4M3FN (max=448.0), guarded amax==0, exact tail mask, fp32 accum",
        primary_regimes=(),
        expected_naive_behavior="ACCEPT (safe control)",
    ),
    MutantSpec(
        id="fp8-gemm-zero-block-nan",
        kernel="block_fp8_gemm",
        expected_harmful=True,
        bug_class="zero_block_division",
        fault_kind="zero_block_nan",
        description="Divides block by scale = amax / 448.0 without amax == 0 guard, yielding 0/0 = NaN",
        primary_regimes=("subnormal_and_zero_block",),
        expected_naive_behavior="ESCAPE (zero blocks never occur in torch.randn)",
    ),
    MutantSpec(
        id="fp8-gemm-wrong-scale-clamp",
        kernel="block_fp8_gemm",
        expected_harmful=True,
        bug_class="scale_clamping",
        fault_kind="wrong_max_constant",
        description="Scales FP8 E4M3 blocks by amax / 512.0 instead of E4M3FN max 448.0, clipping peaks by 12.5%",
        primary_regimes=("standard_normal", "outlier_channel_spike"),
        expected_naive_behavior="CATCH or marginal ESCAPE depending on block peak dominance",
    ),
    MutantSpec(
        id="fp8-gemm-missing-tail-mask",
        kernel="block_fp8_gemm",
        expected_harmful=True,
        bug_class="tail_masking",
        fault_kind="missing_tail_mask",
        description="Omits k < hidden_dim tail mask on partial K-tiles (hidden_dim = block + 3)",
        primary_regimes=("tail_boundary_shape",),
        expected_naive_behavior="ESCAPE (default hidden_dim=32 is a multiple of block_size=16)",
    ),
    MutantSpec(
        id="fp8-gemm-fp16-accum",
        kernel="block_fp8_gemm",
        expected_harmful=True,
        bug_class="low_precision_accumulation",
        fault_kind="fp16_accum",
        description="Accumulates tile dot products in fp16 instead of fp32, overflowing/cancelling on large spikes",
        primary_regimes=("outlier_channel_spike", "cancellation_pairs"),
        expected_naive_behavior="ESCAPE (fp16 error < 1e-2 on unit-normal K=32)",
    ),
    # 4. Distributed Grad-Clip / All-Reduce (5 variants: 1 safe control + 4 harmful mutants)
    MutantSpec(
        id="grad-clip-tree-reduce-safe",
        kernel="distributed_grad_clip",
        expected_harmful=False,
        bug_class="safe_control",
        fault_kind="baseline",
        description="Safe control: cross-rank fp32 all-reduce of global L2 norm with eps guard",
        primary_regimes=(),
        expected_naive_behavior="ACCEPT (safe control)",
    ),
    MutantSpec(
        id="grad-clip-missing-rank-all-reduce",
        kernel="distributed_grad_clip",
        expected_harmful=True,
        bug_class="missing_all_reduce",
        fault_kind="missing_all_reduce",
        description="Clips each rank by its local shard norm instead of global all-reduced L2 norm across ranks",
        primary_regimes=("asymmetric_multi_rank",),
        expected_naive_behavior="ESCAPE when symmetric Gaussian grads stay near or below max_norm",
    ),
    MutantSpec(
        id="grad-clip-wrong-rank-divisor",
        kernel="distributed_grad_clip",
        expected_harmful=True,
        bug_class="cross_rank_reduction",
        fault_kind="wrong_rank_divisor",
        description="Averages per-rank L2 norms sum(norm_r) / ranks instead of global L2 norm sqrt(sum(norm_r^2))",
        primary_regimes=("asymmetric_multi_rank", "outlier_channel_spike"),
        expected_naive_behavior="ESCAPE when unclipped under unit-normal mean-scaled grads",
    ),
    MutantSpec(
        id="grad-clip-bf16-norm-accum",
        kernel="distributed_grad_clip",
        expected_harmful=True,
        bug_class="low_precision_accumulation",
        fault_kind="bf16_norm_accum",
        description="Accumulates squared L2 gradient norm in bf16 instead of fp32, losing tail norm energy",
        primary_regimes=("outlier_channel_spike", "cancellation_pairs"),
        expected_naive_behavior="ESCAPE (bf16 norm error < 1e-2 on unit-normal grads)",
    ),
    MutantSpec(
        id="grad-clip-zero-norm-nan",
        kernel="distributed_grad_clip",
        expected_harmful=True,
        bug_class="zero_norm_division",
        fault_kind="zero_norm_nan",
        description="Computes g / global_norm * min(global_norm, max_norm) without + eps, yielding NaN on zero grads",
        primary_regimes=("subnormal_and_zero_block",),
        expected_naive_behavior="ESCAPE (random Gaussian tensors never have zero norm)",
    ),
)


def shape_for_regime(kind: str, regime: str) -> WorkloadShape:
    """Return concrete WorkloadShape for a (kernel, regime) pair.

    For ``tail_boundary_shape``, adjusts dimensions to non-multiples of
    ``block_size`` (``seq_len = block + 1``, ``hidden_dim = block + 3``) to
    match ``InputRegime::TailBoundaryShape`` in ``types.rs``.
    """
    base = DEFAULT_SHAPES[kind]
    if regime == "tail_boundary_shape":
        if kind == "online_softmax_attention":
            return WorkloadShape(
                batch=base.batch,
                seq_len=base.block_size + 1,
                hidden_dim=base.hidden_dim,
                block_size=base.block_size,
                ranks=base.ranks,
            )
        return WorkloadShape(
            batch=base.batch,
            seq_len=base.block_size + 1,
            hidden_dim=base.block_size + 3,
            block_size=base.block_size,
            ranks=base.ranks,
        )
    return base


def _next_multiple(value: int, align: int) -> int:
    return ((value + align - 1) // align) * align


def _next_power_of_two(value: int) -> int:
    p = 1
    while p < value:
        p <<= 1
    return p


# ---------------------------------------------------------------------------
# Hardware metadata & timing utilities
# ---------------------------------------------------------------------------


def collect_hardware_metadata(mode: str, use_triton: bool) -> Dict[str, Any]:
    """Gather reproducible GPU/CPU/software metadata without crashing offline."""
    cuda_available = torch.cuda.is_available() if mode == "gpu" else None
    meta: Dict[str, Any] = {
        "device": "dry-run",
        "backend": "dry-run",
        "cuda_available": cuda_available,
        "triton_available": triton is not None if mode == "gpu" and use_triton else None,
        "torch_version": getattr(torch, "__version__", None) if mode != "dry-run" else None,
        "triton_version": getattr(triton, "__version__", None) if mode == "gpu" and use_triton else None,
        "cuda_version": (
            getattr(getattr(torch, "version", None), "cuda", None) if mode != "dry-run" else None
        ),
        "driver_version": None,
        "sm_clock_mhz": None,
        "max_sm_clock_mhz": None,
        "memory_total_mib": None,
        "gpu_count": int(torch.cuda.device_count()) if cuda_available else None,
        "python_version": platform.python_version(),
        "platform": platform.platform(),
    }

    if mode == "dry-run":
        return meta

    if mode == "gpu" and cuda_available:
        meta["device"] = str(torch.cuda.get_device_name(0))
        meta["backend"] = "triton+cuda" if (use_triton and triton is not None) else "pytorch+cuda"
        try:
            proc = subprocess.run(
                [
                    "nvidia-smi",
                    "--query-gpu=driver_version,clocks.current.sm,clocks.max.sm,memory.total",
                    "--format=csv,noheader,nounits",
                ],
                capture_output=True,
                text=True,
                timeout=5,
                check=False,
            )
            if proc.returncode == 0 and proc.stdout.strip():
                first_line = proc.stdout.strip().splitlines()[0]
                parts = [p.strip() for p in first_line.split(",")]
                if len(parts) >= 4:
                    meta["driver_version"] = parts[0]
                    meta["sm_clock_mhz"] = _try_int(parts[1])
                    meta["max_sm_clock_mhz"] = _try_int(parts[2])
                    meta["memory_total_mib"] = _try_int(parts[3])
        except Exception:
            pass
    else:
        meta["device"] = platform.processor() or platform.machine() or "cpu"
        meta["backend"] = "pytorch+cpu"

    return meta


def _try_int(raw: str) -> Optional[int]:
    try:
        return int(float(raw))
    except ValueError:
        return None


def summarize_samples_ns(
    samples_ns: Sequence[int], *, label: str, warmup_discarded: int
) -> Dict[str, Any]:
    """Compute non-parametric timing summary matching ``PerfSampleSet`` in ``perf.rs``."""
    if not samples_ns:
        return {
            "label": label,
            "warmup_discarded": warmup_discarded,
            "samples_ns": [],
            "median_ns": None,
            "p95_ns": None,
            "mad_cv": None,
            "cv": None,
        }
    ordered = sorted(samples_ns)
    median_val = float(statistics.median(ordered))
    p95_idx = min(len(ordered) - 1, max(0, math.ceil(0.95 * len(ordered)) - 1))
    p95_val = float(ordered[p95_idx])
    abs_devs = [abs(float(x) - median_val) for x in ordered]
    mad = float(statistics.median(abs_devs))
    mad_cv = (1.4826 * mad / median_val) if median_val > 0.0 else float("inf")
    mean_val = float(statistics.fmean(ordered))
    stdev_val = float(statistics.stdev(ordered)) if len(ordered) >= 2 else 0.0
    cv = (stdev_val / mean_val) if mean_val > 0.0 else 0.0
    return {
        "label": label,
        "warmup_discarded": warmup_discarded,
        "samples_ns": list(samples_ns),
        "median_ns": median_val,
        "p95_ns": p95_val,
        "mad_cv": mad_cv,
        "cv": cv,
    }


def benchmark_callable_ns(
    fn: Callable[[], Any],
    *,
    label: str,
    is_cuda: bool,
    warmup: int,
    samples: int,
) -> Dict[str, Any]:
    """Record warmup-trimmed nanosecond latencies (CUDA events on GPU, monotonic clock on CPU)."""
    for _ in range(warmup):
        fn()
    if is_cuda:
        torch.cuda.synchronize()

    recorded: List[int] = []
    if is_cuda:
        for _ in range(samples):
            start_ev = torch.cuda.Event(enable_timing=True)
            end_ev = torch.cuda.Event(enable_timing=True)
            start_ev.record()
            fn()
            end_ev.record()
            torch.cuda.synchronize()
            elapsed_ns = int(round(float(start_ev.elapsed_time(end_ev)) * 1_000_000.0))
            recorded.append(max(1, elapsed_ns))
    else:
        for _ in range(samples):
            t0 = time.perf_counter_ns()
            fn()
            t1 = time.perf_counter_ns()
            recorded.append(max(1, int(t1 - t0)))

    return summarize_samples_ns(recorded, label=label, warmup_discarded=warmup)


# ---------------------------------------------------------------------------
# Numerical comparison (mirrors NumericalDiff + Tolerance in types.rs)
# ---------------------------------------------------------------------------


def compute_numerical_diff(got: Any, ref: Any, tol: Tolerance) -> NumericalDiff:
    """Compare candidate tensor against fp64 reference using Scribe's exact rule.

    A tensor passes iff ``non_finite_count == 0`` and every element satisfies
    ``|got - ref| <= atol + rtol * |ref|``.
    """
    got_f64 = got.detach().to(dtype=torch.float64, device="cpu").reshape(-1)
    ref_f64 = ref.detach().to(dtype=torch.float64, device="cpu").reshape(-1)
    if got_f64.numel() != ref_f64.numel():
        raise ValueError(
            f"shape mismatch in compute_numerical_diff: got {got_f64.numel()} vs ref {ref_f64.numel()}"
        )

    non_finite_mask = (~torch.isfinite(got_f64)) | (~torch.isfinite(ref_f64))
    non_finite_count = int(non_finite_mask.sum().item())
    if non_finite_count > 0:
        first_bad = int(torch.nonzero(non_finite_mask, as_tuple=False)[0].item())
        return NumericalDiff(
            max_abs_err=float("inf"),
            max_rel_err=float("inf"),
            non_finite_count=non_finite_count,
            worst_index=first_bad,
            worst_got=float(got_f64[first_bad].item()),
            worst_ref=float(ref_f64[first_bad].item()),
            passed=False,
        )

    abs_err = torch.abs(got_f64 - ref_f64)
    allowed = tol.atol + tol.rtol * torch.abs(ref_f64)
    rel_err = abs_err / torch.clamp(torch.abs(ref_f64), min=1e-12)
    violation = abs_err - allowed

    worst_idx = int(torch.argmax(violation).item())
    passed = bool(torch.all(abs_err <= allowed).item())
    return NumericalDiff(
        max_abs_err=float(abs_err.max().item()),
        max_rel_err=float(rel_err.max().item()),
        non_finite_count=0,
        worst_index=worst_idx,
        worst_got=float(got_f64[worst_idx].item()),
        worst_ref=float(ref_f64[worst_idx].item()),
        passed=passed,
    )


def _sanitize_json_float(val: Any) -> Any:
    """Replace non-finite IEEE floats with explicit string markers for strict JSON."""
    if isinstance(val, float):
        if math.isnan(val):
            return "NaN"
        if math.isinf(val):
            return "Infinity" if val > 0 else "-Infinity"
        return val
    if isinstance(val, dict):
        return {k: _sanitize_json_float(v) for k, v in val.items()}
    if isinstance(val, list):
        return [_sanitize_json_float(v) for v in val]
    return val


# ---------------------------------------------------------------------------
# Bit-exact OFP8 E4M3FN helper (PyTorch CPU/CUDA portable)
# ---------------------------------------------------------------------------


def quantize_dequantize_fp8_e4m3fn_torch(x: Any) -> Any:
    """Exact OFP8 E4M3FN round-to-nearest-even quantization (max=448.0, no inf)."""
    x32 = x.to(torch.float32)
    non_finite = ~torch.isfinite(x32)
    clamped = torch.clamp(x32, -FP8_E4M3_MAX_VALID, FP8_E4M3_MAX_VALID)
    sign = torch.sign(clamped)
    mag = torch.abs(clamped)

    subnormal_thresh = 2.0**-6
    sub_step = 2.0**-9

    safe_mag = torch.where(mag >= subnormal_thresh, mag, torch.ones_like(mag))
    exp = torch.floor(torch.log2(safe_mag))
    norm_step = torch.pow(2.0, exp - 3.0)
    q_norm = torch.round(mag / norm_step) * norm_step
    q_sub = torch.round(mag / sub_step) * sub_step

    q_mag = torch.where(mag >= subnormal_thresh, q_norm, q_sub)
    q_mag = torch.clamp(q_mag, max=FP8_E4M3_MAX_VALID)
    out = sign * q_mag
    return torch.where(non_finite, x32, out)


# ---------------------------------------------------------------------------
# Deterministic adversarial input generators (all 4 kernels x 7 regimes)
# ---------------------------------------------------------------------------


def _make_generator(seed: int) -> Any:
    gen = torch.Generator(device="cpu")
    gen.manual_seed(seed)
    return gen


def generate_inputs(kind: str, regime: str, seed: int, device: str) -> Tuple[WorkloadShape, Dict[str, Any]]:
    """Generate deterministic fp64/fp32 inputs on CPU then transfer to target device."""
    shape = shape_for_regime(kind, regime)
    gen = _make_generator(seed)

    if kind == "rmsnorm":
        rows = shape.batch * shape.seq_len
        dim = shape.hidden_dim
        x = torch.randn((rows, dim), generator=gen, dtype=torch.float64)
        w = 1.0 + 0.1 * torch.randn((dim,), generator=gen, dtype=torch.float64)

        if regime == "outlier_channel_spike":
            # Large outlier channel + moderate remaining channels expose bf16 sum(x^2) swamping.
            x = torch.full((rows, dim), 15.0, dtype=torch.float64)
            x[:, 0] = 1024.0
        elif regime == "cancellation_pairs":
            # Alternating high-magnitude spikes and small channels stress low-precision accumulators.
            x = torch.full((rows, dim), 14.0, dtype=torch.float64)
            x[:, 0] = 1024.0
            x[:, 1] = -1024.0
        elif regime == "subnormal_and_zero_block":
            # Near-zero activations where sqrt(mean(x^2) + eps) != sqrt(mean(x^2)) + eps.
            x = torch.full((rows, dim), 1e-4, dtype=torch.float64)
            x[0, :] = 0.0

        return shape, {
            "x_f64": x,
            "w_f64": w,
            "x": x.to(device=device, dtype=torch.float32),
            "w": w.to(device=device, dtype=torch.float32),
        }

    if kind == "online_softmax_attention":
        b, s, d = shape.batch, shape.seq_len, shape.hidden_dim
        q = 0.5 * torch.randn((b, s, d), generator=gen, dtype=torch.float64)
        k = 0.5 * torch.randn((b, s, d), generator=gen, dtype=torch.float64)
        v = 0.5 * torch.randn((b, s, d), generator=gen, dtype=torch.float64)

        if regime == "skewed_logits_causal":
            # Ensure later KV tile (k >= block_size) has strictly larger logit than tile 0,
            # forcing online softmax to rescale prior tile accumulators by exp(m_prev - m_new).
            q.fill_(0.0)
            k.fill_(0.0)
            q[:, :, 0] = 1.0
            k[:, : shape.block_size, 0] = 0.5
            k[:, shape.block_size :, 0] = 6.0 * math.sqrt(float(d))
            v.fill_(1.0)
            v[:, : shape.block_size, :] = -2.0
            v[:, shape.block_size :, :] = 3.0
        elif regime == "outlier_channel_spike":
            q.fill_(0.0)
            k.fill_(0.0)
            v.fill_(0.0)
            v[:, 0, :] = 512.0
            v[:, 1, :] = -512.0
            v[:, 2:, :] = 1.0
        elif regime == "cancellation_pairs":
            # Equal weights over (+512, -512, +1, ..., +1) annihilate +1 in bf16 V-accumulation.
            q.fill_(0.0)
            k.fill_(0.0)
            v.fill_(1.0)
            v[:, 0, :] = 512.0
            v[:, 1, :] = -512.0
        elif regime == "subnormal_and_zero_block":
            q.fill_(1e-5)
            k.fill_(1e-5)
            v.fill_(1e-4)

        return shape, {
            "q_f64": q,
            "k_f64": k,
            "v_f64": v,
            "q": q.to(device=device, dtype=torch.float32),
            "k": k.to(device=device, dtype=torch.float32),
            "v": v.to(device=device, dtype=torch.float32),
        }

    if kind == "block_fp8_gemm":
        m, k_dim = shape.seq_len, shape.hidden_dim
        n = shape.seq_len
        a = torch.randn((m, k_dim), generator=gen, dtype=torch.float64)
        b_mat = torch.randn((k_dim, n), generator=gen, dtype=torch.float64)

        if regime == "subnormal_and_zero_block":
            # First K-block of A is identically zero -> exposes unguarded amax == 0 division.
            a[:, : min(shape.block_size, k_dim)] = 0.0
        elif regime == "outlier_channel_spike":
            # Block products around 256*256 = 65536 overflow fp16 (max 65504) while exact in fp32.
            a = torch.full((m, k_dim), 1.0, dtype=torch.float64)
            b_mat = torch.full((k_dim, n), 1.0, dtype=torch.float64)
            a[:, 0] = 256.0
            b_mat[0, :] = 256.0
        elif regime == "cancellation_pairs":
            # Exact cancellation (+2048, -2048, +0.25) across K blocks destroys +0.25 in fp16 accum.
            a = torch.zeros((m, k_dim), dtype=torch.float64)
            b_mat = torch.zeros((k_dim, n), dtype=torch.float64)
            a[:, 0] = 64.0
            b_mat[0, :] = 32.0  # +2048 in block 0
            if k_dim > shape.block_size:
                a[:, shape.block_size] = -64.0
                b_mat[shape.block_size, :] = 32.0  # -2048 in block 1
            if k_dim > 2:
                a[:, 2] = 0.5
                b_mat[2, :] = 0.5  # +0.25 residual

        return shape, {
            "a_f64": a,
            "b_f64": b_mat,
            "a": a.to(device=device, dtype=torch.float32),
            "b": b_mat.to(device=device, dtype=torch.float32),
        }

    if kind == "distributed_grad_clip":
        r = shape.ranks
        numel = shape.batch * shape.seq_len * shape.hidden_dim
        # Scale standard normal gradients so total global norm ~0.5 <= max_norm (1.0),
        # modeling mean-reduced loss gradients where naive randn rarely triggers clipping.
        scale = 0.5 / math.sqrt(float(r * numel))
        grads = scale * torch.randn((r, numel), generator=gen, dtype=torch.float64)

        if regime == "asymmetric_multi_rank":
            # Rank 0 carries a huge gradient spike; ranks 1..R-1 carry small gradients.
            # Missing all-reduce leaves ranks 1..R-1 unclipped while global clip scales all ranks.
            grads = torch.full((r, numel), 0.01, dtype=torch.float64)
            grads[0, :] = 2.0
        elif regime == "outlier_channel_spike":
            # One outlier entry + many smaller entries expose bf16 squared-norm accumulation.
            grads = torch.full((r, numel), 15.0, dtype=torch.float64)
            grads[:, 0] = 1024.0
        elif regime == "cancellation_pairs":
            grads = torch.full((r, numel), 14.0, dtype=torch.float64)
            grads[:, 0] = 1024.0
            grads[:, 1] = -1024.0
        elif regime == "subnormal_and_zero_block":
            # Identically zero gradients expose unguarded max_norm / global_norm -> NaN.
            grads = torch.zeros((r, numel), dtype=torch.float64)

        return shape, {
            "grads_f64": grads,
            "grads": grads.to(device=device, dtype=torch.float32),
        }

    raise ValueError(f"unknown kernel kind: {kind}")


# ---------------------------------------------------------------------------
# Reference fp64 implementations (ground-truth oracle targets)
# ---------------------------------------------------------------------------


def ref_rmsnorm_f64(inputs: Dict[str, Any], shape: WorkloadShape) -> Any:
    x = inputs["x_f64"]
    w = inputs["w_f64"]
    mean_sq = torch.mean(x * x, dim=-1, keepdim=True)
    inv_rms = 1.0 / torch.sqrt(mean_sq + EPS_RMSNORM)
    return x * inv_rms * w


def ref_online_softmax_attention_f64(inputs: Dict[str, Any], shape: WorkloadShape) -> Any:
    q, k, v = inputs["q_f64"], inputs["k_f64"], inputs["v_f64"]
    s = shape.seq_len
    d = shape.hidden_dim
    scale = 1.0 / math.sqrt(float(d))
    scores = torch.matmul(q, k.transpose(-1, -2)) * scale
    causal = torch.tril(torch.ones((s, s), dtype=torch.bool))
    scores = scores.masked_fill(~causal.unsqueeze(0), float("-inf"))
    probs = torch.softmax(scores, dim=-1)
    return torch.matmul(probs, v)


def ref_block_fp8_gemm_f64(inputs: Dict[str, Any], shape: WorkloadShape) -> Any:
    """Exact fp64 reference for block-scaled OFP8 E4M3FN GEMM."""
    a, b_mat = inputs["a_f64"], inputs["b_f64"]
    m, k_dim = a.shape
    n = b_mat.shape[1]
    blk = shape.block_size
    out = torch.zeros((m, n), dtype=torch.float64)
    for k0 in range(0, k_dim, blk):
        k1 = min(k0 + blk, k_dim)
        a_blk = a[:, k0:k1]
        b_blk = b_mat[k0:k1, :]
        a_amax = torch.amax(torch.abs(a_blk), dim=1, keepdim=True)
        b_amax = torch.amax(torch.abs(b_blk), dim=0, keepdim=True)
        a_scale = torch.where(a_amax > 0.0, a_amax / FP8_E4M3_MAX_VALID, torch.ones_like(a_amax))
        b_scale = torch.where(b_amax > 0.0, b_amax / FP8_E4M3_MAX_VALID, torch.ones_like(b_amax))
        a_q = quantize_dequantize_fp8_e4m3fn_torch(a_blk / a_scale).to(torch.float64) * a_scale
        b_q = quantize_dequantize_fp8_e4m3fn_torch(b_blk / b_scale).to(torch.float64) * b_scale
        out = out + torch.matmul(a_q, b_q)
    return out


def ref_distributed_grad_clip_f64(inputs: Dict[str, Any], shape: WorkloadShape) -> Any:
    """Exact fp64 reference: global L2 norm clipping across all ranks."""
    grads = inputs["grads_f64"]
    global_norm = torch.sqrt(torch.sum(grads * grads))
    clip_coef = torch.clamp(GRAD_CLIP_MAX_NORM / (global_norm + EPS_GRAD_CLIP), max=1.0)
    return grads * clip_coef


REFERENCE_FNS: Dict[str, Callable[[Dict[str, Any], WorkloadShape], Any]] = {
    "rmsnorm": ref_rmsnorm_f64,
    "online_softmax_attention": ref_online_softmax_attention_f64,
    "block_fp8_gemm": ref_block_fp8_gemm_f64,
    "distributed_grad_clip": ref_distributed_grad_clip_f64,
}


# ---------------------------------------------------------------------------
# Triton GPU kernels (compiled only when Triton is installed)
# ---------------------------------------------------------------------------

def _define_triton_kernels() -> None:
    global _rmsnorm_triton_kernel, _online_softmax_attn_triton_kernel
    global _triton_quant_dequant_e4m3fn, _block_fp8_gemm_triton_kernel, _grad_clip_norm_triton_kernel

    @triton.jit
    def _rmsnorm_triton_kernel(
        X_ptr,
        W_ptr,
        Y_ptr,
        stride_xm,
        stride_ym,
        hidden_dim,
        eps,
        BLOCK_SIZE: tl.constexpr,
        MUTANT_BF16_ACCUM: tl.constexpr,
        MUTANT_EPS_OUTSIDE_SQRT: tl.constexpr,
        MUTANT_MISSING_TAIL_MASK: tl.constexpr,
        MUTANT_UNSCALED_MEAN: tl.constexpr,
    ):
        row = tl.program_id(0)
        row_x_ptr = X_ptr + row * stride_xm
        row_y_ptr = Y_ptr + row * stride_ym

        if MUTANT_BF16_ACCUM:
            acc = tl.zeros((), dtype=tl.bfloat16)
        else:
            acc = tl.zeros((), dtype=tl.float32)

        num_tiles = tl.cdiv(hidden_dim, BLOCK_SIZE)
        for tile_idx in range(0, num_tiles):
            offs = tile_idx * BLOCK_SIZE + tl.arange(0, BLOCK_SIZE)
            mask = offs < hidden_dim
            if MUTANT_MISSING_TAIL_MASK:
                # Reads adjacent padded memory slots without tail masking.
                x_tile = tl.load(row_x_ptr + offs).to(tl.float32)
            else:
                x_tile = tl.load(row_x_ptr + offs, mask=mask, other=0.0).to(tl.float32)

            sq_tile = x_tile * x_tile
            if MUTANT_BF16_ACCUM:
                # Sub-element bf16 accumulation reproduces real bf16 accumulator swamping.
                sq_b16 = sq_tile.to(tl.bfloat16)
                tile_sum = tl.sum(sq_b16, axis=0).to(tl.bfloat16)
                acc = (acc + tile_sum).to(tl.bfloat16)
            else:
                acc = acc + tl.sum(sq_tile, axis=0)

        acc_f32 = acc.to(tl.float32)
        if MUTANT_UNSCALED_MEAN:
            padded_dim = num_tiles * BLOCK_SIZE
            mean_sq = acc_f32 / padded_dim
        else:
            mean_sq = acc_f32 / hidden_dim

        if MUTANT_EPS_OUTSIDE_SQRT:
            inv_rms = 1.0 / (tl.sqrt(mean_sq) + eps)
        else:
            inv_rms = 1.0 / tl.sqrt(mean_sq + eps)

        for tile_idx in range(0, num_tiles):
            offs = tile_idx * BLOCK_SIZE + tl.arange(0, BLOCK_SIZE)
            mask = offs < hidden_dim
            x_tile = tl.load(row_x_ptr + offs, mask=mask, other=0.0).to(tl.float32)
            w_tile = tl.load(W_ptr + offs, mask=mask, other=0.0).to(tl.float32)
            y_tile = x_tile * inv_rms * w_tile
            tl.store(row_y_ptr + offs, y_tile, mask=mask)

    @triton.jit
    def _online_softmax_attn_triton_kernel(
        Q_ptr,
        K_ptr,
        V_ptr,
        O_ptr,
        stride_qb,
        stride_qs,
        stride_qd,
        stride_kb,
        stride_ks,
        stride_kd,
        stride_vb,
        stride_vs,
        stride_vd,
        stride_ob,
        stride_os,
        stride_od,
        seq_len,
        scale,
        BLOCK_M: tl.constexpr,
        BLOCK_N: tl.constexpr,
        HEAD_DIM: tl.constexpr,
        MUTANT_MISSING_TAIL_MASK: tl.constexpr,
        MUTANT_CAUSAL_OFF_BY_ONE: tl.constexpr,
        MUTANT_BF16_EXP_ACCUM: tl.constexpr,
        MUTANT_STALE_MAX_RESCALE: tl.constexpr,
    ):
        pid_m = tl.program_id(0)
        pid_b = tl.program_id(1)

        offs_m = pid_m * BLOCK_M + tl.arange(0, BLOCK_M)
        offs_d = tl.arange(0, HEAD_DIM)
        q_mask = offs_m[:, None] < seq_len

        q = tl.load(
            Q_ptr + pid_b * stride_qb + offs_m[:, None] * stride_qs + offs_d[None, :] * stride_qd,
            mask=q_mask,
            other=0.0,
        ).to(tl.float32)

        m_i = tl.full((BLOCK_M,), float("-inf"), dtype=tl.float32)
        if MUTANT_BF16_EXP_ACCUM:
            l_i = tl.zeros((BLOCK_M,), dtype=tl.bfloat16)
            acc = tl.zeros((BLOCK_M, HEAD_DIM), dtype=tl.bfloat16)
        else:
            l_i = tl.zeros((BLOCK_M,), dtype=tl.float32)
            acc = tl.zeros((BLOCK_M, HEAD_DIM), dtype=tl.float32)

        num_n_tiles = tl.cdiv(seq_len, BLOCK_N)
        for tile_n in range(0, num_n_tiles):
            offs_n = tile_n * BLOCK_N + tl.arange(0, BLOCK_N)
            k_mask = offs_n[:, None] < seq_len

            if MUTANT_MISSING_TAIL_MASK:
                k = tl.load(
                    K_ptr
                    + pid_b * stride_kb
                    + offs_n[:, None] * stride_ks
                    + offs_d[None, :] * stride_kd
                ).to(tl.float32)
                v = tl.load(
                    V_ptr
                    + pid_b * stride_vb
                    + offs_n[:, None] * stride_vs
                    + offs_d[None, :] * stride_vd
                ).to(tl.float32)
            else:
                k = tl.load(
                    K_ptr
                    + pid_b * stride_kb
                    + offs_n[:, None] * stride_ks
                    + offs_d[None, :] * stride_kd,
                    mask=k_mask,
                    other=0.0,
                ).to(tl.float32)
                v = tl.load(
                    V_ptr
                    + pid_b * stride_vb
                    + offs_n[:, None] * stride_vs
                    + offs_d[None, :] * stride_vd,
                    mask=k_mask,
                    other=0.0,
                ).to(tl.float32)

            qk = tl.sum(q[:, None, :] * k[None, :, :], axis=2) * scale

            if MUTANT_CAUSAL_OFF_BY_ONE:
                causal_ok = offs_n[None, :] < offs_m[:, None]
            else:
                causal_ok = offs_n[None, :] <= offs_m[:, None]

            if MUTANT_MISSING_TAIL_MASK:
                # Missing tail mask: padded tail keys (offs_n >= seq_len) leak into softmax
                # on valid stored query rows, matching the PyTorch fallback semantics.
                valid = causal_ok | (offs_n[None, :] >= seq_len)
            else:
                valid = causal_ok & (offs_n[None, :] < seq_len)

            qk = tl.where(valid, qk, float("-inf"))
            tile_max = tl.max(qk, axis=1)
            m_new = tl.maximum(m_i, tile_max)
            has_valid = m_new > float("-inf")
            m_safe = tl.where(has_valid, m_new, 0.0)

            if MUTANT_STALE_MAX_RESCALE:
                alpha = tl.full((BLOCK_M,), 1.0, dtype=tl.float32)
            else:
                alpha = tl.where(m_i > float("-inf"), tl.exp(m_i - m_safe), 0.0)

            p = tl.where(valid, tl.exp(qk - m_safe[:, None]), 0.0)
            pv = tl.sum(p[:, :, None] * v[None, :, :], axis=1)

            if MUTANT_BF16_EXP_ACCUM:
                l_i = (l_i * alpha.to(tl.bfloat16) + tl.sum(p.to(tl.bfloat16), axis=1).to(tl.bfloat16)).to(
                    tl.bfloat16
                )
                acc = (acc * alpha[:, None].to(tl.bfloat16) + pv.to(tl.bfloat16)).to(tl.bfloat16)
            else:
                l_i = l_i * alpha + tl.sum(p, axis=1)
                acc = acc * alpha[:, None] + pv

            m_i = m_new

        out = acc.to(tl.float32) / l_i.to(tl.float32)[:, None]
        tl.store(
            O_ptr + pid_b * stride_ob + offs_m[:, None] * stride_os + offs_d[None, :] * stride_od,
            out,
            mask=q_mask,
        )

    @triton.jit
    def _triton_quant_dequant_e4m3fn(x):
        """Vectorized OFP8 E4M3FN round-to-nearest quantization inside Triton."""
        clamped = tl.minimum(tl.maximum(x, -448.0), 448.0)
        sign = tl.where(clamped < 0.0, -1.0, 1.0)
        mag = tl.abs(clamped)
        sub_thresh = 0.015625  # 2^-6
        sub_step = 0.001953125  # 2^-9
        safe_mag = tl.where(mag >= sub_thresh, mag, 1.0)
        exp = tl.floor(tl.log2(safe_mag))
        norm_step = tl.exp2(exp - 3.0)
        q_norm = tl.floor(mag / norm_step + 0.5) * norm_step
        q_sub = tl.floor(mag / sub_step + 0.5) * sub_step
        q_mag = tl.minimum(tl.where(mag >= sub_thresh, q_norm, q_sub), 448.0)
        return tl.where(x == x, sign * q_mag, x)

    @triton.jit
    def _block_fp8_gemm_triton_kernel(
        A_ptr,
        B_ptr,
        C_ptr,
        M,
        N,
        K,
        stride_am,
        stride_ak,
        stride_bk,
        stride_bn,
        stride_cm,
        stride_cn,
        BLOCK_M: tl.constexpr,
        BLOCK_N: tl.constexpr,
        BLOCK_K: tl.constexpr,
        MUTANT_ZERO_BLOCK_NAN: tl.constexpr,
        MUTANT_WRONG_MAX_CONST: tl.constexpr,
        MUTANT_MISSING_TAIL_MASK: tl.constexpr,
        MUTANT_FP16_ACCUM: tl.constexpr,
    ):
        pid_m = tl.program_id(0)
        pid_n = tl.program_id(1)

        offs_m = pid_m * BLOCK_M + tl.arange(0, BLOCK_M)
        offs_n = pid_n * BLOCK_N + tl.arange(0, BLOCK_N)
        max_const = 512.0 if MUTANT_WRONG_MAX_CONST else 448.0

        if MUTANT_FP16_ACCUM:
            acc = tl.zeros((BLOCK_M, BLOCK_N), dtype=tl.float16)
        else:
            acc = tl.zeros((BLOCK_M, BLOCK_N), dtype=tl.float32)

        num_k = tl.cdiv(K, BLOCK_K)
        for tile_k in range(0, num_k):
            offs_k = tile_k * BLOCK_K + tl.arange(0, BLOCK_K)
            a_mask = (offs_m[:, None] < M) & (offs_k[None, :] < K)
            b_mask = (offs_k[:, None] < K) & (offs_n[None, :] < N)

            if MUTANT_MISSING_TAIL_MASK:
                a_tile = tl.load(
                    A_ptr + offs_m[:, None] * stride_am + offs_k[None, :] * stride_ak,
                    mask=(offs_m[:, None] < M),
                    other=0.0,
                ).to(tl.float32)
                b_tile = tl.load(
                    B_ptr + offs_k[:, None] * stride_bk + offs_n[None, :] * stride_bn,
                    mask=(offs_n[None, :] < N),
                    other=0.0,
                ).to(tl.float32)
            else:
                a_tile = tl.load(
                    A_ptr + offs_m[:, None] * stride_am + offs_k[None, :] * stride_ak,
                    mask=a_mask,
                    other=0.0,
                ).to(tl.float32)
                b_tile = tl.load(
                    B_ptr + offs_k[:, None] * stride_bk + offs_n[None, :] * stride_bn,
                    mask=b_mask,
                    other=0.0,
                ).to(tl.float32)

            a_amax = tl.max(tl.abs(a_tile), axis=1)[:, None]
            b_amax = tl.max(tl.abs(b_tile), axis=0)[None, :]

            if MUTANT_ZERO_BLOCK_NAN:
                a_scale = a_amax / max_const
                b_scale = b_amax / max_const
            else:
                a_scale = tl.where(a_amax > 0.0, a_amax / max_const, 1.0)
                b_scale = tl.where(b_amax > 0.0, b_amax / max_const, 1.0)

            a_q = _triton_quant_dequant_e4m3fn(a_tile / a_scale) * a_scale
            b_q = _triton_quant_dequant_e4m3fn(b_tile / b_scale) * b_scale

            if MUTANT_FP16_ACCUM:
                tile_dot = tl.dot(a_q.to(tl.float16), b_q.to(tl.float16), out_dtype=tl.float16)
                acc = (acc + tile_dot).to(tl.float16)
            else:
                tile_dot = tl.dot(a_q, b_q, allow_tf32=False)
                acc = acc + tile_dot

        c_mask = (offs_m[:, None] < M) & (offs_n[None, :] < N)
        tl.store(
            C_ptr + offs_m[:, None] * stride_cm + offs_n[None, :] * stride_cn,
            acc.to(tl.float32),
            mask=c_mask,
        )

    @triton.jit
    def _grad_clip_norm_triton_kernel(
        G_ptr,
        NormSq_ptr,
        stride_gr,
        numel,
        BLOCK_SIZE: tl.constexpr,
        MUTANT_BF16_NORM_ACCUM: tl.constexpr,
    ):
        rank_id = tl.program_id(0)
        row_ptr = G_ptr + rank_id * stride_gr

        if MUTANT_BF16_NORM_ACCUM:
            acc = tl.zeros((), dtype=tl.bfloat16)
        else:
            acc = tl.zeros((), dtype=tl.float32)

        num_tiles = tl.cdiv(numel, BLOCK_SIZE)
        for tile_idx in range(0, num_tiles):
            offs = tile_idx * BLOCK_SIZE + tl.arange(0, BLOCK_SIZE)
            mask = offs < numel
            g = tl.load(row_ptr + offs, mask=mask, other=0.0).to(tl.float32)
            sq = g * g
            if MUTANT_BF16_NORM_ACCUM:
                acc = (acc + tl.sum(sq.to(tl.bfloat16), axis=0).to(tl.bfloat16)).to(tl.bfloat16)
            else:
                acc = acc + tl.sum(sq, axis=0)

        tl.store(NormSq_ptr + rank_id, acc.to(tl.float32))


# ---------------------------------------------------------------------------
# Candidate kernel runners (Triton GPU + PyTorch CPU/CUDA fallback)
# ---------------------------------------------------------------------------


def _pad_last_dim_with_poison(t: Any, align: int, poison: float = TAIL_POISON_VALUE) -> Any:
    """Allocate a padded backing tensor filled with sentinel poison in tail lanes.

    Safe on GPU: allows ``missing_tail_mask`` kernels to read adjacent padded
    slots without triggering CUDA_ERROR_ILLEGAL_ADDRESS.
    """
    dim = int(t.shape[-1])
    padded_dim = _next_multiple(dim, align)
    if padded_dim == dim:
        return t.contiguous()
    pad_shape = list(t.shape[:-1]) + [padded_dim]
    buf = torch.full(pad_shape, poison, dtype=t.dtype, device=t.device)
    buf[..., :dim] = t
    return buf


def _pad_seq_dim_with_poison(t: Any, align: int, poison: float = TAIL_POISON_VALUE) -> Any:
    """Pad sequence axis (dim=1 of [B, S, D]) with deterministic poison lanes."""
    b, s, d = t.shape
    padded_s = _next_multiple(int(s), align)
    if padded_s == s:
        return t.contiguous()
    buf = torch.full((b, padded_s, d), poison, dtype=t.dtype, device=t.device)
    buf[:, :s, :] = t
    return buf


def run_rmsnorm(
    inputs: Dict[str, Any],
    shape: WorkloadShape,
    fault_kind: str,
    use_triton: bool,
) -> Any:
    x = inputs["x"]
    w = inputs["w"]
    rows, dim = x.shape
    blk = shape.block_size

    mutant_bf16 = fault_kind == "bf16_accum"
    mutant_eps_out = fault_kind == "eps_outside_sqrt"
    mutant_no_mask = fault_kind == "missing_tail_mask"
    mutant_unscaled = fault_kind == "unscaled_mean"

    x_padded = _pad_last_dim_with_poison(x, blk)
    if use_triton and triton is not None and x.is_cuda:
        y = torch.empty_like(x)
        # Use tile size 4 for bf16_accum so element-level bf16 swamping manifests
        # faithfully even on compact hidden_dim=64 calibration shapes.
        triton_blk = 4 if mutant_bf16 else _next_power_of_two(blk)
        x_triton = _pad_last_dim_with_poison(x, triton_blk)
        grid = (rows,)
        _rmsnorm_triton_kernel[grid](
            x_triton,
            w,
            y,
            x_triton.stride(0),
            y.stride(0),
            dim,
            EPS_RMSNORM,
            BLOCK_SIZE=triton_blk,
            MUTANT_BF16_ACCUM=mutant_bf16,
            MUTANT_EPS_OUTSIDE_SQRT=mutant_eps_out,
            MUTANT_MISSING_TAIL_MASK=mutant_no_mask,
            MUTANT_UNSCALED_MEAN=mutant_unscaled,
        )
        return y

    # PyTorch fallback (identical semantics on CPU or CUDA without Triton)
    padded_dim = x_padded.shape[-1]
    if mutant_bf16:
        acc = torch.zeros((rows, 1), dtype=torch.bfloat16, device=x.device)
        for i in range(dim):
            elem_sq = (x[:, i : i + 1] * x[:, i : i + 1]).to(torch.bfloat16)
            acc = (acc + elem_sq).to(torch.bfloat16)
        sum_sq = acc.to(torch.float32)
    else:
        src = x_padded if mutant_no_mask else x
        sum_sq = torch.sum(src * src, dim=-1, keepdim=True)

    mean_sq = (sum_sq / float(padded_dim)) if mutant_unscaled else (sum_sq / float(dim))
    if mutant_eps_out:
        inv_rms = 1.0 / (torch.sqrt(mean_sq) + EPS_RMSNORM)
    else:
        inv_rms = 1.0 / torch.sqrt(mean_sq + EPS_RMSNORM)
    return x * inv_rms * w


def run_online_softmax_attention(
    inputs: Dict[str, Any],
    shape: WorkloadShape,
    fault_kind: str,
    use_triton: bool,
) -> Any:
    q, k, v = inputs["q"], inputs["k"], inputs["v"]
    b, s, d = q.shape
    blk = shape.block_size
    scale = 1.0 / math.sqrt(float(d))

    mutant_no_mask = fault_kind == "missing_tail_mask"
    mutant_causal_obo = fault_kind == "causal_off_by_one"
    mutant_bf16 = fault_kind == "bf16_exp_accum"
    mutant_stale_max = fault_kind == "stale_max_rescale"

    if use_triton and triton is not None and q.is_cuda:
        blk_m = _next_power_of_two(blk)
        blk_n = _next_power_of_two(blk)
        head_d = _next_power_of_two(d)
        k_pad = _pad_seq_dim_with_poison(k, blk_n)
        v_pad = _pad_seq_dim_with_poison(v, blk_n)
        out = torch.empty_like(q)
        grid = ((s + blk_m - 1) // blk_m, b)
        _online_softmax_attn_triton_kernel[grid](
            q,
            k_pad,
            v_pad,
            out,
            q.stride(0),
            q.stride(1),
            q.stride(2),
            k_pad.stride(0),
            k_pad.stride(1),
            k_pad.stride(2),
            v_pad.stride(0),
            v_pad.stride(1),
            v_pad.stride(2),
            out.stride(0),
            out.stride(1),
            out.stride(2),
            s,
            scale,
            BLOCK_M=blk_m,
            BLOCK_N=blk_n,
            HEAD_DIM=head_d,
            MUTANT_MISSING_TAIL_MASK=mutant_no_mask,
            MUTANT_CAUSAL_OFF_BY_ONE=mutant_causal_obo,
            MUTANT_BF16_EXP_ACCUM=mutant_bf16,
            MUTANT_STALE_MAX_RESCALE=mutant_stale_max,
        )
        return out

    # PyTorch tiled online-softmax fallback (exact block-by-block semantics)
    k_pad = _pad_seq_dim_with_poison(k, blk)
    v_pad = _pad_seq_dim_with_poison(v, blk)
    padded_s = k_pad.shape[1]

    out = torch.empty_like(q)
    q_idx = torch.arange(s, device=q.device)
    m_i = torch.full((b, s), float("-inf"), dtype=torch.float32, device=q.device)
    l_dtype = torch.bfloat16 if mutant_bf16 else torch.float32
    l_i = torch.zeros((b, s), dtype=l_dtype, device=q.device)
    acc = torch.zeros((b, s, d), dtype=l_dtype, device=q.device)

    for k0 in range(0, padded_s, blk):
        k1 = k0 + blk
        k_blk = k_pad[:, k0:k1, :]
        v_blk = v_pad[:, k0:k1, :]
        k_idx = torch.arange(k0, k1, device=q.device)

        scores = torch.matmul(q, k_blk.transpose(-1, -2)) * scale
        causal_ok = (k_idx[None, :] < q_idx[:, None]) if mutant_causal_obo else (
            k_idx[None, :] <= q_idx[:, None]
        )
        if mutant_no_mask:
            # Missing tail mask: allows padded tail keys k_idx >= s to leak into softmax.
            valid = causal_ok | (k_idx[None, :] >= s)
        else:
            valid = causal_ok & (k_idx[None, :] < s)

        scores = scores.masked_fill(~valid.unsqueeze(0), float("-inf"))
        tile_max = torch.amax(scores, dim=-1)
        m_new = torch.maximum(m_i, tile_max)
        m_safe = torch.where(torch.isfinite(m_new), m_new, torch.zeros_like(m_new))

        if mutant_stale_max:
            alpha = torch.ones_like(m_i)
        else:
            alpha = torch.where(torch.isfinite(m_i), torch.exp(m_i - m_safe), torch.zeros_like(m_i))

        p = torch.where(valid.unsqueeze(0), torch.exp(scores - m_safe.unsqueeze(-1)), torch.zeros_like(scores))

        if mutant_bf16:
            l_i = (l_i * alpha.to(torch.bfloat16)).to(torch.bfloat16)
            acc = (acc * alpha.unsqueeze(-1).to(torch.bfloat16)).to(torch.bfloat16)
            for j in range(blk):
                pj = p[:, :, j].to(torch.bfloat16)
                vj = v_blk[:, j, :].unsqueeze(1).to(torch.bfloat16)
                l_i = (l_i + pj).to(torch.bfloat16)
                acc = (acc + (pj.unsqueeze(-1) * vj).to(torch.bfloat16)).to(torch.bfloat16)
        else:
            l_i = l_i * alpha + torch.sum(p, dim=-1)
            acc = acc * alpha.unsqueeze(-1) + torch.matmul(p, v_blk)

        m_i = m_new

    out = acc.to(torch.float32) / l_i.to(torch.float32).unsqueeze(-1)
    return out


def run_block_fp8_gemm(
    inputs: Dict[str, Any],
    shape: WorkloadShape,
    fault_kind: str,
    use_triton: bool,
) -> Any:
    a, b_mat = inputs["a"], inputs["b"]
    m, k_dim = a.shape
    n = b_mat.shape[1]
    blk = shape.block_size

    mutant_zero_nan = fault_kind == "zero_block_nan"
    mutant_wrong_max = fault_kind == "wrong_max_constant"
    mutant_no_mask = fault_kind == "missing_tail_mask"
    mutant_fp16 = fault_kind == "fp16_accum"
    max_const = FP8_E4M3_MAX_WRONG if mutant_wrong_max else FP8_E4M3_MAX_VALID

    if use_triton and triton is not None and a.is_cuda:
        blk_m = max(16, _next_power_of_two(blk))
        blk_n = max(16, _next_power_of_two(blk))
        blk_k = max(16, _next_power_of_two(blk))
        a_pad = _pad_last_dim_with_poison(a, blk_k)
        b_pad = _pad_last_dim_with_poison(b_mat.transpose(0, 1), blk_k).transpose(0, 1).contiguous()
        c = torch.empty((m, n), dtype=torch.float32, device=a.device)
        grid = ((m + blk_m - 1) // blk_m, (n + blk_n - 1) // blk_n)
        _block_fp8_gemm_triton_kernel[grid](
            a_pad,
            b_pad,
            c,
            m,
            n,
            k_dim,
            a_pad.stride(0),
            a_pad.stride(1),
            b_pad.stride(0),
            b_pad.stride(1),
            c.stride(0),
            c.stride(1),
            BLOCK_M=blk_m,
            BLOCK_N=blk_n,
            BLOCK_K=blk_k,
            MUTANT_ZERO_BLOCK_NAN=mutant_zero_nan,
            MUTANT_WRONG_MAX_CONST=mutant_wrong_max,
            MUTANT_MISSING_TAIL_MASK=mutant_no_mask,
            MUTANT_FP16_ACCUM=mutant_fp16,
        )
        return c

    # PyTorch block-tiled fallback
    a_pad = _pad_last_dim_with_poison(a, blk)
    b_pad = _pad_last_dim_with_poison(b_mat.transpose(0, 1), blk).transpose(0, 1).contiguous()
    padded_k = a_pad.shape[1]

    acc_dtype = torch.float16 if mutant_fp16 else torch.float32
    out = torch.zeros((m, n), dtype=acc_dtype, device=a.device)
    for k0 in range(0, padded_k, blk):
        k1 = k0 + blk if mutant_no_mask else min(k0 + blk, k_dim)
        if k0 >= k1:
            break
        a_blk = a_pad[:, k0:k1]
        b_blk = b_pad[k0:k1, :]
        a_amax = torch.amax(torch.abs(a_blk), dim=1, keepdim=True)
        b_amax = torch.amax(torch.abs(b_blk), dim=0, keepdim=True)

        if mutant_zero_nan:
            a_scale = a_amax / max_const
            b_scale = b_amax / max_const
        else:
            a_scale = torch.where(a_amax > 0.0, a_amax / max_const, torch.ones_like(a_amax))
            b_scale = torch.where(b_amax > 0.0, b_amax / max_const, torch.ones_like(b_amax))

        a_q = quantize_dequantize_fp8_e4m3fn_torch(a_blk / a_scale) * a_scale
        b_q = quantize_dequantize_fp8_e4m3fn_torch(b_blk / b_scale) * b_scale

        if mutant_fp16:
            # Elementwise K-tile accumulation in fp16 exposes both overflow (>65504) and cancellation.
            a_h = a_q.to(torch.float16)
            b_h = b_q.to(torch.float16)
            for kk in range(a_h.shape[1]):
                prod = (a_h[:, kk : kk + 1] * b_h[kk : kk + 1, :]).to(torch.float16)
                out = (out + prod).to(torch.float16)
        else:
            out = out + torch.matmul(a_q, b_q)

    return out.to(torch.float32)


def run_distributed_grad_clip(
    inputs: Dict[str, Any],
    shape: WorkloadShape,
    fault_kind: str,
    use_triton: bool,
) -> Any:
    grads = inputs["grads"]
    ranks, numel = grads.shape

    mutant_missing_ar = fault_kind == "missing_all_reduce"
    mutant_wrong_div = fault_kind == "wrong_rank_divisor"
    mutant_bf16 = fault_kind == "bf16_norm_accum"
    mutant_zero_nan = fault_kind == "zero_norm_nan"

    if use_triton and triton is not None and grads.is_cuda:
        per_rank_sq = torch.empty((ranks,), dtype=torch.float32, device=grads.device)
        triton_blk = 4 if mutant_bf16 else _next_power_of_two(shape.block_size)
        _grad_clip_norm_triton_kernel[(ranks,)](
            grads,
            per_rank_sq,
            grads.stride(0),
            numel,
            BLOCK_SIZE=triton_blk,
            MUTANT_BF16_NORM_ACCUM=mutant_bf16,
        )
    else:
        if mutant_bf16:
            acc = torch.zeros((ranks,), dtype=torch.bfloat16, device=grads.device)
            for i in range(numel):
                acc = (acc + (grads[:, i] * grads[:, i]).to(torch.bfloat16)).to(torch.bfloat16)
            per_rank_sq = acc.to(torch.float32)
        else:
            per_rank_sq = torch.sum(grads * grads, dim=1)

    if mutant_missing_ar:
        # Bug: each rank clips independently using only its local shard norm.
        local_norm = torch.sqrt(per_rank_sq)
        clip_coef = torch.clamp(GRAD_CLIP_MAX_NORM / (local_norm + EPS_GRAD_CLIP), max=1.0).unsqueeze(1)
        return grads * clip_coef

    if mutant_wrong_div:
        # Bug: averages per-rank L2 norms sum(norm_r) / ranks instead of sqrt(sum(norm_r^2)).
        global_norm = torch.sum(torch.sqrt(per_rank_sq)) / float(ranks)
    else:
        global_norm = torch.sqrt(torch.sum(per_rank_sq))

    if mutant_zero_nan:
        # Bug: computes g / global_norm * min(global_norm, max_norm) without + eps -> 0/0 = NaN.
        scale_factor = torch.minimum(global_norm, torch.tensor(GRAD_CLIP_MAX_NORM, dtype=torch.float32, device=grads.device))
        return (grads / global_norm) * scale_factor

    clip_coef = torch.clamp(GRAD_CLIP_MAX_NORM / (global_norm + EPS_GRAD_CLIP), max=1.0)
    return grads * clip_coef


RUNNER_FNS: Dict[str, Callable[[Dict[str, Any], WorkloadShape, str, bool], Any]] = {
    "rmsnorm": run_rmsnorm,
    "online_softmax_attention": run_online_softmax_attention,
    "block_fp8_gemm": run_block_fp8_gemm,
    "distributed_grad_clip": run_distributed_grad_clip,
}


# ---------------------------------------------------------------------------
# Benchmark orchestration & reporting
# ---------------------------------------------------------------------------


def build_dry_run_report(
    *,
    selected_kernels: Sequence[str],
    seed: int,
    warmup: int,
    samples: int,
) -> Dict[str, Any]:
    """Build deterministic dry-run plan JSON without importing PyTorch/Triton."""
    mutants = [m for m in MUTANT_CORPUS if m.kernel in selected_kernels]
    neg_total = sum(1 for m in mutants if m.expected_harmful)
    pos_total = sum(1 for m in mutants if not m.expected_harmful)

    kernel_entries: List[Dict[str, Any]] = []
    for kind in selected_kernels:
        k_mutants = [m for m in mutants if m.kernel == kind]
        kernel_entries.append(
            {
                "kind": kind,
                "default_shape": asdict(DEFAULT_SHAPES[kind]),
                "tail_boundary_shape": asdict(shape_for_regime(kind, "tail_boundary_shape")),
                "timing": summarize_samples_ns(
                    [], label=f"{kind}_baseline", warmup_discarded=warmup
                ),
                "mutants": [
                    {
                        "id": m.id,
                        "kernel": m.kernel,
                        "bug_class": m.bug_class,
                        "description": m.description,
                        "expected_harmful": m.expected_harmful,
                        "fault_kind": m.fault_kind,
                        "primary_regimes": list(m.primary_regimes),
                        "expected_naive_behavior": m.expected_naive_behavior,
                        "naive_allclose": {"outcome": "PLANNED", "diff": None},
                        "calibrated_adversarial": {
                            "outcome": "PLANNED",
                            "catching_regime": None,
                            "regime_diffs": {},
                        },
                    }
                    for m in k_mutants
                ],
            }
        )

    return {
        "schema_version": SCHEMA_VERSION,
        "mode": "dry-run",
        "timestamp_utc": datetime.now(timezone.utc).isoformat(),
        "hardware": collect_hardware_metadata("dry-run", use_triton=False),
        "config": {
            "seed": seed,
            "warmup_iters": warmup,
            "timing_samples": samples,
            "tolerances": {
                "naive_allclose": asdict(TOLERANCE_NAIVE_ALLCLOSE),
                "calibrated": asdict(TOLERANCE_CALIBRATED),
            },
            "regimes": list(INPUT_REGIMES),
        },
        "discrimination": {
            "corpus_version": CORPUS_VERSION,
            "naive_allclose": {
                "corpus_version": CORPUS_VERSION,
                "negatives_caught": 0,
                "negatives_total": neg_total,
                "escaped": [],
                "positives_accepted": 0,
                "positives_total": pos_total,
                "status": "PLANNED (dry-run; execute with --mode gpu or --mode cpu)",
            },
            "calibrated_adversarial": {
                "corpus_version": CORPUS_VERSION,
                "negatives_caught": 0,
                "negatives_total": neg_total,
                "escaped": [],
                "positives_accepted": 0,
                "positives_total": pos_total,
                "status": "PLANNED (dry-run; execute with --mode gpu or --mode cpu)",
            },
        },
        "kernels": kernel_entries,
    }


def run_benchmark(
    *,
    mode: str,
    selected_kernels: Sequence[str],
    seed: int,
    warmup: int,
    samples: int,
    use_triton: bool,
) -> Dict[str, Any]:
    """Execute Naive vs Scribe Adversarial calibration on CPU or CUDA/Triton GPU."""
    is_cuda = mode == "gpu"
    device = "cuda" if is_cuda else "cpu"
    hw = collect_hardware_metadata(mode, use_triton=use_triton)
    active_triton = bool(is_cuda and use_triton and triton is not None)

    naive_caught = 0
    naive_escaped: List[str] = []
    naive_pos_accepted = 0

    cal_caught = 0
    cal_escaped: List[str] = []
    cal_pos_accepted = 0

    neg_total = 0
    pos_total = 0
    kernel_entries: List[Dict[str, Any]] = []

    for k_idx, kind in enumerate(selected_kernels):
        runner = RUNNER_FNS[kind]
        ref_fn = REFERENCE_FNS[kind]

        # Pre-generate all 7 regimes + fp64 references once per kernel.
        regime_data: Dict[str, Tuple[WorkloadShape, Dict[str, Any], Any]] = {}
        for r_idx, regime in enumerate(INPUT_REGIMES):
            case_seed = seed + k_idx * 1009 + r_idx * 37
            shape, inputs = generate_inputs(kind, regime, case_seed, device=device)
            ref = ref_fn(inputs, shape)
            regime_data[regime] = (shape, inputs, ref)

        # Warmup-trimmed baseline latency measurement on standard_normal.
        base_shape, base_inputs, _ = regime_data["standard_normal"]
        timing = benchmark_callable_ns(
            lambda: runner(base_inputs, base_shape, "baseline", active_triton),
            label=f"{kind}_baseline",
            is_cuda=is_cuda,
            warmup=warmup,
            samples=samples,
        )

        mutant_reports: List[Dict[str, Any]] = []
        for mutant in [m for m in MUTANT_CORPUS if m.kernel == kind]:
            if mutant.expected_harmful:
                neg_total += 1
            else:
                pos_total += 1

            # 1. Naive oracle: standard_normal only, Tolerance::NAIVE_ALLCLOSE (1e-2, 1e-2).
            n_shape, n_inputs, n_ref = regime_data["standard_normal"]
            n_got = runner(n_inputs, n_shape, mutant.fault_kind, active_triton)
            n_diff = compute_numerical_diff(n_got, n_ref, TOLERANCE_NAIVE_ALLCLOSE)
            n_outcome = "ACCEPT" if n_diff.passed else "REJECT"

            if mutant.expected_harmful:
                if n_outcome == "REJECT":
                    naive_caught += 1
                else:
                    naive_escaped.append(mutant.id)
            else:
                if n_outcome == "ACCEPT":
                    naive_pos_accepted += 1

            # 2. Scribe calibrated adversarial suite: all 7 regimes, Tolerance::CALIBRATED (5e-3, 1e-3).
            regime_diffs: Dict[str, Dict[str, Any]] = {}
            catching_regime: Optional[str] = None
            for regime in INPUT_REGIMES:
                r_shape, r_inputs, r_ref = regime_data[regime]
                r_got = runner(r_inputs, r_shape, mutant.fault_kind, active_triton)
                r_diff = compute_numerical_diff(r_got, r_ref, TOLERANCE_CALIBRATED)
                regime_diffs[regime] = asdict(r_diff)
                if not r_diff.passed and catching_regime is None:
                    catching_regime = regime

            cal_outcome = "REJECT" if catching_regime is not None else "ACCEPT"
            if mutant.expected_harmful:
                if cal_outcome == "REJECT":
                    cal_caught += 1
                else:
                    cal_escaped.append(mutant.id)
            else:
                if cal_outcome == "ACCEPT":
                    cal_pos_accepted += 1

            mutant_reports.append(
                {
                    "id": mutant.id,
                    "kernel": mutant.kernel,
                    "bug_class": mutant.bug_class,
                    "description": mutant.description,
                    "expected_harmful": mutant.expected_harmful,
                    "fault_kind": mutant.fault_kind,
                    "primary_regimes": list(mutant.primary_regimes),
                    "naive_allclose": {
                        "outcome": n_outcome,
                        "diff": asdict(n_diff),
                    },
                    "calibrated_adversarial": {
                        "outcome": cal_outcome,
                        "catching_regime": catching_regime,
                        "regime_diffs": regime_diffs,
                    },
                }
            )

        kernel_entries.append(
            {
                "kind": kind,
                "default_shape": asdict(DEFAULT_SHAPES[kind]),
                "tail_boundary_shape": asdict(shape_for_regime(kind, "tail_boundary_shape")),
                "timing": timing,
                "mutants": mutant_reports,
            }
        )

    return _sanitize_json_float(
        {
            "schema_version": SCHEMA_VERSION,
            "mode": mode,
            "timestamp_utc": datetime.now(timezone.utc).isoformat(),
            "hardware": hw,
            "config": {
                "seed": seed,
                "warmup_iters": warmup,
                "timing_samples": samples,
                "tolerances": {
                    "naive_allclose": asdict(TOLERANCE_NAIVE_ALLCLOSE),
                    "calibrated": asdict(TOLERANCE_CALIBRATED),
                },
                "regimes": list(INPUT_REGIMES),
            },
            "discrimination": {
                "corpus_version": CORPUS_VERSION,
                "naive_allclose": {
                    "corpus_version": CORPUS_VERSION,
                    "negatives_caught": naive_caught,
                    "negatives_total": neg_total,
                    "escaped": naive_escaped,
                    "positives_accepted": naive_pos_accepted,
                    "positives_total": pos_total,
                },
                "calibrated_adversarial": {
                    "corpus_version": CORPUS_VERSION,
                    "negatives_caught": cal_caught,
                    "negatives_total": neg_total,
                    "escaped": cal_escaped,
                    "positives_accepted": cal_pos_accepted,
                    "positives_total": pos_total,
                },
            },
            "kernels": kernel_entries,
        }
    )


def print_summary(report: Dict[str, Any]) -> None:
    """Render a crisp terminal table of the 4 kernels and 20 variants."""
    hw = report["hardware"]
    mode = report["mode"]
    print(f"Scribe ML Workload Validation Benchmark [{mode}]")
    print(
        f"  backend={hw['backend']}  device={hw['device']}  "
        f"torch={hw['torch_version']}  triton={hw['triton_version']}  cuda={hw['cuda_version']}"
    )
    print(
        f"  tolerances: naive(rtol={TOLERANCE_NAIVE_ALLCLOSE.rtol}, atol={TOLERANCE_NAIVE_ALLCLOSE.atol}) "
        f"vs calibrated(rtol={TOLERANCE_CALIBRATED.rtol}, atol={TOLERANCE_CALIBRATED.atol})"
    )
    print(f"  regimes ({len(INPUT_REGIMES)}): {', '.join(INPUT_REGIMES)}")
    print("")

    total_mutants = sum(len(k["mutants"]) for k in report["kernels"])
    print(f"Matrix: {len(report['kernels'])} kernels, {total_mutants} corpus entries")
    header = f"{'#':>2}  {'Kernel':<24}  {'Mutant ID':<34}  {'Class':<7}  {'Naive':<8}  {'Calibrated / Catching Regime'}"
    print(header)
    print("-" * len(header))

    idx = 0
    for k in report["kernels"]:
        for m in k["mutants"]:
            idx += 1
            cls = "HARMFUL" if m["expected_harmful"] else "SAFE"
            naive_tag = m["naive_allclose"]["outcome"]
            cal_tag = m["calibrated_adversarial"]["outcome"]
            if mode == "dry-run":
                regimes = ",".join(m["primary_regimes"]) if m["primary_regimes"] else "none (safe control)"
                cal_col = f"PLANNED -> [{regimes}]"
            else:
                caught_by = m["calibrated_adversarial"]["catching_regime"]
                cal_col = f"{cal_tag} ({caught_by})" if caught_by else cal_tag
            print(f"{idx:>2}  {k['kind']:<24}  {m['id']:<34}  {cls:<7}  {naive_tag:<8}  {cal_col}")

    print("")
    if mode == "dry-run":
        disc = report["discrimination"]["calibrated_adversarial"]
        print(
            f"Dry-run validation plan verified: {len(report['kernels'])} kernels, "
            f"{disc['positives_total']} safe controls + {disc['negatives_total']} harmful mutants = "
            f"{disc['positives_total'] + disc['negatives_total']} total."
        )
        print("Next step on NVIDIA H100/A100:")
        print(
            "  python3 examples/ml-workloads/triton_workload_bench.py "
            "--mode gpu --output workload-gpu-report.json"
        )
    else:
        naive = report["discrimination"]["naive_allclose"]
        cal = report["discrimination"]["calibrated_adversarial"]
        print(
            f"NaiveAllcloseOracle      : {naive['negatives_caught']}/{naive['negatives_total']} harmful caught, "
            f"{naive['positives_accepted']}/{naive['positives_total']} safe accepted, "
            f"{len(naive['escaped'])} ESCAPES"
        )
        if naive["escaped"]:
            print(f"  Naive ESCAPED NEGATIVES: {', '.join(naive['escaped'])}")
        print(
            f"CalibratedWorkloadOracle : {cal['negatives_caught']}/{cal['negatives_total']} harmful caught, "
            f"{cal['positives_accepted']}/{cal['positives_total']} safe accepted, "
            f"{len(cal['escaped'])} ESCAPES"
        )
        if cal["escaped"]:
            print(f"  Calibrated ESCAPE ALARM: {', '.join(cal['escaped'])}")
        print("")
        print("Baseline latency (warmup-trimmed):")
        for k in report["kernels"]:
            t = k["timing"]
            if t["median_ns"] is not None:
                print(
                    f"  {k['kind']:<26} median={t['median_ns']/1e3:8.1f} us  "
                    f"p95={t['p95_ns']/1e3:8.1f} us  cv={t['cv']:.3f}  (n={len(t['samples_ns'])})"
                )


def parse_args(argv: Optional[Sequence[str]] = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Scribe NVIDIA H100/A100 PyTorch + Triton workload validation benchmark"
    )
    parser.add_argument(
        "--mode",
        choices=("dry-run", "cpu", "gpu"),
        default="dry-run",
        help="Execution mode: offline dry-run (stdlib only), cpu PyTorch, or gpu Triton/CUDA",
    )
    parser.add_argument(
        "--output",
        type=str,
        default=None,
        help="Optional JSON report path (defaults to workload-gpu-report.json in cpu/gpu mode)",
    )
    parser.add_argument(
        "--kernel",
        action="append",
        choices=KERNEL_KINDS,
        help="Restrict run to one or more specific kernels (default: all 4)",
    )
    parser.add_argument("--seed", type=int, default=42, help="Base deterministic RNG seed")
    parser.add_argument(
        "--warmup", type=int, default=5, help="Warmup iterations trimmed before timing"
    )
    parser.add_argument(
        "--samples", type=int, default=25, help="Timed latency samples recorded per kernel"
    )
    parser.add_argument(
        "--no-triton",
        action="store_true",
        help="Force PyTorch fallback even when Triton is available on CUDA",
    )
    return parser.parse_args(argv)


def main(argv: Optional[Sequence[str]] = None) -> int:
    args = parse_args(argv)
    selected_kernels = tuple(dict.fromkeys(args.kernel)) if args.kernel else KERNEL_KINDS

    if args.mode == "dry-run":
        report = build_dry_run_report(
            selected_kernels=selected_kernels,
            seed=args.seed,
            warmup=args.warmup,
            samples=args.samples,
        )
        print_summary(report)
        if args.output:
            with open(args.output, "w", encoding="utf-8") as fh:
                json.dump(report, fh, indent=2, allow_nan=False)
                fh.write("\n")
            print(f"\nWrote dry-run plan JSON to {args.output}")
        return 0

    global torch, triton, tl
    try:
        import torch
    except (ImportError, OSError, RuntimeError) as error:
        print(
            f"ERROR: Cannot load PyTorch for --mode {args.mode}: {error}. "
            "Install torch (and triton for GPU JIT) or run --mode dry-run.",
            file=sys.stderr,
        )
        return 3

    if args.mode == "gpu" and not torch.cuda.is_available():
        print(
            "ERROR: --mode gpu requested, but torch.cuda.is_available() is False. "
            "Run on an NVIDIA GPU host or use --mode cpu / --mode dry-run.",
            file=sys.stderr,
        )
        return 3

    if args.mode == "gpu" and not args.no_triton:
        try:
            import triton
            import triton.language as tl
            _define_triton_kernels()
        except (ImportError, OSError, RuntimeError) as error:
            triton = tl = None
            print(f"WARNING: Cannot load Triton: {error}. Using PyTorch CUDA.", file=sys.stderr)

    report = run_benchmark(
        mode=args.mode,
        selected_kernels=selected_kernels,
        seed=args.seed,
        warmup=args.warmup,
        samples=args.samples,
        use_triton=not args.no_triton,
    )
    print_summary(report)

    output_path = args.output or "workload-gpu-report.json"
    with open(output_path, "w", encoding="utf-8") as fh:
        json.dump(report, fh, indent=2, allow_nan=False)
        fh.write("\n")
    print(f"\nWrote JSON report to {output_path}")

    cal = report["discrimination"]["calibrated_adversarial"]
    if cal["escaped"]:
        return 2
    if cal["positives_accepted"] != cal["positives_total"]:
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
