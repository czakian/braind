import Bound
open Aeneas Aeneas.Std

theorem within_spec (x y : U32) :
    bound.within x y = Result.ok true ↔ x.val ≤ y.val := by
  simp only [bound.within, Result.ok.injEq, decide_eq_true_eq]
  rfl

#print axioms within_spec
