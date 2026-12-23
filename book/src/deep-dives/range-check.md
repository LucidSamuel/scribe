# What an 8-Bit Range Check Proves

The 8-bit range check is the smallest circuit in Scribe's examples, and its
proof is short. The instructive part is the statement: several different
theorems about the same circuit are all true, and they promise different things.
This chapter walks through them. It ends with two different contracts for the
same nine constraints and a concrete witness that separates them.

## The Circuit {#circuit}

The circuit works over the integers modulo a prime $p$, written $\F_p$. It has a
value $x$ and eight further values $b_0, \dots, b_7$, and it imposes nine
constraints:

$$
b_i (b_i - 1) = 0 \quad \text{for } i = 0, \dots, 7,
\qquad
\sum_{i=0}^{7} b_i \cdot 2^i = x.
$$

The first eight constraints force each $b_i$ to be 0 or 1. The ninth says that
$x$ is the number those bits spell out. The intended meaning is that $x$ lies
between 0 and 255.

## A Specification with No Content {#vacuous}

One natural way to state "x is a byte" is that some number below 256 maps to $x$
in the field:

$$
\exists\, k < 256, \quad k \bmod p = x.
$$

The trouble appears when $p$ is small. If $p \le 256$, every element of $\F_p$
is the image of some $k$ below 256, so the statement is true of every $x$ with
no constraints at all. A theorem with this conclusion, checked at a small prime,
would be accepted by the kernel and would say nothing about the circuit.

The proof file keeps this as a regression test. A private theorem states the
conclusion over $\F_5$ with no hypotheses, and the build asserts that the
falsifiability audit refuses it. The audit asks for one concrete instantiation
at which the conclusion is false, and here there is none.
[Specification Auditing](../architecture/spec-auditing.md) describes the audit.

## Two Contracts {#contracts}

Writing the property as a bound on the standard representative of $x$, the
unique integer in $[0, p)$ that maps to $x$, gives the first contract.

**The bound.** The representative of $x$ is less than 256.

The bound is equivalent to the existential statement above for every positive
modulus. That equivalence is itself a theorem in the proof file,
`range_check_existential_iff_val_lt`. So the bound has the same weakness: it
holds trivially whenever $p \le 256$. The theorem
`range_check_8bit_val_lt_without_prime_bound` makes the consequence precise by
deriving the bound from the nine constraints for every prime $p$, large or
small.

The second contract says more.

**The bit decomposition.** The representative of $x$ is less than 256, and each
$b_i$ equals bit $i$ of that representative.

This is the property a larger circuit relies on when it goes on to use the
individual bits, for instance to compare two bytes. The theorem
`range_check_8bit_canonical` proves it from the nine constraints under the
hypothesis $p > 256$.

## The Separation {#separation}

The hypothesis $p > 256$ is necessary for the second contract and not for the
first. A single assignment over $\F_{251}$ shows this.

Take $x = 0$ and the bits $(b_0, \dots, b_7) = (1, 1, 0, 1, 1, 1, 1, 1)$. Each
bit is 0 or 1, so the first eight constraints hold. The weighted sum is

$$
1 + 2 + 8 + 16 + 32 + 64 + 128 = 251,
$$

which equals 0 in $\F_{251}$, so the ninth constraint holds with $x = 0$. The
bound holds, since the representative of $x$ is 0. The bits of 0 are all zero,
and the assigned bits are not, so the bit decomposition fails.

The theorem `range_check_zmod251_noncanonical_witness` states exactly these four
facts, and the kernel checks them by evaluation. A prover working over
$\F_{251}$ could convince a verifier that the bits of 0 are
$1, 1, 0, 1, 1, 1, 1, 1$.

## What the Audits Record {#audits}

Each theorem in the proof file is followed by audit commands that keep the
lessons above from being lost in a later edit.

| Audit on `range_check_8bit_canonical` | What it pins down |
|---|---|
| `#audit_requires ... "p > 256"` | The hypothesis is still present in the theorem's signature. |
| `#audit_uses` | Every explicit hypothesis appears in the proof. |
| `#audit_satisfiable` at $p = 257$, $x = 255$, all bits 1 | The hypotheses can hold together. |
| `#audit_falsifiable` at $p = 251$ with the assignment above | The conclusion can fail. |
| `#audit_axioms` | The proof uses only the three standard axioms. |

The package `examples/claims/range-check-8bit.json` binds four of the theorems
named in this chapter: the equivalence, the bound without the prime hypothesis,
the bit decomposition, and the separating witness. Verify it with the command
from the [Quickstart](../guide/quickstart.md#claim).

## The General Point {#lesson}

Nothing in this chapter involves a wrong proof. Every theorem mentioned is true
and kernel-checked, including the one with no content. The differences are all
in the statements: which hypotheses they carry, and how much their conclusions
promise.

A reader of a formal result should therefore ask for more than "it is proved".
The useful questions are which statement was proved, whether its hypotheses can
be met, whether its conclusion could have failed, and whether a nearby stronger
statement is the one the rest of the system needs.
