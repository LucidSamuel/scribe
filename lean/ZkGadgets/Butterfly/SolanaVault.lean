import Lean.Elab.Tactic.Omega
import ZkGadgets.Audit

/-! A bounded finite-state model of a Solana SPL / Anchor / Pinocchio vault.
Reserve issuance (`mintTo`) moves tokens from `vault_reserve` to a user account,
`transfer` charges a 1-unit fee into `fee_vault`, and `sweepFee` lets the vault
authority (`alice`) sweep accumulated fees. Natural subtraction models Rust
`saturating_sub`, so affordability guards prevent silent truncation; separate
pre-state reads model Solana `AccountInfo` deserialization aliasing. -/
namespace Butterfly.SolanaVault

structure State where
  vault_reserve : Nat
  alice : Nat
  bob : Nat
  fee_vault : Nat
  unauthorized_drain : Nat
  deriving DecidableEq, Repr

inductive Account where
  | alice | bob
  deriving DecidableEq, Repr

inductive Action where
  | mintTo (signer : Account) (recipient : Account) (amount : Nat)
  | transfer (signer : Account) (fromAcc : Account) (toAcc : Account) (amount : Nat)
  | sweepFee (signer : Account) (recipient : Account) (amount : Nat)
  deriving DecidableEq, Repr

inductive Mutation where
  | baseline
  | saturatingSubUnderflow
  | duplicateAccountAlias
  | missingAuthorityGuard
  | token2022FeeMismatch
  | strictMinBalance
  | unreachableHookBonus
  deriving DecidableEq, Repr

def cap : Nat := 8

def initial : State :=
  { vault_reserve := 8
    alice := 0
    bob := 0
    fee_vault := 0
    unauthorized_drain := 0 }

def total (s : State) : Nat :=
  s.vault_reserve + s.alice + s.bob + s.fee_vault

def bounded (s : State) : Prop :=
  s.vault_reserve ≤ cap ∧
  s.alice ≤ cap ∧
  s.bob ≤ cap ∧
  s.fee_vault ≤ cap ∧
  s.unauthorized_drain ≤ cap

instance (s : State) : Decidable (bounded s) :=
  inferInstanceAs (Decidable (_ ∧ _ ∧ _ ∧ _ ∧ _))

def invariant (s : State) : Prop :=
  total s = 8 ∧ s.unauthorized_drain = 0

instance (s : State) : Decidable (invariant s) :=
  inferInstanceAs (Decidable (_ ∧ _))

def accept (s : State) : Option State :=
  if bounded s then some s else none

def balance (s : State) : Account → Nat
  | .alice => s.alice
  | .bob => s.bob

def setBalance (s : State) (acc : Account) (val : Nat) : State :=
  match acc with
  | .alice => { s with alice := val }
  | .bob => { s with bob := val }

def affordable (m : Mutation) (amount funds : Nat) : Bool :=
  match m with
  | .saturatingSubUnderflow => decide (amount ≤ funds)
  | .strictMinBalance => decide (amount + 1 < funds)
  | _ => decide (amount < funds)

def debit (m : Mutation) (amount : Nat) : Nat :=
  if m = .token2022FeeMismatch then amount else amount + 1

def credit (m : Mutation) (amount : Nat) : Nat :=
  if m = .unreachableHookBonus ∧ amount > cap then 2 * amount else amount

def aliasAllowed (m : Mutation) : Bool :=
  decide (m = .duplicateAccountAlias)

def sweepAuthorized (m : Mutation) (signer : Account) : Bool :=
  decide (m = .missingAuthorityGuard ∨ signer = .alice)

