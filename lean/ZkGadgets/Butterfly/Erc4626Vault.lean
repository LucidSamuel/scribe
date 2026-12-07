import Lean.Elab.Tactic.Omega
import ZkGadgets.Audit

/-! A finite tokenized vault model inspired by ERC-4626.
Assets move between an external reserve, user wallets, and the vault.
Vault shares track fractional claims on vault assets using floor division
(rounding down against the user) in the baseline specification.
Natural subtraction is intentional: guards prevent debit or burn underflow. -/
namespace Butterfly.Erc4626Vault

structure State where
  external_assets : Nat
  vault_assets : Nat
  total_shares : Nat
  alice_assets : Nat
  alice_shares : Nat
  bob_assets : Nat
  bob_shares : Nat
  deriving DecidableEq, Repr

inductive Account where
  | alice | bob
  deriving DecidableEq, Repr

inductive Action where
  | fund (user : Account) (amount : Nat)
  | deposit (user : Account) (assets : Nat)
  | redeem (user : Account) (shares : Nat)
  | donate (user : Account) (assets : Nat)
  deriving DecidableEq, Repr

inductive Mutation where
  | baseline
  | roundingUpRedeem
  | roundingUpDeposit
  | solvencyGuardRelax
  | reentrancyDoubleRedeem
  | strictDepositFloor
  | unreachableFlashBonus
  deriving DecidableEq, Repr

def cap : Nat := 8

def initial : State := ⟨8, 0, 0, 0, 0, 0, 0⟩

def totalAssets (s : State) : Nat :=
  s.external_assets + s.vault_assets + s.alice_assets + s.bob_assets

def bounded (s : State) : Prop :=
  s.external_assets ≤ cap ∧
  s.vault_assets ≤ cap ∧
  s.total_shares ≤ cap ∧
  s.alice_assets ≤ cap ∧
  s.alice_shares ≤ cap ∧
  s.bob_assets ≤ cap ∧
  s.bob_shares ≤ cap

instance (s : State) : Decidable (bounded s) :=
  inferInstanceAs (Decidable (_ ∧ _ ∧ _ ∧ _ ∧ _ ∧ _ ∧ _))

/-- Vault safety invariant: total assets are conserved at 8, individual user shares
sum to `total_shares`, and every minted share is backed at least 1:1 by vault assets. -/
def invariant (s : State) : Prop :=
  totalAssets s = 8 ∧
  s.alice_shares + s.bob_shares = s.total_shares ∧
  s.total_shares ≤ s.vault_assets

instance (s : State) : Decidable (invariant s) :=
  inferInstanceAs (Decidable (_ ∧ _ ∧ _))

def accept (s : State) : Option State :=
  if bounded s then some s else none

def userAssets (s : State) : Account → Nat
  | .alice => s.alice_assets
  | .bob => s.bob_assets

def userShares (s : State) : Account → Nat
  | .alice => s.alice_shares
  | .bob => s.bob_shares

def depositAllowed (m : Mutation) (assets : Nat) : Bool :=
  match m with
  | .strictDepositFloor => decide (2 ≤ assets ∧ assets ≤ cap)
  | _ => decide (0 < assets ∧ assets ≤ cap)

def mintShares (m : Mutation) (s : State) (assets : Nat) : Option Nat :=
  if m = .unreachableFlashBonus ∧ assets > cap then
    some (2 * assets)
  else if s.total_shares = 0 then
    some assets
  else if s.vault_assets > 0 then
    if m = .roundingUpDeposit then
      some ((assets * s.total_shares + s.vault_assets) / s.vault_assets)
    else
      some ((assets * s.total_shares) / s.vault_assets)
  else
    none

def redeemGuard (m : Mutation) (shares owned : Nat) : Bool :=
  match m with
  | .solvencyGuardRelax => true
  | _ => decide (shares ≤ owned)

def redeemAssets (m : Mutation) (s : State) (shares : Nat) : Nat :=
  match m with
  | .roundingUpRedeem => (shares * s.vault_assets + s.total_shares) / s.total_shares
  | _ => (shares * s.vault_assets) / s.total_shares

def redeemPayout (m : Mutation) (assetsOut : Nat) : Nat :=
  if m = .reentrancyDoubleRedeem then 2 * assetsOut else assetsOut

