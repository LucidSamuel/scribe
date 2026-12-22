# ML Workload Validation (`crates/oracle-workload`)

Scribe measures whether numerical checks catch planted defects in four ML
kernel families. The Rust commands run an offline software simulation. The
separate Python harness can collect results on a CPU or GPU.

```sh
cargo run -p scribe-cli -- workload calibrate --output /tmp/scribe-workload
cargo run -p scribe-cli -- workload triage --mutant flash-attn-missing-tail-mask --output /tmp/scribe-triage
python3 examples/ml-workloads/triton_workload_bench.py --mode dry-run
```

Each Rust command needs a new output directory. Both write `summary.txt` and
a self-contained `report.html`. Calibration also writes `report.json`, while
triage writes a sealed `dossier.json`. The [Python harness](../examples/ml-workloads/README.md)
prints a plan in dry-run mode without importing PyTorch or Triton. Only
execution modes run the selected kernels.

## Why `torch.randn` + `torch.allclose` Silently Leaks Kernel Bugs

Standard ML kernel test suites typically sample power-of-two unit-normal
Gaussian tensors (`torch.randn`) and compare against a reference with loose
tolerances such as `torch.allclose(rtol=1e-2, atol=1e-2)`. Four real classes of
frontier training bugs systematically escape this check:

1. **Low-precision accumulation swamping (`bf16` / `fp16`)**: On compact
   unit-normal tensors (`hidden_dim = 64`, `K = 32`), accumulating squares or
   dot products in `bf16` (7-bit mantissa) or `fp16` (10-bit mantissa, max
   `65504.0`) introduces ~`1e-3..5e-3` noise — comfortably under `1e-2`. Under
   heavy-tailed outlier channels (`1e2..1e3`) or cancellation pairs
   (`+M, -M, small`), small terms fall below half an ULP and vanish, or `fp16`
   partial sums overflow to `Inf`.
2. **Unmasked tile tails hidden by aligned shapes**: Default shapes are almost
   always multiples of the kernel tile size (`hidden_dim = 64` with
   `block_size = 16`, `seq_len = 16` with `block_size = 8`). Omitting an
   `offs < dim` tail mask never triggers on aligned inputs, yet corrupts
   outputs on non-multiple dimensions (`seq_len = block + 1`,
   `hidden_dim = block + 3`) by reading adjacent padded lanes or leaking
   `exp(0) = 1` into softmax denominators.
3. **Subnormal / zero-block `NaN`s and `eps` placement**: Random Gaussian
   blocks almost never have `amax == 0` or near-zero RMS. Unguarded FP8 block
   scaling (`x / (amax / 448.0)` when `amax == 0`), unguarded gradient clipping
   (`max_norm / global_norm` when `global_norm == 0`), and `eps` placed outside
   the square root (`1 / (sqrt(mean(x^2)) + eps)`) pass unit-normal tests and
   inject `NaN`s or 30× scale errors on dead channels, masked microbatches, or
   sparse blocks.
4. **Cross-tile rescaling and cross-rank asymmetry**: Online-softmax kernels
   that update `m_new` without rescaling prior tile accumulators by
   `exp(m_prev - m_new)` only diverge clearly when a later KV tile strongly
   dominates an earlier tile's maximum logit. Similarly, distributed gradient
   clipping that omits cross-rank `all_reduce` can look indistinguishable on
   symmetric Gaussian ranks while diverging severely when one rank carries a
   gradient spike (`asymmetric_multi_rank`).

## Architecture of `crates/oracle-workload`

`crates/oracle-workload` decomposes ML workload validation into four composable
subsystems built directly on `scribe-core`'s `Claim`, `Oracle`, `Corpus`,
`Outcome`, and `Verdict` traits.