private def rawStep (m : Mutation) (s : State) (a : Action) : Option State :=
  match a with
  | .mintTo signer recipient amount =>
    if signer = .alice ∧ 0 < amount ∧ amount ≤ cap ∧ amount ≤ s.vault_reserve then
      let s1 := { s with vault_reserve := s.vault_reserve - amount }
      accept (setBalance s1 recipient (balance s1 recipient + amount))
    else none
  | .transfer signer fromAcc toAcc amount =>
    if signer = fromAcc ∧
       0 < amount ∧
       amount ≤ cap ∧
       (aliasAllowed m = true ∨ fromAcc ≠ toAcc) ∧
       affordable m amount (balance s fromAcc) = true then
      let srcBal := balance s fromAcc
      let dstBal := balance s toAcc
      let s1 := setBalance s fromAcc (srcBal - debit m amount)
      let s2 := setBalance s1 toAcc (dstBal + credit m amount)
      accept { s2 with fee_vault := s2.fee_vault + 1 }
    else none
  | .sweepFee signer recipient amount =>
    if sweepAuthorized m signer = true ∧
       0 < amount ∧
       amount ≤ cap ∧
       amount ≤ s.fee_vault then
      let drain := if signer = .alice then s.unauthorized_drain else s.unauthorized_drain + amount
      let s1 := { s with fee_vault := s.fee_vault - amount, unauthorized_drain := drain }
      accept (setBalance s1 recipient (balance s1 recipient + amount))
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
  m = .baseline ∨ m = .strictMinBalance ∨ m = .unreachableHookBonus

private theorem accept_eq {s t : State} (h : accept s = some t) : s = t := by
  unfold accept at h
  split at h <;> simp_all

/-- Every accepted step of the baseline and safe controls preserves the vault invariant. -/
theorem step_preserves_invariant {m : Mutation} (safe : SafeMutation m)
    {s t : State} {a : Action} (hinv : invariant s) (h : step m s a = some t) :
    invariant t := by
  unfold step at h
  split at h
  all_goals try { simp at h }
  rcases hinv with ⟨htotal, hdrain⟩
  simp only [total] at htotal
  rcases safe with rfl | rfl | rfl <;>
    cases a with
    | mintTo signer recipient amount =>
      simp only [rawStep] at h
      split at h
      · have eq := accept_eq h
        subst t
        cases recipient <;> simp [setBalance, balance, invariant, total] at * <;> omega
      · simp at h
    | transfer signer fromAcc toAcc amount =>
      simp only [rawStep] at h
      split at h
      · rename_i hcond
        have eq := accept_eq h
        subst t
        cases fromAcc <;> cases toAcc <;>
          simp [aliasAllowed, affordable, debit, credit, balance, setBalance, cap, invariant, total] at hcond ⊢ <;>
          first | omega | (split <;> omega)
      · simp at h
    | sweepFee signer recipient amount =>
      simp only [rawStep] at h
      split at h
      · rename_i hcond
        have eq := accept_eq h
        subst t
        cases signer <;> cases recipient <;>
          simp [sweepAuthorized, balance, setBalance, cap, invariant, total] at hcond ⊢ <;>
          omega
      · simp at h

/-- The vault invariant holds across every length of successfully executed trace. -/
theorem executeFrom_preserves_invariant {m : Mutation} (safe : SafeMutation m)
    (actions : List Action) {s t : State}
    (hinv : invariant s) (h : executeFrom m s actions = some t) : invariant t := by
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

theorem baseline_safe {actions : List Action} {t : State}
    (h : execute .baseline actions = some t) : invariant t :=
  executeFrom_preserves_invariant (Or.inl rfl) actions ⟨rfl, rfl⟩ h

theorem strictMinBalance_safe {actions : List Action} {t : State}
    (h : execute .strictMinBalance actions = some t) : invariant t :=
  executeFrom_preserves_invariant (Or.inr (Or.inl rfl)) actions ⟨rfl, rfl⟩ h

theorem unreachableHookBonus_safe {actions : List Action} {t : State}
    (h : execute .unreachableHookBonus actions = some t) : invariant t :=
  executeFrom_preserves_invariant (Or.inr (Or.inr rfl)) actions ⟨rfl, rfl⟩ h

#audit_axioms step_preserves_invariant
#audit_axioms executeFrom_preserves_invariant
#audit_axioms baseline_safe
#audit_axioms strictMinBalance_safe
#audit_axioms unreachableHookBonus_safe

end Butterfly.SolanaVault
