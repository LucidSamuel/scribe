import ZkGadgets.Butterfly.Reservation

/- Interpret a normalized action stream, never source text from evidence.
   A fixed-width ASCII label maps injectively to a Nat. The receiver only
   tests owner equality and records the payload as an opaque label. -/
open Butterfly.Reservation

private def slotText : Slot → String
  | .fresh => "fresh"
  | .reserved owner => s!"reserved:{owner}"
  | .spent => "spent"
  | .retired => "retired"

private def parseAction (line : String) : Option Action := do
  match line.splitOn " " with
  | ["reserve", o] => return .reserve (← o.toNat?)
  | ["deliver", o, label] =>
    let payload := label.foldl (fun n c => n * 256 + c.toNat) 0
    return .deliver (← o.toNat?) payload
  | ["restart"] => return .restart
  | ["retire"] => return .retire
  | _ => none

private def delta (a : Action) (old new : List Nat) : IO Nat := do
  if old == new then return 0
  if let .deliver _ p := a then
    if new == p :: old then return 1
  throw (IO.userError "unexpected event delta")

def main : IO Unit := do
  let input ← IO.getStdin
  let mut s := initial
  repeat
    let raw ← input.getLine
    if raw.isEmpty then break
    let line := raw.trimAscii.toString
    if line == "begin" then
      s := initial
    else
      let some a := parseAction line | throw (IO.userError "invalid normalized action")
      let t := step .baseline s a
      let obs ← delta a s.observed t.observed
      let acc ← delta a s.accepted t.accepted
      IO.println s!"{slotText s.slot} {slotText t.slot} {obs} {acc}"
      s := t
