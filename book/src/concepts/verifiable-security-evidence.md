# Verifiable Security Evidence

A security check earns trust by rejecting wrong inputs. A test suite that passes
tells us the code satisfies the tests. It tells us the code is secure only to
the extent that the tests would have failed on insecure code. The same holds for
a proof: a theorem that Lean accepts tells us the statement is true, and it
helps only if the statement says what we need.

This chapter introduces the vocabulary used throughout the book. We start from a
test suite that cannot see a bug, define what it means to measure a check, and
then carry the same idea over to formal proofs.

## A Check That Cannot See a Bug {#blind-check}

Scribe ships a small hash-based one-time signature in `examples/cargo-ots`. Its
chain hash $F$ takes three inputs: a public seed `pk_seed` that is unique to
each key, an address that names the position of the hash call, and the value
being hashed. The crate has four tests. They sign and verify a message, reject a
forged digit vector, reject a signature with trailing bytes, and reject
verification under the wrong address.

Now replace `pk_seed` with a constant inside $F$. Key generation, signing, and
verification all call the same $F$, so they still agree with each other and all
four tests pass. The scheme has nevertheless lost the input that separates one
key's hash calls from another's, which is what its security against an attacker
who targets many keys at once depends on. The deep dive
[An Escape, Step by Step](../deep-dives/escape.md) works through this example in
full.

Formal proofs have a matching failure. Suppose a theorem assumes $x < 0$ for a
natural number $x$ and concludes that a circuit is sound. No natural number is
negative, so the theorem is true whatever the conclusion says. Lean accepts it,
the build succeeds, and the theorem covers no real input.

In both cases the check reported success on a subject it had no ability to
reject.

## Oracles and Corpora {#oracles}

An **oracle** is a procedure that takes a claim about a subject and decides it.
Running `cargo test` is an oracle for the claim that a crate upholds its
invariants. The Lean kernel is an oracle for the claim that a term proves a
statement.

A **corpus** is a versioned set of subjects for one oracle, each labeled with
the decision the oracle ought to reach. A **negative** is a subject known to be
wrong, which the oracle must reject. A **positive** is a subject known to be
right, which the oracle must accept. Positives are required because an oracle
that rejects every subject catches every negative and is useless.

**Discrimination** is the measured performance of an oracle on a corpus: how
many negatives it rejected, and how many positives it accepted. An **escape** is
a negative that the oracle accepted. The modified signature above is an escape
for that crate's test suite.

Running the bundled example produces this measurement:

```text
Negatives caught: 3/4
Positives accepted: 2/2
ESCAPE ALARM: harmful mutant(s) passed `cargo test` green: harmful-drop-pk-seed-binding
```

## Three Outcomes {#outcomes}

A planted bug sometimes breaks the build instead of the tests. If we counted a
compile error as a rejection, a suite with no relevant tests would appear to
catch the bug. If we counted it as an acceptance, a broken toolchain would look
like an escape.

An oracle in Scribe therefore returns one of three **outcomes**. `Accept` means
the check ran and passed. `Reject` means the check ran and found a genuine
failure. `Undetermined` means the check could not reach a decision, for example
after a compile error, a timeout, or a run that executed zero tests. An
undetermined outcome on a negative is not a catch, and an undetermined outcome
on a positive is not an acceptance.

## Verdicts {#verdicts}

A **verdict** is an outcome paired with the discrimination status of the oracle
that produced it. The status is either a measured report or an explicit
statement that the oracle has not been measured.

```mermaid
graph LR
    S[Subject and claim] --> O[Oracle]
    O --> R[Outcome]
    C[Corpus of positives and negatives] --> V[Validation]
    O --> V
    V --> D[Discrimination report]
    R --> W[Verdict]
    D --> W
```

Scribe prints both halves together. An acceptance from a measured oracle reads
`ACCEPT (corpus v1: 4/4 negatives caught, 2/2 positives accepted)`. An
acceptance from an unmeasured oracle reads
`ACCEPT (oracle unmeasured: no corpus defined for this claim kind)`. The second
form is permitted, because every oracle starts out unmeasured, and it is printed
in full so that a reader cannot mistake it for the first.
[The Verdict Core](../architecture/verdict-core.md) shows how the type system
enforces the pairing.

A discrimination report describes the corpus it was measured on and nothing
beyond it. Four of four negatives caught means the oracle rejects those four
bugs. It is evidence about bugs of the same kind and not a bound on bugs nobody
listed.

## Proofs as Evidence {#proofs}

The Lean kernel is a far stronger oracle than a test suite. It accepts a proof
only when every step type-checks against the statement, and a successful check
covers every input the statement quantifies over. Three gaps remain between a
kernel-accepted proof and a security claim, and Scribe addresses each one
separately.

The first gap is the statement. The kernel checks that a proof matches its
theorem and has no opinion on whether the theorem is the one we wanted.
[Specification auditing](../architecture/spec-auditing.md) attacks the statement
directly: it requires a witness that the hypotheses can hold together, a witness
that the conclusion can fail, and it searches for a counterexample to the whole
theorem.

The second gap is the build. A Lean project that compiles may still depend on an
unproven axiom, on `sorry`, or on compiled files that were never sent through
the kernel. [Kernel replay](../architecture/kernel-replay.md) re-checks the
compiled declarations in a separate process and audits the axioms that each
theorem depends on.

The third gap is everything a proof does not cover. A security argument usually
combines proved arithmetic with modeling assumptions, such as treating a hash
function as a random oracle, and with measured or estimated costs. A
[claim package](../guide/claims.md) records these in three separate lists so
that an assumption is never presented as a theorem.

The guide chapters that follow show each workflow in use, starting with the
[Quickstart](../guide/quickstart.md).
