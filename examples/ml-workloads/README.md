# ML Workload Validation Examples (`examples/ml-workloads`)

Standalone PyTorch + Triton benchmark harness for reproducing Scribe's numerical
calibration and warmup-trimmed latency measurements across four frontier-training
kernel families (`rmsnorm`, `online_softmax_attention`, `block_fp8_gemm`,
`distributed_grad_clip`) and 20 corpus entries (4 safe controls + 16 planted
harmful mutants).

See [`docs/workload-validation.md`](../../docs/workload-validation.md) for the
full methodology, threat model, and trust boundaries.

## 1. Local Offline Validation (No GPU / No PyTorch Required)

Run Scribe's deterministic Rust calibration, scheduler, performance, and triage
pipeline locally:

```sh
cargo run -p scribe-cli -- workload calibrate --output /tmp/scribe-workload
```

Smoke-test the Python benchmark harness offline with zero third-party
dependencies (verifies syntax and prints the 4-kernel × 20-mutant matrix and
planned GPU regimes):

```sh
python3 -m py_compile examples/ml-workloads/triton_workload_bench.py
python3 examples/ml-workloads/triton_workload_bench.py --mode dry-run
```

If PyTorch is installed locally without CUDA, you can also run the PyTorch CPU
fallback against the `fp64` references:

```sh
python3 examples/ml-workloads/triton_workload_bench.py \
  --mode cpu \
  --output /tmp/workload-cpu-report.json
```

## 2. One-Command NVIDIA H100 / A100 GPU Run

On an NVIDIA GPU host with PyTorch and Triton installed, run the full Triton
CUDA benchmark and export a Scribe-compatible JSON report (including GPU model,
CUDA/PyTorch/Triton/driver versions, SM clocks, discrimination counts, and
warmup-trimmed CUDA event `samples_ns`):

```sh
python3 examples/ml-workloads/triton_workload_bench.py \
  --mode gpu \
  --output workload-gpu-report.json
```

If Triton is not installed on the GPU host (or when `--no-triton` is passed),
the script falls back cleanly to PyTorch CUDA kernels and records
`"backend": "pytorch+cuda"` in the report metadata.

## Useful Options

- `--kernel <name>`: Restrict execution to one or more kernels (`rmsnorm`,
  `online_softmax_attention`, `block_fp8_gemm`, `distributed_grad_clip`).
- `--warmup <N>`: Untimed warmup iterations discarded before recording latencies
  (default: `5`).
- `--samples <N>`: Timed latency samples collected per kernel in `samples_ns`
  (default: `25`).
- `--seed <N>`: Base deterministic RNG seed (default: `42`).
- `--no-triton`: Force PyTorch fallback on CUDA to compare against Triton JIT.

## Exit Codes

- `0`: `dry-run` succeeded, or in `cpu`/`gpu` mode `calibrated_adversarial`
  caught all harmful mutants and accepted all safe controls.
- `1`: Zero escapes, but one or more safe controls failed acceptance.
- `2`: `ESCAPE ALARM` — one or more harmful mutants escaped the calibrated
  adversarial suite.
- `3`: Missing runtime prerequisite (`torch` absent in `cpu`/`gpu` mode, or
  CUDA unavailable in `gpu` mode).
