# Authenticate a CPU worker capture

A reviewer wants to know whether a specific collector signed the evidence for
a requested run. The reviewer also wants to check the answers. Scribe keeps
these decisions separate. A trusted signer can report a wrong prediction.
Two recordings with identical predictions can belong to different requests.

## Review the example offline

Start in a trusted checkout with the [pinned tools](../book/src/guide/installation.md).
The example key is public test data. Its private half was discarded. This
exercise needs neither PyTorch nor a signing key.

```sh
cargo build --locked --release -p scribe-cli
(cd lean && lake build)
sample=examples/worker/authenticated
target/release/scribe evidence verify "$sample/evidence" \
  --worker-plan examples/worker/plan.json \
  --collector-key "$sample/collector.pub" --challenge "$sample/challenge.json" \
  --archive --claim examples/claims/reservation.json --root . --lake-dir lean \
  --format json
python3 scripts/test-provenance.py --with-lean --binary target/release/scribe
```

Expect overall `accept`, `provenance.authentication.outcome = accept` and
`provenance.freshness.outcome = undetermined`. Archive mode verifies that
the signed interval fits the original challenge. It ignores today's clock,
does not write a marker and makes no claim of first use. The test checks
the four source digests against this checkout as well.

## Collect and accept a new run

The following local demonstration uses a trusted POSIX host, Python 3.12,
CPU PyTorch 2.2.2 and [cryptography 45.0.6](https://cryptography.io/en/45.0.6/hazmat/primitives/asymmetric/ed25519/).
Keep test data outside the repository. The demonstration creates a disposable
private key. Delete that key after testing. For continuing use, protect the key
and retain the reviewer ledger across restarts and across all reviewers
sharing this acceptance policy.

```sh
work=$(mktemp -d)
mkdir -m 700 "$work/ledger"
python3 scripts/collect_worker.py keygen "$work/keys"
python3 scripts/collect_worker.py challenge "$work/request.json" \
  --collector-key "$work/keys/collector.pub" --ttl 1800
python3 scripts/collect_worker.py capture "$work/run" \
  --challenge "$work/request.json" --private-key "$work/keys/collector.key"
target/release/scribe evidence verify "$work/run/evidence" \
  --worker-plan examples/worker/plan.json \
  --collector-key "$work/keys/collector.pub" --challenge "$work/request.json" \
  --replay-dir "$work/ledger" \
  --claim examples/claims/reservation.json --root . --lake-dir lean
```

Repeat just the verification command. The signature should still verify, but
the freshness check should reject the second attempt. For an automated run
with disposable keys and cleanup, run `python3 scripts/test-provenance.py
--live --binary target/release/scribe`. This includes two simultaneous
reviewers, a signed incorrect prediction and a simulated earlier collector clock.

1. **Reviewer.** Obtain the collector public key independently, check its
   fingerprint and select the plan and source revision. Generate the challenge
   here. Keep the exact original bytes and send a copy to the collector.
   A key or challenge chosen by the producer provides no independent trust.
2. **Collector.** Use the same trusted sources and plan. The collector creates
   a new directory and database, launches a subprocess, checks the worker
   responses against committed SQLite rows, waits for successful shutdown and
   signs the resulting manifest. The private key is read after shutdown.
   Share only the three files in `run/evidence/`. Keep the database private.
3. **Reviewer.** Supply the original challenge, public key and plan yourself.
   Choose `--replay-dir` for a first-use decision or `--archive` for history.
   Supply only a trusted Lean project. The CLI never runs code from the capture.
   Missing trust, a missing plan, an omitted mode or a missing Lean replay
   prevents acceptance. Requesting authentication rejects unsigned M6 input.
   Without a policy, [unsigned M6 replay](inference-worker.md) remains available.

## What the report means

| Check | Scope |
| --- | --- |
| Artifact integrity | SHA-256 of the exact measurement bytes used for replay |
| Authentication | Pinned Ed25519 key, signed manifest, original challenge, declared source hashes, worker identity and time interval |
| Worker | Rust recomputation of 64 contexts, 1,728 logits and greedy tokens |
| Correspondence | 128 recorded transitions and 64 committed deliveries checked against the challenge-specific resource |
| Formal | Five claims from the pinned reservation package replayed in Lean |
| Live freshness | One successful use of this nonce in a retained local ledger before expiry |

Treat `provenance.record` as a declaration. Inspect authentication, integrity,
worker, formal and correspondence results and the overall outcome. For live
acceptance also require `mode = live` and a successful freshness result.
Exit 0 meets the requested policy, 1 leaves a required check open, 2 rejects
a claim and 3 indicates invalid input or an operational error. Argument
syntax errors use the CLI parser's exit status.

## Wire format and trust boundary

* [Challenge](../examples/worker/authenticated/challenge.json) contains a random
  32-byte nonce, key fingerprint (SHA-256 of the raw public key), plan digest,
  four source digests and Unix milliseconds. Validity is half-open and at most
  24 hours. The worker uses `worker-v1/<plan SHA-256>/<challenge SHA-256>`
  in each [reservation label](reservation-traces.md). Changing the challenge
  changes all delivery labels, even when all logits are identical.
* The [collector](../scripts/collect_worker.py) records the process ID, OS,
  architecture, Python version and interpreter file digest, PyTorch version,
  source digests, start and finish times. The manifest pins the measurements.
  The signed message is ASCII `scribe/worker-capture/v1`, one zero byte, then
  the exact bytes of `evidence.json`. The [Rust verifier](../crates/scribe-cli/src/evidence/provenance.rs)
  uses [ring Ed25519](https://docs.rs/ring/0.17.14/ring/signature/index.html).
  The public key and detached `provenance.sig` use lowercase hex for 32 and
  64 bytes respectively, optionally followed by one LF. Reformatting signed
  JSON invalidates the signature.
* Live mode checks the verifier clock after replay. It uses
  [exclusive creation](https://doc.rust-lang.org/std/fs/struct.OpenOptions.html#method.create_new)
  of `<nonce>.used`, writes the manifest hash and syncs the file and directory.
  A partial marker blocks retries. An I/O failure can consume the request
  without producing a report. Issue a fresh challenge if the result is uncertain.
  Use a stable private local directory with these filesystem semantics.
  A different, restored or erased ledger can admit the same challenge.

The signer and worker share a host and user account. A dishonest collector,
compromised key or compromised runtime can manufacture a statement. File
digests do not attest which instructions executed. Clocks, dependency loading,
complete logging and device identity remain trusted. Acceptance says nothing
about confidentiality, distributed replay prevention, rollback resistance,
hardware attestation or production latency. Only use public test inputs.
