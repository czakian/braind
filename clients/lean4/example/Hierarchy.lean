import ProofIndex

namespace BusDemo

-- Exact, nonnegative current bounds in mA. These premises are synthetic.
theorem receiver (x : Nat) (rated : x ≤ 280) : x + 20 ≤ 300 :=
  Nat.add_le_add_right rated 20

theorem assembly (left right : Nat) (hl : left ≤ 280) (hr : right ≤ 280) :
    (left + 20) + (right + 20) ≤ 600 :=
  Nat.add_le_add (receiver left hl) (receiver right hr)

theorem panel (left right auxiliary : Nat) (hl : left ≤ 280) (hr : right ≤ 280)
    (ha : auxiliary ≤ 100) : (left + 20) + (right + 20) + auxiliary ≤ 700 :=
  Nat.add_le_add (assembly left right hl hr) ha

theorem project (left right auxiliary overhead total : Nat)
    (hl : left ≤ 280) (hr : right ≤ 280) (ha : auxiliary ≤ 100)
    (ho : overhead ≤ 150)
    (wiring : (left + 20) + (right + 20) + auxiliary + overhead = total) :
    total ≤ 850 := by
  rw [← wiring]
  exact Nat.add_le_add (panel left right auxiliary hl hr ha) ho

end BusDemo

namespace ChangeDemo

-- A checked factorization supplies the missing completeness argument.
-- The projection must include every relevant observation, including membership.
theorem reuse {Snapshot Key : Type} (inputs : Snapshot → Key)
    (property : Snapshot → Prop) (rule : Key → Prop)
    (complete : ∀ s, property s ↔ rule (inputs s))
    (before after : Snapshot) (unchanged : inputs before = inputs after)
    (old : property before) : property after := by
  apply (complete after).mpr
  rw [← unchanged]
  exact (complete before).mp old

structure Panel where
  current : Nat
  clearance : Nat

def budget (p : Panel) := p.current ≤ 700
def clears (p : Panel) := 0 < p.clearance

theorem unchangedBudget (p q : Panel) (same : p.current = q.current)
    (old : budget p) : budget q :=
  reuse Panel.current budget (fun x => x ≤ 700) (fun _ => Iff.rfl) p q same old

theorem mountEdit :
    budget ⟨700, 0⟩ ∧ clears ⟨700, 1⟩ ∧ ¬ clears ⟨700, 0⟩ :=
  ⟨unchangedBudget ⟨700, 1⟩ ⟨700, 0⟩ rfl (by unfold budget; decide),
    by unfold clears; decide, by unfold clears; decide⟩

end ChangeDemo

run_cmd Lean.Elab.Command.liftTermElabM do
  printProofIndex #[`BusDemo.receiver, `BusDemo.assembly, `BusDemo.panel, `BusDemo.project,
    `ChangeDemo.reuse, `ChangeDemo.unchangedBudget, `ChangeDemo.mountEdit]
