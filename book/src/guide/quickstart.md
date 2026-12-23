# Quickstart

These examples need no API key. They assume a source checkout
with the `scribe` binary built, as described in [Installation](installation.md),
and they are run from the repository root.

The Rust and Solidity calibration commands should each exit with code 2
because the bundled test suites each miss one planted bug. Use a new directory
for every command that specifies an output directory.

## Verify a Claim Package {#claim}

A claim package names Lean theorems and the statements they are expected to
have. This command checks one of the bundled packages against the proofs in
`lean/`. It requires Lean.

```sh
scribe claim verify \
  --package examples/claims/range-check-8bit.json \
  --root . \
  --lake-dir lean
```

Scribe builds the proof module, confirms that each named theorem has the stated
type and depends only on the three standard axioms, and re-checks the compiled
declarations in a second Lean process. It prints a JSON receipt and exits with
code 0. Any mismatch exits with code 3 and prints the reason.

[Claim Packages](claims.md) explains the package format, and
[What an 8-Bit Range Check Proves](../deep-dives/range-check.md) explains the
four theorems this package binds.

## Check Experimental Evidence {#evidence}

Recalculate the serialized latency for 16 exchanges of 30 ms each. This
fixture needs only the Rust CLI.

```sh
scribe evidence verify examples/evidence/latency --format json
```

The expected total is 480 ms. A successful check establishes the arithmetic.
It leaves open whether every exchange actually took 30 ms.

## Compare Numerical Checks

```sh
scribe workload calibrate --output /tmp/scribe-ml-demo
```

The basic check catches 3 of 16 planted defects in the software simulation.
The stronger check catches all 16. Both accept the four safe controls.
[ML Workload Validation](workload.md) explains the limits of this comparison.

## Calibrate a Rust Test Suite {#cargo}

The example crate is a small hash-based signature with four tests. The manifest
lists one harmless edit and four bugs.

```sh
scribe cargo calibrate \
  --project examples/cargo-ots \
  --manifest examples/cargo-ots/mutants.json \
  --offline \
  --output /tmp/scribe-cargo-demo
```

```text
Negatives caught: 3/4
Positives accepted: 2/2
ESCAPE ALARM: harmful mutant(s) passed `cargo test` green: harmful-drop-pk-seed-binding
```

The suite catches three bugs and accepts the fourth, so the command exits with
code 2. Open `/tmp/scribe-cargo-demo/report.html` for the per-mutant detail.
[Rust Test Calibration](cargo-calibration.md) covers the command, and
[An Escape, Step by Step](../deep-dives/escape.md) explains this particular
result.

## Calibrate a Solidity Test Suite {#foundry}

This step requires Foundry. The example is a small share-based vault.

```sh
scribe foundry calibrate \
  --project examples/foundry-erc4626 \
  --manifest examples/foundry-erc4626/mutants.json \
  --output /tmp/scribe-foundry-demo
```

The expected result is again three of four bugs caught and exit code 2. The
escaping mutant, `harmful-ceil-rounding-redeem`, rounds a redemption in the
wrong direction, and the tests only redeem at ratios that divide evenly. See
[Solidity Test Calibration](foundry-calibration.md).

## Explore a State Machine {#butterfly}

This command searches seven variants of a small vault model for action sequences
that break its invariant, and has Lean check each one it finds. It requires
Lean.

```sh
scribe butterfly evaluate \
  --domain solana-vault \
  --output /tmp/scribe-butterfly-demo
```

The report in the output directory lists, for each variant, either a
Lean-checked violating trace or a Lean-checked safety theorem.
[State-Machine Exploration](butterfly.md) explains the statuses.

## Next Steps

Each workflow has a guide chapter with the full set of flags and the format of
its input file. The circuit commands, which are the one workflow that can call a
language model, are covered in [Circuit Verification](circuits.md). To use any
of these in a pipeline, read [Exit Codes and CI](ci-and-verdicts.md).
