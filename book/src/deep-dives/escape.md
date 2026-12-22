# An Escape, Step by Step

The [Quickstart](../guide/quickstart.md) calibrates a small signature crate and
reports one escape. This chapter follows that single result from the code to the
fix. We look at what the crate does, why four passing tests cannot see the
planted bug, what the bug costs, and which test closes the gap.

## The Scheme {#scheme}

The crate in `examples/cargo-ots` implements a hash-based **one-time
signature**: a key pair that signs one message safely. It is a teaching model.
Its hash function is a small mixing routine chosen so that the example builds
offline with no dependencies, and nothing here is a statement about a production
scheme.

The construction is a set of hash chains. A secret key is eight secret values.
The public key is each of those values hashed seven times in a row. A message is
first encoded as eight digits, each between 0 and 7. To sign, the signer hashes
the $i$-th secret value $d_i$ times, where $d_i$ is the $i$-th digit, and
publishes the eight results. The verifier hashes each published value a further
$7 - d_i$ times and accepts when all eight results equal the public key.

Anyone can hash a published value forward, so a signature on digits $d_i$ lets
an attacker produce chain values for any larger digits. The scheme blocks this
by requiring the digits of every valid message to sum to 28. Raising one digit
then forces another to drop, and lowering a digit means inverting the hash.

Each hash call is $F(\text{seed}, \text{address}, x)$. The address records which
chain and which step the call belongs to, so no two calls within one key compute
the same function. The seed, named `pk_seed`, is a public value chosen per key,
so no two keys compute the same function either.

## The Tests {#tests}

The crate has four tests.

| Test | What it checks |
|---|---|
| `roundtrip_valid_wots_c_signature_verifies` | A signature produced by `sign` is accepted by `verify`. |
| `rejects_wrong_digit_sum_even_with_forged_chain_advance` | A signature advanced by one step, with digits summing to 29, is rejected. |
| `rejects_trailing_bytes_and_tampered_node` | A signature with an extra byte, or with one bit flipped, is rejected. |
| `rejects_wrong_layer_or_keypair_adrs` | A signature is rejected under an address with a different layer. |

This is a reasonable suite. It covers the round trip, the digit-sum rule, the
encoding length, and the address.

## The Mutants {#mutants}

The manifest plants four bugs and one harmless edit.

| Mutant | Edit | Result |
|---|---|---|
| `safe-equivalent-sum-accumulator` | Computes the digit sum with `fold` | Accepted |
| `harmful-drop-wots-c-digit-sum-check` | Checks digit range but not the sum in `verify` | Caught |
| `harmful-accept-trailing-sig-bytes` | Accepts signatures longer than the fixed length | Caught |
| `harmful-drop-adrs-layer-domain-sep` | Writes 0 for the layer byte of every address | Caught |
| `harmful-drop-pk-seed-binding` | Passes a zero seed to the hash inside $F$ | Escapes |

Each of the three caught mutants removes a rule that one test exercises
directly. The second test fails without the sum check, the third fails without
the length check, and the fourth fails when two layers hash identically.

## Why the Fourth Mutant Passes {#why}

The escaping mutant changes one line in the function that computes $F$.

```rust
// before
compress_160(0x01, pk_seed, &adrs_bytes, x)
// after
compress_160(0x01, &[0u8; N], &adrs_bytes, x)
```

Key generation, signing, and verification all reach the hash through this
function. After the edit all three ignore the seed in the same way. The public
key is built from seedless chains, the signature reveals seedless chain values,
and the verifier completes seedless chains. Every equality the tests check still
holds.

No test fails because no test asks a question whose answer depends on the seed.
Each test builds one key with one seed and uses that same seed throughout. A
property that only shows up when two seeds differ is outside what the suite can
observe.

## What the Bug Costs {#cost}

With the seed in place, an attacker who wants to invert one chain value must
search for an input to one specific function. Each key defines its own
functions, so work spent against one key says nothing about another.

Without the seed, every key that uses the same address computes the same
function at that address. An attacker who has collected chain values from $T$
keys can hash one guess and compare the result against all $T$ values at once. A
generic search for a preimage of an $n$-bit hash takes about $2^n$ guesses
against one target and about $2^n / T$ guesses to hit any one of $T$ targets.
Binding the seed into every hash call is what keeps the per-key cost from
falling as the number of keys grows. The loss appears only across many keys,
which is why a suite of single-key tests has no view of it.



## Closing the Gap {#fix}

The missing test asks the question the suite never asked: does verification
depend on the seed?

```rust
#[test]
fn rejects_verification_under_another_pk_seed() {
    let sk = [0x11u8; N];
    let pk_seed = [0x22u8; N];
    let other_seed = [0x23u8; N];
    let adrs = fixture_adrs();
    let digits = [4, 4, 3, 4, 3, 3, 4, 3];
    let pk = keygen(&sk, &pk_seed, adrs);
    let sig = sign(&sk, &pk_seed, adrs, &digits).unwrap();
    assert!(!verify(&pk, &other_seed, adrs, &digits, &sig));
}
```

On the original code the verifier completes the chains under a different seed,
the results differ from the public key, and the assertion holds. On the mutant
the seed is ignored, verification succeeds, and the assertion fails.

Adding this test to a copy of the crate and running the calibration again gives
a clean report.

```text
Negatives caught: 4/4
Positives accepted: 2/2
Escaped negatives: 0
```

The command now exits with code 0. The bundled example leaves the test out on
purpose, so that the escape remains visible to a first-time reader.

## What the Example Shows {#lesson}

The suite was not careless. It tested each rule its authors had in mind, and it
still accepted a broken scheme, because the property at stake could not be seen
from inside a single key.

An escape is therefore best read as a question about the suite. The report names
the mutant, the mutant names the property, and the property suggests the test.
The clean report that follows is a statement about these five edits. It says
nothing about a sixth bug that nobody has written down, which is why a manifest
should grow each time a real bug is found.
