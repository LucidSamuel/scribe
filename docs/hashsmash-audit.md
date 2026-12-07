# HashSmash Orchard verification examples

## Circuit model

The organizer constants, r3 profile, cost model, score policy and claim schema
are pinned with file hashes and source revision under
[fixtures/hashsmash/orchard](../fixtures/hashsmash/orchard/manifest.json).
The JSON-to-Lean generator verifies the pin before producing the constants.
The upstream profile's `full_rounds: 56` field is misleading if interpreted as
the number of full rounds; its explicit round-selection text and reference code
define eight full rounds plus r partial rounds. The model follows that explicit
schedule. Likewise the old time-only descriptions in the resource model are
superseded for score projection by the separately pinned time-memory policy.

The Lean model preserves original indices 0–3, 4 through 3+r, and 60–63;
capacity 2^65; the deployed MDS/constants; exponent 5; and coordinate-zero
output. Its byte API enforces exactly 64 input bytes, canonical input elements,
and 32-byte little-endian output. The model supports r=0..56 for testing;
that is separate from live competition admission.

Differential testing compares the Lean integer and byte interfaces against the
hash-pinned organizer verifier for 1,025 vectors: 1,000 seeded random inputs
across all 57 supported round counts, 20 boundary vectors, and five rejection
cases. Malformed byte lengths are checked separately. This is executable
conformance evidence, not a proof of program equivalence.

A zero-input r3 vector is kernel-checked with `decide`, and the schedule and
noncanonical-input rejection lemmas are axiom-audited. Polynomial lifting
provides a baseline degree bound; it does not prove the candidate's two-round
skip, the heuristic probability bounds, attack cost, or a collision.

## Accounting example

The [accounting package](../examples/claims/orchard-accounting.json) verifies
the closed form of a recursive correction and its exact sum over the schedule
transcribed in the model. The schedule and prices are inputs to this result.
The [accounting script](../scripts/audit-orchard-accounting.py) independently
evaluates that arithmetic and projects the score with 80-digit decimal
precision. The [fixture guide](../fixtures/hashsmash/orchard/README.md)
describes how to reproduce the checks against the pinned organizer reference.
