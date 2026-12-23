# Circuit Verification

An arithmetic circuit is a set of polynomial equations over a prime field, and a
circuit is **sound** for a specification when every assignment that satisfies
the equations also satisfies the specification. The circuit commands turn that
sentence into a Lean theorem and try to settle it in both directions.
`scribe judge` looks for a proof and then for a counterexample, `scribe refute`
looks for a counterexample only, and `scribe check` reports what has already
been settled.

A language model writes the candidate proofs. The Lean kernel decides which
candidates are accepted, so a wrong candidate costs compile time and nothing
else.

## Describing a Circuit {#gadget}

A circuit is described in a TOML file. The 8-bit range check in
`examples/range-check/gadget.toml` begins as follows.

```toml
name = "range-check-8bit"
modulus = "21888242871839275222246405745257275088548364400416034343698204186575808495617"
soundness_spec = "ZMod.val x < 256"

[[hypotheses]]
name = "hp"
lean_type = "p > 256"

[[witnesses]]
id = 0
name = "x"
```

The file continues with the remaining variables and the constraints. Each
constraint is a labeled polynomial that must equal zero. `soundness_spec` is the
conclusion of the theorem, written as a Lean proposition over the variable
names, and each entry under `hypotheses` is an extra assumption the theorem may
use.

Scribe reads this file into an intermediate representation and generates one
Lean theorem from it. The theorem quantifies over a prime $p$ and the variables,
assumes the hypotheses and every constraint, and concludes the specification.
The same representation can also be supplied directly as JSON, validated against
`schema/circuit-ir-v1.json`.

```mermaid
graph LR
    T[Circuit file] --> I[Intermediate representation]
    I --> S[Lean theorem with an empty proof]
    S --> P[Proof loop]
    P --> K[Lean kernel]
    K --> E[Stored proof or counterexample]
```

## Judging a Circuit {#judge}

```sh
scribe judge --gadget examples/range-check/gadget.toml \
  --prove-iters 5 --refute-iters 4 --samples-per-iter 2
```

`judge` first tries to prove the theorem. The model proposes a proof body, Lean
builds the file, and the errors go back to the model for another attempt, up to
`--prove-iters` times. A kernel-accepted proof settles the question for every
prime and every assignment, and the command prints `SOUND` and exits with code
0.

If the proof budget runs out, `judge` switches sides. It instantiates the
theorem at one small concrete prime, negates it, and asks the model to prove the
negation by exhibiting an assignment that satisfies every constraint and
violates the specification. A kernel-accepted counterexample prints `UNSOUND`
and exits with code 2. If that budget also runs out, the command prints
`UNDETERMINED` and exits with code 1.

`--samples-per-iter` requests several candidates per round. Scribe removes
duplicates, builds the shortest first, and accepts the first one that passes.
The model backend is selected with `--backend` and defaults to a local `claude`
command-line client.

Before printing `SOUND` or `UNSOUND`, Scribe compiles a binding check confirming
that the accepted theorem proves the exact statement generated from the circuit
and passes `#audit_axioms`. If that binding check fails, `judge` refuses the
verdict, writes nothing to `lean/ZkGadgets/Evidence/`, and exits with code 3.

When the binding check passes, the verified file is written to
`lean/ZkGadgets/Evidence/` under a name containing the circuit fingerprint and a
digest of the file's contents, so a later run cannot overwrite it. Scribe then
records the result in the local cache and prints `SOUND` or `UNSOUND`.

## Attacking a Specification {#refute}

```sh
scribe refute --gadget examples/range-check/gadget.toml --max-iters 6
```

`refute` runs only the counterexample search. The prime is the smallest one that
is at least 5 and satisfies every hypothesis written in the form `p > N`, which
is 257 for the range check. `--prime` overrides the choice.

When the kernel accepts a counterexample, `refute` runs the same statement and
axiom binding check before reporting the result. If the binding check passes, it
prints `REFUTED` and exits with code 2. If the binding check fails, it refuses
the refutation and exits with code 1. When the budget runs out without a
counterexample, `refute` prints `SURVIVED` and exits with code 0. Surviving is
weak evidence: the search covered one prime for a bounded number of attempts. An
error exits with code 1.

## Checking Without a Model {#check}

```sh
scribe check --gadget examples/range-check/gadget.toml
```

`check` never calls a model. It loads the circuit, validates it against the
schema, and looks in the cache for a result recorded for this exact circuit and
specification. If the cache has nothing, it asks Lean to elaborate the generated
theorem statement, which catches a misspelled variable or an ill-typed
specification in seconds.

| Exit code | Printed | Meaning |
|---|---|---|
| 0 | `SOUND` | A stored proof matches this circuit, its file digest matches, and the Lean project is unchanged since it was recorded. |
| 1 | `UNDETERMINED` | The static checks pass and nothing has been proved. Run `judge`. |
| 2 | `UNSOUND` | A stored counterexample matches this circuit. |
| 3 | | A static check failed or the input could not be read. |

Passing the static checks alone never produces exit code 0. A cache hit reports
a result that the kernel accepted when it was recorded, and `check` does not run
the kernel again. The cache lives under `target/scribe/cache` in the working
directory, or in the directory named by `SCRIBE_CACHE_DIR`, and it should be
treated as local state and not as shareable evidence.

To record a proof you wrote by hand, pass `--record` with the path of the Lean
file. Scribe builds the file, confirms that its theorem has the statement
generated from the circuit, runs the axiom audit, and stores the result.

## The Demo {#demo}

`scribe demo` walks through the range check in three tiers. With no flags it
prints the stages of the pipeline from bundled text and runs nothing. With
`--verify` it builds the bundled proof with Lake. With `--live` it runs the
proof loop on a fresh copy of the theorem, which needs Lean and a model backend.

## Reading a Result {#reading}

Every result line from these commands is followed by a verdict line such as
`VERDICT: ACCEPT (oracle unmeasured: ...)`. The label is accurate. The
proof-and-refute procedure is measured separately, by
[`scribe corpus validate`](ci-and-verdicts.md#corpus), and an individual `judge`
or `check` run does not carry that measurement.

A `SOUND` result means the generated theorem is proved. Whether the theorem is
the right one is a separate question, taken up in
[Specification Auditing](../architecture/spec-auditing.md).
