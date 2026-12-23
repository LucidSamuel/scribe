# The Verdict Core

Every Scribe workflow ends in the same type. The `scribe-core` crate defines
what a claim, an oracle, a corpus, and a verdict are, and it depends on none of
the crates that know about circuits, test runners, or Lean. This chapter
describes those definitions and the one rule the crate exists to enforce: a
verdict cannot be built without stating how its oracle was measured.

The terms themselves are introduced in
[Verifiable Security Evidence](../concepts/verifiable-security-evidence.md).
Here we look at how they appear in code.

## Claims and Oracles {#oracle}

A claim is a statement about a subject, and each kind of claim chooses its own
subject type.

```rust
pub trait Claim {
    type Subject;
    fn kind(&self) -> &'static str;
    fn describe(&self) -> String;
}

pub trait Oracle<C: Claim> {
    fn adjudicate(&self, claim: &C, subject: &C::Subject) -> Outcome;
}
```

For the Rust calibration workflow the subject is a project directory with an
optional mutant, and the oracle runs `cargo test` on it. For circuit
verification the subject is a circuit description, and the oracle asks Lean for
a proof or a counterexample. The core never inspects a subject. That keeps one
definition of measurement valid for every workflow.

An oracle returns an `Outcome`, which has three variants.

```rust
pub enum Outcome {
    Accept(Evidence),
    Reject(Diagnostics),
    Undetermined(Reason),
}
```

`Evidence` and `Diagnostics` each carry a summary and a list of details.
`Reason` carries a summary that says why no decision was reached.

## Corpora and Validation {#validate}

A corpus supplies the labeled subjects.

```rust
pub trait Corpus<C: Claim> {
    fn negatives(&self) -> Vec<Instance<C>>;
    fn positives(&self) -> Vec<Instance<C>>;
    fn version(&self) -> &str;
}
```

The function `validate` runs an oracle over every instance of a corpus and
counts in both directions. A negative counts as caught only when the outcome is
`Reject`. A negative whose outcome is `Accept` is recorded by its identifier as
an escape. A positive counts as accepted only when the outcome is `Accept`. An
`Undetermined` outcome adds to neither count.

The result is a `DiscriminationReport` with the corpus version, the two pairs of
counts, and the list of escaped identifiers. An oracle that returns
`Undetermined` for a whole corpus therefore scores zero caught and zero
accepted. It has no escapes, and it has not discriminated anything.

## One Constructor {#constructor}

A `Verdict` has two private fields and a single way to create it.

```rust
impl Verdict {
    pub fn new(outcome: Outcome, discrimination: Discrimination) -> Self
}
```

The second argument is a `Discrimination`, which is either `Measured` with a
report or `Unmeasured` with a reason. `Verdict` implements no `Default` and no
conversion from `Outcome`, and it cannot be deserialized. Code that wants to
report an acceptance has to obtain a discrimination value first.

The reason for being unmeasured is a closed enum with three variants: no corpus
is defined for this kind of claim, the corpus is empty, or validation was
skipped. A free-form string was avoided on purpose, since it would allow any
placeholder text to stand in for a measurement.

Compile-fail tests under `crates/scribe-core/tests/ui/` assert that the
shortcuts do not compile. They are the executable statement of this rule and a
good first read for anyone changing the crate.

## What the Types Do Not Enforce

The constructor guarantees that a discrimination value is present. It does not
guarantee that the value describes the oracle that produced the outcome, or that
the corpus behind it is a good one. A caller could pair an outcome with a report
measured on an unrelated corpus, and the types would accept it.

Scribe's own commands keep the two together by construction. The calibration
commands compute the report and the per-mutant outcomes in the same run, and the
circuit commands bind stored reports to a fingerprint of the corpus they were
measured on. Code that builds on `scribe-core` carries the same responsibility,
which [Writing an Oracle](../implementation/custom-oracle.md) returns to.
