# Scribe release plan

The release test is a reviewer's ability to replay a proof, check a recorded
quantity independently and describe the remaining assumptions from the report.
Keep a failure, an unanswered question and a checked theorem visible together.

## Current status

The local build includes M0 through M4.1. The [reproduction guide](docs/evidence.md)
walks through a passing calculation, four range-check proofs and a report
that rejects a 100 ms latency target. The original R4 archive supports a
comparison of recorded peaks. Independent comparison of the final outputs
would require its missing candidate vectors. M4 captures a new run
separately. The next release check is a second engineer's independent replay of the report.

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
Future work should instrument an actual worker boundary and test recovery
under process loss and concurrent access.

## M4.1 · Recovery and evidence validation

Prove permanent retirement after restart from a reserved state. Check that
reopening the slot breaks the proof. Exercise SQLite recovery and a changed
retry from one sender against both interpreters. Distinguish malformed input
from divergent execution and expose declared trust separately from replay.
The [v2 output contract](docs/reservation-traces.md#output-labels-and-compatibility)
binds resource, encoding and count alongside the epoch, history and words.
Preserve the original v1 reports for historical comparisons.

## Research after this release

* Freeze numerical regimes before selecting independent implementation changes
  and additional safe controls. Compare missed defects, false alarms and
  inconclusive results at equal case and wall-time budgets. Repeat on physical
  devices before making performance claims.
* Extend the conditional Horner result one verified relationship at a time.
  Track the extractor, Rust implementation, compiled binary and recorded
  execution separately. Keep the existing axiom audit.
* Have a second engineer reproduce the exported report from a clean checkout
  before adding benchmark adapters or a Theora viewer.
