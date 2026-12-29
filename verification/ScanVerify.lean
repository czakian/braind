import Kernels

open Aeneas Aeneas.Std kernels Result ControlFlow Error

namespace Verify

-- Occurrence predicate over the extracted model: the needle occurs in the
-- haystack at index `i`.
def occursAt (h n : Slice U8) (i : Nat) : Prop :=
  i + n.length ≤ h.length ∧
  ∀ j, j < n.length → h.val[i + j]? = n.val[j]?

abbrev containsTokenProp : Prop :=
  ∀ (h n : Slice U8),
    integrity.contains_token h n
      ⦃ r => (r = true ↔ ∃ i, occursAt h n i) ⦄

theorem UScalar_eq_of_val_eq {ty} {x y : UScalar ty} (h : x.val = y.val) : x = y := by
  cases x; cases y; simp_all [UScalar.val, BitVec.toNat_eq]

-- Segment equality: needle[lo..hi) matches haystack at offset `i`, as
-- Option equality (no proof-carrying indices).
def segEq (h n : Slice U8) (i lo hi : Nat) : Prop :=
  ∀ k, lo ≤ k → k < hi → (↑h)[i + k]? = (↑n)[k]?

theorem segEq_empty (h n : Slice U8) (i lo : Nat) : segEq h n i lo lo := by
  intro k hlo hhi
  have hF : False := by omega
  exact False.elim hF

theorem segEq_snoc (h n : Slice U8) (i lo hi : Nat) (hle : lo ≤ hi) :
    segEq h n i lo (hi + 1) ↔
      (segEq h n i lo hi ∧ h.val[i + hi]? = n.val[hi]?) := by
  constructor
  · intro hseg
    exact ⟨fun k hlo hhi => hseg k hlo (by omega),
      hseg hi hle (by omega)⟩
  · rintro ⟨hseg, heq⟩ k hlo hhi
    by_cases hk : k = hi
    · subst hk; exact heq
    · exact hseg k hlo (by omega)

