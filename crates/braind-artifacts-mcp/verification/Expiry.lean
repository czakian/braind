import Policy

open Aeneas Aeneas.Std policy Result

namespace Artifacts

abbrev expiryProp : Prop :=
  ∀ created now : U64, retention.expired created now
    ⦃ r => (r = true ↔ created.val + 30 * 24 * 60 * 60 * 1000 ≤ now.val) ⦄

theorem expiry : expiryProp := by
  intro created now
  unfold retention.expired
  split
  · simp only [WP.spec_ok]
    scalar_tac
  · step
    scalar_tac_preprocess
    omega

end Artifacts
