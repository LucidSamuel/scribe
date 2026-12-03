import ZkGadgets.Field
import ZkGadgets.Audit
import Mathlib.Data.ZMod.Basic
import Mathlib.Data.Fin.Basic
import Mathlib.Algebra.BigOperators.Group.Finset.Basic
import Mathlib.Algebra.BigOperators.Fin
import Mathlib.Data.Fin.VecNotation
import Mathlib.Tactic.FinCases
import Mathlib.Tactic.LinearCombination

/-!
# 8-bit range check via bit decomposition

Constraint system:
  b_i * (b_i - 1) = 0       for i in [0, 8)   (each bit is boolean)
  sum (b_i * 2^i) = x                           (bit decomposition)

## What is actually proved — and what needs `p > 256`

Two statements are easy to confuse:

1. **Range bound on `x` (`ZMod.val x < 256`)** vs. **existential byte cast
   (`∃ k : Fin 256, (k.val : ZMod p) = x`)**:
   These two propositions are **logically equivalent** for every positive
   modulus `p` (`range_check_existential_iff_val_lt`). Both hold vacuously
   whenever `p ≤ 256` (every `x : ZMod p` has `x.val < p ≤ 256`), and
   `ZMod.val x < 256` follows from the 9 constraints even *without*
   `hp : p > 256` (`range_check_8bit_val_lt_without_prime_bound`).

2. **Canonical bit decomposition** (`range_check_8bit_canonical_indexed` and
   flat-wire bridge `range_check_8bit_canonical`):
   `ZMod.val x < 256 ∧ ∀ i : Fin 8, bits i = if x.val.testBit i.val then 1 else 0`.
   This is the genuinely stronger contract — matching Ragu's `Decompose.Spec` —
   for which `hp : p > 256` is logically necessary. Over `ZMod 251`, the bit
   patterns for `0` and `251` both satisfy all 9 constraints and recompose to
   field `0` (where `(0 : ZMod 251).val < 256` still holds), so a bound on `x`
   alone leaves the output bits ambiguous (`range_check_zmod251_noncanonical_witness`).

The range-bound theorems `range_check_8bit_sound_indexed` and
`range_check_8bit_sound` are retained to preserve exact IR binding with
`examples/range-check/gadget.toml` (`lean_emit::soundness_statement`).
-/

variable (p : ℕ) [Fact (Nat.Prime p)]

theorem range_check_8bit_sound_indexed
    -- `hp` is an explicit, load-bearing hypothesis: the proof fails without it, and
    -- `#check @range_check_8bit_sound_indexed` shows it in the signature (it is not dropped).
    (hp : p > 256)
    (x : ZMod p)
    (bits : Fin 8 → ZMod p)
    (h_bit : ∀ i : Fin 8, bits i * (bits i - 1) = 0)
    (h_decomp : (∑ i : Fin 8, bits i * (2 : ZMod p) ^ (i : ℕ)) = x) :
    ZMod.val x < 256 := by
  -- Each bit is 0 or 1 in ZMod p
  have h01 : ∀ i, bits i = 0 ∨ bits i = 1 := fun i => bit_boolean p (bits i) (h_bit i)
  -- Natural representative for each bit
  set nb : Fin 8 → ℕ := fun i => if bits i = 1 then 1 else 0 with nb_def
  -- Each bit equals its natural representative
  have hcast : ∀ i, bits i = (nb i : ZMod p) := by
    intro i; simp only [nb_def]
    rcases h01 i with h | h <;> simp [h]
  -- Each natural bit is ≤ 1
  have hle : ∀ i : Fin 8, nb i ≤ 1 := by
    intro i; simp only [nb_def]; split <;> omega
  -- The natural weighted sum is < 256
  have hlt : ∑ i : Fin 8, nb i * 2 ^ (i : ℕ) < 256 := by
    apply Nat.lt_of_le_of_lt
    · apply Finset.sum_le_sum; intro i _
      exact Nat.mul_le_mul_right _ (hle i)
    · simp only [Fin.sum_univ_succ, Fin.sum_univ_zero, Fin.val_zero, Fin.val_succ]
      omega
  -- x is the cast of the natural weighted sum N, with N < 256.
  have hxN : x = ((∑ i : Fin 8, nb i * 2 ^ (i : ℕ) : ℕ) : ZMod p) := by
    rw [← h_decomp]
    push_cast
    congr 1; ext i
    rw [hcast i]
  -- N < 256 < p (this is where `hp` is used), so `ZMod.val` of the cast is exactly N.
  have hNp : (∑ i : Fin 8, nb i * 2 ^ (i : ℕ)) < p := by omega
  rw [hxN, ZMod.val_natCast_of_lt hNp]
  exact hlt

