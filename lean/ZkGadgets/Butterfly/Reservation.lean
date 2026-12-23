import ZkGadgets.Audit

/-! One receiver and one resource in a fixed epoch. Each action is atomic.
The lists record external events in reverse chronological order. They are
never consulted by the receiver and survive even a rollback of its storage. -/
namespace Butterfly.Reservation

inductive Slot where
  | fresh
  | reserved (owner : Nat)
  | spent
  | retired
  deriving DecidableEq, Repr

structure State where
  slot : Slot
  observed : List Nat
  accepted : List Nat
  deriving DecidableEq, Repr

inductive Action where
  | reserve (owner : Nat)
  | deliver (owner payload : Nat)
  | restart
  | retire
  deriving DecidableEq, Repr

inductive Mutation where
  | baseline
  | restoreFresh
  deriving DecidableEq, Repr

def initial : State := ⟨.fresh, [], []⟩

/-- Baseline recovery burns an uncertain reservation. The control restores
an earlier, unused snapshot of the same slot instead. -/
def recover : Mutation → Slot → Slot
  | .restoreFresh, _ => .fresh
  | .baseline, .reserved _ => .retired
  | .baseline, slot => slot

/-- All requests are modeled, including refusals. The peer observes the
delivered payload before deciding whether to consume the resource. -/
def step (m : Mutation) (s : State) : Action → State
  | .reserve owner =>
    if s.slot = .fresh then { s with slot := .reserved owner } else s
  | .deliver owner payload =>
    let seen := { s with observed := payload :: s.observed }
    if s.slot = .reserved owner then
      { seen with slot := .spent, accepted := payload :: s.accepted }
    else seen
  | .restart => { s with slot := recover m s.slot }
  | .retire => { s with slot := .retired }

def execute (m : Mutation) (actions : List Action) : State :=
  actions.foldl (step m) initial

/-- While the resource is available or reserved, there have been no accepts. -/
def invariant (s : State) : Prop :=
  match s.slot with
  | .fresh | .reserved _ => s.accepted = []
  | .spent | .retired => s.accepted.length ≤ 1

theorem step_preserves (s : State) (a : Action) (h : invariant s) :
    invariant (step .baseline s a) := by
  rcases s with ⟨slot, seen, accepted⟩
  cases a <;> simp only [step]
  all_goals try split
  all_goals cases slot <;> simp_all [recover, invariant]

private theorem run_preserves (actions : List Action) (s : State) (h : invariant s) :
    invariant (actions.foldl (step .baseline) s) := by
  induction actions generalizing s with
  | nil => exact h
  | cons a rest ih => exact ih _ (step_preserves s a h)

theorem at_most_once (actions : List Action) :
    (execute .baseline actions).accepted.length ≤ 1 := by
  have h : invariant (execute .baseline actions) := run_preserves actions initial rfl
  cases hs : (execute .baseline actions).slot <;> simp [invariant, hs] at h <;> simp [h]

private theorem retired_stays (actions : List Action) (obs acc : List Nat) :
    let finalState := actions.foldl (step .baseline) ⟨.retired, obs, acc⟩
    finalState.slot = .retired ∧ finalState.accepted = acc := by
  induction actions generalizing obs with
  | nil => exact ⟨rfl, rfl⟩
  | cons a rest ih =>
    cases a with
    | deliver owner payload => exact ih (payload :: obs)
    | reserve _ => exact ih obs
    | restart => exact ih obs
    | retire => exact ih obs

/-- Even after arbitrary further requests, an uncertain slot stays retired and
no new delivery is accepted. Refused deliveries can still be observed. -/
theorem restart_burns_reservation (s : State) (owner : Nat) (h : s.slot = .reserved owner)
    (tail : List Action) :
    let finalState := (Action.restart :: tail).foldl (step .baseline) s
    finalState.slot = .retired ∧ finalState.accepted = s.accepted := by
  rcases s with ⟨slot, obs, acc⟩
  change slot = .reserved owner at h
  subst slot
  exact retired_stays tail obs acc

/-- Refusing everything would violate this progress property. -/
theorem fresh_progress (owner payload : Nat) :
    (execute .baseline [.restart, .reserve owner, .deliver owner payload]).accepted = [payload] := by
  simp [execute, List.foldl, step, recover, initial]

/-- A changed retry requires a sender that can send a different payload.
The same reservation still produces only one acceptance. -/
theorem observed_retry :
    execute .baseline [.reserve 7, .deliver 7 11, .restart, .deliver 7 12] =
      ⟨.spent, [12, 11], [11]⟩ := by decide

/-- The same trace has different acceptance counts under the two recovery policies. -/
theorem rollback_control :
    let actions := [Action.reserve 7, .deliver 7 11, .restart, .reserve 8, .deliver 8 12]
    (execute .baseline actions).accepted = [11] ∧
    (execute .restoreFresh actions).accepted = [12, 11] := by decide

#audit_axioms step_preserves
#audit_axioms at_most_once
#audit_axioms restart_burns_reservation
#audit_axioms fresh_progress
#audit_axioms observed_retry
#audit_axioms rollback_control

end Butterfly.Reservation
