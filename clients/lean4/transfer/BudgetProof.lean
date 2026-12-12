import Budget
import Routes
open Aeneas Aeneas.Std

-- A decision on unbounded naturals, even when the machine sum would overflow.
theorem fits_spec (cap spent next : U32) :
    budget.fits cap spent next ⦃ b => b = true ↔ spent.val + next.val ≤ cap.val ⦄ := by
  unfold budget.fits
  split
  · rename_i h
    change cap.val < spent.val at h
    simp [show ¬ (spent.val + next.val ≤ cap.val) by omega]
  · rename_i h
    change ¬ (cap.val < spent.val) at h
    step as ⟨left, hleft, _⟩
    simp only [decide_eq_true_eq]
    change next.val ≤ left.val ↔ spent.val + next.val ≤ cap.val
    omega

#print axioms fits_spec

-- A trusted route certificate turns the same Rust test into a decision
-- about existence of an affordable continuation on the entire graph.
theorem affordableRoute {V : Type} {edge : V → V → Nat → Prop} {s t : V}
    (cap spent bestCost : U32)
    (optimal : Routes.Walk edge s t bestCost.val ∧
      ∀ c, Routes.Walk edge s t c → bestCost.val ≤ c) :
    budget.fits cap spent bestCost ⦃ b =>
      b = true ↔ ∃ c, Routes.Walk edge s t c ∧ spent.val + c ≤ cap.val ⦄ := by
  have equiv : (∃ c, Routes.Walk edge s t c ∧ spent.val + c ≤ cap.val) ↔
      spent.val + bestCost.val ≤ cap.val := by
    constructor
    · rintro ⟨c, path, fits⟩
      exact Nat.le_trans (Nat.add_le_add_left (optimal.2 c path) _) fits
    · exact fun fits => ⟨_, optimal.1, fits⟩
  simp only [equiv]
  exact fits_spec cap spent bestCost

#print axioms affordableRoute
