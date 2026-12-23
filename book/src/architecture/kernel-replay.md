# Kernel Replay

`scribe claim verify` could stop after `lake build` succeeds. It does not,
because a successful build establishes less than it appears to. This chapter
explains what a build leaves open and how the two stages of verification close
each opening.

## What a Successful Build Leaves Open {#gaps}

Lean has a small trusted component called the **kernel**. Every definition and
theorem is meant to pass through the kernel's type checker before it is added to
the environment, and a theorem that has passed is correct relative to the axioms
it uses. Everything else in Lean, including tactics and the elaborator that
turns source text into terms, only prepares input for the kernel.

When Lean compiles a module it writes the checked declarations to an **`.olean`
file**. A later `import` of that module loads the file and trusts its contents.
The declarations are not checked again.

A green build therefore leaves four questions unanswered.

1. Does the theorem depend on an unproven assumption? Lean accepts a proof
   containing `sorry` with a warning and records a dependency on the axiom
   `sorryAx`. A project can also declare its own `axiom`, and `native_decide`
   trusts compiled code through a further axiom.
2. Is the theorem with this name the one in the file we hashed? A project can
   import a different theorem of the same name from another module.
3. Does the theorem state what the claim package says it states? The build knows
   nothing about the package.
4. Did every declaration in the compiled files pass through the kernel? Lean's
   metaprogramming can add declarations to an environment by other routes, and a
   file on disk can be replaced after it was written.

## Stage One: The Probe {#probe}

After building the target modules, Scribe writes a Lean file named `Probe.lean`
into a temporary directory outside the project. The file imports the target
modules, defines a command `#scribe_audit_claim`, and invokes it once per
proposition in the package. The command's definition is embedded in the Scribe
binary, so the project under test does not supply the code that audits it.

For each proposition the command performs these checks in order.

1. The declaration exists, is a theorem, and has no universe parameters.
2. The module that defines it is the module of the named artifact. This answers
   question 2.
3. The package statement parses as a single Lean term. Tactic blocks are
   rejected at this point, with one exception for the term `by decide`.
4. The statement elaborates to a proposition with no unresolved parts, and
   Lean's definitional equality check accepts it as equal to the theorem's type.
5. A new theorem is added whose type is the package statement and whose proof is
   a bare reference to the declaration. The kernel type-checks this **binding
   theorem**, so the match between statement and theorem rests on the kernel and
   not only on the elaborator. This answers question 3.
6. The axioms the declaration depends on are collected. Each must be `propext`,
   `Classical.choice`, or `Quot.sound`, and the collected set must equal the
   package's declared list. This answers question 1.

The probe is compiled with `lake env lean`, which uses the project's toolchain
and dependencies. Scribe then requires a non-empty `Probe.olean` to exist. A
Lean process can exit successfully before reaching the end of a file, and the
compiled output is evidence that it did reach the end.

## Stage Two: The Replay {#replay}

Stage one ran inside an environment built by importing the project's `.olean`
files, so it inherits question 4. Stage two answers it with a second Lean
process that treats those files as data.

The replay program starts from the modules that define the claimed theorems and
follows their imports. A module whose `.olean` file sits in the project's own
build directory is **local**. Scribe reads each local module's declarations from
disk without importing it. All other modules, such as the Lean standard library
and Mathlib, are imported in the ordinary way and are trusted.

The program then calls `Lean.Environment.replay` on the declarations of each
local module, in dependency order, and on the declarations of `Probe.olean`.
Replay sends every declaration through the kernel again and fails if any of them
does not type-check.

```mermaid
graph TD
    B[lake build of target modules] --> P[Probe compiled in a temporary directory]
    P --> O[Probe.olean]
    B --> L[Local .olean files]
    L --> R[Replay process]
    O --> R
    E[External dependencies, imported and trusted] --> R
    R --> K[Kernel re-checks every local declaration]
    K --> A[Binding and axiom checks on the replayed environment]
```

With the replayed environment in hand, the program repeats the essential checks
without relying on stage one. For each proposition it confirms that the
declaration is among the constants of its replayed module and is a theorem. It
confirms that a binding theorem for the declaration was replayed and that its
proof is exactly a reference to that declaration. It then walks the kernel
environment from the declaration through everything it uses, collects the axioms
it reaches, and compares them with the allowed set and with the declared list.

The program prints a marker line listing the replayed modules. Scribe requires
the marker and requires every target module to appear in it.

## Changes During the Run {#drift}

Verification takes time, and files can change while it runs. Scribe hashes the
artifacts three times: before the build, after the build, and after the replay.
It also computes a fingerprint of the Lake project after the build and again at
the end, covering the Lean sources, the toolchain file, and the Lake
configuration and manifest.

If any digest or the fingerprint differs between two readings, the command exits
with code 3 and prints no receipt. These comparisons detect a change observed at
the points where Scribe reads. They are not a lock, so the checkout should be
left untouched for the duration of a run.

## What Replay Trusts {#trust}

Replay narrows the trusted base. It does not remove it.

The Lean binary and its kernel are trusted, as is the toolchain that
`lean-toolchain` selects. Compiled dependencies outside the project are imported
without replay, so a theorem's dependence on Mathlib is checked for axioms and
not re-checked for kernel validity. The binding theorem's type is produced by
elaborating the package statement in stage one, and stage two confirms the
kernel accepts that type for the declaration without elaborating the statement a
second time.

Building the project and compiling the probe both run Lean elaboration, which
can execute code from the project. [Trust Boundaries](security-model.md)
collects these limits for every workflow.
