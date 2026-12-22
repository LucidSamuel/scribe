# Replay a recorded receiver alongside candidate outputs

The [M4 package](../examples/evidence/m4-seeded/evidence.json) contains a
new CPU run of the public, seeded R4 simulator. Its 64 histories each run in
two epochs. Each epoch has a newly reconstructed candidate, an independently
computed clear vector and a recorded SQLite delivery trace. The original
[R4 report](evidence.md) remains a separate experiment.

## Run the checks

Use the repository's pinned toolchains and cached Lake dependencies.
From the root of a trusted source tree, run

```sh
cargo build --locked --release -p scribe-cli
(cd lean && lake build)
mkdir -p .local
target/release/scribe evidence verify examples/evidence/m4-seeded \
  --claim examples/claims/reservation.json --root . --lake-dir lean \
  --format json --receipt-out .local/m4-private-receipt.json > .local/m4.json
```

Choose a new private receipt path each time. Expect exit 0. Check these three
results independently.

| Report section | Expected result | Meaning |
|---|---|---|
| `checks[0]` | 0 mismatches across 33,792 words | Every recorded candidate word equals its clear reference. |
| `formal.checks` | Four declarations accepted | The kernel replayed the pinned reservation theorems under their stated assumptions. |
| `correspondence` | 1,024 local and Lean steps, 384 observed and 128 accepted | Each SQLite step matches the baseline model on the supplied history. Each accepted label binds that epoch's candidate. |

Omitting `--claim` runs the Rust interpreter without executing Lean. A
conforming record then returns 1 (undetermined). An actual divergence returns
2 even without Lean. A malformed package, wrong companion or disagreement
between interpreters returns 3. Older evidence packages need no new fields.

The receipt covers the theorem replay. The report separately names the
manifest, measurement digest and Lean adapter digest. The package pins the
model and its dependencies. The interpreter cross-check is finite execution,
not a new kernel proof about SQLite or the candidate implementation.

## Produce another synthetic capture

The bundled files suffice for verification. Capture is a separate opt-in
operation that executes code. Use only the trusted original ZIP. The script
requires SHA-256 `eb6ce7fc82cd52f259541b3ab69ee6def0f21b17e4a92fc95705d7432cbd83f7`.
The original [archive reader](../scripts/check-r4-record.py) remains data-only.

```sh
python3 scripts/capture-r4-candidates.py /path/to/Lucid-Lab-E02-R4.zip .local/new-capture
diff -qr examples/evidence/m4-seeded .local/new-capture
```

The [capture script](../scripts/capture-r4-candidates.py) copies only
`experiment.py`, `gates.py`, `seeded.py` and `inputs/e01_seed_fixture.py`
from the pinned bytes. A separate Python process runs the seeded entry
point without a reference file. It returns reconstructed outputs, peaks and
synthetic output-share fingerprints. The parent compares both fingerprints
per epoch in memory with the archived log, checks every peak and verifies
the clear computation against the archived oracle. It retains no share
values, share fingerprints, keys or prompts in the evidence package.

The candidate and reference arrays each contain 264 canonical unsigned
128-bit words. Positions 0–7 are the final hidden vector. Position
`8 + 16 * layer + channel` holds the final state for each of 16 layers
and 16 channels after two tokens. The [clear implementation](../scripts/r4_reference.py)
computes signed integers and reduces them modulo 2^128 for encoding.
Equality is evaluated by Scribe. Measurements omit variable timings.
The simulation uses deterministic public inputs. Never publish real
inference states through this example.

## Implement a recorder

Use the [trace JSON Schema](../schema/reservation-trace-v1.json) for each
`observations[i].trace` and the [population contract](evidence.md) for
the enclosing record. The [SQLite example](../scripts/reservation_trace.py)
shows the delivery boundary. Pin the reservation claim ID and sealed digest
shown in the example manifest. Add this object to the manifest.

```json
{
  "reservation": {
    "schema": "scribe-reservation-v1",
    "resource": "synthetic-final-output",
    "steps_per_epoch": 8,
    "binding": "accepted_output_sha256"
  }
}
```

Each trace has the enclosing row's unsigned 64-bit `history` and `epoch`,
the declared `resource`, and exactly the declared number of ordered
`steps` (1–4,096). Each trace begins fresh. Use one receiver per fixed
identity. A restart stays in the same trace. Never reset the sequence
number on restart. Record the pre-state, action and post-commit state,
including refused actions. For example, a refused delivery looks like this.

```json
{
  "seq": 2,
  "action": {"kind":"deliver","owner":8,"payload":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},
  "before": {"kind":"reserved","owner":7},
  "after": {"kind":"reserved","owner":7},
  "observed": ["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"],
  "accepted": []
}
```

* `seq` starts at zero. Slots are fresh, reserved with a 32-bit owner, spent
  or retired. Actions are reserve with owner, deliver with owner and payload,
  restart or retire. A baseline restart retires uncertain reservations.
* The event arrays are deltas. A delivery always adds its exact payload to
  the observed log. Only a matching reservation adds it to the accepted
  log. Other actions append nothing. Preserve the logs across restart.
* Use lowercase 64-digit hexadecimal payload labels. With
  `accepted_output_sha256`, require a single acceptance of
  `SHA256(history_u64_be || epoch_u64_be || output_word_0_be || ...)`.
  Each output word uses exactly 16 raw bytes. The separately checked
  resource is fixed by the trusted manifest. A digest binds data. It does
  not authenticate the recorder. `transitions_only` allows zero accepts
  and checks state transitions without an output binding.
* Pin the measurement bytes in the manifest and retain the manifest
  independently. A recorder could omit events or fabricate a consistent
  transcript. The schema checks shape. The CLI enforces ordering, bindings,
  event semantics, vector dimensions and verdicts.

## How disagreements are located

The Rust interpreter advances from its own model state and checks each
reported field. With the explicit trusted companion, it batches normalized
actions into one invocation of the [embedded Lean adapter](../crates/scribe-cli/src/evidence/ReservationReplay.lean).
The adapter imports [the original model](../lean/ZkGadgets/Butterfly/Reservation.lean),
executes `step .baseline` and checks each event list was preserved or
extended by the delivered label. Rust requires the entire projected sequence
of states and event deltas to agree. `first_divergence` records the history,
epoch, zero-based step, field, expected value and actual value. A missing
trace or wrong length is reported at the start of the row. A missing
required acceptance is reported at the end of the row.

```sh
python3 scripts/test-reservation.py --with-lean --binary target/release/scribe \
  --reports .local/new-control-reports
```

The controls enumerate all 1,296 four-action histories over two reserves,
two deliveries, restart and retire. A separate faulty recovery implementation
resets a spent SQLite slot to fresh. Scribe rejects it at step 2 before the
second acceptance. A reference-only bit flip preserves trace correspondence
while failing numerical equality. Editing both vectors together still fails
the unchanged delivery binding.

These tests cover a serialized, per-epoch output receiver. Restart closes
and reopens SQLite on the same host. Power loss, concurrent workers, internal
correlation consumption, production inference, confidentiality, physical
separation and end-to-end speed remain outside the experiment.
