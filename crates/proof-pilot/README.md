# proof-pilot

**A kernel-arbitrated LLM proof-completion loop for Lean 4, with anti-cheat and
deterministic replay.**

Point it at a Lean file with a `sorry` and an LLM backend. The loop edits the
proof body, compiles the exact target file with `lake build`, feeds the errors
(or structured LSP goal states) back to the model, and repeats until the **Lean
kernel** accepts or the budget runs out. The model writes the proof; the kernel
decides.

```sh
proof-pilot MyProject/Theorem.lean --lake-dir MyProject --max-iters 10
```

## What a successful run checks

- **Local build check.** The runner calls `lake build`, then compiles the
  exact target file. Use the project's axiom audits and statement bindings
  when relying on the resulting proof.
- **Proof editing.** The patcher preserves the theorem header text and
  replaces the selected proof body. A token-aware scan
  (comment- and string-skipping) rejects `sorry`, `axiom`, and `native_decide`
  in anything that would be spliced.
- **Deterministic replay.** Every session produces a journal (optionally saved
  as versioned JSON) recording each iteration — prompt, response, patch, build
  output, and under best-of-n every candidate plus which one was accepted.
  `--replay transcript.json` re-applies a session without calling any LLM, and
  refuses on Lean-toolchain or Mathlib-revision mismatch unless you pass
  `--allow-toolchain-mismatch`.
- **Best-of-n sampling.** `--samples-per-iter K` tries K samples per iteration.
  It deduplicates candidates, tests the shortest first, and keeps the first
  candidate that passes the local build check.

Lean runs with the invoked account's system access. Use an isolated worker
for generated or externally supplied input.

## Backends

`claude` (Claude CLI, default) · `anthropic` (Messages API) · `openai` ·
any OpenAI-compatible endpoint (`openai-compat`, vLLM, ollama, hosted provers)
via `--backend`, `--model` and `--base-url`. Supply credentials through the provider environment or its `*_FILE` variable. See the [Scribe security guide](https://github.com/LucidSamuel/scribe/blob/main/SECURITY.md) for details on provider data and executing Lean.

## Feedback modes

Default is raw `lake build` output. `--lsp` switches to structured Lean
language-server feedback — goal states, hypotheses, tactic probes, and lemma
search — via a bundled Python bridge over
[`leanclient`](https://pypi.org/project/leanclient/). Final verification always
uses `lake build` regardless of mode.

## Extras

- `--notes NOTES.md` — a human-readable debugging report mapping common Lean
  error shapes to concrete guidance (embedders can attach their own
  worked-example citations via `notes::NotesStyle`).
- `--save-transcript session.json` — versioned JSON transcript with toolchain
  and Mathlib-revision pinning.

## Provenance

Extracted from [scribe](https://github.com/LucidSamuel/scribe), where this loop
proves soundness theorems for zero-knowledge circuit gadgets — and runs
*adversarially* (proving negations to hunt counterexamples), which works
unchanged because refutations answer to the same kernel. The loop itself is
domain-agnostic: it needs a Lake project and a theorem, not any particular
mathematics.

## License

MIT
