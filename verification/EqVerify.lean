import Kernels

open Aeneas Aeneas.Std kernels Result ControlFlow Error

namespace Verify

private theorem hz : (↑(0#usize) : Nat) = 0 := rfl

theorem eqLoop_spec (a b : Slice U8) (i : Usize)
    (hi : (↑i : Nat) ≤ a.length)
    (heq : a.length = b.length) :
    eq.bytes_equal_loop a b i
      ⦃ r => (r = true ↔
        ∀ k, ↑i ≤ k → k < a.length → (↑a)[k]? = (↑b)[k]?) ⦄ := by
  unfold eq.bytes_equal_loop
  apply loop.spec_decr_nat
    (fun s : Usize => a.length - (↑s : Nat))
    (fun s : Usize => (↑i : Nat) ≤ ↑s ∧ (↑s : Nat) ≤ a.length ∧
      (∀ j, (↑i : Nat) ≤ j → j < (↑s : Nat) → (↑a)[j]? = (↑b)[j]?))
    _ _ _ ?_ ?_
  · rintro i₁ ⟨hlo, hhi, hpref⟩
    unfold eq.bytes_equal_loop.body
    dsimp only
    by_cases hlt : i₁ < Slice.len a
    · simp only [ite_eq_left hlt]
      have hltv : (↑i₁ : Nat) < (Slice.len a).val := by scalar_tac
      have hlen : (Slice.len a).val = a.length := Slice.len_val a
      rw [hlen] at hltv
      have hmaxh := Slice.length_ineq a
      apply WP.spec_bind (Slice.index_usize_spec a i₁ (by scalar_tac))
      rintro x hx
      apply WP.spec_bind (Slice.index_usize_spec b i₁ (by scalar_tac))
      rintro y hy
      have hxv : x = a.val[i₁.val] := hx
      have hyv : y = b.val[i₁.val] := hy
      have hbnd : i₁.val < a.length := by scalar_tac
      have hbndb : i₁.val < b.length := by omega
      have e1 : a.val[i₁.val]? = some x := by
        have h2 := List.getElem?_eq_getElem (l := a.val) (i := i₁.val) hbnd
        rw [h2]
        congr 1
        exact hxv.symm
      have e2 : b.val[i₁.val]? = some y := by
        have h2 := List.getElem?_eq_getElem (l := b.val) (i := i₁.val) hbndb
        rw [h2]
        congr 1
        exact hyv.symm
      have e1U : (↑a)[↑i₁]? = some x := e1
      have e2U : (↑b)[↑i₁]? = some y := e2
      by_cases hne : x != y
      · simp only [ite_eq_left hne, WP.spec_ok]
        have hne' : x ≠ y := by simpa using hne
        have pneq : ¬((↑a)[↑i₁]? = (↑b)[↑i₁]?) := by
          intro heq
          rw [e1U, e2U] at heq
          have hxy : x = y := by simpa using heq
          exact hne' hxy
        constructor
        · intro hfalse; exact absurd hfalse (by decide)
        · intro hforall
          exact False.elim (pneq (hforall ↑i₁ hlo hltv))
      · simp only [ite_eq_right hne]
        have hvals : (↑x : Nat) = ↑y := by simpa using hne
        have hvalsV : x.val = y.val := hvals
        have heq23 : x = y := UScalar.eq_of_val_eq hvalsV
        have hpt : (↑a)[↑i₁]? = (↑b)[↑i₁]? := by rw [e1U, e2U, heq23]
        apply WP.spec_bind (Usize.add_spec (by scalar_tac))
        rintro i₂ hi₂
        simp only [WP.spec_ok]
        have hi₂v : (↑i₂ : Nat) = ↑i₁ + 1 := by simpa using hi₂
        refine ⟨⟨by omega, by omega, ?_⟩, by omega⟩
        intro j h1 h2
        by_cases heq : j = ↑i₁
        · subst heq; exact hpt
        · exact hpref j h1 (by omega)
    · simp only [ite_eq_right hlt, WP.spec_ok]
      have hlen : (Slice.len a).val = a.length := Slice.len_val a
      have hge : a.length ≤ (↑i₁ : Nat) := by scalar_tac
      constructor
      · intro _ k h1 h2
        exact hpref k h1 (by omega)
      · intro _; trivial
  · refine ⟨le_refl _, hi, fun j h1 h2 => absurd h2 (by omega)⟩

abbrev bytesEqualProp : Prop :=
  ∀ a b : Slice U8,
    eq.bytes_equal a b
      ⦃ r => (r = true ↔
        (a.length = b.length ∧ ∀ k, k < a.length → (↑a)[k]? = (↑b)[k]?)) ⦄

theorem bytesEqual : bytesEqualProp := by
  intro a b
  unfold eq.bytes_equal
  dsimp only
  have hla : (Slice.len a).val = a.length := Slice.len_val a
  have hlb : (Slice.len b).val = b.length := Slice.len_val b
  by_cases hne : Slice.len a != Slice.len b
  · simp only [ite_eq_left hne, WP.spec_ok]
    have hnv : (Slice.len a).val ≠ (Slice.len b).val := by simpa using hne
    constructor
    · intro hfalse; exact absurd hfalse (by decide)
    · rintro ⟨hl, -⟩
      have hne2 : a.length ≠ b.length := by omega
      exact False.elim (hne2 hl)
  · simp only [ite_eq_right hne]
    have hvals : (↑(Slice.len a) : Nat) = ↑(Slice.len b) := by simpa using hne
    have heq : a.length = b.length := by omega
    apply WP.spec_mono
      (eqLoop_spec a b 0#usize (by rw [hz]; exact Nat.zero_le _) heq)
    intro r hr
    rw [hz] at hr
    rw [hr]
    constructor
    · rintro hforall
      exact ⟨heq, fun k hk => hforall k (Nat.zero_le k) hk⟩
    · rintro ⟨-, hforall⟩
      exact fun k _ hk => hforall k hk

end Verify