theorem inner_spec (h n : Slice U8) (nlen i j : Usize) (m : Bool)
    (hn : nlen.val = n.val.length)
    (hi : i.val + n.val.length ≤ h.val.length)
    (hj : j.val ≤ n.val.length) :
    integrity.contains_token_loop0_loop0 h n nlen i j m
      ⦃ r => (r = true ↔ (m = true ∧ segEq h n i.val j.val nlen.val)) ⦄ := by
  unfold integrity.contains_token_loop0_loop0
  apply loop.spec_decr_nat
    (fun p => nlen.val - p.1.val)
    (fun p => j.val ≤ p.1.val ∧ p.1.val ≤ nlen.val ∧
      (p.2 = true ↔ (m = true ∧ segEq h n i.val j.val p.1.val)))
    _ _ _ ?_ ?_
  · -- hBody
    rintro ⟨j1, m1⟩ ⟨hlo, hhi, hm⟩
    unfold integrity.contains_token_loop0_loop0.body
    by_cases hlt : j1 < nlen
    · simp only [ite_eq_left hlt]
      have hltv : j1.val < nlen.val := by scalar_tac
      rw [hn] at hltv
      have hmaxh := Slice.length_ineq h
      have hmaxn := Slice.length_ineq n
      apply WP.spec_bind (Usize.add_spec (by scalar_tac))
      rintro i1 hi1
      apply WP.spec_bind (Slice.index_usize_spec h i1 (by scalar_tac))
      rintro i2 hi2
      apply WP.spec_bind (Slice.index_usize_spec n j1 (by scalar_tac))
      rintro i3 hi3
      by_cases hne : i2 != i3
      · simp only [ite_eq_left hne]
        have hok : (ok false : Result Bool) ⦃ b => b = false ⦄ := by
          simp only [WP.spec_ok]
        apply WP.spec_bind hok
        rintro m' hm'
        apply WP.spec_bind (Usize.add_spec (by scalar_tac))
        rintro j2 hj2
        simp only [WP.spec_ok]
        dsimp only at hm hlo hhi
        have hj2v : (↑j2 : Nat) = ↑j1 + 1 := by simpa using hj2
        rw [hm']
        refine ⟨⟨by omega, by omega, ?_⟩, by omega⟩
        constructor
        · intro hfalse; exact absurd hfalse (by decide)
        · rintro ⟨-, hseg⟩
          rw [hj2v, segEq_snoc h n _ _ _ hlo] at hseg
          obtain ⟨-, hpt⟩ := hseg
          have hne' : i2 ≠ i3 := by simpa using hne
          have hi1v : i1.val = i.val + j1.val := hi1
          have hi2v : i2 = h.val[i1.val] := hi2
          have hi3v : i3 = n.val[j1.val] := hi3
          have hptv : h.val[i.val + j1.val]? = n.val[j1.val]? := hpt
          have hb1 : i1.val < h.length := by scalar_tac
          have hltvv : j1.val < n.length := hltv
          have e1 : h.val[i.val + j1.val]? = some i2 := by
            rw [← hi1v, List.getElem?_eq_getElem (l := h.val) (i := i1.val) hb1]
            congr 1
            exact hi2v.symm
          have e2 : n.val[j1.val]? = some i3 := by
            rw [List.getElem?_eq_getElem (l := n.val) (i := j1.val) hltvv]
            congr 1
            exact hi3v.symm
          rw [e1, e2] at hptv
          have h23 : i2 = i3 := by simpa using hptv
          exact False.elim (hne' h23)
      · simp only [ite_eq_right hne]
        have hok : (ok m1 : Result Bool) ⦃ b => b = m1 ⦄ := by
          simp only [WP.spec_ok]
        apply WP.spec_bind hok
        rintro m' hm'
        apply WP.spec_bind (Usize.add_spec (by scalar_tac))
        rintro j2 hj2
        simp only [WP.spec_ok]
        dsimp only at hm hlo hhi
        have hj2v : (↑j2 : Nat) = ↑j1 + 1 := by simpa using hj2
        have hvals : (↑i2 : Nat) = ↑i3 := by simpa using hne
        have heq23 : i2 = i3 := UScalar_eq_of_val_eq hvals
        have hi1v : i1.val = i.val + j1.val := hi1
        have hi2v : i2 = h.val[i1.val] := hi2
        have hi3v : i3 = n.val[j1.val] := hi3
        have hb1 : i1.val < h.length := by scalar_tac
        have hltvv : j1.val < n.length := hltv
        have e1 : h.val[i.val + j1.val]? = some i2 := by
          rw [← hi1v, List.getElem?_eq_getElem (l := h.val) (i := i1.val) hb1]
          congr 1
          exact hi2v.symm
        have e2 : n.val[j1.val]? = some i3 := by
          rw [List.getElem?_eq_getElem (l := n.val) (i := j1.val) hltvv]
          congr 1
          exact hi3v.symm
        have hpt : h.val[i.val + j1.val]? = n.val[j1.val]? := by
          rw [e1, e2, heq23]
        rw [hm']
        refine ⟨⟨by omega, by omega, ?_⟩, by omega⟩
        rw [hj2v, segEq_snoc h n _ _ _ hlo, hm]
        exact ⟨fun h => ⟨h.1, h.2, hpt⟩, fun h => ⟨h.1, h.2.1⟩⟩
    · simp only [ite_eq_right hlt]
      simp only [WP.spec_ok]
      dsimp only at hm hhi
      have hge : (↑nlen : Nat) ≤ ↑j1 := by scalar_tac
      have heq : (↑j1 : Nat) = ↑nlen := by omega
      rw [heq] at hm
      exact hm
  · -- hInv
    refine ⟨le_refl _, ?_, ?_⟩
    · rw [hn]; exact hj
    · constructor
      · intro hm0; exact ⟨hm0, segEq_empty h n i.val j.val⟩
      · intro hcon; exact hcon.1

theorem hz : (↑(0#usize) : Nat) = 0 := rfl

theorem outer_spec (h n : Slice U8) (nlen last i : Usize)
    (hn : (↑nlen : Nat) = n.length)
    (hl : (↑last : Nat) = h.length - n.length)
    (hle : n.length ≤ h.length)
    (hpos : 0 < n.length)
    (hi : (↑i : Nat) ≤ ↑last + 1) :
    integrity.contains_token_loop0 h n nlen last i
      ⦃ r => (r = true ↔
        ∃ i' : Nat, ↑i ≤ i' ∧ i' ≤ ↑last ∧ segEq h n i' 0 ↑nlen) ⦄ := by
  unfold integrity.contains_token_loop0
  apply loop.spec_decr_nat
    (fun s : Usize => (↑last : Nat) + 1 - (↑s : Nat))
    (fun s : Usize => (↑i : Nat) ≤ ↑s ∧ ↑s ≤ (↑last : Nat) + 1 ∧
      (∀ i', (↑i : Nat) ≤ i' → i' < (↑s : Nat) → ¬ segEq h n i' 0 ↑nlen))
    _ _ _ ?_ ?_
  · rintro i₁ ⟨hlo, hhi, hnone⟩
    unfold integrity.contains_token_loop0.body
    by_cases hle2 : i₁ ≤ last
    · simp only [ite_eq_left hle2]
      have hi1v : (↑i₁ : Nat) ≤ ↑last := by scalar_tac
      have hmaxh := Slice.length_ineq h
      have hii : (↑i₁ : Nat) + n.length ≤ h.length := by omega
      apply WP.spec_bind
        (inner_spec h n nlen i₁ 0#usize true hn hii
          (by have h0v : (0#usize).val = 0 := rfl; omega))
      rintro mres hmres
      rw [hz] at hmres
      by_cases hmr : mres
      · simp only [ite_eq_left hmr, WP.spec_ok]
        constructor
        · intro _; exact ⟨↑i₁, hlo, hi1v, (hmres.mp hmr).2⟩
        · intro _; trivial
      · simp only [ite_eq_right hmr]
        apply WP.spec_bind (Usize.add_spec (by scalar_tac))
        rintro i2 hi2
        simp only [WP.spec_ok]
        have hi2v : (↑i2 : Nat) = ↑i₁ + 1 := by simpa using hi2
        refine ⟨⟨by omega, by omega, ?_⟩, by omega⟩
        intro i' h1 h2
        by_cases heq : i' = ↑i₁
        · subst heq
          intro hs
          exact hmr (hmres.mpr ⟨rfl, hs⟩)
        · exact hnone i' h1 (by omega)
    · simp only [ite_eq_right hle2, WP.spec_ok]
      constructor
      · intro hf; exact absurd hf (by decide)
      · rintro ⟨i', h1, h2, h3⟩
        have hgt : (↑last : Nat) < ↑i₁ := by scalar_tac
        exact False.elim ((hnone i' h1 (by omega)) h3)
  · exact ⟨le_refl _, hi, fun i' h1 h2 _ => by omega⟩

theorem containsToken : containsTokenProp := by
  intro h n
  unfold integrity.contains_token
  dsimp only
  by_cases h0 : Slice.len n = 0#usize
  · simp only [ite_eq_left h0, WP.spec_ok]
    have hnn : (Slice.len n).val = n.length := Slice.len_val n
    have h0v : (Slice.len n).val = (0#usize).val := by rw [h0]
    have hz0 : (0#usize).val = 0 := rfl
    have hn0 : n.length = 0 := by omega
    constructor
    · intro _; exact ⟨0, by omega, fun j hj => False.elim (by omega)⟩
    · intro _; trivial
  · simp only [ite_eq_right h0]
    by_cases hgt : Slice.len n > Slice.len h
    · simp only [ite_eq_left hgt, WP.spec_ok]
      have hgtv : (Slice.len h).val < (Slice.len n).val := by scalar_tac
      have hhl : (Slice.len h).val = h.length := Slice.len_val h
      have hhn : (Slice.len n).val = n.length := Slice.len_val n
      constructor
      · intro hf; exact absurd hf (by decide)
      · rintro ⟨i', h1, h2⟩
        have hF : False := by omega
        exact False.elim hF
    · simp only [ite_eq_right hgt]
      have hhl : (Slice.len h).val = h.length := Slice.len_val h
      have hhn : (Slice.len n).val = n.length := Slice.len_val n
      have hle2n : (↑(Slice.len n) : Nat) ≤ ↑(Slice.len h) := by scalar_tac
      apply WP.spec_bind (Usize.sub_spec hle2n)
      rintro last hlast
      have hhl' : (↑(Slice.len h) : Nat) = h.length := hhl
      have hhn' : (↑(Slice.len n) : Nat) = n.length := hhn
      have hle' : n.length ≤ h.length := by omega
      have hlast1 : (↑last : Nat) = (↑(Slice.len h) : Nat) - ↑(Slice.len n) :=
        hlast.1
      have hl' : (↑last : Nat) = h.length - n.length := by omega
      have hnpos : 0 < n.length := by
        by_contra hc
        push Not at hc
        have hn0 : n.length = 0 := by omega
        have hv0 : (Slice.len n).val = 0 := by omega
        have hz0' : (0#usize).val = 0 := rfl
        have hveq : (Slice.len n).val = (0#usize).val := by rw [hv0, hz0']
        exact h0 (UScalar_eq_of_val_eq hveq)
      apply WP.spec_mono
        (outer_spec h n (Slice.len n) last 0#usize (Slice.len_val n)
          hl' hle' hnpos (by rw [hz]; omega))
      intro r hr
      rw [hz] at hr
      rw [hr]
      constructor
      · rintro ⟨i', -, hle2, hs⟩
        refine ⟨i', by omega, fun j hj => ?_⟩
        exact hs j (Nat.zero_le j) (by rwa [hhn'])
      · rintro ⟨i', hsum, hforall⟩
        refine ⟨i', Nat.zero_le i', by omega, fun k _ hk1 => ?_⟩
        exact hforall k (by rwa [← hhn'])

end Verify
