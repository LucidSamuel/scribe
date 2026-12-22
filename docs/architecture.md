# Architecture

Scribe hosts acceptance oracles and measures their ability to distinguish known
positive and negative claims. The verdict core is independent of the subject:
a Lean proof and a differential test are different kinds of evidence.

## Data flow

```mermaid
graph LR
    A[TOML or Rust circuit] --> B[CircuitIR]
    B --> C[Lean scaffold]
    C --> D[proof-pilot: prove or refute]
    D --> E[Lean oracle]
    F[MSM implementation pair] --> G[Differential oracle]
    E --> H[Verdict with discrimination status]
    G --> H
    J[ML software models] --> K[Numerical and performance checks]
    K --> H
    I[Versioned positive and negative corpora] --> H
```

## Crate boundaries

| Crate | Responsibility |
|---|---|
| `scribe-core` | Domain-independent claims, oracles, corpora, outcomes and verdicts; every verdict carries measured or explicitly unmeasured discrimination. |
| `scribe-claim` | Schema v1 claim packages, root-containment validation, and deterministic SHA-256 sealing. |
| `butterfly` | Bounded state-machine mutation explorer (`trading`, `solana-vault`, `evm-erc4626`) and Lean witness verification. |
| `oracle-cargo` | Rust `cargo test` mutation-calibration oracle with isolated staging, process-group timeouts, and fail-closed classification. |
| `oracle-foundry` | Solidity `forge test` mutation-calibration oracle with isolated staging and fail-closed classification. |
| `oracle-workload` | [ML workload validation](workload-validation.md), including numerical simulation, statistical checks, modeled scheduling and predefined triage attempts. |
| `circuit-ir` | Polynomial constraints, public/private variables, specifications and provenance; TOML/JSON representation. |
| `scribe-frontend` | Circuit extraction interface. |
| `frontend-toml` | Hand-authored TOML input and emitter regression snapshots. |
| `frontend-rust` | Structure-only extraction from Rust circuit code, checked against host gate/constraint counts; pinned upstream revision. |
| `scribe-macros` | Extraction through a circuit crate's ordinary Rust tests. |
| `lean-emit` | Circuit proof/refutation scaffolds and audit commands. |
| `proof-pilot` | Bounded LLM proof-body editing, build/LSP feedback, journals and replay. |
| `oracle-lean` | Circuit claims adjudicated by kernel-checked proofs or refutations; exhaustion remains undetermined. |
| `oracle-differential` | Finite MSM differential comparisons and their discrimination corpus; not a universal equivalence proof. |
| `scribe-cli` | User commands, schema checks, artifact binding, cache and corpus operations. |
| `bench` | Repeated gadget sessions, pass@k, Wilson intervals and planted-negative alarms. |

## Acceptance boundaries

[`scribe claim coverage`](claim-packages.md) runs verification and separates the
identity of the package from the receipt of one run. [`scribe evidence verify`](evidence.md)
can independently recalculate a reported value without requiring a theorem.
Each result applies to its stated inputs and method.

The offline workload scheduler compares assigned costs with known labels,
a cache seeded with safe controls and early cancellation. Its savings are
modeled. The Python hardware harness records its execution backend separately.

The proof loop builds the Lake project and compiles the exact target file.
It patches proof bodies while preserving statements, and screens forbidden
source tokens. Generated circuit scaffolds carry `#audit_axioms`, which checks
transitive dependencies against `{propext, Classical.choice, Quot.sound}`.
A scaffold containing a proof hole must fail that gate. A successful build alone
is not an axiom audit for arbitrary external Lean files.

`scribe check` binds recorded artifacts to regenerated circuit statements before
caching their evidence. C1 hypothesis-use probes are reported, non-gating in
that path; syntactic use is not proof that an assumption is logically necessary.
C2/C3 finite-model witnesses test conclusion falsifiability and antecedent
satisfiability. These checks provide evidence about a specification, not a proof
that it expresses the intended protocol.

A refutation is evidence against the precise statement instantiated. Exhausting
a refutation budget is not a soundness proof. Likewise, benchmark refusal of a
planted negative is distinct from constructing its counterexample.

## Scope

Current extraction and benchmarks primarily target circuit constraints; they do
not establish protocol soundness or Rust-to-Lean semantic refinement. Retired
integrations are recoverable from the archive revision listed in the README.
