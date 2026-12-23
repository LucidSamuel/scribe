# Reproduce a mixed evidence report

Run from the root of a source checkout. The data checker needs Rust. Formal
replay also needs the pinned Lean toolchain and Lake dependencies. See
[installation](../book/src/guide/installation.md). No model key or GPU is
required.

## 1. Check a number without Lean

```sh
cargo build --locked -p scribe-cli
target/debug/scribe evidence verify examples/evidence/latency --format json
```

The [manifest](../examples/evidence/latency/evidence.json) declares 480 ms.
The checker reads 16 layers and 30 ms per layer from the pinned input, then
multiplies them. Change only `expected` to 481 in a copy. The result becomes
`reject` with `actual: 480`. Change the input without changing its digest and
the integrity check rejects it before decoding. Delete the input and the check
becomes `undetermined`.

## 2. Find the boundaries of a proof

```sh
target/debug/scribe claim coverage --package examples/claims/range-check-8bit.json \
  --root . --lake-dir lean --format json
```

Coverage reruns the [claim verifier](claim-packages.md). Each of the four rows
identifies a declaration, its exact statement (including the hypotheses),
axioms and the SHA-256 of the named artifact. The stronger canonical bit
decomposition result assumes a prime larger than 256. The witness at 251
shows why the weaker bound alone cannot identify the bits.

The JSON schema is `scribe-claim-coverage-v1`. The package digest identifies
the sealed v1 content. The declared revision is metadata. The environment
digest, toolchain and receipt digest identify the run. A new probe can change
receipt bytes on a repeat run. To retain that exact receipt, add
`--receipt-out <new-file>` to the coverage command. The pointers in `checks`
resolve within that receipt. Store it privately because it can contain build
logs and paths. A rejected verifier run returns 3 without a success report.

## 3. Replay the reservation claim alongside the R4 measurements

```sh
target/debug/scribe evidence verify examples/evidence/e02-r4 \
  --claim examples/claims/reservation.json --root . --lake-dir lean \
  --receipt-out r4-private-receipt.json --format json > r4-report.json
```

The optional `--receipt-out` requires `--claim` and a new path. Keep this
receipt private. It can contain paths and build logs. Hash its exact bytes,
including the final newline, against `formal.run.receipt_sha256`. Resolve
each `formal.checks[].evidence_pointer` inside that same receipt. The receipt
records proof replay only. The mixed report separately identifies the
experiment, manifest, input digest, checker version and formal toolchain.

Each proof row reports the package's `declared_trust` alongside the actual
`method`. An `unchecked` declaration still requires successful kernel replay.
The verifier rejects `native_decide` declarations. Duplicate keys in either
the parameters or artifact map make the package invalid before sealing.

The receipt has scope `formal_claim_only` in the report. If the input digest
fails and a trusted claim is supplied, the CLI still checks that claim and
can write its receipt. Input integrity rejects, data checks stay undetermined
and the overall verdict rejects. A malformed pinned measurement instead
stops processing with exit 3 before the proof runs.

**Expect exit 2.** All five [reservation statements](reservation.md) pass
replay and seven data checks pass. The projected latency exceeds the proposed
100 ms budget. This is a useful failing example. The report keeps the formal
result under `formal` even when the last numerical check fails. Omit
`--format json` for the text report. Omit `--claim` to run only the data
checks. The missing proof then appears as an explicit gap.