private def rawStep (m : Mutation) (s : State) (a : Action) : Option State :=
  match a with
  | .fund who amount =>
    if 0 < amount ∧ amount ≤ cap ∧ amount ≤ s.external_assets then
      match who with
      | .alice => accept { s with
          external_assets := s.external_assets - amount,
          alice_assets := s.alice_assets + amount }
      | .bob => accept { s with
          external_assets := s.external_assets - amount,
          bob_assets := s.bob_assets + amount }
    else none
  | .deposit who assets =>
    if depositAllowed m assets = true ∧ assets ≤ userAssets s who then
      match mintShares m s assets with
      | none => none
      | some shares =>
        if shares > 0 then
          match who with
          | .alice => accept { s with
              alice_assets := s.alice_assets - assets,
              vault_assets := s.vault_assets + assets,
              alice_shares := s.alice_shares + shares,
              total_shares := s.total_shares + shares }
          | .bob => accept { s with
              bob_assets := s.bob_assets - assets,
              vault_assets := s.vault_assets + assets,
              bob_shares := s.bob_shares + shares,
              total_shares := s.total_shares + shares }
        else none
    else none
  | .redeem who shares =>
    if 0 < shares ∧ shares ≤ cap ∧ redeemGuard m shares (userShares s who) = true ∧ s.total_shares > 0 then
      let assetsOut := redeemAssets m s shares
      if assetsOut ≤ s.vault_assets then
        let payout := redeemPayout m assetsOut
        match who with
        | .alice => accept { s with
            alice_shares := s.alice_shares - shares,
            total_shares := s.total_shares - shares,
            vault_assets := s.vault_assets - payout,
            alice_assets := s.alice_assets + payout }
        | .bob => accept { s with
            bob_shares := s.bob_shares - shares,
            total_shares := s.total_shares - shares,
            vault_assets := s.vault_assets - payout,
            bob_assets := s.bob_assets + payout }
      else none
    else none
  | .donate who assets =>
    if 0 < assets ∧ assets ≤ cap ∧ assets ≤ userAssets s who then
      match who with
      | .alice => accept { s with
          alice_assets := s.alice_assets - assets,
          vault_assets := s.vault_assets + assets }
      | .bob => accept { s with
          bob_assets := s.bob_assets - assets,
          vault_assets := s.vault_assets + assets }
    else none

/-- Reject malformed states as well as out-of-range actions and outputs. -/
def step (m : Mutation) (s : State) (a : Action) : Option State :=
  if bounded s then rawStep m s a else none

def executeFrom (m : Mutation) (s : State) : List Action → Option State
  | [] => some s
  | a :: rest => (step m s a).bind (fun next => executeFrom m next rest)

def execute (m : Mutation) (actions : List Action) : Option State :=
  executeFrom m initial actions

def SafeMutation (m : Mutation) : Prop :=
  m = .baseline ∨ m = .strictDepositFloor ∨ m = .unreachableFlashBonus

private theorem accept_eq {s t : State} (h : accept s = some t) : s = t := by
  unfold accept at h
  split at h <;> simp_all

private theorem deposit_floor_le {assets S V : Nat} (hSV : S ≤ V) :
    (assets * S) / V ≤ assets := by
  have hmul : assets * S ≤ V * assets := by
    calc assets * S ≤ assets * V := Nat.mul_le_mul_left assets hSV
      _ = V * assets := Nat.mul_comm assets V
  exact Nat.div_le_of_le_mul hmul

private theorem redeem_floor_solvency {shares S V : Nat}
    (hsh : shares ≤ S) (hSV : S ≤ V) :
    (shares * V) / S ≤ shares + (V - S) := by
  have hd : V = S + (V - S) := by omega
  have hmul : shares * V ≤ S * (shares + (V - S)) := by
    calc shares * V
        = shares * (S + (V - S)) := by rw [← hd]
      _ = shares * S + shares * (V - S) := Nat.mul_add shares S (V - S)
      _ ≤ shares * S + S * (V - S) := Nat.add_le_add_left (Nat.mul_le_mul_right (V - S) hsh) _
      _ = S * shares + S * (V - S) := by rw [Nat.mul_comm shares S]
      _ = S * (shares + (V - S)) := by rw [← Nat.mul_add]
  exact Nat.div_le_of_le_mul hmul

private theorem deposit_step_preserves {m : Mutation} (safe : SafeMutation m)
    {s t : State} {who : Account} {assets : Nat}
    (hinv : invariant s)
    (h : rawStep m s (.deposit who assets) = some t) :
    invariant t := by
  rcases hinv with ⟨htot, hsh, hsolv⟩
  simp only [rawStep] at h
  split at h
  · rename_i hcond
    rcases hcond with ⟨hallow, hbal⟩
    have hcap : assets ≤ cap := by
      rcases safe with rfl | rfl | rfl <;> simp [depositAllowed] at hallow <;> omega
    have hnot_unreach : ¬ (m = .unreachableFlashBonus ∧ assets > cap) := by omega
    have hnot_round : m ≠ .roundingUpDeposit := by
      rcases safe with rfl | rfl | rfl <;> decide
    cases hmint : mintShares m s assets with
    | none => simp [hmint] at h
    | some shares =>
      simp only [hmint] at h
      split at h
      · have hshares_le : shares ≤ assets := by
          unfold mintShares at hmint
          rw [if_neg hnot_unreach] at hmint
          split at hmint
          · injection hmint with h1
            omega
          · split at hmint
            · injection hmint with h1
              rw [← h1]
              exact deposit_floor_le hsolv
            · cases hmint
        cases who
        · have eq := accept_eq h
          subst t
          simp only [userAssets] at hbal
          simp only [invariant, totalAssets] at htot ⊢
          omega
        · have eq := accept_eq h
          subst t
          simp only [userAssets] at hbal
          simp only [invariant, totalAssets] at htot ⊢
          omega
      · simp at h
  · simp at h