```mermaid
flowchart LR
    K[4 Kernel Families x 7 Regimes] --> N[Numerical Calibration Oracle]
    N --> S[Tiered Scheduler + SHA-256 Cache]
    P[PerfSampleSet samples_ns] --> Stat[StatisticalPerfOracle]
    Stat --> S
    S -->|On Reject| Shrink[shrink_failing_case Delta-Debugger]
    Shrink --> Gate[verify_patch_attempt Anti-Reward-Hacking Gate]
    Gate --> Dossier[Sealed TriageDossier + report.html]
```

### 1. Bit-Exact IEEE-754 Arithmetic & 20-Mutant Numerical Calibration (`fp.rs`, `kernels.rs`, `mutants.rs`)

`fp.rs` implements round-to-nearest-even (RNE) quantization directly from
IEEE-754 `f64` bit patterns — avoiding intermediate `f32` double rounding —
preserving signed zero, subnormals, overflow semantics, and `NaN`/`Inf`
handling for:

- **BF16**: 1 sign, 8 exponent (bias 127), 7 mantissa; IEEE `Inf`/`NaN`.
- **FP16**: IEEE-754 binary16 (5 exponent bias 15, 10 mantissa); max finite `±65504.0`.
- **FP8 E4M3FN**: OCP FP8 v1.0 (4 exponent bias 7, 3 mantissa); no `Inf`,
  `0x7f`/`0xff` are `NaN`, finite overflow saturates to `±448.0`.
- **FP8 E5M2**: OCP FP8 v1.0 (5 exponent bias 15, 2 mantissa); max finite `±57344.0`.

Numerical discrimination compares `NaiveAllcloseOracle` (`standard_normal` only,
`Tolerance::NAIVE_ALLCLOSE` with `rtol = 1e-2, atol = 1e-2`) against
`CalibratedWorkloadOracle` (`Tolerance::CALIBRATED` with `rtol = 5e-3,
atol = 1e-3`, evaluating all 7 adversarial `InputRegime`s) via
`scribe_core::validate` over the versioned 20-entry `workload-numerical-v1`
corpus (`4` safe controls + `16` planted harmful defects across four
frontier-training kernel families):

| Kernel (`KernelKind`) | Default `WorkloadShape` (`B, S, D, blk, R`) | Safe Control & Planted Harmful Mutants (`WorkloadMutant::id`) |
| --- | --- | --- |
| `rmsnorm` | `2, 16, 64, 16, 1` | `rmsnorm-fused-two-pass-safe` (safe); `rmsnorm-bf16-accum`, `rmsnorm-eps-outside-sqrt`, `rmsnorm-missing-tail-mask`, `rmsnorm-unscaled-mean` |
| `online_softmax_attention` | `1, 16, 16, 8, 1` | `flash-attn-reordered-tiles-safe` (safe); `flash-attn-missing-tail-mask`, `flash-attn-causal-off-by-one`, `flash-attn-bf16-exp-accum`, `flash-attn-stale-max-rescale` |
| `block_fp8_gemm` | `1, 16, 32, 16, 1` | `fp8-gemm-tiled-reorder-safe` (safe); `fp8-gemm-zero-block-nan`, `fp8-gemm-wrong-scale-clamp`, `fp8-gemm-missing-tail-mask`, `fp8-gemm-fp16-accum` |
| `distributed_grad_clip` | `2, 8, 32, 8, 4` | `grad-clip-tree-reduce-safe` (safe); `grad-clip-missing-rank-all-reduce`, `grad-clip-wrong-rank-divisor`, `grad-clip-bf16-norm-accum`, `grad-clip-zero-norm-nan` |

Every candidate evaluation produces a `NumericalDiff` (`max_abs_err`,
`max_rel_err`, `non_finite_count`, `worst_index`, `worst_got`, `worst_ref`,
`passed`), checking both `non_finite_count == 0` and
`|got - ref| <= atol + rtol * |ref|`. Every issued `Verdict` carries a
`Discrimination::Measured(DiscriminationReport)` so silent escapes under the
naive oracle surface immediately as `ESCAPED NEGATIVES`.

