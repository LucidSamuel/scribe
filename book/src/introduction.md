# Introduction

**Scribe** is a Rust and Lean 4 toolkit for
[verifiable security evidence](concepts/verifiable-security-evidence.md). It
runs a security check, such as a test suite, a formal proof, or a state-space
search. It reports what each check establishes and, where calibration exists,
how well it distinguishes a correct subject from a broken one.

A passing test suite and a Lean file that builds both report success, and
neither reports whether it was able to fail. A sign-and-verify round trip keeps
passing after a security-critical input is removed from a hash, because the
signer and the verifier share the broken code. A Lean theorem compiles even when
its hypotheses can never hold, in which case it says nothing about any real
input. Scribe treats both as one problem and answers it by measuring the check.

## Workflows

The command determines what a successful result means. [The Verdict
Core](architecture/verdict-core.md) explains how calibrated checks report both
their decisions and their performance on labeled examples.

| Workflow | Commands | What it establishes |
|---|---|---|
| [Claim packages](guide/claims.md) | `scribe claim` | Named Lean theorems have the stated types, depend only on Lean's three standard axioms, and pass a second, independent kernel check. |
| [Experimental evidence](guide/quickstart.md#evidence) | `scribe evidence verify` | Whether a reported calculation agrees with the supplied inputs. |
| [ML workload validation](guide/workload.md) | `scribe workload` | How many planted numerical defects the checks detect in a software simulation and how three predefined repair attempts fare. |
| Test calibration for [Rust](guide/cargo-calibration.md) and [Solidity](guide/foundry-calibration.md) | `scribe cargo`, `scribe foundry` | How many planted bugs a `cargo test` or `forge test` suite catches, and which ones it accepts. |
| [Circuit verification](guide/circuits.md) | `scribe check`, `scribe judge`, `scribe refute` | A kernel-checked proof of, or counterexample to, the specification of an arithmetic circuit. |
| [State-machine exploration](guide/butterfly.md) | `scribe butterfly` | Lean-checked traces that break a conservation invariant in a mutated protocol model. |

When a circuit command uses a language model to propose a proof, the Lean
kernel determines whether to accept the proposal. Experimental checks can
also run independently of Lean.

## Reading Paths

* To run Scribe on a repository today, read the
  [Quickstart](guide/quickstart.md), then the guide chapter for your workflow.
* To judge how far a Scribe result can be trusted, read
  [Verifiable Security Evidence](concepts/verifiable-security-evidence.md),
  [Kernel Replay](architecture/kernel-replay.md), and
  [Trust Boundaries](architecture/security-model.md).
* To see one result examined from first principles, read the
  [deep dives](deep-dives/escape.md) on a test-suite escape and on the 8-bit
  range check.
* To add a new kind of check, read
  [Writing an Oracle](implementation/custom-oracle.md).

The source code and this book's source files are maintained in the
[Scribe repository](https://github.com/LucidSamuel/scribe). Terms printed in
bold at first use are collected in the
[terminology appendix](appendix/terminology.md).