| Question | Result | What the record supports |
|---|---:|---|
| Can a single slot be accepted twice? | At most once | The baseline Lean model assumes atomic transitions and durable recovery. A changed retry can be observed before refusal. A rollback control permits two accepts. |
| Do recorded numerical peaks match? | 0 mismatches in 128 epochs | Each seeded run's maximum absolute input to a floor operation matches an independently computed peak for that history. |
| How many original oracle flags were true? | 128 | The archive omits the candidate final vectors. Counting flags cannot independently establish equality of those vectors. |
| What did the CPU fixture record? | 39.027189 ms p50 | 128 two-token seeded host samples on the small fixture. |
| What did the socket test record? | 23.108624 ms p50 | 32 compact loopback samples per position. Seeded shares that schedule. There was no separate seeded TCP run. |
| What is the full schedule? | 112 frames, 34,560,512 bytes each direction | Count and sum of the scheduled frame sizes. |
| Does the projection fit 100 ms? | **No, 153.564841 ms** | 50 ms fixed, 1.8 ms RTT, 100 Gbit/s duplex, before additional computation. |

Never add the two p50 figures. They refer to different workloads. The
reservation proof covers a separate abstract model. Nothing in this package
establishes that the R4 program implements that model, that full-size values
fit the assumed 32-bit range, or that deployment preserves confidentiality.

### Where the R4 input came from

[The fixture](../examples/evidence/e02-r4/measurements.json) contains selected
numeric records and flags from the 22 December 2026 E02-R4 archive. It excludes
share digests, source code and prompts. The full archive is unnecessary for
ordinary verification. To compare the fixture byte for byte with the original
records, run the following command using Python 3.10 or later.

```sh
python3 scripts/check-r4-record.py /path/to/Lucid-Lab-E02-R4.zip
```

The [reader](../scripts/check-r4-record.py) pins the original ZIP digest.
It reads only JSON from `results/seeded.json`, `results/tcp.json`,
`results/schedules.json` and `oracle/reference.json`. It never imports or
executes archive code. A separate [integer reference](../scripts/r4_reference.py)
recalculates the 64 clear histories, checks 16,896 clear reference words and
produces the expected peaks. The measurements retain the recorded order.
Decimal milliseconds convert exactly to integer nanoseconds. The projection
parameters are explicit scenario assumptions. Matching hashes establish byte
identity relative to a trusted manifest. They cannot authenticate the original
machine or the party that produced those bytes.

## 4. Replay the new synthetic candidate experiment

The [M4 guide](reservation-traces.md) explains how to check final vectors,
bind accepted deliveries to those vectors and replay actual receiver events
through the Lean model. This separate package keeps the R4 results intact.

## Data contract

The directory contains `evidence.json` with `schema_version: 1`, a nonempty
`experiment`, one `input` with relative `path` and lowercase `sha256`, one to
32 `checks`, and string lists `assumptions` and `limitations`. Check IDs are
unique. The manifest and input must be regular files of at most 16 MiB each.
Keep the directory immutable during evaluation. Traversal and input symlinks
escaping the directory are rejected. Only the hashed bytes are evaluated.

Each input declares its `source` as `synthetic`, `local_fixture` or
`recorded_fixture`. Source is a declaration. Each check specifies `id`,
`operation`, `unit` and either an unsigned integer `expected` or a `ledger_id`.
The following operations are built in. There are no package-provided scripts.

| Operation | Unit | Calculation |
|---|---|---|
| `serialized_latency` | ms | `layers * ms_per_layer` |
| `frame_count`, `directional_bytes` | frames, bytes | Length or sum of `frame_bytes` |
| `word_mismatches` | words | Count unequal vector words in the population below or signed 64-bit integers in `comparison.output` and `comparison.reference`. Unequal lengths fail. |
| `reported_matches` | epochs | Count true entries in `oracle_match` |
| `all_reported_matches` | epochs | Require every flag to be true and the total to equal the target |
| `host_p50`, `loopback_p50` | ns | Nearest-rank p50 of `host_ns` or `loopback_ns`, the lower middle sample for even counts |
| `projected_latency`, `projected_latency_at_most` | ns | Compare the rounded projection to an exact value or inclusive upper bound |

The projection is `fixed_ns + frame_count * rtt_ns / 2 + directional_bytes * 8 / link_gbps`.
All three model parameters live under `projection`. The checker rounds up once
at the end. Integer overflow, an unsupported operation, a zero link rate or
missing measurements yield an undetermined result. Invalid JSON, unknown
fields and invalid manifest structure are input errors.

