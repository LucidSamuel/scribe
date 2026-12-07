# Foundry oracle calibration (`scribe foundry calibrate`)

Scribe wraps a Solidity repository's existing Foundry (`forge test`) suite as a
`scribe_core::Oracle` (`crates/oracle-foundry`) and measures whether its test
suite actually catches planted semantic mutants.

```sh
cargo run -p scribe-cli -- foundry calibrate \
  --project examples/foundry-erc4626 \
  --manifest examples/foundry-erc4626/mutants.json \
  --output /tmp/scribe-foundry-calibration
```

The command copies the project into an isolated temporary directory per mutant,
applies each single-site mutation from `mutants.json`, runs `forge test`, and
writes `report.json`, `summary.txt`, and a self-contained `report.html` into
`--output` (which must be a new directory).

## Classification and exit codes

- **Exit `0` (clean discrimination):** every harmful mutant failed `forge test`
  with genuine test failures (`[FAIL`), and every safe control passed.
- **Exit `1` (incomplete):** zero escapes, but one or more mutants were
  `UNDETERMINED` or a safe control failed.
- **Exit `2` (`ESCAPE ALARM`):** one or more harmful mutants passed `forge test`
  green — the test suite failed to discriminate a planted bug.
- **Exit `3`:** input or infrastructure error.

Compiler errors, missing `forge` binaries, ambiguous/missing mutant target
strings, zero-test runs, and timeouts are always classified as
`Outcome::Undetermined`, never as a false catch (`Outcome::Reject`).

## Bundled example: `examples/foundry-erc4626`

`examples/foundry-erc4626` is a standalone, offline Solidity 0.8 ERC-4626-style
vault with zero external library dependencies. Running calibration against its
`mutants.json` exits with code `2`:

- `baseline` and `safe-equivalent-zero-guard` are accepted (`2/2`).
- `harmful-missing-share-burn`, `harmful-double-redeem-payout`, and
  `harmful-inflated-initial-mint` are caught (`3/4`).
- `harmful-ceil-rounding-redeem` **escapes** (`ESCAPE ALARM`), exposing that
  the suite only checks exact-ratio redemptions and misses ceiling-rounding in
  `convertToAssets`.
