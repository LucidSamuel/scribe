# Claim Packages

A Lean proof repository contains many theorems. A reader of a security report
wants to know which of them the report relies on, what each one states, and
whether the build that checked them can be reproduced. A **claim package** is a
JSON file that answers those questions for one claim. It pins a source revision
and a Lean toolchain, lists files by SHA-256 digest, and names the theorems that
the claim depends on together with the statement each one is expected to have.

`scribe claim sync` fills in the digests, `seal` validates the package and its
files, and `verify` asks Lean whether the named theorems state what the package
says they state. `coverage` runs the verification and reports which questions
remain open.

## Writing a Package

The smallest package in the repository is `examples/claims/poseidon-sbox.json`.
It makes one claim about one theorem.

```json
{
  "schema_version": 1,
  "claim_id": "poseidon-sbox-soundness",
  "source_revision": "bddd7253f551f98ed60a4f9ebcc8da14dd5ac3e7",
  "toolchain": "leanprover/lean4:v4.30.0-rc2",
  "parameters": {},
  "artifacts": {
    "proof": {
      "path": "lean/ZkGadgets/PoseidonSbox.lean",
      "sha256": "5148433d83b24e699415c7780e39c57d4f7a1dd48caff848993bb21fb1d0e8d9"
    }
  },
  "propositions": [
    {
      "declaration": "poseidon_sbox_sound",
      "statement": "∀ (p : ℕ) [Fact (Nat.Prime p)] (x q r y : ZMod p), q - x * x = 0 → r - q * q = 0 → y - r * x = 0 → y = x ^ 5",
      "artifact_id": "proof",
      "trust": "kernel",
      "axioms": ["propext", "Classical.choice", "Quot.sound"]
    }
  ],
  "heuristics": [],
  "cost_ledger": []
}
```

An **artifact** is a file under the package root, named by a relative path and
bound by its digest. A **proposition** names a Lean theorem, the artifact that
defines it, the statement you expect it to have, and the axioms you expect it to
depend on. The statement is ordinary Lean term syntax, so it can be read and
reviewed without opening the proof.

Two further lists hold what Lean does not prove. An entry in `heuristics`
records a modeling assumption with its scope, the artifacts offered as evidence,
and its known limitations. An entry in `cost_ledger` records a quantity as an
exact integer or fraction, such as `"42"` or `"3/2"`, with its unit and scope.
The [schema appendix](../appendix/claim-schema.md) lists every field.

## Refreshing Digests

Digests change whenever a proof file changes. `scribe claim sync` recomputes the
SHA-256 of every artifact and validates the result.

```sh
scribe claim sync --package claim.json --root . --write --update-rev
```

Without `--write` the refreshed package is printed to standard output and the
file is left alone. `--update-rev` sets `source_revision` to the output of
`git rev-parse HEAD` in the root directory.

## Sealing

`scribe claim seal` validates the package and prints it with a SHA-256 digest of
the package itself.

```sh
scribe claim seal --package claim.json --root .
```

Sealing checks structure and bytes. It requires schema version 1, a full Git
object ID, at least one proposition, unique declaration names, and well-formed
heuristic and cost entries. It resolves every artifact path beneath the root,
rejects absolute paths, parent-directory components, and symbolic links that
leave the root, and compares each file against its recorded digest.

A seal does not run Lean. It does not confirm that a theorem exists, that the
source revision matches the files, or that the listed heuristics and costs are
complete. It is the precondition for verification and not a result about any
theorem.

## Verifying {#verify}

`scribe claim verify` is the command that consults Lean.

```sh
scribe claim verify \
  --package claim.json \
  --root /path/to/repo \
  --lake-dir /path/to/repo/lean
```

`--lake-dir` names the Lake project. It defaults to the `LAKE_DIR` environment
variable and then to `lean`. If the project keeps its sources in a subdirectory,
as with `srcDir = "src"` in its Lake configuration, pass that directory with
`--lean-src-dir src`.

On success the command exits with code 0 and prints a JSON **receipt**
containing the sealed package, the probe file that was compiled, the build
transcript, and the list of modules that were replayed. On any failure it exits
with code 3, prints the reason to standard error, and prints no receipt.

A successful run establishes the following about each proposition.

1. Every artifact has its recorded digest before the build, after the build, and
   at the end of the run, and the package toolchain equals the project's
   `lean-toolchain` file.
2. The declaration is a theorem without universe parameters, and it is defined
   in the module of its named artifact. A theorem of the same name imported from
   elsewhere is rejected.
3. The package statement elaborates to a proposition that is definitionally
   equal to the theorem's type. Scribe additionally has the kernel check a small
   theorem whose type is the package statement and whose proof is the
   declaration itself.
4. The axioms the theorem depends on, directly or through other declarations,
   are among `propext`, `Classical.choice`, and `Quot.sound`, and they equal the
   package's `axioms` list exactly.
5. A second Lean process reloads the compiled project files as data, sends every
   local declaration through the kernel again, and repeats checks 2 to 4 against
   the result.

Point 4 is what excludes `sorry`. Lean records an unfinished proof as a
dependency on the axiom `sorryAx`, which is not in the allowed set. A
project-defined `axiom` and the compiled-evaluation axiom behind `native_decide`
are excluded the same way. [Kernel Replay](../architecture/kernel-replay.md)
explains points 3 and 5 and why two processes are used.

A statement in a package may contain the proof term `by decide`, which is needed
to write some bounded literals. Any other tactic block inside a statement is
rejected before elaboration. Propositions marked with `"trust": "native_decide"`
are rejected by this command, because it accepts kernel-checked theorems only.

```admonish warning title="Scope of a receipt"
A receipt covers theorem statements, the kernel replay, and axioms. It does not
verify `heuristics` or `cost_ledger` entries, and it does not judge whether a
statement expresses the security property you care about. Verification also runs
Lean on the project, and Lean elaboration can execute code, so use it on
projects you trust or inside a sandbox.
```

## Inspecting Coverage

```sh
scribe claim coverage --package examples/claims/range-check-8bit.json \
  --root . --lake-dir lean --format json
```

Compare the four theorem statements with the properties your system needs.
The receipt identifies checked declarations and their axiom dependencies.
You still need independent evidence to connect them to a Rust implementation,
its encoding, a compiled binary or an execution on specific hardware. The
declared revision identifies a source claim whose provenance remains open.

For a full receipt from the same run, add `--receipt-out <new-file>`. Its
file digest is `run.receipt_sha256` in the coverage report. The package digest
is `subject.package_sha256`. Review the receipt before sharing because it can
contain local paths and build logs.

## Verifying Another Project

Verification needs nothing from Scribe inside the target repository. Write
`claim.json` anywhere under the repository root, refresh it, and verify it
against that project's own toolchain.

```sh
scribe claim sync --package /path/to/repo/claim.json --root /path/to/repo --write
scribe claim verify \
  --package /path/to/repo/claim.json \
  --root /path/to/repo \
  --lake-dir /path/to/repo \
  --lean-src-dir src
```

The probe and replay files are created in a temporary directory outside the
project. Scribe requires no source edits. Lake may create or update `.lake/`
and `lake-manifest.json` during the build. Artifact sources must sit inside the
Lake source root, and their module paths must be ASCII Lean identifiers.

A receipt records one run on one machine. Repeated runs can share a package
digest and an environment digest while producing different transcripts and
receipt bytes. When you receive a receipt from
someone else, check out the pinned revision and run `scribe claim verify`
yourself.