/-- Non-vacuity witness: the byte bound `ZMod.val x < 256` is a genuine restriction,
    not `True` in disguise. In `ZMod 257` (prime, > 256) the element `256` refutes the
    conclusion — so the soundness theorem is saying something real, and dropping the
    constraints (or the `p > 256` hypothesis) would make it false. This is the kind of
    refutation a spec-level search should always be able to find for an honest spec. -/
example : ¬ ((256 : ZMod 257).val < 256) := by decide

-- Verdict-engine guards (C1): fail the build if the `p > 256` bound is ever dropped
-- from the signature, or if the proof stops using a declared hypothesis.
#audit_requires range_check_8bit_sound_indexed "p > 256"
#audit_uses range_check_8bit_sound_indexed
-- Soundness gate: the proof rests only on the trusted kernel axioms.
#audit_axioms range_check_8bit_sound_indexed
-- Verdict-engine probes (C2/C3), derived from the signature itself:
-- the conclusion must be falsifiable (256 is a field element of ZMod 257 whose
-- canonical value is not < 256 — the old ∃-spec was unfalsifiable and fails this),
-- and the constraints must be satisfiable (the all-ones byte 255 meets them all).
#audit_falsifiable range_check_8bit_sound_indexed (p := 257) (x := 256)
#audit_satisfiable range_check_8bit_sound_indexed (p := 257) (x := 255) (bits := fun _ => 1)

/-- **Bridge theorem**: the IR-shaped soundness statement, exactly as
    `lean_emit::soundness_statement` regenerates it from
    `examples/range-check/gadget.toml` — nine flat wires, eight individual
    boolean constraints (`bᵢ * bᵢ - bᵢ = 0`), one flat weighted decomposition.
    Proven from `range_check_8bit_sound_indexed` with `bits := ![b0, …, b7]`:
    the per-bit obligations reduce by `fin_cases` + `linear_combination`, and
    the `Finset.sum` obligation unfolds with `Fin.sum_univ_succ` down to the
    flat sum, closed by `linear_combination h_decomposition`. -/
theorem range_check_8bit_sound
    (x b0 b1 b2 b3 b4 b5 b6 b7 : ZMod p)
    (hp : p > 256)
    (h_bit_0 : b0 * b0 - b0 = 0)
    (h_bit_1 : b1 * b1 - b1 = 0)
    (h_bit_2 : b2 * b2 - b2 = 0)
    (h_bit_3 : b3 * b3 - b3 = 0)
    (h_bit_4 : b4 * b4 - b4 = 0)
    (h_bit_5 : b5 * b5 - b5 = 0)
    (h_bit_6 : b6 * b6 - b6 = 0)
    (h_bit_7 : b7 * b7 - b7 = 0)
    (h_decomposition :
      b0 + 2 * b1 + 4 * b2 + 8 * b3 + 16 * b4 + 32 * b5 + 64 * b6 + 128 * b7 - x = 0) :
    ZMod.val x < 256 := by
  refine range_check_8bit_sound_indexed p hp x ![b0, b1, b2, b3, b4, b5, b6, b7] ?_ ?_
  · intro i
    fin_cases i
    · show b0 * (b0 - 1) = 0; linear_combination h_bit_0
    · show b1 * (b1 - 1) = 0; linear_combination h_bit_1
    · show b2 * (b2 - 1) = 0; linear_combination h_bit_2
    · show b3 * (b3 - 1) = 0; linear_combination h_bit_3
    · show b4 * (b4 - 1) = 0; linear_combination h_bit_4
    · show b5 * (b5 - 1) = 0; linear_combination h_bit_5
    · show b6 * (b6 - 1) = 0; linear_combination h_bit_6
    · show b7 * (b7 - 1) = 0; linear_combination h_bit_7
  · simp only [Fin.sum_univ_succ, Fin.sum_univ_zero, Matrix.cons_val_zero,
      Matrix.cons_val_succ, Fin.val_zero, Fin.val_succ, pow_succ, pow_zero]
    linear_combination h_decomposition