private theorem redeem_step_preserves {m : Mutation} (safe : SafeMutation m)
    {s t : State} {who : Account} {shares : Nat}
    (hinv : invariant s)
    (h : rawStep m s (.redeem who shares) = some t) :
    invariant t := by
  rcases hinv with ⟨htot, hsh, hsolv⟩
  have hguard_eq : redeemGuard m shares (userShares s who) = decide (shares ≤ userShares s who) := by
    rcases safe with rfl | rfl | rfl <;> rfl
  have hassets_eq : redeemAssets m s shares = (shares * s.vault_assets) / s.total_shares := by
    rcases safe with rfl | rfl | rfl <;> rfl
  have hpayout_eq : ∀ a, redeemPayout m a = a := by
    intro a
    rcases safe with rfl | rfl | rfl <;> rfl
  simp only [rawStep, hguard_eq, hassets_eq, hpayout_eq] at h
  split at h
  · rename_i hcond
    rcases hcond with ⟨hpos, hcap, hown, hSpos⟩
    simp only [decide_eq_true_eq] at hown
    split at h
    · rename_i hout_le
      have hsh_le_S : shares ≤ s.total_shares := by
        cases who <;> simp only [userShares] at hown <;> omega
      have hbound : (shares * s.vault_assets) / s.total_shares ≤ shares + (s.vault_assets - s.total_shares) :=
        redeem_floor_solvency hsh_le_S hsolv
      cases who
      · have eq := accept_eq h
        subst t
        simp only [userShares] at hown
        simp only [invariant, totalAssets] at htot ⊢
        omega
      · have eq := accept_eq h
        subst t
        simp only [userShares] at hown
        simp only [invariant, totalAssets] at htot ⊢
        omega
    · simp at h
  · simp at h

/-- All accepted steps of the baseline and safe controls preserve the vault invariant. -/
theorem step_preserves_invariant {m : Mutation} (safe : SafeMutation m)
    {s t : State} {a : Action} (hinv : invariant s) (h : step m s a = some t) :
    invariant t := by
  unfold step at h
  split at h
  · cases a with
    | fund who amount =>
      rcases hinv with ⟨htot, hsh, hsolv⟩
      simp only [rawStep] at h
      split at h
      · cases who
        · have eq := accept_eq h
          subst t
          simp only [invariant, totalAssets] at htot ⊢
          omega
        · have eq := accept_eq h
          subst t
          simp only [invariant, totalAssets] at htot ⊢
          omega
      · simp at h
    | deposit who assets =>
      exact deposit_step_preserves safe hinv h
    | redeem who shares =>
      exact redeem_step_preserves safe hinv h
    | donate who assets =>
      rcases hinv with ⟨htot, hsh, hsolv⟩
      simp only [rawStep] at h
      split at h
      · cases who
        · have eq := accept_eq h
          subst t
          simp only [userAssets] at *
          simp only [invariant, totalAssets] at htot ⊢
          omega
        · have eq := accept_eq h
          subst t
          simp only [userAssets] at *
          simp only [invariant, totalAssets] at htot ⊢
          omega
      · simp at h
  · simp at h

/-- The vault invariant is preserved across every length of successfully executed trace. -/
theorem executeFrom_preserves_invariant {m : Mutation} (safe : SafeMutation m)
    (actions : List Action) {s t : State}
    (hinv : invariant s) (h : executeFrom m s actions = some t) :
    invariant t := by
  induction actions generalizing s with
  | nil =>
    simp [executeFrom] at h
    subst t
    exact hinv
  | cons a rest ih =>
    simp only [executeFrom] at h
    cases hs : step m s a with
    | none => simp [hs] at h
    | some next =>
      simp only [hs, Option.bind_some] at h
      exact ih (step_preserves_invariant safe hinv hs) h

private theorem initial_invariant : invariant initial := by
  decide

theorem baseline_safe {actions : List Action} {t : State}
    (h : execute .baseline actions = some t) : invariant t :=
  executeFrom_preserves_invariant (Or.inl rfl) actions initial_invariant h

theorem strictDepositFloor_safe {actions : List Action} {t : State}
    (h : execute .strictDepositFloor actions = some t) : invariant t :=
  executeFrom_preserves_invariant (Or.inr (Or.inl rfl)) actions initial_invariant h

theorem unreachableFlashBonus_safe {actions : List Action} {t : State}
    (h : execute .unreachableFlashBonus actions = some t) : invariant t :=
  executeFrom_preserves_invariant (Or.inr (Or.inr rfl)) actions initial_invariant h

/-- Non-vacuity witness: fund, deposit, donate, and redeem reach a valid post-state. -/
theorem nontrivial_vault_flow :
    execute .baseline [.fund .alice 4, .deposit .alice 2, .donate .alice 1, .redeem .alice 1] =
      some ⟨4, 2, 1, 2, 1, 0, 0⟩ := by
  decide

#audit_axioms step_preserves_invariant
#audit_axioms executeFrom_preserves_invariant
#audit_axioms baseline_safe
#audit_axioms strictDepositFloor_safe
#audit_axioms unreachableFlashBonus_safe
#audit_axioms nontrivial_vault_flow

end Butterfly.Erc4626Vault
