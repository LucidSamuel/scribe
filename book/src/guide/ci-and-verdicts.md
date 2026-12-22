# Exit Codes and CI

Scribe's commands report their result through the process exit code, so a
pipeline can gate on a result without reading output. The codes are not uniform
across commands, and this chapter lists them in one place. It also covers the
`scribe corpus` commands, which maintain the corpus that measures the circuit
oracle.

## Exit Codes {#exit-codes}

The calibration and circuit commands share a four-value convention.

| Code | `judge` and `check` | `cargo calibrate`, `foundry calibrate`, `corpus validate` |
|---|---|---|
| 0 | `SOUND`: a kernel-checked proof | Every negative caught and every positive accepted |
| 1 | `UNDETERMINED` | No escapes, but the measurement is incomplete |
| 2 | `UNSOUND`: a kernel-checked counterexample | At least one escape |
| 3 | Input or infrastructure error | Input or infrastructure error |

In both columns, code 0 is the only fully good result and code 2 is the result
that most needs attention. Code 1 means the tool ran and could not conclude.

The remaining commands differ.

| Command | Codes |
|---|---|
| `claim seal`, `claim sync`, `claim verify` | 0 on success, 3 on any rejection or error |
| `refute` | 2 when a counterexample is found, 0 when the search finds none, 1 on error |
| `butterfly evaluate`, `butterfly demo` | 0 when every check ran, 3 on bad arguments or an unavailable check |
| `butterfly verify` | 0 when Lean confirms the candidate, 3 otherwise |
| `corpus add` | 0 on success, 3 on error |

Two of these are easy to misread. For `refute`, code 0 means no counterexample
was found within the budget, which is not a proof. For the calibration commands,
a missing `cargo` or `forge` binary makes each case undetermined, which yields
code 1 and not code 3.

## Gating a Pipeline {#ci}

A pipeline step fails on any nonzero exit code, which is the right default for
claim verification and for calibration.

```yaml
- name: Verify claim package
  run: |
    scribe claim verify \
      --package claims/bounds.json \
      --root . \
      --lake-dir lean

- name: Calibrate test suite
  run: |
    scribe cargo calibrate \
      --project . \
      --manifest audit/mutants.json \
      --output "$RUNNER_TEMP/scribe-cargo-report"
```

With this configuration, a new escape fails the build, and so does a mutant
whose target text no longer matches after a refactor. The second case is
deliberate. A manifest that has drifted from the code measures nothing, and exit
code 1 keeps that from passing unnoticed.

Upload the output directory as a build artifact when you want the HTML report
for a failed run.

## The Circuit Corpus {#corpus}

The oracle behind `scribe judge` is a procedure: try to prove, then try to
refute. It can be measured like any other oracle. The repository keeps a corpus
of circuits in `corpus/circuits`, with sound circuits as positives and
deliberately broken ones as negatives.

```sh
scribe corpus validate --dry-run
```

With `--dry-run`, the command calls no model. It loads the committed
discrimination report, checks that the report's fingerprint matches the current
contents of the corpus, prints it, and exits with the code the report implies. A
missing or stale report exits with code 1.

Without `--dry-run`, the command runs the full prove-and-refute procedure on
every instance, which needs Lean and a model backend, and it overwrites the
committed report. `--prove-iters` and `--refute-iters` set the budgets, and
`--backend` selects the model.

## Growing the Corpus {#corpus-add}

When a real bug is found in a circuit, add it to the corpus so that the oracle
is measured against it from then on.

```sh
scribe corpus add \
  --file bug.toml \
  --id neg-missing-bool \
  --kind negative \
  --note "bit constraint omitted on b3"
```

`--kind` is `negative` or `positive`, and `--note` is required. The command
checks that the identifier is new and that the circuit parses and has a
specification, copies the file into the corpus directory, and appends an entry
to `corpus.toml`. If the corpus fails to reload afterwards, the change is rolled
back.

Adding an instance does not run the oracle. It changes the corpus fingerprint,
so the committed report becomes stale and `corpus validate --dry-run` exits with
code 1 until the corpus is validated again.