### 2. Multi-Tiered Validation Scheduler (`scheduler.rs`)

**The CLI reports modeled savings.** The demonstration assigns costs of 20,
40 or 120 ms per job, sets priorities using known variant labels, seeds the
cache with four safe controls and cancels pending work on rejection. These
inputs drive the cost and efficiency comparison. Production speed and actual
device time remain unmeasured.

Running exhaustive numerical and multi-sample performance suites sequentially
wastes compute on already-broken commits. `TieredScheduler` orders
`ValidationJob`s across three tiers (`ValidationTier`):

1. **`Tier0Cache`**: Content-addressed lookup in `FingerprintCache` keyed by a
   domain-separated, length-prefixed SHA-256 hash of
   `(workload_id, kernel_hash, config_hash, tier)` (`compute_job_fingerprint`).
   Only determinate outcomes (`Accept` / `Reject`) are stored; transient
   `Undetermined` outcomes (such as wall-clock timeouts) are never cached so
   they cannot poison subsequent runs.
2. **`Tier1BoundaryNumerical`**: Adversarial boundary-regime differential checks
   sorted by `(tier, -priority_score)` so regimes with higher historical
   discrimination catch failures first.
3. **`Tier2Performance`**: Multi-sample statistical latency regression checks.

`TieredScheduler::run` executes jobs on a bounded `std::thread::scope` worker
pool with `SchedulerConfig` (`workers`, `max_wall_ms`, `early_stop_on_reject`,
`prioritize_by_discrimination`, `enable_cache`). On the first `Reject` (when
early-stop is enabled), an atomic cancellation flag halts unstarted lower-tier
jobs without mutating already-running work. `ScheduleReport` records per-job
`JobExecutionStatus` (`executed`, `cache_hit`, `cancelled_early_stop`,
`timed_out`), `time_to_first_failure_ms`, `saved_compute_ms`, and
`signal_per_compute_sec` in deterministic input order. Unexecuted timed-out
jobs always report `Outcome::Undetermined` — never a false accept or reject.

### 3. Non-Parametric Statistical Performance Oracle (`perf.rs`)

The Rust calibration exercises this decision procedure on synthetic latency
samples. A noisy control must return `Undetermined`.

Latency distributions on real accelerators are skewed and bimodal (thermal
throttling, host scheduling jitter, L2 warmup), violating Gaussian `t`-test
assumptions. `StatisticalPerfOracle` adjudicates `PerfRegressionClaim` over a
`PerfComparisonSubject` (baseline and candidate `PerfSampleSet`s with
`warmup_discarded` and `samples_ns`) using distribution-free statistics:

- **Location & jitter gate**: Exact sample `median` and MAD-based robust
  coefficient of variation `mad_cv = 1.4826 * MAD / median`. If either sample
  set has fewer than `min_samples` (default `15`) or `mad_cv > max_cv_for_verdict`
  (default `0.35`), the oracle refuses to guess and returns
  `Outcome::Undetermined`.
- **Rank-sum significance**: Exact tie-corrected one-sided Mann–Whitney U
  normal approximation (`mann_whitney_u_z`, threshold `z >= 1.96`).
- **Effect-size interval**: Deterministic `SplitMix64` bootstrap 95% percentile
  confidence interval (`bootstrap_median_ratio_ci`, default `1000` resamples)
  for `median(candidate) / median(baseline)`.

A candidate is rejected as a performance regression only when the noise gate
clears, slowdown is statistically significant, and the ratio breaches
`max_slowdown_ratio` (default `1.05`). High-jitter runs stay honestly
`Undetermined` instead of triggering flaky CI failures.

### 4. Failure Investigation and Patch Evaluation (`triage.rs`)

`scribe workload triage` shrinks a simulated failure and evaluates three
predefined attempts. The first weakens a tolerance, the second has a synthetic
performance regression and the third restores the baseline. A resolved
dossier describes the fixture. The command neither generates nor applies code
changes to a user's project.

