# The Proof Loop

The `proof-pilot` crate runs the conversation between a language model and Lean
that `scribe judge`, `scribe refute`, and `scribe demo --live` rely on. The
model is an untrusted source of text. This chapter describes the loop and the
measures that keep model output from affecting what gets accepted.

## One Iteration {#iteration}

The loop starts from a Lean file containing a theorem whose proof is a
placeholder. In each iteration it sends the model the file and the errors from
the last build, receives a proposed proof body, splices it into the file, and
builds.

```mermaid
graph LR
    F[Lean file] --> M[Model proposes a proof body]
    M --> S[Splice into the file]
    S --> B[Build with Lean]
    B -->|errors| M
    B -->|accepted| D[Done]
```

The loop stops when a build is accepted or when the iteration budget is spent.
Running out of budget is reported as exhaustion, which the commands map to an
undetermined outcome.

## What the Model Can Change {#patching}

The model's reply is not written to disk as it stands. The patcher keeps the
file up to the start of the proof body and everything after the proof, and it
replaces only the body. If the reply repeats the theorem statement, the repeated
statement is discarded. The model may add `import` and `open` lines to the file
header, which proofs sometimes need.

The statement of the theorem therefore comes from Scribe's generator and not
from the model. `scribe judge`, `scribe refute`, and `scribe check --record`
additionally compile a binding check that gates the verdict on confirming the
accepted file proves the generated statement with trusted axioms only, as
[Circuit Verification](../guide/circuits.md#judge) describes.

## Acceptance {#acceptance}

A candidate is accepted when all of the following hold.

1. The Lake project builds and the target file compiles.
2. The source contains none of the tokens `sorry`, `axiom`, and `native_decide`.
   The scan ignores comments and strings.
3. The build output for the file does not mention those words either, which
   catches a `sorry` introduced indirectly.

Every theorem that Scribe generates for a circuit is followed by an
`#audit_axioms` command, and the patcher preserves it. A build that succeeds has
therefore also passed the kernel-level axiom audit. The token scan is a fast
first filter, and the audit is the check that matters.

The crate can be used on files that carry no audit command, and in that case
acceptance rests on the build and the token scan alone. Scribe's own commands
always generate the audit.

## Several Candidates per Iteration {#samples}

With `--samples-per-iter K`, the loop requests $K$ replies in parallel. It
patches each one in memory, drops candidates that produce identical files, sorts
the rest from shortest to longest, and builds them in that order. The first
candidate to pass is accepted.

Asking for more candidates raises the chance that one is correct and cannot
raise the chance of accepting a wrong one, since each candidate faces the same
build and audit.

## Credentials {#credentials}

The model request and the Lean build are separate processes. Before starting
`lake` or `lean`, the loop removes the provider credential variables from the
child's environment, so code that runs during elaboration does not inherit an
API key.

Backends are selected by name. The default calls a local `claude` command-line
client. The others call a provider's HTTP interface directly or any endpoint
that follows the OpenAI request format.

## Transcripts and Replay {#replay}

The standalone `proof-pilot` binary can save a session as a JSON transcript. The
transcript records, for each iteration, the file before and after, the prompt,
the reply, the build errors, and the fate of every candidate. It also records
the Lean toolchain and the Mathlib revision.

Replaying a transcript writes each recorded file in order and, with `--verify`,
builds each one. No model is called, so a replay costs nothing and gives the
same result each time. A replay refuses to run when the recorded toolchain or
Mathlib revision differs from the current one, since a proof that built under
one version may not build under another. `--allow-toolchain-mismatch` turns the
refusal into a warning.