-- Soundness gate for the bridge, plus C1: every flat constraint hypothesis is used.
#audit_requires range_check_8bit_sound "p > 256"
#audit_uses range_check_8bit_sound
#audit_axioms range_check_8bit_sound
-- C2/C3 against the IR shape: same refutation (256 in ZMod 257), same all-ones
-- witness (255 = 1 + 2 + 4 + … + 128), spelled on the flat wires.
#audit_falsifiable range_check_8bit_sound (p := 257) (x := 256)
#audit_satisfiable range_check_8bit_sound (p := 257) (x := 255)
  (b0 := 1) (b1 := 1) (b2 := 1) (b3 := 1) (b4 := 1) (b5 := 1) (b6 := 1) (b7 := 1)

-- The ∃-search over Fin 256 in the decoy's `decide` recurses past the default depth.
set_option maxRecDepth 4096 in
/-- Regression demonstration for C2: at `p = 5` (`p ≤ 256`), the existential
    byte-cast conclusion (and equivalently `x.val < 256`) holds for every
    element of `ZMod 5` with no constraints at all. -/
private theorem vacuous_spec_decoy :
    ∀ x : ZMod 5, ∃ k : Fin 256, ((k.val : ℕ) : ZMod 5) = x := by decide

-- ...and `#audit_falsifiable` rejects it: no instantiation refutes that
-- conclusion, which is exactly what "the spec has no content" means. Asserted
-- through the core function so this build stays green while proving the probe
-- catches vacuous fixed-small-prime specs.
run_cmd Lean.Elab.Command.liftTermElabM do
  let two ← `(2)
  let rejected ← try
      ScribeAudit.probeFalsifiable ``vacuous_spec_decoy #[(`x, two)]
      pure false
    catch _ => pure true
  unless rejected do
    throwError "C2 regression test failed: the vacuous existential spec was not rejected"

/-! ## Equivalent control, prime-bound independence, and canonical bit decomposition -/

/-- Equivalent control: for every positive modulus `p`, "some byte casts to `x`"
    and `ZMod.val x < 256` are logically equivalent. Both are vacuously true
    whenever `p ≤ 256` and both are falsifiable at `p = 257, x = 256`. -/
theorem range_check_existential_iff_val_lt
    (p : ℕ) [NeZero p] (x : ZMod p) :
    (∃ k : Fin 256, ((k.val : ℕ) : ZMod p) = x) ↔ ZMod.val x < 256 := by
  constructor
  · rintro ⟨k, rfl⟩
    rw [ZMod.val_natCast]
    exact Nat.lt_of_le_of_lt (Nat.mod_le k.val p) k.isLt
  · intro hx
    exact ⟨⟨x.val, hx⟩, ZMod.natCast_zmod_val x⟩

#audit_axioms range_check_existential_iff_val_lt

/-- Why `ZMod.val x < 256` alone does not require `p > 256`: the 9 constraints
    already imply `ZMod.val x < 256` for every prime `p`, because reducing an
    integer `N < 256` modulo `p` can only decrease it (`N % p ≤ N < 256`).
    Thus `hp : p > 256` is used in `range_check_8bit_sound_indexed` only by the
    proof's choice of `ZMod.val_natCast_of_lt`, not by logical necessity of the
    range bound itself. -/
theorem range_check_8bit_val_lt_without_prime_bound
    (x : ZMod p)
    (bits : Fin 8 → ZMod p)
    (h_bit : ∀ i : Fin 8, bits i * (bits i - 1) = 0)
    (h_decomp : (∑ i : Fin 8, bits i * (2 : ZMod p) ^ (i : ℕ)) = x) :
    ZMod.val x < 256 := by
  have h01 : ∀ i, bits i = 0 ∨ bits i = 1 := fun i => bit_boolean p (bits i) (h_bit i)
  set nb : Fin 8 → ℕ := fun i => if bits i = 1 then 1 else 0 with nb_def
  have hcast : ∀ i, bits i = (nb i : ZMod p) := by
    intro i; simp only [nb_def]
    rcases h01 i with h | h <;> simp [h]
  have hle : ∀ i : Fin 8, nb i ≤ 1 := by
    intro i; simp only [nb_def]; split <;> omega
  have hlt : ∑ i : Fin 8, nb i * 2 ^ (i : ℕ) < 256 := by
    apply Nat.lt_of_le_of_lt
    · apply Finset.sum_le_sum; intro i _
      exact Nat.mul_le_mul_right _ (hle i)
    · simp only [Fin.sum_univ_succ, Fin.sum_univ_zero, Fin.val_zero, Fin.val_succ]
      omega
  have hxN : x = ((∑ i : Fin 8, nb i * 2 ^ (i : ℕ) : ℕ) : ZMod p) := by
    rw [← h_decomp]
    push_cast
    congr 1; ext i
    rw [hcast i]
  rw [hxN, ZMod.val_natCast]
  exact Nat.lt_of_le_of_lt (Nat.mod_le _ p) hlt