### Requiring complete evidence

Pin `expected_samples` on any sampled check. It counts words for comparisons,
epochs for flags, timings for a p50, and frames for schedule and projection
checks. A positive count is mandatory when this field is present. A missing,
extra or empty population in a readable, matching file rejects the check.
Missing files remain undetermined. Older manifest checks without a count
evaluate only what they receive. For example, `reported_matches` counts
successes even if failures are present.

For a vector experiment, add a `population` object to the manifest and
include a `word_mismatches` check with target zero to require equality.

```json
{
  "first_history": 4, "histories": 1,
  "first_epoch": 90, "epochs_per_history": 1,
  "words_per_epoch": 2, "encoding": "i128_hex_be"
}
```

The pinned input for that population could be

```json
{
  "source": "synthetic",
  "observations": [{
    "history": 4, "epoch": 90,
    "output": ["ffffffffffffffffffffffffffffffff", "00000000000000000000000000000001"],
    "reference": ["ffffffffffffffffffffffffffffffff", "00000000000000000000000000000001"],
    "oracle_match": true, "host_ns": 200
  }]
}
```

The axes are history, epoch within history and word, in that order. Histories
and global epoch IDs increase consecutively from their declared starts.
Every row has both vectors in the same declared order and exact width.
An identity, shape or encoding error rejects checks using those rows.
Timing and flag checks require their field on every row. Loopback and frame
arrays remain independent. Mixing observations with top-level `comparison`,
`oracle_match` or `host_ns` is invalid.

Use exactly 32 lowercase hex digits per word, most significant byte first.
`u128_hex_be` is unsigned and `i128_hex_be` uses two's complement. Comparison
uses the exact bits. Producers and viewers must preserve the strings without
rounding through floating point. Pin the manifest independently. A producer
can otherwise change the declared population along with its data.

The [R4 manifest](../examples/evidence/e02-r4/evidence.json) specifies 64
histories with two epochs each and one peak per row. The separate archive
reader checks the mapping against the original ZIP. The Rust checker only
reads the bundled input. Neither step recovers missing final outputs.

### Checking a v1 cost ledger

Pin both `claim_id` and `claim_sha256` in the manifest. The digest is
`package_sha256` from `scribe claim seal`, distinct from a raw file hash.
Pass the package separately with `--claim`. Only use a trusted Lake project
and trusted statements. Lean elaboration can execute code and Lake can write
build files. The measurement manifest cannot select the project.

A ledger check reads its integer target from the named cost entry of the
freshly verified companion. The unit must agree and the entry must reference
an artifact with the exact input digest. The method is defined by the
measurement manifest. Its appropriateness for the ledger's stated scope
still requires review. Rational targets are currently unsupported. Other
costs and heuristics remain outside the check. The original v1 verifier still
requires a theorem and leaves costs unverified.

### Reading JSON in CI

The `scribe-evidence-report-v1` document has a top-level `outcome` and
`exit_code`, an independent `artifact_integrity` result, and individual checks
with `method`, `outcome`, `coverage`, `reason`, `discrimination`, `actual` and
`target`. Deduplicate inputs using their digests. A report is a run record.
Recalculate results from the source records before relying on them.

| Exit | Meaning |
|---|---|
| 0 | All requested checks accepted. Review remaining scope gaps separately. |
| 1 | At least one requested check is undetermined or the required companion is absent. |
| 2 | A check rejected the input or target. Rejection takes precedence over missing evidence. |
| 3 | Malformed input, tool error, failed formal replay or mismatched companion. No success report. |

Run these regression checks after building the CLI. The last one constructs
two independently sealed ledgers for the same valid arithmetic theorem.

```sh
python3 scripts/test-coverage.py
python3 scripts/test-evidence.py --with-lean
python3 scripts/test-mixed-ledger.py
```
