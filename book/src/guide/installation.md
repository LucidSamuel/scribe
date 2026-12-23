# Installation

Scribe runs from a published container image or from a source checkout. The
image is the quickest way to try the offline demo. A source build is what you
want for running Scribe against your own repositories.

## Container Image

The image contains the `scribe` binary, the pinned Lean toolchain, and a
prebuilt copy of Mathlib.

```sh
docker run --rm ghcr.io/lucidsamuel/scribe:latest scribe --help
docker run --rm ghcr.io/lucidsamuel/scribe:latest scribe demo
```

The commands that call a language model, `scribe judge`, `scribe refute`, and
`scribe demo --live`, need a provider credential. Copy `.env.example` to `.env`,
fill in the one provider you use, and pass the file with `--env-file .env`.
Scribe does not read `.env` files on its own, and a key passed on the command
line ends up in shell history. `SECURITY.md` in the repository describes mounted
secret files for managed deployments.

## Building from Source

| Component | Needed for | Version |
|---|---|---|
| Rust | Building Scribe, and `scribe cargo calibrate` | Pinned in `rust-toolchain.toml` |
| Lean 4 and Lake, installed through `elan` | `scribe claim verify`, `scribe butterfly`, and the circuit commands | Pinned in `lean/lean-toolchain` |
| Foundry | `scribe foundry calibrate` only | Any recent `forge` |
| Python 3 | The regression scripts in `scripts/` | CI uses 3.12 |
| mdBook with the KaTeX, Mermaid, and Admonish preprocessors | Building this book | Current releases |

Build and test the Rust workspace first.

```sh
cargo check --locked --workspace
cargo test --locked --workspace
cargo build -p scribe-cli
```

The examples in this book write `scribe` for the binary. From a checkout you can
run `cargo run -p scribe-cli --` in its place, or put `target/debug` on your
search path.

Then set up Lean for the bundled proofs.

```sh
curl https://raw.githubusercontent.com/leanprover/elan/master/elan-init.sh -sSf | sh
cd lean
lake exe cache get
lake build
```

`lake exe cache get` downloads compiled Mathlib files so that Lean does not
rebuild the library. `lake build` then checks every bundled proof and runs the
[audit commands](../appendix/audit-commands.md) embedded in them.

Verifying a claim package in another Lake project uses that project's own
toolchain and dependencies. Scribe's `lean/` directory and its Mathlib cache are
not involved.

## Contributing

Before committing to Scribe itself, enable the repository's pre-commit hook.

```sh
git config core.hooksPath .githooks
```

The hook refuses a commit that adds `sorry`, `axiom`, or `native_decide` to a
file under `lean/`, and one that tracks a file matched by `.gitignore`. It also
scans staged changes for secrets when `gitleaks` is installed.
