# Scribe release plan

The release test is a reviewer's ability to replay a proof, check a recorded
quantity independently and describe the remaining assumptions from the report.
Keep a failure, an unanswered question and a checked theorem visible together.

## Current status

Scribe covers M0 through M4.1 and the M6 and M7 CPU worker examples. M5 added a read-only [Theora viewer](https://github.com/LucidSamuel/theora/pull/2).
The [M5.1 release replay](docs/release-replay.md) produces all six review
cases from a trusted checkout or source archive. A separate reviewer should
reproduce the results and document any differences before release.

## M0 · Consolidation

Keep Cargo, Foundry, Butterfly, external Lake replay and ML validation in one
source build. The original combined Rust baseline is 333 passing tests. Check
the reconciled lockfile against the Horner extraction, rebuild the Lean project
with only its dependency cache, run the CLI examples, Python and book checks,
and exercise the GPU plan in an environment where importing PyTorch fails.
Label assigned scheduler costs and scripted repairs explicitly.

The standalone tree retires the Orchard competition model, accounting and
reference fixtures, two example packages, three scripts and corresponding CI
checks. Review this scope separately. Those paths remain recoverable at
`ec8f69c`. Tests on the retained tree say nothing about retired workflows.
The general Poseidon S-box and range-check claims remain regression targets.

## M1 · Formal coverage

Recheck the four range-check declarations and report their exact statements,
axioms and artifact identities. Separate stable package identity from the run.
Substituting a statement or changing a pinned file must prevent acceptance.
Require explicit gaps for intent, implementation, serialization, binaries,
hardware and revision provenance.

## M2 · Experimental evidence

Check measurements without a proof project. Bind the input bytes to a digest
and evaluate typed operations locally. Check 16 times 30 ms against 480 and
481 ms. Preserve missing inputs and unsupported calculations as undetermined.
With a trusted proof project supplied explicitly, replay its declarations and
evaluate a referenced ledger entry independently in the same report.

## M3 · Reproducible inference case study

Prove at-most-once acceptance under durable transitions. Exhibit fresh progress,
an observed but rejected retry and a faulty rollback control. Check a finite
record against its reference, count frames and recalculate timings separately
from projections. Require original raw records before attributing replay to an
external experiment. Preserve visibility, range and deployment assumptions.
See [evidence reproduction](docs/evidence.md) and [the model](docs/reservation.md).

## M3.1 · Evidence completeness and replay

Pin the required sample counts in the manifest. For vector comparisons, bind
each pair of canonical 128-bit vectors to its history and epoch. Check exact
dimensions and order, including omissions and extra observations. Require
all reported flags to pass when the experiment calls for it. Export the
private receipt from the same mixed verification run. Exercise the claim
regressions without Git metadata and smoke-test the release binary.

R4 supplies one peak per epoch. Capturing complete candidate vectors for the
next experiment remains separate work. See the [data contract](docs/evidence.md).

## M4 · Recorded execution correspondence

[Replay complete candidates and SQLite traces](docs/reservation-traces.md).
The new seeded run checks 33,792 words over 128 epochs against an independent
clear computation. Each recorded delivery is checked against the baseline
Lean step function. The receiver covers final output delivery only.
M6 extends this check to a worker process and exercises recovery and competing callers on a single host.

## M4.1 · Recovery and evidence validation

Prove permanent retirement after restart from a reserved state. Check that
reopening the slot breaks the proof. Exercise SQLite recovery and a changed
retry from one sender against both interpreters. Distinguish malformed input
from divergent execution and expose declared trust separately from replay.
The [v2 output contract](docs/reservation-traces.md#output-labels-and-compatibility)
binds resource, encoding and count alongside the epoch, history and words.
Preserve the original v1 reports for historical comparisons.

## M5.1 · Release reproduction

Recheck the pinned Horner inputs, compare a fresh extraction to the complete
model and proof, and run Lean. Replay the historical latency case and five
synthetic cases, keeping the reports separate from private receipts. Check
the release archive in a fresh directory without Git or saved project builds.
Record hosted CI, container tests and independent review separately.

## M6 · Local inference worker

[Replay a trained CPU model](docs/inference-worker.md) from a separately
selected plan. Compare complete predictions and accepted outputs, including
a control in which the recorded and reference logits were changed together.
The live harness races two workers for one SQLite ledger and kills processes
before and after commit. The six M5.1 review cases remain separate.

## M7 · Execution provenance and authenticated collection

[Challenge and authenticate a CPU capture](docs/execution-provenance.md).
Bind the plan and four source files before launch. Check each committed
delivery against the challenge, then verify the collector signature, model
outputs and Lean transitions independently. Keep archive review repeatable.
Require a retained reviewer ledger for one-time local acceptance.

A trusted collector can still misreport its runtime or clock. Independent
machine identity, isolated signing and rollback-resistant storage remain open.

## Research after this release

* Freeze numerical regimes before selecting independent implementation changes
  and additional safe controls. Compare missed defects, false alarms and
  inconclusive results at equal case and wall-time budgets. Repeat on physical
  devices before making performance claims.
* Extend the conditional Horner result one verified relationship at a time.
  Track the extractor, Rust implementation, compiled binary and recorded
  execution separately. Keep the existing axiom audit.
* Use independent replay feedback to improve the release instructions before
  adding more benchmark adapters.
