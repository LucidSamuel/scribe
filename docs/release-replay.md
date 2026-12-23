# Reproduce the six Scribe review cases

Start with a trusted source archive or clean checkout. Read the source before
running it. Rust builds and Lean elaboration can execute code. For a supplied
ZIP, compare its SHA-256 to a value obtained from the maintainer through a
trusted channel. Record that value or the exact Git revision in your review.

## Build and replay

Use Python 3.10 or newer with assertions enabled, Rust via rustup and Lean via
elan. The [installation guide](../book/src/guide/installation.md) covers the
toolchains. Run from the source root with the default Cargo target directory.

```sh
cargo fetch --locked
(cd lean && lake build)
cargo build --locked --offline --release -p scribe-cli
python3 scripts/replay-release.py target/review-cases
```

The first build can fetch dependencies. With the pinned Cargo and Lake
dependencies already available, omit the fetch step. Use a new output
directory for each replay. The script runs the locked offline Rust extraction
tests, checks the full generated proof and invokes Lean before replaying the six
cases. The reservation tests create disposable SQLite databases. No GPU,
model key, private receipt or original experiment archive is required.

The command succeeds only if the expected acceptances **and rejections** occur.
Each directory contains exactly `evidence.json`, `measurements.json` and
`report.json`. In Theora, open `/evidence`, choose **Open report**, then
supply the two files from that case under **Sources**. You can also read the
JSON directly. Each report must show five successful kernel checks. Inspect
the numerical checks and the recorded transitions separately.

| Case | Expected result | Evidence to inspect |
|---|---|---|
| e02-r4 | Reject | Seven data checks pass. The 153,564,841 ns projection exceeds the 100,000,000 ns budget. The historical archive lacks final candidate vectors. |
| candidate | Accept | A separate synthetic capture matches 33,792 words and 1,024 recorded transitions. |
| wrong-reference | Reject | One word differs while all eight transitions match. |
| broken-recovery | Reject | Delivery counts match. At step 2 a spent slot becomes fresh. |
| bounded | Accept | All 5,184 steps in 1,296 four-action histories agree. |
| recovery-retry | Accept | Two histories contain three observations and one acceptance. |

A digest mismatch in the [Horner binding](../corpus/refinement/ragu-horner-three.binding.json)
stops the replay. Review changes to the pinned files, rerun the Rust
`horner_refinement` integration test and check
`ZkGadgets/Refinement/RaguHorner.lean` with Lean before changing a pin.
A passing binding check establishes agreement with the extracted circuit
under the model assumptions. Rust semantics and extractor fidelity remain
outside that proof.

## Independent review record

Record the source identifier, OS, architecture, toolchain versions, dependency
cache used, commands, exit status and any deviations. Compare the input hashes,
formal statements, verdicts, measurements and first divergence with the
reference cases. Receipt hashes can change with each execution. Investigate
other differences, including environment fingerprints. Keep any separately
requested [private receipts](evidence.md) and build logs private.

Explain why the latency estimate failed, which step exposed faulty recovery,
and what evidence would establish real worker behavior. A local replay alone
cannot authenticate the recorder, demonstrate confidentiality or establish
production latency. See [reservation traces](reservation-traces.md) for the
limits of the finite SQLite checks.
