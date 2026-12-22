# Rust Test Calibration

`scribe cargo calibrate` measures a Rust test suite. You list small source
edits, each labeled as a bug the suite ought to catch or as a harmless change it
ought to tolerate. Scribe applies each edit to a copy of the project, runs
`cargo test`, and reports which bugs the suite caught and which it accepted.

In the vocabulary of
[Verifiable Security Evidence](../concepts/verifiable-security-evidence.md), the
test suite is the oracle and your list of edits is the corpus. Each edit is
called a **mutant**.

## Running a Calibration

The repository includes a small project to calibrate against.

```sh
scribe cargo calibrate \
  --project examples/cargo-ots \
  --manifest examples/cargo-ots/mutants.json \
  --offline \
  --output /tmp/scribe-cargo-report
```

`--project` is the directory containing `Cargo.toml`, and `--manifest` is the
list of mutants. The remaining flags are optional. `--offline` passes
`--offline` to `cargo test`. `--test-filter` forwards a test name filter.
`--timeout-secs` bounds each `cargo test` run and defaults to 120. `--cargo-bin`
selects a `cargo` binary, which otherwise comes from `CARGO_BIN`, then `CARGO`,
then the search path.

With `--output`, Scribe creates that directory and writes `report.json`,
`summary.txt`, and a self-contained `report.html` into it. The directory must
not already exist. The summary is printed either way:

```text
Negatives caught: 3/4
Positives accepted: 2/2
ESCAPE ALARM: harmful mutant(s) passed `cargo test` green: harmful-drop-pk-seed-binding

  [ACCEPTED] baseline (safe, 2652 ms): Unmodified baseline project
  [ACCEPTED] safe-equivalent-sum-accumulator (safe, 2071 ms): ...
  [CAUGHT] harmful-drop-wots-c-digit-sum-check (harmful, 1771 ms): ...
  [CAUGHT] harmful-accept-trailing-sig-bytes (harmful, 1899 ms): ...
  [CAUGHT] harmful-drop-adrs-layer-domain-sep (harmful, 1778 ms): ...
  [ESCAPE_ALARM] harmful-drop-pk-seed-binding (harmful, 1878 ms): ...
```

The unmodified project is always included as a positive named `baseline`. Here
the suite caught three of the four harmful mutants and accepted both positives.
The fourth harmful mutant passed every test, which Scribe reports as an escape.
The deep dive [An Escape, Step by Step](../deep-dives/escape.md) explains why
that mutant passes and which test would catch it.

## Writing a Manifest {#manifest}

A manifest is a JSON file with a corpus version and a list of mutants.

```json
{
  "corpus_version": "my-crate-v1",
  "mutants": [
    {
      "id": "safe-equivalent-sum",
      "description": "Rewrite the digit sum with fold",
      "file": "src/lib.rs",
      "target": "let sum: u16 = digits.iter().map(|&d| d as u16).sum();",
      "replacement": "let sum: u16 = digits.iter().fold(0u16, |acc, &d| acc + d as u16);",
      "expected_harmful": false
    },
    {
      "id": "harmful-drop-layer-byte",
      "description": "Zero the layer byte of the address",
      "file": "src/lib.rs",
      "target": "out[0] = self.layer;",
      "replacement": "out[0] = 0;",
      "expected_harmful": true
    }
  ]
}
```

A mutant replaces the text in `target` with the text in `replacement` inside
`file`. The target must occur exactly once in the file. A target that is missing
or that occurs more than once is not applied, and the mutant is reported as
undetermined. Mutant IDs must be unique, and the ID `baseline` is reserved.

Set `expected_harmful` to `true` for a bug and to `false` for a **safe
control**, which is an edit that preserves behavior. Safe controls matter for
the same reason positives do. A suite that fails on any change at all, for
instance because a test compares source text, would catch every harmful mutant
without testing anything about security.

Choose harmful mutants that remove one security property each and leave the code
compiling: drop a domain separator, skip a length check, weaken a comparison, or
replace a keyed input with a constant. The calibration measures the suite
against the mutants you list, so the report is as informative as the manifest is
thoughtful.

## How Outcomes Are Classified {#classification}

Each `cargo test` run is mapped to one outcome.

| `cargo test` result | Outcome |
|---|---|
| Exit code 0, at least one test passed, none failed | `Accept` |
| Nonzero exit with failing tests reported | `Reject` |
| Exit code 0 with zero tests executed | `Undetermined` |
| Compile, manifest, or linker error with no failing tests | `Undetermined` |
| Timeout, or `cargo` could not be started | `Undetermined` |
| Nonzero exit with no failing tests reported | `Undetermined` |

Only a run in which tests executed and failed counts as catching a mutant. A
mutant that breaks the build is undetermined, since the tests never ran against
it. The report then labels each mutant by combining its outcome with its
expected label: `CAUGHT` or `ESCAPE_ALARM` for harmful mutants, `ACCEPTED` or
`FALSE_REJECT` for safe ones, and `UNDETERMINED` for either.

## Exit Codes {#exit-codes}

| Code | Meaning |
|---|---|
| 0 | Every harmful mutant was caught and every positive was accepted. |
| 1 | No escapes, but at least one mutant was undetermined or a positive was rejected. |
| 2 | At least one harmful mutant passed the suite. |
| 3 | The manifest is invalid, the output directory exists, or a report could not be written. |

An escape takes priority. A run with one escape and one undetermined mutant
exits with code 2.

## Isolation {#isolation}

Scribe never edits your working tree. For each mutant it copies the project into
a fresh temporary directory, applies the edit there, and runs `cargo test` in
the copy.

The copy omits `target`, `.git`, `.lake`, `.local`, `.aws`, `.ssh`, `.envrc`,
`.netrc`, `secrets`, `.secrets`, `credentials.json`, and `secrets.json`, along
with files whose names end in `.env`, `.pem`, or `.key` or contain `.env.`. Ten
credential variables, including `ANTHROPIC_API_KEY`, `OPENAI_API_KEY`,
`GITHUB_TOKEN`, `AWS_SECRET_ACCESS_KEY`, and `CARGO_REGISTRY_TOKEN`, are removed
from the environment of the `cargo` process. One temporary build directory is
shared across the mutants of a single calibration, so dependencies compile once,
and it is deleted when the run ends.

```admonish warning title="Isolation is not a sandbox"
A temporary copy protects your source tree from the edits. It does not restrict
what the project's build scripts, procedural macros, and tests can do on your
machine. Calibrate projects you trust, or run Scribe inside a container.
```
