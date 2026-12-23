# State-Machine Exploration

`scribe butterfly` studies a different kind of subject: a small model of a
protocol, written as a state and a step function. It changes one rule of the
model at a time, searches for a sequence of actions that breaks the model's
invariant, and has Lean check every sequence it finds. It needs Lean and Lake,
and it uses no language model.

The bundled models are deliberately tiny. Every quantity is capped at 8, and
each report says that it is not evidence about a deployed protocol. Their
purpose is to show a search result and a proof result side by side, with the
proof checked independently of the search.

## Models and Variants {#models}

A **variant** is the model with one guard or one arithmetic rule altered. Each
bundled model has seven variants: the unmodified baseline, one further harmless
variant, four harmful variants, and one variant whose fault can never be
reached.

| `--domain` | State | Invariant |
|---|---|---|
| `trading` (default) | A reserve, two accounts, and a treasury | The four balances sum to 8. |
| `solana-vault` | A vault reserve, two accounts, a fee vault, and a counter of unauthorized drains | The four balances sum to 8 and the drain counter is 0. |
| `evm-erc4626` | Vault assets, total shares, and per-user assets and shares | Assets are conserved, user shares sum to the total, and total shares do not exceed vault assets. |

The harmful variants name the rule they break. For the Solana vault they are
`saturating_sub_underflow`, `duplicate_account_alias`,
`missing_authority_guard`, and `token2022_fee_mismatch`. For the ERC-4626 vault
they are `rounding_up_redeem`, `rounding_up_deposit`, `solvency_guard_relax`,
and `reentrancy_double_redeem`.

The ERC-4626 model includes a donate action, and its baseline is proved safe
with donations allowed. Its invariant is about conservation and solvency. It
does not express dilution of one depositor by another, so the model has nothing
to say about first-depositor inflation attacks.

## Running an Evaluation

```sh
scribe butterfly evaluate --domain solana-vault --output /tmp/butterfly-solana
```

`evaluate` runs all seven variants of the chosen model. `--output` is required
and must name a directory that does not exist. Scribe writes `report.json`,
`summary.txt`, and `report.html` there, a `candidates/<variant>.json` file for
each variant where the search found a violating trace, and one subdirectory of
Lean evidence per check.

The search is breadth-first over a fixed set of actions. Four flags bound it:
`--max-depth` (default 6), `--max-nodes` (default 20000), `--max-edges` (default
500000), and `--seconds` per variant (default 10). `--check-seconds` bounds each
Lean check and defaults to 120. `--lake-dir` names the Lake project that holds
the Lean models, with the same default as
[`scribe claim verify`](claims.md#verify).

## What Lean Checks {#lean}

A trace found by the Rust search is a claim, and Scribe does not report it until
Lean agrees. For each trace, Scribe writes a Lean file that states four facts.
The trace starts in the initial state. Every step is a legal step of the
variant. The unmodified baseline diverges from the trace at the stated point.
The final state violates the invariant. Lean evaluates its own definition of the
step function to decide this. The Rust search supplies only the states and
actions.

The absence of a trace is treated differently, because a bounded search that
finds nothing has not shown that nothing exists. A variant is reported safe only
when Lean checks a separate theorem that covers every action sequence of any
length. Those theorems exist for the baseline, the harmless variant, and the
unreachable-fault variant of each model.

Each variant ends with one status.

| Status | Meaning |
|---|---|
| `checked_refutation` | The search found a violating trace and Lean confirmed it. |
| `checked_safe` | The search found no trace and Lean checked the universal safety theorem. |
| `not_attempted` | The search found no trace and no safety theorem exists for this variant. |
| `rejected` | The trace failed validation before Lean ran. |
| `unavailable` | Lean or Lake failed or timed out. |

Only the first two statuses are decisions. The other three are undetermined
outcomes in the sense of
[Three Outcomes](../concepts/verifiable-security-evidence.md#outcomes).

## Rechecking a Candidate

A candidate file can be checked again later, or on another machine, without
repeating the search.

```sh
scribe butterfly verify \
  --domain solana-vault \
  --candidate /tmp/butterfly-solana/candidates/missing_authority_guard.json \
  --output /tmp/butterfly-recheck
```

The candidate is typed JSON containing states and actions. The command accepts
no Lean text from the file. It exits with code 0 when Lean confirms the trace
and with code 3 otherwise.

`evaluate` and `demo` exit with code 0 when every check ran, whatever the checks
concluded, and with code 3 when the arguments are invalid or any check was
`unavailable`. They do not use codes 1 and 2. Read the report for the
per-variant results.
