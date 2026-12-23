# Cargo oracle calibration (`scribe cargo calibrate`)

Scribe wraps a Rust repository's existing `cargo test` suite as a
`scribe_core::Oracle` (`crates/oracle-cargo`) and measures whether its test
suite actually catches planted cryptographic and semantic mutants.

```sh
cargo run -p scribe-cli -- cargo calibrate \
  --project examples/cargo-ots \
  --manifest examples/cargo-ots/mutants.json \
  --offline \
  --output /tmp/scribe-cargo-calibration
```

Each mutant runs inside an isolated temporary copy of `--project` (stripping
`target/`, `.git/`, `.env*`, `*.pem`, `*.key`, and credential files). External
dependencies are cached in a fresh per-calibration temporary `CARGO_TARGET_DIR`
that is deleted when the run completes.

## Classification and exit codes

- **Exit `0` (clean discrimination):** every harmful mutant failed `cargo test`
  with genuine test failures, and baseline plus every safe control passed.
- **Exit `1` (incomplete):** zero escapes, but one or more mutants were
  `UNDETERMINED` or a safe control failed.
- **Exit `2` (`ESCAPE ALARM`):** one or more harmful mutants passed `cargo test`
  green — the test suite failed to discriminate a planted bug.
- **Exit `3`:** input or infrastructure error.

Compiler errors, missing `cargo` binaries, ambiguous/missing mutant target
strings, zero-test runs, and timeouts are always classified as
`Outcome::Undetermined`, never as a false catch (`Outcome::Reject`).

## Bundled example: `examples/cargo-ots`

`examples/cargo-ots` is a standalone, zero-dependency Rust WOTS+C /
domain-separated hash-based one-time signature example. Running calibration against its `mutants.json` exits with code `2`:

- `baseline` and `safe-equivalent-sum-accumulator` are accepted (`2/2`).
- `harmful-drop-wots-c-digit-sum-check`, `harmful-accept-trailing-sig-bytes`,
  and `harmful-drop-adrs-layer-domain-sep` are caught (`3/4`).
- `harmful-drop-pk-seed-binding` **escapes** (`ESCAPE ALARM`), exposing that
  single-key functional sign/verify tests miss omitting `pk_seed` from the
  tweakable hash `F` (which breaks multi-target 160-bit security).
