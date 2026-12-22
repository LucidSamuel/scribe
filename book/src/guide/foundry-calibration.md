# Solidity Test Calibration

`scribe foundry calibrate` applies the method of
[Rust Test Calibration](cargo-calibration.md) to a Foundry project. The oracle
is `forge test`, and the corpus is a manifest of mutants in the
[same format](cargo-calibration.md#manifest). This chapter covers what differs.

## Running a Calibration

```sh
scribe foundry calibrate \
  --project examples/foundry-erc4626 \
  --manifest examples/foundry-erc4626/mutants.json \
  --output /tmp/scribe-foundry-report
```

`--project` is the directory containing `foundry.toml`. `--timeout-secs` bounds
each `forge test` run and defaults to 60. `--forge-bin` selects the `forge`
binary, which otherwise comes from `FORGE_BIN`, then the search path, then
`~/.foundry/bin/forge`. As with the Rust command, `--output` must name a
directory that does not exist yet.

## The Bundled Vault

`examples/foundry-erc4626` is a small ERC-4626 style vault with no external
dependencies. Its manifest has one safe control and four harmful mutants.

| Mutant | Edit | Expected result |
|---|---|---|
| `safe-equivalent-zero-guard` | Rewrites `assets > 0` as `assets >= 1` | Accepted |
| `harmful-missing-share-burn` | Removes the share burn on redeem | Caught |
| `harmful-double-redeem-payout` | Pays out twice the redeemed assets | Caught |
| `harmful-inflated-initial-mint` | Doubles the shares of the first deposit | Caught |
| `harmful-ceil-rounding-redeem` | Rounds the redeem conversion up instead of down | Escapes |

The expected results follow from reading the four tests in
`test/SimpleVault.t.sol`. Three harmful mutants change a balance that a test
compares against an exact value. The rounding mutant escapes because every
conversion the tests perform divides evenly. They redeem 300 shares when the
vault holds 600 assets for 600 shares, and 50 shares when it holds 300 assets
for 200 shares. Rounding up and rounding down agree whenever the division is
exact, so no assertion can tell them apart.

A vault that rounds a redemption up pays out more than the shares are worth, and
the difference comes from the other depositors. A test that redeems at a ratio
with a remainder would catch it. The calibration therefore exits with code 2 and
names the rounding mutant as an escape.

## Classification

| `forge test` result | Outcome |
|---|---|
| Exit code 0 with at least one test run | `Accept` |
| Nonzero exit with at least one `[FAIL` line | `Reject` |
| Exit code 0 with zero tests run | `Undetermined` |
| Compiler error with no `[FAIL` lines | `Undetermined` |
| Timeout, missing `forge` binary, or a target that does not match exactly once | `Undetermined` |
| Nonzero exit with no `[FAIL` lines | `Undetermined` |

The exit codes are those of the [Rust command](cargo-calibration.md#exit-codes).
One consequence deserves attention: a missing `forge` binary makes every case
undetermined, so the command exits with code 1 and not with code 3. Code 3 is
reserved for an invalid manifest, an existing output directory, a zero timeout,
or a report that could not be written.

## Isolation

Each case runs in a fresh temporary copy of the project. The copy omits `out`,
`cache`, `broadcast`, `.git`, `target`, and the credential files and directories
that the Rust command omits, and it skips symbolic links.

The `forge` process starts from an empty environment. Scribe passes through
`PATH`, `HOME`, the temporary-directory variables, `SVM_HOME`, and
`FOUNDRY_PROFILE`, and nothing else. As with `cargo test`, the temporary copy
does not confine what the project's tests can do on the host.
