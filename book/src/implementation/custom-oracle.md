# Writing an Oracle

Any procedure that decides a claim can be measured by Scribe: a fuzzing harness,
a reference implementation to compare against, a test runner for another
language. Adding one means implementing three small traits from `scribe-core`
and then letting `validate` do the counting. This chapter walks through the
three steps and the decisions that matter in each.

The two calibration crates, `oracle-cargo` and `oracle-foundry`, are complete
examples of everything described here.

## Defining the Claim {#claim}

A claim names what is being decided and fixes the type of subject it is decided
about.

```rust
use scribe_core::Claim;

pub struct InvariantClaim {
    pub suite: String,
}

impl Claim for InvariantClaim {
    type Subject = ProjectSnapshot;

    fn kind(&self) -> &'static str {
        "suite-invariant"
    }

    fn describe(&self) -> String {
        format!("suite '{}' upholds its invariants", self.suite)
    }
}
```

Choose the subject so that one value contains everything the oracle needs to
run. For the Rust calibration oracle the subject is a project directory together
with an optional mutant, which lets the unmodified project and each mutant flow
through the same code.

## Implementing the Oracle {#oracle}

The oracle has one method, which returns an outcome for a claim and a subject.

```rust
use scribe_core::{Oracle, Outcome};

impl Oracle<InvariantClaim> for SuiteOracle {
    fn adjudicate(&self, claim: &InvariantClaim, subject: &ProjectSnapshot) -> Outcome {
        // run the check and classify what happened
    }
}
```

The classification is where an oracle earns or loses its credibility, and one
rule governs it: return `Undetermined` unless the check both ran and reached a
decision.

Return `Accept` only when the check completed and did real work. A test run that
executed zero tests has not accepted anything. Return `Reject` only for a
genuine failure of the property, such as a failing assertion or a kernel-checked
counterexample. Return `Undetermined` for everything else: a compile error, a
timeout, a missing binary, an input that could not be prepared.

The temptation runs toward `Reject`. A mutant that fails to compile did, in a
sense, fail. Counting it as caught would credit the test suite for work the
compiler did, and the discrimination report would overstate what the tests can
see.

## Supplying a Corpus {#corpus}

A corpus returns positives, negatives, and a version string.

```rust
use scribe_core::{Corpus, Instance};

impl Corpus<InvariantClaim> for MutantCorpus {
    fn negatives(&self) -> Vec<Instance<InvariantClaim>> { /* known-bad subjects */ }
    fn positives(&self) -> Vec<Instance<InvariantClaim>> { /* known-good subjects */ }
    fn version(&self) -> &str { &self.version }
}
```

Include the unmodified subject among the positives, along with at least one
changed subject that ought to be accepted. Without positives, an oracle that
rejects every input scores perfectly. Make the negatives realistic and specific,
each one breaking a single property, so that an escape points at something a
reader can act on.

Change the version string whenever the instances change. A report is only
meaningful for the corpus it was measured on.

## Producing Verdicts {#verdict}

Call `validate` to measure the oracle, then build each verdict from an outcome
and that measurement.

```rust
use scribe_core::{validate, Discrimination, Verdict};

let report = validate(&oracle, &corpus);
let verdict = Verdict::new(outcome, Discrimination::Measured(report));
```

The type system requires the second argument and cannot check that it belongs
with the first. Keeping them together is the caller's job. Measure with the same
oracle configuration that produced the outcome, including timeouts and flags,
and do not reuse a report after the corpus or the oracle has changed.

`validate` calls the oracle once per instance. A command may also need the
individual outcomes for its report, as the calibration commands do. In that case
cache them during the validation pass, so that each subject is run once and the
report cannot disagree with the counts.
