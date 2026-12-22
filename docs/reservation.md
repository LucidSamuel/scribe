# One reservation across a restart

The [Lean model](../lean/ZkGadgets/Butterfly/Reservation.lean) asks how many
times a single receiver can accept a delivery for one resource in one epoch.
It follows Butterfly's approach of comparing two rules on the same action
sequence. The [claim package](../examples/claims/reservation.json) uses the
ordinary Lean verifier. No search service or model key is needed.

Run these commands from the repository root with the pinned Rust and Lean
toolchains and Lean dependencies installed.

```sh
cargo build --locked -p scribe-cli
target/debug/scribe claim verify --package examples/claims/reservation.json --root . --lake-dir lean
target/debug/scribe claim coverage --package examples/claims/reservation.json --root . --lake-dir lean --format json
```

## What changes during recovery?

Only a fresh slot can be reserved. A delivery consumes the slot when its
owner matches the reservation. Every delivery is observed before the receiver
makes that decision. An explicit retirement ends the slot's lifetime.

Baseline recovery preserves a fresh, spent or retired slot. An outstanding
reservation becomes retired because its status is uncertain. The control
restores an old unused snapshot of the same slot. The two event histories
belong to an outside observer. A receiver cannot read or reset those histories.

| Action | Baseline slot | Restored snapshot control |
|---|---|---|
| Reserve for owner 7 | Reserved for 7 | Reserved for 7 |
| Deliver 11 from 7 | Spent, accepted 11 | Spent, accepted 11 |
| Restart | Spent | Fresh |
| Reserve for owner 8 | Spent | Reserved for 8 |
| Deliver 12 from 8 | Spent, refused 12 | Spent, accepted 12 |

## What the receipt establishes

- `at_most_once` covers every finite sequence of requests under baseline
  recovery, including refused requests and any number of restarts.
- `restart_burns_reservation` starts with any reserved state. After restart
  and every finite continuation, the slot remains retired and the accepted
  list is unchanged. Further attempts may still be observed. At-most-once
  alone permits reopening an unused slot. Run
  `python3 scripts/test-reservation-proof.py` after building Lean to confirm
  that reopening that slot breaks this proof in a temporary model.
- `fresh_progress` shows that any owner can use a fresh slot after restart by
  reserving it and delivering a payload. This checks that the receiver can
  make progress under that schedule. Eventual delivery under arbitrary
  scheduling remains open.
- `observed_retry` checks a different trace. Owner 7 sends 11, then retries
  with 12 after restart. The receiver sees both and accepts only 11. The
  model records newest events first, so the two lists are `[12, 11]` and
  `[11]`. Sending changed data is an explicit sender fault. Replaying a
  frozen message by itself would repeat the original payload.
- `rollback_control` checks the table above. A successful replay of this
  theorem confirms a counterexample to single use under the modified rule.

## Where the model stops

The model assumes serialized atomic transitions at one authoritative receiver,
a fixed resource identity and intact durable state on baseline restart. Owners
and payloads are abstract labels. The model omits authentication, storage
implementation, concurrency, sender behavior, physical isolation and network
timing. It neither proves confidentiality nor demonstrates disclosure of a
prompt. These traces illustrate the observation and acceptance distinction
from E02-R3. They are mathematical examples with no production trace inputs.

## Recorded executions

The [M4 experiment](reservation-traces.md) compares a SQLite receiver with
this exact step function on finite executions. It runs the model on the
recorded actions and checks both observation and acceptance deltas.
