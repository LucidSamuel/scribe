# ML Workload Validation

An attention kernel may work for sequences of exactly 16 elements and fail on
the seventeenth. Tests that always use multiples of a tile size can miss the
last, partially filled tile. Scribe uses this and other boundary conditions to
compare two numerical checks on the same set of implementations.

## Run the simulation

```sh
scribe workload calibrate --output /tmp/scribe-ml-calibration
```

The Rust command simulates RMS normalization, attention, block-scaled FP8
matrix multiplication and distributed gradient clipping. Each family has one
safe control and four deliberately faulty variants. The basic check uses
standard random inputs. The calibrated check changes both the tolerances and
the input selection, using seven regimes including zero blocks, large
outliers and partially filled tiles.

Open `report.html` to see which inputs first exposed each defect. The same
directory holds `report.json` and `summary.txt`. The results describe these
20 variants only. The statistical checks use synthetic timings and require
an inconclusive verdict on a noisy control.

Scheduler savings are modeled. The demo assigns job costs, uses known labels
to prioritize work, seeds a cache with safe controls and cancels pending
work after a rejection. Measuring a production speedup would require timing
real jobs.

## Reproduce a failure

```sh
scribe workload triage --mutant flash-attn-missing-tail-mask \
  --output /tmp/scribe-ml-triage
```

Compare the starting and reduced shapes in `dossier.json` or `report.html`.
The command evaluates three predefined attempts. The first weakens the
tolerance. The second triggers a simulated slowdown. The third restores the
baseline. A resolved case means that the last fixture met the evaluation
criteria. No project files were patched.

## Plan a hardware run

```sh
python3 examples/ml-workloads/triton_workload_bench.py --mode dry-run
```

The plan uses only Python's standard library. To collect CPU measurements use
`--mode cpu` with PyTorch. For GPU measurements use `--mode gpu` with a
CUDA-enabled PyTorch installation on an NVIDIA host. Check the report's
`hardware.backend` before attributing measurements to Triton. The harness
can fall back to PyTorch CUDA.