#audit_uses range_check_8bit_val_lt_without_prime_bound
#audit_axioms range_check_8bit_val_lt_without_prime_bound
#audit_falsifiable range_check_8bit_val_lt_without_prime_bound (p := 257) (x := 256)
#audit_satisfiable range_check_8bit_val_lt_without_prime_bound (p := 257) (x := 255) (bits := fun _ => 1)

/-- The genuinely stronger contract: under `hp : p > 256`, every satisfying
    assignment bounds `x.val < 256` AND uniquely forces `bits` to be the
    canonical 8-bit little-endian binary encoding of `x.val`. Here `hp` is
    logically necessary (see `range_check_zmod251_noncanonical_witness`). -/
theorem range_check_8bit_canonical_indexed
    (hp : p > 256)
    (x : ZMod p)
    (bits : Fin 8 → ZMod p)
    (h_bit : ∀ i : Fin 8, bits i * (bits i - 1) = 0)
    (h_decomp : (∑ i : Fin 8, bits i * (2 : ZMod p) ^ (i : ℕ)) = x) :
    ZMod.val x < 256 ∧
      ∀ i : Fin 8, bits i = if x.val.testBit i.val then (1 : ZMod p) else 0 := by
  have h01 : ∀ i, bits i = 0 ∨ bits i = 1 := fun i => bit_boolean p (bits i) (h_bit i)
  set nb : Fin 8 → ℕ := fun i => if bits i = 1 then 1 else 0 with nb_def
  have hcast : ∀ i, bits i = (nb i : ZMod p) := by
    intro i; simp only [nb_def]
    rcases h01 i with h | h <;> simp [h]
  have hle : ∀ i : Fin 8, nb i ≤ 1 := by
    intro i; simp only [nb_def]; split <;> omega
  have hlt : ∑ i : Fin 8, nb i * 2 ^ (i : ℕ) < 256 := by
    apply Nat.lt_of_le_of_lt
    · apply Finset.sum_le_sum; intro i _
      exact Nat.mul_le_mul_right _ (hle i)
    · simp only [Fin.sum_univ_succ, Fin.sum_univ_zero, Fin.val_zero, Fin.val_succ]
      omega
  have hxN : x = ((∑ i : Fin 8, nb i * 2 ^ (i : ℕ) : ℕ) : ZMod p) := by
    rw [← h_decomp]
    push_cast
    congr 1; ext i
    rw [hcast i]
  have hNp : (∑ i : Fin 8, nb i * 2 ^ (i : ℕ)) < p := by omega
  have hxv : x.val = ∑ i : Fin 8, nb i * 2 ^ (i : ℕ) := by
    rw [hxN, ZMod.val_natCast_of_lt hNp]
  refine ⟨by omega, ?_⟩
  have hsum : x.val = nb 0 + 2 * nb 1 + 4 * nb 2 + 8 * nb 3 +
      16 * nb 4 + 32 * nb 5 + 64 * nb 6 + 128 * nb 7 := by
    rw [hxv, Fin.sum_univ_eight]
    simp
    omega
  have h0 := hle 0; have h1 := hle 1; have h2 := hle 2; have h3 := hle 3
  have h4 := hle 4; have h5 := hle 5; have h6 := hle 6; have h7 := hle 7
  intro i
  have htb : x.val.testBit i.val = decide (nb i = 1) := by
    rw [hsum, Nat.testBit_eq_decide_div_mod_eq]
    fin_cases i <;> simp <;> omega
  rw [htb]
  rcases h01 i with hb0 | hb1
  · have hnb0 : nb i = 0 := by simp [nb_def, hb0]
    simp [hb0, hnb0]
  · have hnb1 : nb i = 1 := by simp [nb_def, hb1]
    simp [hb1, hnb1]

#audit_requires range_check_8bit_canonical_indexed "p > 256"
#audit_uses range_check_8bit_canonical_indexed
#audit_axioms range_check_8bit_canonical_indexed
#audit_falsifiable range_check_8bit_canonical_indexed (p := 257) (x := 256) (bits := fun _ => 0)
#audit_falsifiable range_check_8bit_canonical_indexed (p := 251) (x := 0) (bits := ![1, 1, 0, 1, 1, 1, 1, 1])
#audit_satisfiable range_check_8bit_canonical_indexed (p := 257) (x := 255) (bits := fun _ => 1)