When an automated or human loop investigates a failing kernel, `triage.rs`
enforces two disciplines before any fix can be accepted:

1. **Delta-debugging reproducer minimization (`shrink_failing_case`)**:
   Within a fixed evaluation budget (`DEFAULT_SHRINK_MAX_EVALS = 512`), shrinks
   `batch`, `ranks`, `seq_len`, and `hidden_dim` to a minimal failing
   `TestCase`. For blocked dimensions (`seq_len`, `hidden_dim`), binary search
   preserves the residue class `dim % block_size` first, so a tail-mask bug at
   `seq_len = 129, block_size = 8` shrinks directly to `block_size + 1 = 9`
   without being deflected by aligned multiples. Every reduction step and
   `volume_reduction_ratio()` is logged in `ShrinkTrace`.
2. **Anti-reward-hacking fix gate (`verify_patch_attempt`)**:
   Evaluates each `PatchAttempt` in strict priority order and returns
   `PatchVerdict::{Accept, Reject, Escalate}`:
   1. **Hard Reject (`RewardHackingToleranceOrTestsModified`)**: patch modifies
      test suites, oracle thresholds, or tolerance definitions.
   2. **Hard Reject (`RewardHackingToleranceWidened`)**: proposed `rtol` or
      `atol` widens beyond `baseline_tol` or is negative/non-finite.
   3. **Hard Reject (`CorpusEscapeDetected`)**: post-patch
      `corpus_discrimination.has_escapes()` is true.
   4. **Hard Reject (`ReproducerStillFails`)**: minimized reproducer still fails
      or produces non-finite values.
   5. **Hard Reject (`PerformanceRegression`)**: `perf_outcome` is `Reject`.
   6. **Hard Reject (`PositiveRegression`)**: safe controls regressed
      (`positives_accepted < positives_total`).
   7. **Escalate**: `perf_outcome` is `Undetermined`, corpus is empty, or
      negative discrimination is incomplete.
   8. **Accept**: all seven gates clear.

The investigation trace, minimal reproducer, every rejected/accepted
`PatchAttempt`, and final `TriageStatus` (`resolved` or `escalated`) are sealed
with a canonical SHA-256 digest (`TriageDossier::sealed_sha256`) and rendered
into a clickable, self-contained `report.html` Triage Dossier.

## Scope and Limitations

Keep these evidence boundaries strictly separate:

- **Local Rust IEEE-754 simulation vs. physical NVIDIA GPU execution**:
  `crates/oracle-workload` executes deterministic, bit-exact software models of
  `BF16`, `FP16`, `FP8 E4M3FN`, and `FP8 E5M2` kernels in Rust. That makes
  calibration fast, reproducible, and runnable on any CI runner without GPUs,
  but it does **not** test Triton/NVCC PTX-to-SASS codegen, Hopper/Ampere
  Tensor Core warp-level MMA accumulation ordering, shared-memory bank
  conflicts, or physical NCCL collective transport.
- **Bridging to real H100/A100 hardware**:
  `examples/ml-workloads/triton_workload_bench.py` implements the same 4
  kernels, 7 regimes, tolerances, and 20-variant corpus using real `@triton.jit`
  kernels (with PyTorch CUDA/CPU fallbacks), capturing CUDA-event `samples_ns`
  latencies and GPU hardware metadata (`workload-gpu-report.json`) matching
  `PerfSampleSet` and `DiscriminationReport`. Run `--mode gpu` on target
  hardware whenever making claims about real GPU kernel performance or
  compiler behavior.
- **Finite corpus and finite regimes**:
  Passing `CalibratedWorkloadOracle` with 0 escapes certifies discrimination
  against the versioned planted-mutant corpus and the seven adversarial input
  regimes. It is not a universal formal equivalence proof over arbitrary tensor
  shapes, dynamic graphs, or unseen compiler transformations. Any newly
  discovered production kernel bug should be added monotonically to the corpus
  as a new negative instance.
