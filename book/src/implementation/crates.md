# Crates

The Cargo workspace groups crates into four layers. The adapters depend on the
core, which stays independent of every adapter.

## The Core

| Crate | Responsibility |
|---|---|
| `scribe-core` | The traits `Claim`, `Oracle`, and `Corpus`, the types `Outcome`, `DiscriminationReport`, and `Verdict`, and the function `validate`. |
| `scribe-claim` | The claim package schema, path containment and digest checks, and sealing. |

`scribe-core` has no knowledge of any subject. It compiles with every other
crate removed, which is what lets one definition of measurement serve all
workflows. [The Verdict Core](../architecture/verdict-core.md) describes it.

## Oracles

Each oracle crate adapts one acceptance procedure to the `Oracle` trait and
supplies a corpus type for it.

| Crate | Oracle |
|---|---|
| `oracle-cargo` | A `cargo test` run on a staged copy of a Rust project, with output classification. |
| `oracle-foundry` | A `forge test` run on a staged copy of a Foundry project. |
| `oracle-workload` | Numerical and statistical checks on simulated ML workloads, scheduling and triage fixtures. |
| `oracle-lean` | The prove-then-refute procedure for a circuit, decided by the Lean kernel. |
| `oracle-differential` | A comparison of two implementations of one function on a finite set of inputs. |
| `butterfly` | A bounded search over a protocol model, with each result checked by Lean. |

The differential oracle accepts when a candidate implementation agrees with a
reference on every input in its list. Agreement on a finite list is evidence and
not a proof of equivalence, and the crate's own corpus includes a planted defect
that the default input sizes do not reach.

## The Circuit Pipeline

| Crate | Responsibility |
|---|---|
| `circuit-ir` | The intermediate representation of a circuit and its fingerprint. |
| `scribe-frontend` | The trait that a circuit frontend implements. |
| `frontend-toml` | Reads a hand-written TOML circuit description. |
| `frontend-rust` | Extracts a circuit from Rust circuit code by recording its synthesis, and checks gate and constraint counts against the host library. |
| `scribe-macros` | A macro that runs an extraction inside an ordinary Rust test. |
| `lean-emit` | Generates the Lean theorem, its negation for refutation, and the audit commands that follow them. |
| `proof-pilot` | The loop that asks a model for a proof body, builds it, and feeds back the errors. |

The fingerprint of a circuit covers its name, modulus, variables, constraints,
hypotheses, specification, and the identity of the frontend that produced it. It
is the key under which results are cached, so a change to any of these
invalidates earlier results.

## The Command Line

| Crate | Responsibility |
|---|---|
| `scribe-cli` | The `scribe` binary: argument parsing, claim verification, the result cache, corpus maintenance, and report rendering. |
| `bench` | A harness that repeats proof sessions and reports pass rates with confidence intervals. It raises an alarm if a deliberately unsound circuit is ever proved. |

The Lean side lives in `lean/ZkGadgets`. It holds the proved circuits, the audit
commands in `Audit.lean`, the protocol models used by `scribe butterfly`, and
the stored evidence files.
