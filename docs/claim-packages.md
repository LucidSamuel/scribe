# Claim packages

Scribe can seal generic protocol claim metadata and local evidence files:

```sh
cargo run -p scribe-cli -- claim seal \
  --package examples/claims/package.json --root examples/claims
```

The JSON envelope on stdout contains the package and its SHA-256. Failures exit
with code 3. Success means metadata and artifact integrity checks passed; it is
not a SOUND verdict. The example is deliberately marked unchecked.

Version 1 records a full source revision, toolchain declaration, string-valued
parameters, named artifacts with SHA-256 fingerprints, Lean declarations and
statements, declared trust modes and axioms, heuristics, and a cost ledger.
Dependency files and target profiles belong in the artifact map. Heuristics
require unique IDs, scope, evidence artifact references, and limitations. Costs
require unique IDs, scope, units, evidence references, and unsigned integer or
rational quantities (decimal strings, such as "42" or "3/2"). Extrapolated costs
can record their rule. This version cannot determine whether all relevant costs
or heuristics were disclosed or whether an extrapolation is justified.

Paths are relative to the supplied root. Traversal, absolute paths, and symlinks
escaping that root are rejected. All referenced artifacts are rehashed. The seal
hashes compact serde JSON serialization of the typed package: map keys are sorted,
array order is significant. This is a version-specific serialization, not a
general JSON canonicalization standard or a signature. Keep evidence immutable
while sealing; it does not snapshot files or defend against concurrent changes.

Trust modes are declarations, not verified facts. The seal command does not
run Lean, match a proposition to its source, audit axioms, validate source revision
provenance, establish cost bounds, or run a committee. A seal has private fields
and no Deserialize implementation so Rust callers must pass validation to obtain
one; untrusted JSON envelopes still need independent validation.

## Verify theorem statements in a trusted Lean project

```sh
cargo run -p scribe-cli -- claim verify \
  --package examples/claims/poseidon-sbox.json --root . --lake-dir lean
```

To verify an **external Lean 4 project** without changing its source files,
keep the package outside the project if desired. Lake may create or update
`.lake/` and `lake-manifest.json` during the build.

```sh
cargo run -p scribe-cli -- claim sync \
  --package /path/to/claim.json --root /path/to/repo --write
cargo run -p scribe-cli -- claim verify \
  --package /path/to/claim.json \
  --root /path/to/repo \
  --lake-dir /path/to/repo \
  --lean-src-dir src
```

Omit `--lean-src-dir src` for projects with sources at the Lake root.
Verification builds the target proof modules, emits
a self-contained probe in a temporary directory outside the project,
parses each package statement as a single Lean term,
binds it to the named theorem, sends the binding through the kernel, verifies
that the theorem is defined in its named artifact module (not merely a
transitive import), and checks actual transitive axioms against both the
package declaration and the trusted allowlist. It then runs an independent
`Lean.Environment.replay` pass that reads every local Lake-project `.olean` in
the transitive import closure of the target artifacts plus the compiled
`Probe.olean` as data (without importing local modules), re-checks every local
declaration through Lean's kernel, confirms each theorem is defined in its
replayed artifact module with a replayed `claimBinding` theorem pointing
directly to the declaration, and independently walks `env.toKernelEnv` to
verify the exact transitive axiom set.
A successful JSON receipt includes the sealed package, probe, kernel-replay
record (`verification.kernel_replay`), build transcript, toolchain, and
Scribe's environment fingerprint. Lean must finish, produce a fresh compiled
probe, and emit the kernel-replay acceptance marker. An early success exit
without the artifact or replay marker fails with code 3 and no receipt.

This first verifier accepts closed theorem declarations without universe
parameters. Artifact sources must be inside the Lake project, with ASCII module
paths. The project defaults to `LAKE_DIR` or `lean` when `--lake-dir` is omitted.
Statements may use plain `by decide` proof terms, as in bounded literals.
Put any other tactics in the trusted proof module. The toolchain declaration
must match lean-toolchain exactly. Unchecked
metadata can be verified without rewriting its declaration; native_decide claims
are rejected by this kernel-only path. Heuristics, costs, provenance, and the
meaning of the target specification remain outside the check.

Use this command only with trusted Lean projects, sources, and claim statements.
Elaboration can execute code through imported syntax extensions. Receipts are
local run records. Re-run verification with trusted inputs when consuming a
receipt from elsewhere. The environment fingerprint covers local Lean
sources, the Lake configuration, toolchain declaration and manifest.
For trusted Lake projects, Scribe follows source file and directory symlinks
and hashes each logical import path separately. A cycle or unresolved link
in the scanned tree prevents fingerprinting. Keep linked targets immutable
too. The root restriction on explicitly listed package artifacts still applies.
Compiled dependencies and toolchain binaries remain trusted inputs.
Pre/post checks reject observed input changes during verification. Keep the
checkout immutable throughout the run.

Run the real-kernel rejection suite after building the CLI:

```sh
cargo build -p scribe-cli
python3 scripts/test-claim-verification.py
```

## Inspect coverage

```sh
cargo run -p scribe-cli -- claim coverage --package examples/claims/range-check-8bit.json \
  --root . --lake-dir lean --format json
```

Inspect the four checked statements and the separate gaps for intended meaning,
implementation correspondence, serialization, executable and hardware. Add
`--receipt-out <new-file>` to save the full verification receipt. Its bytes
can vary by run even when the package and environment digests remain stable.
Review logs and paths before sharing it. For experimental arithmetic, see
[evidence verification](evidence.md).
