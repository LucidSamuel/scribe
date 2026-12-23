<div align="center">

<pre>
               _ _
  ___  ___ _ __(_) |__   ___
 / __|/ __| '__| | '_ \ / _ \
 \__ \ (__| |  | | |_) |  __/
 |___/\___|_|  |_|_.__/ \___|
</pre>

### verifiable security evidence backed by Lean 4 kernel replay, specification auditing, and mutation testing

[![CI](https://img.shields.io/github/actions/workflow/status/LucidSamuel/scribe/ci.yml?branch=main&label=CI&logo=github)](https://github.com/LucidSamuel/scribe/actions/workflows/ci.yml)
[![Docker](https://img.shields.io/github/actions/workflow/status/LucidSamuel/scribe/docker.yml?branch=main&label=Docker&logo=docker)](https://github.com/LucidSamuel/scribe/actions/workflows/docker.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](./LICENSE-MIT)
[![Lean 4](https://img.shields.io/badge/Lean-4.30.0--rc2-1f425f.svg)](https://leanprover.github.io/)
[![Rust](https://img.shields.io/badge/Rust-stable-orange.svg?logo=rust)](https://www.rust-lang.org/)
[![proofs: kernel-checked](https://img.shields.io/badge/proofs-kernel--checked-success.svg)](#proven-gadgets)

[The Scribe Book](book/src/introduction.md) ·
[Getting Started](#getting-started) ·
[Reproduce the release](docs/release-replay.md) ·
[Usage](#usage) ·
[Proven Gadgets](#proven-gadgets) ·
[Architecture](docs/architecture.md) ·
[Roadmap](ROADMAP.md) ·
[Security](SECURITY.md)

</div>

---

## Background

Cryptographic libraries, post-quantum signature schemes, zero-knowledge circuits, and smart contracts share two recurring verification gaps: **green tests that never exercise subtle security invariants**, and **green formal proofs that hide axioms, `sorry`, or vacuous specifications**. **scribe** produces **verifiable security evidence** backed by the **Lean 4 kernel** and **mutation-measured discrimination corpora** (`scribe-core`).

- **Kernel-replayed claim receipts (`scribe claim`).** Check claims in trusted Lean 4 projects without editing their source files, bind declarations to exact propositions, and independently replay the local `.olean` closure through `Lean.Environment.replay` against `{propext, Classical.choice, Quot.sound}`. See the [security guide](SECURITY.md) and [The Scribe Book](book/src/guide/claims.md).
- **Experimental evidence (`scribe evidence verify`).** Recalculate a reported value from declared inputs and identify claims the evidence leaves open. [Replay the E02-R4 example](docs/evidence.md) to see five proofs pass alongside a missed latency target. [Check complete synthetic outputs and SQLite execution traces](docs/reservation-traces.md) against the Lean reservation model.
- **[Authenticated worker evidence](docs/execution-provenance.md).** Verify who signed a CPU capture using a reviewer-selected key and challenge. Review an archive repeatedly or accept a fresh run once in a local ledger.
- **[Inference worker replay](docs/inference-worker.md).** Recompute every logit and next character from a trusted plan, then check which results a local PyTorch worker committed. The recorded example replays without PyTorch.
- **ML workload validation (`scribe workload`).** Compare numerical checks on simulated kernels and review predefined repair attempts.
- **Test-suite mutation calibration (`scribe cargo`, `scribe foundry`).** Wrap a Rust (`cargo test`) or Solidity (`forge test`) test suite as a `scribe_core::Oracle`, plant cryptographic/semantic mutants and safe controls, fail closed on compile errors or zero-test runs (`Undetermined`), and fire an **`ESCAPE ALARM`** (exit `2`) when a harmful bug passes green.
- **Specs audited, not just proofs.** A kernel-checked proof of a meaningless statement proves nothing, so a dual-sided **verdict engine** probes statements at build time: `#audit_uses` / `#audit_requires` (C1) flag decorative or dropped hypotheses; `#audit_falsifiable` (C2) requires a kernel-checked finite-model refutation of the conclusion; `#audit_satisfiable` (C3) requires a witness satisfying every constraint; `scribe refute` (C4) runs an adversarial LLM loop hunting for a kernel-checked counterexample.
- **Checked state-machine witnesses (`scribe butterfly`).** Search typed protocol rule variants (Resource, Solana Vault, Ethereum ERC-4626) and emit Lean-checked counterexample traces and universal conservation theorems.
- **Real ZK circuits (`scribe check`, `scribe judge`).** `frontend-toml` and `frontend-rust` extract constraints into `circuit-ir` for Lean proof/refutation loops with `#audit_axioms` enforcement.

## How It Works

scribe's core represents claims, acceptance oracles, and versioned positive/negative corpora. Every verdict includes its discrimination status. The circuit path is:

1. **`frontend-toml` / `frontend-rust`** extract constraints into **`circuit-ir`**.
2. **`lean-emit`** emits proof or refutation scaffolds with audit gates.
3. **`proof-pilot`** runs the bounded proof-editing loop; **`oracle-lean`** reports a proof, a counterexample, or an undetermined result.
4. **`scribe-cli`** exposes the workflow, artifact binding, cache and corpus commands.

A second adapter, **`oracle-differential`**, measures finite MSM comparisons; this evidence is not a universal equivalence proof. See [architecture](docs/architecture.md) for all crate boundaries.

## Getting Started

Use a **source build from this checkout** for the commands in this guide.
Published containers reflect their build revision and can lack newer commands
such as Cargo calibration, coverage and experimental evidence verification.

### Docker demo

The published image bundles the Rust binaries, the Lean toolchain, and pre-cached Mathlib oleans. The offline demo needs no model credentials.

```sh
# five-minute demo: dry-run the range-check gadget proof (no API key needed)
docker run --rm ghcr.io/lucidsamuel/scribe:latest scribe demo

# judge a circuit claim (requires an API backend)
docker run --rm \
  --env-file .env \
  --mount "type=bind,src=$(pwd)/examples/range-check/gadget.toml,dst=/workspace/gadget.toml,readonly" \
  ghcr.io/lucidsamuel/scribe:latest \
  scribe judge --gadget /workspace/gadget.toml --backend anthropic
```

Use the [blank environment template](.env.example) for local Docker runs. The [security guide](SECURITY.md) covers secret files, live-provider data, and the Lean execution boundary.

### From source

> [!NOTE]
> The Rust toolchain is pinned in `rust-toolchain.toml`. The Lean side requires [elan](https://github.com/leanprover/elan) (the Lean version manager); the pinned toolchain is `leanprover/lean4:v4.30.0-rc2`.

```sh
# Rust workspace
cargo check --locked --workspace
cargo test --locked --workspace
cargo build --locked -p scribe-cli
export PATH="$PWD/target/debug:$PATH"

# Lean proofs
curl https://raw.githubusercontent.com/leanprover/elan/master/elan-init.sh -sSf | sh   # install elan (mac/linux)
cd lean
lake exe cache get      # fetch pre-built Mathlib oleans
lake build
cd ..
```

> [!TIP]
> Live commands default to the `claude` CLI. Select a direct HTTP backend with `--backend anthropic` or `--backend openai` and provide its key through the environment or a mounted secret file. See the [security guide](SECURITY.md) for the supported variables and input-handling requirements.

## Usage

### `scribe check`

Validate a TOML/JSON circuit claim, elaborate its statement, and look for bound
proof evidence. Static checks without evidence report UNDETERMINED, not SOUND.

```sh
scribe check --gadget examples/range-check/gadget.toml
scribe corpus validate --dry-run
```

### `scribe refute`

The adversarial half of the verdict engine (C4): instead of proving the spec, attack it.

```sh
scribe refute --gadget examples/range-check/gadget.toml \
  [--prime P]        # default: smallest prime satisfying the gadget's `p > N` bounds
  [--max-iters N]    # refutation attempts (default: 6)
  [--scaffold-only]  # emit the negated statement and stop
```

The gadget's soundness statement is emitted at a concrete small prime, **negated**, and an LLM refuter loop (system prompt `prompts/lean-refuter.md`) tries to prove the negation — i.e. exhibit witness values that satisfy every constraint while violating the spec. A kernel-accepted refutation is exactly as trustworthy as a kernel-accepted proof, and carries its own `#audit_axioms` gate. Exit codes: `2` = **REFUTED** (the circuit is under-constrained or the spec is wrong — the counterexample is in the output file), `0` = **SURVIVED** (no refutation within budget; evidence, not proof), `1` = infrastructure error.

### `scribe judge`

The verdict engine as one command: prove AND attack, and say which side won.

```sh
scribe judge --gadget examples/range-check/gadget.toml \
  [--prove-iters N] [--refute-iters M] [--prime P] [--samples-per-iter K]
```

The prover runs first (a kernel-accepted proof settles the question — no counterexample can exist, and sound gadgets usually prove in an iteration or two). Only if proving exhausts its budget does the adversarial refuter run. The verdict is backed by a kernel-checked artifact whenever it is not UNDETERMINED:

| Exit code | Verdict | Meaning |
|---|---|---|
| `0` | **SOUND** | kernel-accepted proof of the spec (path printed) |
| `1` | **UNDETERMINED** | neither proof nor refutation within budget |
| `2` | **UNSOUND** | kernel-checked counterexample (path printed) |
| `3` | — | infrastructure error |

The exit codes are stable and documented so third parties can script `scribe judge` in their own CI.

Completed judge proofs and refutations are preserved under
`lean/ZkGadgets/Evidence/` (or the selected Lake project's equivalent), with
filenames bound to the circuit and artifact contents. Commit the printed evidence
path; incomplete attempts stay in the ignored `Bench/` directory. Cache records
point to the preserved artifact, so later attempts do not overwrite its evidence.

`check` and `judge` report `ValidationSkipped` when a circuit corpus exists but
their acceptance procedure has not been measured. The historical `LeanOracle`
corpus report measures a different pipeline and is not automatically applied to
these commands. Use `scribe corpus validate --dry-run` to inspect that report.

**Best-of-n sampling.** `--samples-per-iter K` (also on `refute` and `proof-pilot`) fires K attempts per iteration and lets the kernel filter: candidates are deduplicated, tried shortest-first, and the first to build wins. Parallel sampling is soundness-free — a wrong candidate costs a build, never a false acceptance — and the transcript records every candidate plus the acceptance index, so `--replay` determinism is preserved.

### `scribe demo`

The five-minute first-run experience, built around the range-check gadget (legible to non-hash ZK engineers). Three tiers:

| Tier | What it does | Requirements |
|---|---|---|
| `scribe demo` | Dry-run: walks through the pipeline and shows the gadget description | none |
| `scribe demo --verify` | Runs `lake build` on the pre-computed `RangeCheck.lean` proof | Lean (no API key) |
| `scribe demo --live` | Runs the full LLM proof loop on a fresh scaffold | Lean **and** an API key / backend |

```sh
scribe demo                          # dry-run, no Lean or API key
scribe demo --verify                 # kernel-check the pre-computed proof
scribe demo --live --backend claude  # full LLM proof loop on a fresh scaffold
```

### `scribe claim`

Seal claim metadata and artifact hashes, refresh hashes with `claim sync`, or bind
declared statements to Lean theorems, replay the local `.olean` closure through
`Lean.Environment.replay`, and check their actual transitive axioms. Works on
Scribe's `lean/` workspace and on **external Lean 4 projects** (pass
`--lean-src-dir` if the project uses `srcDir`):

```sh
scribe claim sync --package claim.json --root . --write
scribe claim verify --package examples/claims/poseidon-sbox.json --root . --lake-dir lean
scribe claim coverage --package examples/claims/range-check-8bit.json --root . --lake-dir lean --format json
```

Run verification only on trusted local Lean projects. Lake may create or
update `.lake/` and `lake-manifest.json`. The [coverage report](docs/claim-packages.md)
lists the four checked range-check statements and identifies gaps between
the proofs and deployed software.

### `scribe evidence verify`

Recalculate a latency claim from its input record. This example needs no
Lean project. It checks whether 16 exchanges at 30 ms each total 480 ms.

```sh
scribe evidence verify examples/evidence/latency --format json
```

Omit `--format json` for text. Exit codes are 0 for accepted, 1 for
undetermined, 2 for rejected and 3 for errors. See
[experimental evidence](docs/evidence.md) for the package format and scope.
To explore how formal guarantees differ from observations during a retry,
follow the [reservation example](docs/reservation.md).

### `scribe cargo calibrate`

Wrap an existing Rust (`cargo test`) test suite as a mutation-calibrated
`scribe_core::Oracle`, run cryptographic and semantic mutants from `mutants.json`,
flag escaped harmful mutants with exit code `2` (`ESCAPE ALARM`), and emit a
self-contained `report.html`:

```sh
cargo run -p scribe-cli -- cargo calibrate \
  --project examples/cargo-ots \
  --manifest examples/cargo-ots/mutants.json \
  --offline \
  --output /tmp/scribe-cargo-calibration
```

See [Cargo calibration](docs/cargo-calibration.md) for fail-closed classification
rules and the bundled WOTS+C / domain-separated hash-based OTS escape-alarm example.

### `scribe butterfly`

Search typed state-machine rule mutations across trading, Solana SPL/Anchor
vault, and Ethereum ERC-4626 vault models, independently check concrete
invariant-breaking traces and baseline divergence in Lean, and emit a
self-contained `report.html` evidence diff (no API key required):

```sh
cargo run -p scribe-cli -- butterfly demo --output /tmp/butterfly-demo
cargo run -p scribe-cli -- butterfly demo --domain solana-vault --output /tmp/butterfly-solana
cargo run -p scribe-cli -- butterfly demo --domain evm-erc4626 --output /tmp/butterfly-erc4626
```

See [Butterfly reports](docs/butterfly.md) for the models, mutation taxonomy,
and verification boundary.

### `scribe foundry calibrate`

Wrap an existing Foundry (`forge test`) Solidity test suite as a calibrated
`scribe_core::Oracle`, run semantic mutants from `mutants.json`, flag escaped
harmful mutants with exit code `2` (`ESCAPE ALARM`), and emit a self-contained
`report.html`:

```sh
cargo run -p scribe-cli -- foundry calibrate \
  --project examples/foundry-erc4626 \
  --manifest examples/foundry-erc4626/mutants.json \
  --output /tmp/scribe-foundry-calibration
```

See [Foundry calibration](docs/foundry-calibration.md) for classification rules
and the bundled ERC-4626 escape-alarm example.

### `scribe workload`

Run an offline simulation of four kernel families with 16 planted defects
and four safe controls. The scheduler models savings using assigned costs,
known labels, a seeded cache and early cancellation. Performance samples
are synthetic. Triage shrinks a failure and evaluates three predefined
attempts.

```sh
cargo run -p scribe-cli -- workload calibrate --output /tmp/scribe-workload-cal
cargo run -p scribe-cli -- workload triage --mutant flash-attn-missing-tail-mask --output /tmp/scribe-workload-triage
```

See [ML workload validation](docs/workload-validation.md) and
[examples/ml-workloads](examples/ml-workloads/README.md) (including the
PyTorch/Triton H100/A100 harness).

### Running the loop directly

This manual workflow writes local files and invokes your configured model
backend. It is not an offline validation command.

```text
# emit a scaffold outside the library build root
mkdir -p lean/ZkGadgets/Bench
cargo run -p lean-emit -- examples/poseidon-sbox/gadget.toml > lean/ZkGadgets/Bench/AutoProof.lean

# run the proof loop on a target file
cargo run -p proof-pilot -- "$(pwd)/lean/ZkGadgets/Bench/AutoProof.lean" \
  --lake-dir "$(pwd)/lean" \
  --max-iters 10 \
  --transcript transcript.log
```

`proof-pilot` calls the model with the file + build errors, extracts the proof from the response, patches the file, and repeats until both the project build and the exact target compilation pass clean. Useful flags:

- `--notes NOTES.md` — write a learning log; each iteration records the tactics tried and cites worked examples from `lean/ZkGadgets/`.
- `--save-transcript session.json` — save a versioned JSON transcript (iteration history, toolchain string, Mathlib rev).
- `--replay session.json` — deterministically replay a transcript; refuses on toolchain mismatch unless `--allow-toolchain-mismatch`.
- `--lsp` — use the Lean language server for structured diagnostics (goal states + hypotheses) instead of raw `lake build` text.
- `--system-prompt <file>` — override the default system prompt (`prompts/lean-prover.md`).

See [`transcripts/poseidon-sbox.md`](transcripts/poseidon-sbox.md) for a session that closes the Poseidon S-box proof in 2 iterations.

## Archived integrations

The zkGolf command, harvesting scripts and competition playbooks, Halva runtime
bridge (`scribe verify` / `scribe init`), and `gadget-ir` compatibility crate were
retired on 2026-10-09. The current CLI uses `circuit-ir` directly. `demo --live`
uses the same range-check TOML input as the dry-run and checked demo.

The [last revision with the earlier implementation](https://github.com/LucidSamuel/scribe/tree/3584bd30031acf653e90947c485385c2e2b40f08)
includes the retired commands. The three Halva Lean proofs and extraction
fixtures remain available for regression checks.

[NethermindEth/Halva #10](https://github.com/NethermindEth/Halva/pull/10) is an
open multiplicative-generator predicate fix, not lookup extraction. It is not a
dependency of the current runtime.

## Proven Gadgets

Every theorem below is complete and kernel-checked (`lake build` is green, and each theorem's `#audit_axioms` gate confirms it depends only on `propext`, `Classical.choice`, and `Quot.sound`).

| Gadget | Constraints | Soundness claim |
|---|---|---|
| 8-bit range check | 9 (8 boolean + decomposition) | `ZMod.val x < 256` (equivalent to `∃ k : Fin 256, k = x`) **and** canonical little-endian bit decomposition `bits = canonical_le_bits(x)` (requires `p > 256`, separated at `ZMod 251`) |
| conditional select | 2 (boolean + mux) | `(b = 0 ∧ z = y) ∨ (b = 1 ∧ z = x)` |
| poseidon s-box | 3 (squaring chain) | `y = x ^ 5` |
| non-zero check | 1 (inverse) | `x ≠ 0` |
| edwards addition | 2 (baby jubjub add) | output point on curve (closure — see scope note) |
| **Halva** polynomial range check | 1 (10-factor polynomial) | `ZMod.val advice < 10` on enabled rows (requires `P > 10`) |
| **Halva** Fibonacci | 1 add gate + 17 copy constraints | output instance cell `= 21·f(0) + 34·f(1)` |
| **Halva** binary number | 4 (2 boolean + recomposition + range) | bits `b₀,b₁` with value `= 2·b₀ + b₁`, never both set |

> [!NOTE]
> **Scope — know what you proved.**
> - **Edwards addition proves closure, not functional correctness.** Inputs on the curve + the gadget constraints imply the output is on the curve. That is necessary but not sufficient for "computes EC addition" — a buggy gadget could emit a *wrong* on-curve point. Full soundness would conclude `(x₃,y₃) = (x₁,y₁) + (x₂,y₂)` (or witness uniqueness); the nonzero-denominator hypotheses are also *assumed* rather than derived from Baby Jubjub's completeness. Both are documented in [`EdwardsAddition.lean`](lean/ZkGadgets/EdwardsAddition.lean) and tracked as future work.
> - **Lookups and permutation arguments are not yet exercised.** Every Halva circuit proven here has `all_lookups = true` and `all_shuffles = true` stubbed trivially by the extractor — the theorems cover gate and copy constraints only. Lookup/permutation arguments are exactly where real halo2 soundness gets hard; these fixtures do not establish lookup/permutation soundness.

## Benchmark: ZKGadgetEval

`crates/bench` runs the proof loop over a 20-gadget suite (`benchmark/suite.toml`, tiers 1–3 by difficulty) and reports statistics an eval can be judged on, not just a smoke-test pass count:

Manual live-model benchmark, requiring a configured model backend; this is not
an offline validation command:

```text
cargo run -p zkgadget-eval -- --backend claude --budget 5 \
  --samples 3 --modes build,lsp -o results.json
```

- **`--samples k`** — resample each gadget *k* times; per gadget the JSON reports the unbiased **pass@k** estimator (`1 − C(n−c,k)/C(n,k)`) for every `k ≤ n` plus a **Wilson 95% interval** on the per-sample prove probability, so run-to-run variance is measured instead of hidden.
- **`--modes build,lsp`** — the feedback-mode axis (raw `lake build` text vs. structured LSP goal states) runs inside one invocation as an A/B; the summary is broken down per mode.
- **Negative gadgets** — the suite contains five deliberately buggy circuits whose spec is *false* (`kind = "negative"`), spanning distinct audit-bug classes: a range check missing a boolean constraint, a vacuous `x − x = 0` constraint, the classic is-zero gadget missing its `x·out = 0` half, a swap gate with a dangling output wire, and a one-term constraint typo (`x·inv − inv` for `x·inv − 1`). Every spec is kernel-checked *false* (a concrete counterexample refutes it, documented in each TOML), gadget names are neutral so nothing the model sees marks them as traps, and the loop is graded on **refusing** to prove them. A "proved" negative is a soundness alarm: the run prints it loudly and exits `2`. Without negatives, a suite cannot distinguish "the loop proves true specs" from "the loop proves anything you hand it".

Honest limitations: the suite exercises algebraic gate constraints only (no lookup or permutation arguments — see the scope note above), and samples are independent reruns of the same nondeterministic loop, not seed-controlled.

The two recorded July runs used Claude Sonnet 5 on an earlier suite of 15 positive and two negative gadgets. They proved **118/120 positive sessions** and refused **16/16 negative sessions**. See [the benchmark report](benchmark/RESULTS.md) for the raw runs and their limits.

## Docker

The `ghcr.io/lucidsamuel/scribe` image is built on every push to `main` and on version tags (`.github/workflows/docker.yml`). It bundles:

- Rust release binaries: `scribe`, `proof-pilot`
- elan + the Lean toolchain pinned to `leanprover/lean4:v4.30.0-rc2`
- pre-cached Mathlib oleans (~2.5 GB of the ~3.2 GB image)

```sh
docker pull ghcr.io/lucidsamuel/scribe:latest
docker run --rm ghcr.io/lucidsamuel/scribe:latest scribe demo

# build locally (from repo root)
docker build -t scribe:dev .
docker run --rm scribe:dev scribe --help
```

Tags include `latest` for the default branch, `sha-<commit>` for published revisions, and version tags. Pin the image by digest for repeatable deployments.

## Project Structure

```
book/              The Scribe Book (mdBook source: guides, architecture, deep dives)
crates/            verdict core, claim sealing, Cargo, Foundry, ML and Lean oracles, butterfly, proof-pilot and CLI
lean/ZkGadgets/    checked gadget proofs, audit commands and corpus artifacts
corpus/            versioned circuit and MSM discrimination evidence
benchmark/         suite manifests and recorded evaluation results
examples/          circuit IR, claim packages, experimental evidence, ML, Rust and Solidity fixtures
prompts/           system prompts for proving and refutation
docs/              standalone reference notes and v2.1 design records
```

The complete crate inventory is in [architecture.md](docs/architecture.md) and [The Scribe Book](book/src/implementation/crates.md).

## Documentation

- [**The Scribe Book**](book/src/introduction.md) — user guide, verification architecture, and deep dives (`mdbook serve book`).
- [**cargo-calibration.md**](docs/cargo-calibration.md) — Rust `cargo test` mutation calibration (`scribe cargo calibrate`).
- [**claim-packages.md**](docs/claim-packages.md) — kernel-replayed claim packages on Scribe or external Lake repos.
- [**architecture.md**](docs/architecture.md) — data flow, crate descriptions, how the pieces connect.

## Contributing

Contributions are welcome — please open an issue or PR on [GitHub](https://github.com/LucidSamuel/scribe).

Enable the pre-commit hook to catch ignored files in the index and forbidden Lean tokens. It also scans staged changes when Gitleaks is installed.

```sh
git config core.hooksPath .githooks
```

> [!CAUTION]
> CI runs `cargo check` + `cargo test --workspace`, `lake build` (which enforces the per-theorem `#audit_axioms` gates), and a fast `sorry`/`axiom`/`native_decide` pre-filter scan over `lean/ZkGadgets`. A green local `lake build` and `cargo test` are the bar before opening a PR; running `cargo fmt` and `cargo clippy` first is good practice.

## License

Scribe is licensed under the [MIT License](LICENSE-MIT). The vendored Ragu MSM reference carries its [upstream notice](crates/oracle-differential/LICENSE-RAGU-MIT).
