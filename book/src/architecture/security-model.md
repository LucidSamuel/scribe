# Trust Boundaries

Every Scribe result is a statement about specific inputs, checked by specific
tools. This chapter states, for each workflow, what a result establishes and
what it takes on trust. It then covers the two operational concerns that apply
to all of them: Scribe runs code from the project it examines, and its outputs
can contain sensitive material.

## What Each Workflow Establishes {#workflows}

### Claim Verification

A receipt from `scribe claim verify` establishes four things. The listed files
had the recorded digests throughout the run. Each named theorem is defined in
its artifact and has the stated type. Every local declaration it depends on
passed the kernel a second time. Its axioms are exactly the declared subset of
the three standard ones.

It trusts the Lean binary and kernel, the compiled dependencies outside the
project, and the project's own code during elaboration. It does not examine
`heuristics` or `cost_ledger` entries, and it does not judge whether a statement
means what its author intends. [Kernel Replay](kernel-replay.md#trust) gives the
details.

### Test Calibration

A calibration report establishes how one test suite responded to each listed
mutant, under the classification rules in
[Rust Test Calibration](../guide/cargo-calibration.md#classification).

It trusts the Rust or Foundry toolchain. Its scope is the manifest: the report
measures the suite against the mutants someone wrote down. A clean report is not
a statement about bugs outside the manifest, and a manifest of weak mutants
yields a clean report for a weak suite.

### Circuit Verification

A `SOUND` result establishes that the theorem generated from the circuit
description is proved from the three standard axioms. An `UNSOUND` result
establishes a concrete counterexample at one prime.

It trusts that the circuit description matches the circuit that is deployed. A
description written by hand as TOML is only as faithful as its author made it.
Scribe's extraction from Rust circuit code checks constraint and wire counts
against the host library, and it does not prove that the two have the same
meaning. The specification is trusted to express the intended property, subject
to the [audits](spec-auditing.md). A cached result from `scribe check`
additionally trusts the local cache directory.

### State-Machine Exploration

A `checked_refutation` establishes that a specific action sequence drives the
Lean model of a variant to a state that violates the invariant. A `checked_safe`
establishes a theorem about every action sequence of that model.

Both are facts about the model. Whether the model is faithful to a real contract
or protocol is outside what the command checks, and the bundled models are small
by design.

## Running Untrusted Code {#execution}

Scribe executes the projects it examines. `lake build` runs Lean elaboration,
which can execute arbitrary code through macros and syntax extensions.
`cargo test` runs build scripts, procedural macros, and tests. `forge test`
compiles and runs contracts and can invoke external commands if the project
enables them.

The temporary copies that the calibration commands use protect the source tree
from edits. They do not restrict access to the rest of the machine. Run Scribe
on projects you trust, or inside a container or virtual machine with no
credentials and no sensitive mounts.

The same applies to proofs written by a model. `scribe judge` and
`scribe refute` compile model output with Lean on the host, and a disposable
environment is the appropriate place for that.

## Credentials {#credentials}

Scribe removes provider credentials from the environment of the processes it
starts. The Lean and Lake processes run without the model provider variables,
such as `ANTHROPIC_API_KEY` and `OPENAI_API_KEY` and their `_FILE` forms. The
`cargo` process runs without ten provider, cloud, and registry tokens. The
`forge` process starts from an empty environment with a short list of variables
passed through.

These measures reduce accidental exposure. They are not a guarantee against a
hostile project, which can read files directly. The staging copies exclude
common credential files for the same reason and with the same limit.

## Outputs {#outputs}

A receipt is a record of one run on one machine. It is not signed, and nothing
in it prevents editing. To rely on someone else's receipt, check out the pinned
revision and run the verification again.

Commands that call a model send proof context and compiler diagnostics to the
selected provider. Treat those inputs, the provider's responses, and the saved
transcripts as potentially confidential, and write them to a private directory.

To report a vulnerability in Scribe, follow the private process described in
`SECURITY.md` in the repository.
