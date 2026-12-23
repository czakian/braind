import Kernels

open Aeneas Aeneas.Std kernels

namespace Delivery

-- The predicate is supplied by the store. Any set of skipped slots is
-- allowed, including an empty set and slots at or beyond the target.
def cleared (skip : Int → Bool) (last stop : Int) :=
  ∀ k : Int, last < k → k < stop → skip k = true

def decision (skip : Int → Bool) (last seq : Int) :
    core.result.Result I64 I64 → Prop
  | .Ok pos => pos.val = max last seq ∧ cleared skip last seq
  | .Err gap => last < gap.val ∧ gap.val < seq ∧ skip gap.val = false ∧
      cleared skip last gap.val

abbrev firstGapProp : Prop :=
  ∀ {S : Type} (api : ack.Skips S) (s : S) (skip : Int → Bool)
    (_lookup : ∀ k : I64, api.contains_slot s k = .ok (skip k.val)) (last seq : I64),
    ack.advance api s last seq ⦃ decision skip last.val seq.val ⦄

theorem firstGap : firstGapProp := by
  intro S api s skip lookup last seq
  unfold ack.advance
  split
  · rename_i h
    change seq.val ≤ last.val at h
    simp only [WP.spec_ok, decision, cleared]
    exact ⟨by omega, by intro k hk hk'; omega⟩
  · rename_i h
    change ¬seq.val ≤ last.val at h
    step as ⟨first, hf⟩
    unfold ack.advance_loop
    apply loop.spec_decr_nat (fun k : I64 => (seq.val - k.val).toNat)
      (fun k => last.val < k.val ∧ k.val ≤ seq.val ∧ cleared skip last.val k.val)
    · intro k inv
      obtain ⟨hl, hu, hc⟩ := inv
      unfold ack.advance_loop.body
      split
      · rename_i lt
        change k.val < seq.val at lt
        simp only [lookup, bind_ok]
        split
        · rename_i hs
          step as ⟨next, hn⟩
          refine ⟨by omega, by omega, ?_, by omega⟩
          intro x hx hx'
          by_cases eq : x = k.val
          · rwa [eq]
          · exact hc x hx (by omega)
        · rename_i hs
          simp only [WP.spec_ok, decision]
          exact ⟨hl, lt, by simpa using hs, hc⟩
      · rename_i hn
        change ¬k.val < seq.val at hn
        simp only [WP.spec_ok, decision]
        exact ⟨by omega, by rwa [show seq.val = k.val by omega]⟩
    · exact ⟨by omega, by omega, by intro k hk hk'; omega⟩

#print axioms firstGap

end Delivery

namespace Search

private theorem sat (x y : Usize) :
    (core.num.Usize.saturating_add x y).val = min Usize.max (x.val + y.val) := by
  change (BitVec.ofNat _ (min (UScalar.max .Usize) (x.val + y.val))).toNat = _
  rw [BitVec.toNat_ofNat, Nat.mod_eq_of_lt]
  · rw [UScalar.max_USize_eq]
  · simp only [UScalar.max]
    have p : 0 < 2 ^ UScalarTy.Usize.numBits := by simp
    omega

abbrev pageLimitProp : Prop :=
  ∀ (off size : Usize),
    page.reach off size ⦃ r => r.val = min Usize.max (off.val + max size.val 1 + 1) ⦄

theorem pageLimit : pageLimitProp := by
  intro off size
  unfold page.reach
  split
  · subst size
    simp [lift, sat]
    omega
  · rename_i h
    have hs : size.val ≠ 0 := fun eq => h (UScalar.val_eq_imp _ _ eq)
    simp [lift, sat]
    omega

#print axioms pageLimit

end Search
