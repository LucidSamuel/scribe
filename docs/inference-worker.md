# Verify a CPU inference worker

A worker can supply an incorrect logit twice, once as its output and again as
the reference. It can also supply a consistent delivery label. The ordinary
comparison then passes. For this example Scribe independently evaluates a
trained character model in Rust using a plan selected by the reviewer.

## Replay the recorded run

Start in a trusted checkout with the [pinned tools](../book/src/guide/installation.md).
The worker plan is data. Only use a trusted Lean project for formal replay.

```sh
cargo build --locked --release -p scribe-cli
(cd lean && lake build)
target/release/scribe evidence verify examples/worker/recorded \
  --worker-plan examples/worker/plan.json \
  --claim examples/claims/reservation.json --root . --lake-dir lean \
  --format json > target/worker-report.json
python3 scripts/test-worker.py --binary target/release/scribe --with-lean
```

These commands use the saved recording and require no PyTorch or model service.
The regression script also checks that the recorded worker source digest still
matches the repository file. Verify the plan against a trusted revision **before**
reviewing a recording. Supplying a plan chosen by the producer lets the producer
choose the computation being verified.

| Report section | Expected observation |
|---|---|
| `worker` | All 64 contexts and greedy tokens match. All 1,728 signed logits match Rust. |
| `checks` | Python's separately computed reference matches the submitted vector. |
| `correspondence` | 128 transitions match the reservation model. The 64 accepted labels bind the full output vectors. |
| `formal` | The kernel replays five reservation declarations. Their scope is the abstract state machine. |

The CLI returns 0 when all requirements pass. Omitting the explicit plan or
the companion proof leaves a valid record undetermined (1). A different
plan digest, incorrect prediction or divergent trace causes rejection (2).
Malformed plans or unsupported bindings produce an error (3). The first
worker divergence uses zero-based epochs and logit indices. A supplied
`--worker-plan` cannot silently fall back to plain vector comparison.

## Collect new evidence

Use a POSIX machine with Python 3.10+ and a CPU PyTorch installation.
The example was tested with Python 3.12 and PyTorch 2.2.2. Choose a fresh
run directory. Run from the root after building the release binary.

```sh
python3 scripts/capture_worker.py target/worker-run
target/release/scribe evidence verify target/worker-run/evidence \
  --worker-plan examples/worker/plan.json \
  --claim examples/claims/reservation.json --root . --lake-dir lean
python3 scripts/test-worker-live.py --binary target/release/scribe \
  --with-lean --reports target/worker-review
```

The controller launches [the worker](../scripts/inference_worker.py) as a
separate process over local pipes. It submits the next epoch number. The
worker derives the input from its prompt or the preceding committed result,
performs an integer PyTorch forward pass and persists the result and label
together. The reply comes from reading back the committed row. The controller
computes a second vector using scalar Python. The reviewer independently
reconstructs the sequence using Rust, including its own previous predictions.
No code or command path is loaded from the evidence.

The output under `evidence/` contains only a manifest and measurements.
The SQLite ledger sits beside that directory. Treat both as sensitive for
any private workload. This example contains only repository-derived text.
The per-row `host_ns` spans feature construction through output formatting.
It excludes IPC and SQLite commits and has no verified performance target.

## What the model computes

The [plan](../examples/worker/plan.json) fixes the worker script digest,
eight prompts, eight greedy steps per prompt and 15,643 parameters. To train
again on the project's own text, run

```sh
python3 scripts/train-worker.py target/new-plan.json
python3 scripts/capture_worker.py target/new-run --plan target/new-plan.json
```

The trainer uses the guide chapters and reports next-character accuracy on
separate architecture chapters. This is a small in-domain check. Training can
vary across libraries and machines. Use the exact new plan when verifying a
new run. A training run never replaces the reviewed plan automatically.

- The vocabulary is space then lowercase a through z. Eight one-hot characters
  flatten to 216 entries. A 64-unit ReLU layer feeds 27 logits.
- Weights are signed bytes. The trainer multiplies both weight matrices and
  the first bias by 64 and the final bias by 4,096 before rounding. Inference
  uses signed 64-bit accumulation and selects the first maximum. Logits are
  sign-extended to canonical 128-bit hexadecimal words for the evidence format.
- Version 1 permits 1–64 prompts and 1–64 steps. Epochs start at zero and
  enumerate each history in prompt order. The v2 reservation resource includes
  the SHA-256 of the exact plan bytes. The two steps are reserve and deliver.
  See [delivery label encoding](reservation-traces.md#output-labels-and-compatibility).

## Failure and recovery tests

The offline regression changes the output and the reference at epoch 9,
logit 3, then recomputes the delivery label and measurement hash. The trace
and comparison pass but independent model replay rejects the run.

The live test submits the same slots to two processes, verifies one winner
per slot, checks the ledger and replays the winners through Scribe. Losers
are tested by the harness. Their refusals are outside the winning traces.
It separately kills a worker after reservation, inside the transaction and
after commit before the reply. The supervisor waits for the worker to exit
before recovery. A reserved slot is retired. A committed slot stays spent.
A lost reply may stay lost. There is no guarantee of eventual delivery.

These checks assume a retained database, exclusive recovery and a trusted
local recorder. A new database starts a new run. Restoring an old snapshot,
forging a recording or reusing an entire valid run is outside this check.
The script digest is a statement about the recorded source. There is no
authentication of the executing binary, clock or hardware. This experiment
does not establish confidentiality, GPU execution, LLM speed or distributed
fault tolerance.
