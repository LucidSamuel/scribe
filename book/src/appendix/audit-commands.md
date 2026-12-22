# Lean Audit Commands

Scribe's audit commands are defined in `lean/ZkGadgets/Audit.lean`. Import that
module, place a command after the theorem it examines, and the check runs on
every build. A failed audit is a build error.
[Specification Auditing](../architecture/spec-auditing.md) explains the purpose
of each one.

## Summary

| Command | Check | Fails when |
|---|---|---|
| `#audit_axioms thm` | Axioms | The theorem depends on an axiom other than `propext`, `Classical.choice`, and `Quot.sound`. |
| `#audit_uses thm` | C1 | An explicit proposition-valued hypothesis does not occur in the proof term. |
| `#audit_requires thm "text"` | C1 | The text does not occur in the theorem's printed signature. |
| `#audit_falsifiable thm (x := v) ...` | C2 | The conclusion cannot be shown false at the given values. |
| `#audit_satisfiable thm (x := v) ...` | C3 | Some hypothesis cannot be shown true at the given values. |

## Notes on Each Command

`#audit_axioms` follows dependencies through every declaration the theorem uses.
A `sorry` anywhere beneath the theorem appears as the axiom `sorryAx` and fails
the audit.

`#audit_uses` looks at the hypotheses bound at the front of the proof term and
tests whether each occurs in the body. It reports an unused hypothesis as
possibly decorative. Occurrence is a syntactic property, so a pass does not show
that the hypothesis is logically required.

`#audit_requires` matches text against the whole printed signature. Choose text
that can only appear in the hypothesis you mean to protect.

`#audit_falsifiable` and `#audit_satisfiable` take a value for each variable
they need, written `(name := value)`. Each one builds a decision procedure for
the instantiated statement, evaluates it in the kernel, and adds the result as a
theorem named after the audited one. A missing value or an unknown variable name
is an error. The instantiated statement must be decidable by computation.

## Example

```lean
import ZkGadgets.Audit

theorem range_check_8bit_sound ... : ZMod.val x < 256 := by
  ...

#audit_requires range_check_8bit_sound "p > 256"
#audit_uses range_check_8bit_sound
#audit_axioms range_check_8bit_sound
#audit_falsifiable range_check_8bit_sound (p := 257) (x := 256)
#audit_satisfiable range_check_8bit_sound (p := 257) (x := 255)
  (b0 := 1) (b1 := 1) (b2 := 1) (b3 := 1) (b4 := 1) (b5 := 1) (b6 := 1) (b7 := 1)
```

## The Claim Probe

`scribe claim verify` uses one further command, `#scribe_audit_claim`, which
binds a package statement to a theorem. Its definition is embedded in the Scribe
binary and written into a temporary probe file, so it is available in any Lake
project and is not meant to be written by hand.
[Kernel Replay](../architecture/kernel-replay.md#probe) describes what it
checks.
