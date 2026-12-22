# CLI Reference

This appendix lists every subcommand of the `scribe` binary with its flags and
exit codes. Flags in square brackets are optional, and defaults are given in
parentheses. `scribe <command> --help` prints the same information from the
binary.

## Claim Packages

| Command | Flags | Exit codes |
|---|---|---|
| `scribe claim seal` | `--package <file>` `--root <dir>` | 0 sealed, 3 rejected |
| `scribe claim sync` | `--package <file>` `--root <dir>` `[--write]` `[--update-rev]` | 0 refreshed, 3 rejected |
| `scribe claim verify` | `--package <file>` `--root <dir>` `[--lake-dir <dir>]` `[--lean-src-dir <dir>]` | 0 verified, 3 rejected |
| `scribe claim coverage` | Same as `verify`, plus `[--format text\|json]` (text) and `[--receipt-out <new-file>]` | 0 verified, 3 rejected or error |

`--lake-dir` defaults to the `LAKE_DIR` environment variable and then to `lean`.
See [Claim Packages](../guide/claims.md).

## Experimental Evidence

| Command | Flags | Exit codes |
|---|---|---|
| `scribe evidence verify` | `<directory>` `[--format text\|json]` (text) `[--claim <file> [--root <dir>] [--lake-dir <dir>] [--lean-src-dir <dir>]]` | 0 accepted, 1 undetermined, 2 rejected, 3 error |

The [latency example](../guide/quickstart.md#evidence) uses no Lean project.
Supplying `--claim` requests a separate theorem check. Use this flag only with
a trusted claim and Lake project because Lean can execute project code.

## ML Workloads

| Command | Flags | Exit codes |
|---|---|---|
| `scribe workload calibrate` | `[--output <new-dir>]` | 0 calibrated checks passed, 1 incomplete, 2 escape, 3 error |
| `scribe workload triage` | `[--mutant <id>]` (`flash-attn-missing-tail-mask`) `[--output <new-dir>]` | 0 resolved, 1 escalated, 3 error |

Both use [simulated workloads](../guide/workload.md).

## Test Calibration

| Command | Flags | Exit codes |
|---|---|---|
| `scribe cargo calibrate` | `--project <dir>` `--manifest <file>` `[--output <dir>]` `[--offline]` `[--test-filter <expr>]` `[--cargo-bin <path>]` `[--timeout-secs <n>]` (120) | 0 clean, 1 incomplete, 2 escape, 3 error |
| `scribe foundry calibrate` | `--project <dir>` `--manifest <file>` `[--output <dir>]` `[--forge-bin <path>]` `[--timeout-secs <n>]` (60) | 0 clean, 1 incomplete, 2 escape, 3 error |

`--output` must name a directory that does not exist. See
[Rust Test Calibration](../guide/cargo-calibration.md) and
[Solidity Test Calibration](../guide/foundry-calibration.md).

## Circuits

| Command | Flags | Exit codes |
|---|---|---|
| `scribe check` | `--gadget <file>` `[--record <lean file>]` `[--no-elab]` `[--no-cache]` `[--lake-dir <dir>]` | 0 `SOUND`, 1 `UNDETERMINED`, 2 `UNSOUND`, 3 error |
| `scribe judge` | `--gadget <file>` `[--prove-iters <n>]` (5) `[--refute-iters <n>]` (4) `[--samples-per-iter <n>]` (1) `[--prime <p>]` `[--no-cache]` `[--backend <name>]` (`claude`) | 0 `SOUND`, 1 `UNDETERMINED`, 2 `UNSOUND`, 3 error |
| `scribe refute` | `--gadget <file>` `[--max-iters <n>]` (6) `[--samples-per-iter <n>]` (1) `[--prime <p>]` `[-o, --output <file>]` `[--scaffold-only]` `[--transcript <file>]` `[--system-prompt <file>]` `[--backend <name>]` (`claude`) | 0 survived, 2 refuted, 1 error |
| `scribe demo` | `[--verify]` or `[--live]` `[--backend <name>]` (`claude`) `[--system-prompt <file>]` | 0 success, nonzero on failure |

`judge` and `check` accept a TOML circuit description or a JSON intermediate
representation. `refute` accepts TOML. The commands that call a model also
accept `--model`, `--api-key`, and `--base-url`, and all four accept
`--lake-dir`. See [Circuit Verification](../guide/circuits.md).

## State Machines

| Command | Flags | Exit codes |
|---|---|---|
| `scribe butterfly evaluate` | `--output <dir>` `[--domain <name>]` (`trading`) `[--max-depth <n>]` (6) `[--max-nodes <n>]` (20000) `[--max-edges <n>]` (500000) `[--seconds <n>]` (10) `[--check-seconds <n>]` (120) `[--lake-dir <dir>]` | 0 all checks ran, 3 error or unavailable check |
| `scribe butterfly demo` | Same as `evaluate` | Same as `evaluate` |
| `scribe butterfly verify` | `--candidate <file>` `--output <dir>` `[--domain <name>]` (`trading`) `[--check-seconds <n>]` (120) `[--lake-dir <dir>]` | 0 confirmed, 3 otherwise |

`--domain` is one of `trading`, `solana-vault`, and `evm-erc4626`. See
[State-Machine Exploration](../guide/butterfly.md).

## Corpus

| Command | Flags | Exit codes |
|---|---|---|
| `scribe corpus validate` | `[--corpus <dir>]` (`corpus/circuits`) `[--dry-run]` `[--out <file>]` `[--prove-iters <n>]` (3) `[--refute-iters <n>]` (6) `[--backend <name>]` (`claude`) `[--model <model>]` `[--api-key <key>]` `[--base-url <url>]` `[--lake-dir <dir>]` | 0 clean, 1 incomplete or stale, 2 escape, 3 error |
| `scribe corpus add` | `--file <file>` `--id <id>` `--kind <negative or positive>` `--note <text>` `[--corpus <dir>]` (`corpus/circuits`) `[--origin <text>]` | 0 added, 3 error |

See [Exit Codes and CI](../guide/ci-and-verdicts.md#corpus).
