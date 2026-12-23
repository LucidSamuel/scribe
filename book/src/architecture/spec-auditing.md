# Specification Auditing

The Lean kernel guarantees that a proof establishes its theorem. It has nothing
to say about whether the theorem is worth having. A theorem can be true and
useless, and the usual way that happens is **vacuity**: the statement holds for
a reason unrelated to the thing it is supposed to describe.

Scribe audits statements with four checks, numbered C1 to C4. The first three
are Lean commands placed next to a theorem, and they run on every build. The
fourth is the counterexample search of
[`scribe refute`](../guide/circuits.md#refute). This chapter explains what each
check asks and what a pass does and does not show.

## How a True Theorem Says Nothing {#vacuity}

Consider a theorem of the form "if the hypotheses hold, then the conclusion
holds". It is vacuous in three common ways.

The hypotheses may be impossible to satisfy together. An implication with a
false premise is true, so the theorem holds and covers no case. Natural-number
subtraction is a frequent cause: in Lean, $a - b$ is 0 when $a < b$, and a
hypothesis written with such a subtraction can contradict another without anyone
noticing.

The conclusion may be true of everything. The
[range check deep dive](../deep-dives/range-check.md#vacuous) gives an example
in which a conclusion that looks like a bound is satisfied by every field
element once the prime is small.

A hypothesis that matters may have gone missing. A hypothesis can be declared
once with Lean's `variable` command and shared by the theorems that follow. Lean
attaches it to a given theorem only under its inclusion rules, so a side
condition can be absent from a statement that appears, in the source file, to
carry it.

## The Four Checks {#checks}

| Check | Command | Question |
|---|---|---|
| C1 | `#audit_uses`, `#audit_requires` | Is each hypothesis used, and is a required one still present? |
| C2 | `#audit_falsifiable` | Can the conclusion fail? |
| C3 | `#audit_satisfiable` | Can the hypotheses hold together? |
| C4 | `scribe refute` | Is there a counterexample to the whole theorem? |

### C1: Hypotheses {#c1}

`#audit_uses` inspects the proof term and reports any explicit hypothesis that
does not occur in it. An unused hypothesis is often decorative: it makes the
statement look more careful than the proof needs it to be.

`#audit_requires` takes a theorem and a piece of text, such as `"p > 256"`, and
fails the build unless the text appears in the theorem's printed signature. It
guards against the missing-hypothesis case.

Both are syntactic. A hypothesis that occurs in a proof term is not thereby
necessary, and a text match can succeed anywhere in the signature. C1 detects
drift, and it does not prove that a hypothesis is needed. Showing necessity
takes a separating example of the kind C2 produces.

### C2: Falsifiability {#c2}

`#audit_falsifiable` takes concrete values for the theorem's variables and
proves, through the kernel, that the conclusion is false at those values.

```lean
#audit_falsifiable range_check_8bit_sound (p := 257) (x := 256)
```

Here the conclusion is that the representative of $x$ is below 256, and at
$x = 256$ in $\F_{257}$ it is false. The audit passes, which shows the
conclusion rules something out. For a conclusion that is true of everything, no
such values exist and the audit cannot be made to pass.

C2 ignores the hypotheses. It shows that the conclusion has content, and not
that the falsifying values satisfy the constraints.

### C3: Satisfiability {#c3}

`#audit_satisfiable` takes concrete values and proves, through the kernel, that
every hypothesis of the theorem holds at those values.

```lean
#audit_satisfiable range_check_8bit_sound (p := 257) (x := 255)
  (b0 := 1) (b1 := 1) (b2 := 1) (b3 := 1) (b4 := 1) (b5 := 1) (b6 := 1) (b7 := 1)
```

A pass shows that the hypotheses are consistent, so the theorem covers one case
and is not true only because nothing satisfies its premises. For a parameterized
security bound, the natural witness is the parameter set the system uses in
production.

Both C2 and C3 decide their goal by evaluation and add the result to the
environment as a theorem, so they are kernel-checked facts and not test runs.
They work when the instantiated statement is decidable by computation, which
holds for finite fields and bounded integers.

### C4: Refutation {#c4}

C2 and C3 examine the conclusion and the hypotheses separately. C4 examines them
together. `scribe refute` instantiates the whole theorem at a small prime,
negates it, and searches for an assignment that satisfies every hypothesis and
constraint and still violates the conclusion.

A counterexample found this way is kernel-checked and shows that the circuit is
missing a constraint or that the specification asks too much. A search that
finds nothing has covered one prime within a fixed budget and is weak evidence.

## The Axiom Audit {#axioms}

A fifth command, `#audit_axioms`, sits beside the four checks. It collects every
axiom a theorem depends on and fails the build unless each one is `propext`,
`Classical.choice`, or `Quot.sound`. These three are the axioms of ordinary
classical mathematics in Lean. A dependency on `sorryAx`, on a project-defined
axiom, or on the compiled-evaluation axiom used by `native_decide` fails the
audit.

Every theorem that Scribe generates for a circuit ends with this command, so a
proof with a hole fails to build.

## What Auditing Establishes {#limits}

The audits show that a statement is not vacuous in the ways listed above. They
do not show that it captures the property a protocol needs. The range check
illustrates the gap: its weaker contract passes every audit and is still
insufficient for a caller that uses the individual bits.

Deciding which statement is the right one remains a human judgment. The audits
make that judgment easier to check, because each one leaves a concrete witness
in the source file that a reviewer can read. The
[audit command reference](../appendix/audit-commands.md) gives the syntax of
each command.
