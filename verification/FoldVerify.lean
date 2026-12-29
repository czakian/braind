import Kernels

open Aeneas Aeneas.Std kernels Result ControlFlow Error

namespace Verify

-- Prefix count: number of `true` entries in the first `i` positions of `l`.
def countPrefix : List Bool → Nat → Nat
  | _, 0 => 0
  | [], _ + 1 => 0
  | b :: bs, i + 1 => (if b then 1 else 0) + countPrefix bs i

theorem countPrefix_succ (l : List Bool) (i : Nat) (b : Bool)
    (h : l[i]? = some b) :
    countPrefix l (i + 1) = countPrefix l i + (if b then 1 else 0) := by
  induction l generalizing i with
  | nil => simp_all
  | cons hd tl ih =>
    cases i with
    | zero => simp_all [countPrefix]
    | succ n =>
      have h' : tl[n]? = some b := by simpa using h
      have hrw := ih n h'
      simp only [countPrefix]
      omega

theorem countPrefix_le_left (l : List Bool) (i : Nat) : countPrefix l i ≤ i := by
  induction l generalizing i with
  | nil =>
    cases i with
    | zero => simp [countPrefix]
    | succ n => simp [countPrefix]
  | cons hd tl ih =>
    cases i with
    | zero => simp [countPrefix]
    | succ n =>
      simp only [countPrefix]
      have h1 := ih n
      split
      · omega
      · omega

private theorem hz : (↑(0#usize) : Nat) = 0 := rfl

theorem countLoop_spec (h : Slice Bool) (hlen i acc : Usize)
    (hn : (↑hlen : Nat) = h.length)
    (hi : (↑i : Nat) ≤ h.length)
    (ha : (↑acc : Nat) = countPrefix h.val ↑i) :
    fold.count_true_loop h hlen i acc
      ⦃ r => (↑r : Nat) = countPrefix h.val h.length ⦄ := by
  unfold fold.count_true_loop
  apply loop.spec_decr_nat
    (fun p : Usize × Usize => (↑hlen : Nat) - (↑p.1 : Nat))
    (fun p : Usize × Usize => (↑i : Nat) ≤ ↑p.1 ∧ ↑p.1 ≤ (↑hlen : Nat) ∧
      (↑p.2 : Nat) = countPrefix h.val ↑p.1)
    _ _ _ ?_ ?_
  · rintro ⟨i₁, a₁⟩ ⟨hlo, hhi, hacc⟩
    unfold fold.count_true_loop.body
    by_cases hlt : i₁ < hlen
    · simp only [ite_eq_left hlt]
      have hltv : (↑i₁ : Nat) < ↑hlen := by scalar_tac
      rw [hn] at hltv
      have hmaxh := Slice.length_ineq h
      have hcle := countPrefix_le_left h.val ↑i₁
      apply WP.spec_bind (Slice.index_usize_spec h i₁ (by scalar_tac))
      rintro b hb
      have hbv : b = h.val[i₁.val] := hb
      have hbnd : i₁.val < h.length := by scalar_tac
      have eidx : h.val[i₁.val]? = some b := by
        have h2 := List.getElem?_eq_getElem (l := h.val) (i := i₁.val) hbnd
        rw [h2]
        congr 1
        exact hbv.symm
      have eidxU : (↑h)[↑i₁]? = some b := eidx
      have hstep := countPrefix_succ h.val ↑i₁ b eidxU
      by_cases hbb : b = true
      · simp only [ite_eq_left hbb]
        apply WP.spec_bind (Usize.add_spec (by scalar_tac))
        rintro a₂ ha₂
        apply WP.spec_bind (Usize.add_spec (by scalar_tac))
        rintro i₂ hi₂
        simp only [WP.spec_ok]
        dsimp only at hlo hhi hacc
        have ha₂v : (↑a₂ : Nat) = ↑a₁ + 1 := by simpa using ha₂
        have hi₂v : (↑i₂ : Nat) = ↑i₁ + 1 := by simpa using hi₂
        have hbt : (if b then 1 else 0) = 1 := by simp [hbb]
        refine ⟨⟨by omega, by omega, ?_⟩, by omega⟩
        rw [ha₂v, hacc, hi₂v, hstep, hbt]
      · simp only [ite_eq_right hbb]
        have hok : (ok a₁ : Result Usize) ⦃ x => x = a₁ ⦄ := by
          simp only [WP.spec_ok]
        apply WP.spec_bind hok
        rintro a₂ ha₂
        apply WP.spec_bind (Usize.add_spec (by scalar_tac))
        rintro i₂ hi₂
        simp only [WP.spec_ok]
        dsimp only at hlo hhi hacc
        subst ha₂
        have hi₂v : (↑i₂ : Nat) = ↑i₁ + 1 := by simpa using hi₂
        have hbf : (if b then 1 else 0) = 0 := by simp [hbb]
        refine ⟨⟨by omega, by omega, ?_⟩, by omega⟩
        rw [hacc, hi₂v, hstep, hbf, Nat.add_zero]
    · simp only [ite_eq_right hlt]
      simp only [WP.spec_ok]
      dsimp only at hacc hhi
      have hge : (↑hlen : Nat) ≤ ↑i₁ := by scalar_tac
      have heq : (↑i₁ : Nat) = ↑hlen := by omega
      rw [heq, hn] at hacc
      exact hacc
  · dsimp only
    refine ⟨le_refl _, by omega, ha⟩

abbrev countTrueProp : Prop :=
  ∀ h : Slice Bool,
    fold.count_true h ⦃ r => (↑r : Nat) = countPrefix h.val h.length ⦄

theorem countTrue : countTrueProp := by
  intro h
  unfold fold.count_true
  dsimp only
  apply WP.spec_mono
    (countLoop_spec h (Slice.len h) 0#usize 0#usize (Slice.len_val h)
      (by rw [hz]; exact Nat.zero_le _)
      (by rw [hz]; simp [countPrefix]))
  intro r hr
  exact hr

end Verify
