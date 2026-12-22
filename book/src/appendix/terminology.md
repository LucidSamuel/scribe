# Terminology

Each entry gives the meaning a term has in this book and links to the chapter
that introduces it.

**Artifact.** A file listed in a claim package by relative path and SHA-256
digest. See [Claim Packages](../guide/claims.md).

**Binding theorem.** A theorem added by the claim probe whose type is a package
statement and whose proof is a reference to the claimed declaration. The kernel
accepting it shows that the declaration proves the statement. See
[Kernel Replay](../architecture/kernel-replay.md#probe).

**Claim.** A statement about a subject that an oracle can decide. See
[The Verdict Core](../architecture/verdict-core.md#oracle).

**Claim package.** A JSON file that pins a source revision and toolchain, lists
artifacts, names theorems with their expected statements, and records heuristics
and costs separately. See [Claim Packages](../guide/claims.md).

**Corpus.** A versioned set of subjects for one oracle, each labeled as a
positive or a negative. See
[Verifiable Security Evidence](../concepts/verifiable-security-evidence.md#oracles).

**Discrimination.** The measured performance of an oracle on a corpus: negatives
rejected out of the total, and positives accepted out of the total.

**Escape.** A negative that an oracle accepted. The calibration commands exit
with code 2 when one occurs.

**Heuristic.** An entry in a claim package recording an assumption that is not
proved, with its scope, evidence, and limitations.

**Kernel.** The component of Lean that type-checks every declaration. A theorem
the kernel has accepted is correct relative to the axioms it uses. See
[Kernel Replay](../architecture/kernel-replay.md#gaps).

**Kernel replay.** Reading compiled declarations from disk and sending each
through the kernel again in a separate process. See
[Kernel Replay](../architecture/kernel-replay.md#replay).

**Mutant.** A single text replacement applied to a copy of a project, labeled as
harmful or safe. See
[Rust Test Calibration](../guide/cargo-calibration.md#manifest).

**Negative.** A corpus subject that is known to be wrong and that the oracle
must reject.

**Oracle.** A procedure that takes a claim and a subject and returns an outcome.

**Outcome.** One of `Accept`, `Reject`, and `Undetermined`. See
[Verifiable Security Evidence](../concepts/verifiable-security-evidence.md#outcomes).

**Positive.** A corpus subject that is known to be right and that the oracle
must accept.

**Receipt.** The JSON record printed by a successful `scribe claim verify`. It
describes one run and is not signed.

**Safe control.** A mutant that preserves behavior and is included as a
positive.

**Seal.** A validated claim package together with the SHA-256 of its serialized
form. A seal attests to structure and file contents and not to any theorem.

**Separating witness.** A concrete assignment that satisfies one specification
and violates another, which shows that the two differ. See
[What an 8-Bit Range Check Proves](../deep-dives/range-check.md#separation).

**Sound.** Said of a circuit for a specification when every assignment
satisfying the constraints satisfies the specification.

**Undetermined.** The outcome of a check that could not reach a decision. It
counts neither as catching a negative nor as accepting a positive.

**Vacuous.** Said of a theorem that is true for a reason unrelated to its
subject, such as hypotheses that cannot hold together. See
[Specification Auditing](../architecture/spec-auditing.md#vacuity).

**Variant.** A protocol model with one rule altered. See
[State-Machine Exploration](../guide/butterfly.md#models).

**Verdict.** An outcome paired with the discrimination status of the oracle that
produced it.

**Verifiable security evidence.** A result that can be reproduced from pinned
inputs and that comes with a measurement, or a kernel check, of the procedure
that produced it.