/-- Flat-wire bridge theorem for the stronger canonical bit-decomposition
    contract over the exact constraint shape of `examples/range-check/gadget.toml`. -/
theorem range_check_8bit_canonical
    (x b0 b1 b2 b3 b4 b5 b6 b7 : ZMod p)
    (hp : p > 256)
    (h_bit_0 : b0 * b0 - b0 = 0)
    (h_bit_1 : b1 * b1 - b1 = 0)
    (h_bit_2 : b2 * b2 - b2 = 0)
    (h_bit_3 : b3 * b3 - b3 = 0)
    (h_bit_4 : b4 * b4 - b4 = 0)
    (h_bit_5 : b5 * b5 - b5 = 0)
    (h_bit_6 : b6 * b6 - b6 = 0)
    (h_bit_7 : b7 * b7 - b7 = 0)
    (h_decomposition :
      b0 + 2 * b1 + 4 * b2 + 8 * b3 + 16 * b4 + 32 * b5 + 64 * b6 + 128 * b7 - x = 0) :
    ZMod.val x < 256 ∧
      ∀ i : Fin 8,
        (![b0, b1, b2, b3, b4, b5, b6, b7] : Fin 8 → ZMod p) i =
          if x.val.testBit i.val then (1 : ZMod p) else 0 := by
  refine range_check_8bit_canonical_indexed p hp x ![b0, b1, b2, b3, b4, b5, b6, b7] ?_ ?_
  · intro i
    fin_cases i
    · show b0 * (b0 - 1) = 0; linear_combination h_bit_0
    · show b1 * (b1 - 1) = 0; linear_combination h_bit_1
    · show b2 * (b2 - 1) = 0; linear_combination h_bit_2
    · show b3 * (b3 - 1) = 0; linear_combination h_bit_3
    · show b4 * (b4 - 1) = 0; linear_combination h_bit_4
    · show b5 * (b5 - 1) = 0; linear_combination h_bit_5
    · show b6 * (b6 - 1) = 0; linear_combination h_bit_6
    · show b7 * (b7 - 1) = 0; linear_combination h_bit_7
  · simp only [Fin.sum_univ_succ, Fin.sum_univ_zero, Matrix.cons_val_zero,
      Matrix.cons_val_succ, Fin.val_zero, Fin.val_succ, pow_succ, pow_zero]
    linear_combination h_decomposition

#audit_requires range_check_8bit_canonical "p > 256"
#audit_uses range_check_8bit_canonical
#audit_axioms range_check_8bit_canonical
#audit_falsifiable range_check_8bit_canonical (p := 251) (x := 0)
  (b0 := 1) (b1 := 1) (b2 := 0) (b3 := 1) (b4 := 1) (b5 := 1) (b6 := 1) (b7 := 1)
#audit_satisfiable range_check_8bit_canonical (p := 257) (x := 255)
  (b0 := 1) (b1 := 1) (b2 := 1) (b3 := 1) (b4 := 1) (b5 := 1) (b6 := 1) (b7 := 1)

/-- Concrete separation over `ZMod 251`: the non-zero bit vector for `251`
    (`1 + 2 + 8 + 16 + 32 + 64 + 128 = 251 ≡ 0 (mod 251)`) satisfies all 8
    boolean constraints and the weighted-sum constraint for `x = 0`, and
    satisfies the weaker bound `ZMod.val 0 < 256`, yet violates canonical
    little-endian bit decomposition. This proves `p > 256` is logically
    necessary for `range_check_8bit_canonical_indexed`. -/
theorem range_check_zmod251_noncanonical_witness :
    let bits : Fin 8 → ZMod 251 := ![1, 1, 0, 1, 1, 1, 1, 1]
    (∀ i : Fin 8, bits i * (bits i - 1) = 0) ∧
    (∑ i : Fin 8, bits i * (2 : ZMod 251) ^ (i : ℕ)) = (0 : ZMod 251) ∧
    ZMod.val (0 : ZMod 251) < 256 ∧
    ¬ (∀ i : Fin 8, bits i = if (0 : ZMod 251).val.testBit i.val then (1 : ZMod 251) else 0) := by
  decide

#audit_axioms range_check_zmod251_noncanonical_witness
