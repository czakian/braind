import Kernels

open Aeneas Aeneas.Std kernels

namespace ColBERT

-- Use the same left-to-right recurrence even for non-associative addition.
structure Ops (V : Type) where
  init : V
  floor : V
  join : V → V → V
  add : V → V → V

variable {S V : Type} (op : Ops V) (dot : Nat → Nat → V)

def row (i : Nat) : Nat → V
  | 0 => op.floor
  | j + 1 => op.join (row i j) (dot i j)

def total (d : Nat) : Nat → V
  | 0 => op.init
  | i + 1 => op.add (total d i) (row op dot i d)

-- The Rust callbacks need only be total on valid row indices.
structure Backend (api : maxsim.Scores S V) (s : S) (q d : Usize) : Prop where
  init : api.initial_sum = .ok op.init
  floor : api.zero = .ok op.floor
  cell : ∀ i j : Usize, i.val < q.val → j.val < d.val →
    api.dot s i j = .ok (dot i.val j.val)
  join : ∀ a b, api.maximum a b = .ok (op.join a b)
  add : ∀ a b, api.add a b = .ok (op.add a b)

variable {api : maxsim.Scores S V} {s : S} {q d : Usize}

private theorem token (h : Backend op dot api s q d) (i : Usize) (hi : i.val < q.val) :
    maxsim.score_loop0_loop0 api s d i op.floor 0#usize ⦃ b => b = row op dot i.val d.val ⦄ := by
  unfold maxsim.score_loop0_loop0
  apply loop.spec_decr_nat (fun p : V × Usize => d.val - p.2.val)
    (fun p => p.2.val ≤ d.val ∧ p.1 = row op dot i.val p.2.val)
  · rintro ⟨best, j⟩ ⟨hj, hb⟩
    dsimp only at hj hb ⊢
    unfold maxsim.score_loop0_loop0.body
    split
    · rename_i lt
      change j.val < d.val at lt
      simp [h.cell i j hi lt, h.join]
      step as ⟨next, hn⟩
      exact ⟨by omega, by rw [hn, row, hb], by omega⟩
    · rename_i hn
      change ¬j.val < d.val at hn
      simp only [WP.spec_ok]
      rwa [show d.val = j.val by omega]
  · exact ⟨Nat.zero_le _, rfl⟩

abbrev scoreProp : Prop :=
  ∀ {S V : Type} (op : Ops V) (dot : Nat → Nat → V) {api : maxsim.Scores S V} {s : S} {q d : Usize},
    Backend op dot api s q d →
    maxsim.score api s q d ⦃ z => z = total op dot d.val q.val ⦄

theorem score : scoreProp := by
  intro S V op dot api s q d h
  unfold maxsim.score
  simp [h.init]
  unfold maxsim.score_loop0
  apply loop.spec_decr_nat (fun p : V × Usize => q.val - p.2.val)
    (fun p => p.2.val ≤ q.val ∧ p.1 = total op dot d.val p.2.val)
  · rintro ⟨sum, i⟩ ⟨hi, hs⟩
    dsimp only at hi hs ⊢
    unfold maxsim.score_loop0.body
    split
    · rename_i lt
      change i.val < q.val at lt
      simp [h.floor]
      apply WP.spec_bind (token op dot h i lt)
      rintro _ rfl
      simp [h.add]
      step as ⟨next, hn⟩
      exact ⟨by omega, by rw [hn, total, hs], by omega⟩
    · rename_i hn
      change ¬i.val < q.val at hn
      simp only [WP.spec_ok]
      rwa [show q.val = i.val by omega]
  · exact ⟨Nat.zero_le _, rfl⟩

#print axioms score

-- In exact arithmetic, the output is a sum of least nonnegative upper
-- bounds. This characterization includes negative matches and empty rows.
def exactOps : Ops Int := ⟨0, 0, max, (· + ·)⟩

abbrev bestLeProp : Prop :=
  ∀ (f : Nat → Nat → Int) (i d : Nat) (limit : Int),
    row exactOps f i d ≤ limit ↔ 0 ≤ limit ∧ ∀ j < d, f i j ≤ limit

theorem best_le : bestLeProp := by
  intro f i d limit
  induction d with
  | zero => simp [row, exactOps]
  | succ d ih =>
    change max (row exactOps f i d) (f i d) ≤ limit ↔ _
    rw [max_le_iff, ih]
    constructor
    · rintro ⟨⟨h0, h⟩, hd⟩
      refine ⟨h0, fun j hj => ?_⟩
      by_cases eq : j = d
      · rwa [eq]
      · exact h j (by omega)
    · rintro ⟨h0, h⟩
      exact ⟨⟨h0, fun j hj => h j (by omega)⟩, h d (by omega)⟩

-- Covers adding document tokens, improving a match, or reordering rows
-- when each old match has a witness in the new document.
abbrev dominatesProp : Prop :=
  ∀ (f g : Nat → Nat → Int) (d e qn : Nat),
    (∀ i < qn, ∀ j < d, ∃ k < e, f i j ≤ g i k) →
    total exactOps f d qn ≤ total exactOps g e qn

theorem dominates : dominatesProp := by
  intro f g d e qn covers
  induction qn with
  | zero => exact Int.le_refl _
  | succ n ih =>
    apply Int.add_le_add
    · exact ih (fun i hi => covers i (by omega))
    · have hb := (best_le g n e _).mp (le_refl _)
      apply (best_le f n d _).mpr
      refine ⟨hb.1, fun j hj => ?_⟩
      obtain ⟨k, hk, le⟩ := covers n (by omega) j hj
      exact Int.le_trans le (hb.2 k hk)

#print axioms best_le
#print axioms dominates

-- Exact arithmetic for two candidates in the SAME normalization pool.
-- The other weighted terms are held fixed. A small or zero standard
-- deviation suppresses the MaxSim term in the production blend.
def blend (weight mean sd prior : ℚ) (score : Int) : ℚ :=
  weight * (if sd > 1 / 1000000 then ((score : ℚ) - mean) / sd else 0) + prior

abbrev jointRerankProp : Prop :=
  ∀ {S : Type} {q d : Usize} {api : maxsim.Scores S Int} {a b : S} {e : Usize}
    (f g : Nat → Nat → Int),
    Backend exactOps f api a q d → Backend exactOps g api b q e →
    (∀ i < q.val, ∀ j < d.val, ∃ k < e.val, f i j ≤ g i k) →
    ∀ (weight mean sd prior : ℚ), 0 ≤ weight →
    maxsim.score api a q d ⦃ x =>
      maxsim.score api b q e ⦃ y =>
        blend weight mean sd prior x ≤ blend weight mean sd prior y ⦄ ⦄

theorem jointRerank : jointRerankProp := by
  intro S q d api a b e f g left right covers weight mean sd prior nonneg
  apply WP.spec_mono (score exactOps f left)
  rintro x rfl
  apply WP.spec_mono (score exactOps g right)
  rintro y rfl
  unfold blend
  split
  · rename_i active
    apply add_le_add _ le_rfl
    apply mul_le_mul_of_nonneg_left _ nonneg
    have pos : (0 : ℚ) ≤ 1 / 1000000 := by norm_num
    apply div_le_div_of_nonneg_right _ (le_trans pos active.le)
    exact sub_le_sub (Int.cast_le.mpr (dominates f g d.val e.val q.val covers)) le_rfl
  · exact le_rfl

#print axioms jointRerank

-- A concrete backend witnesses the hypotheses for every score matrix.
private def integerDots : maxsim.Scores (Nat → Nat → Int) Int where
  initial_sum := .ok 0
  zero := .ok 0
  dot f i j := .ok (f i.val j.val)
  maximum a b := .ok (max a b)
  add a b := .ok (a + b)

example (f : Nat → Nat → Int) (q d : Usize) :
    Backend exactOps f integerDots f q d :=
  ⟨rfl, rfl, fun _ _ _ _ => rfl, fun _ _ => rfl, fun _ _ => rfl⟩

-- One candidate per partition. Normalizing each in isolation discards
-- a strict preference that survives joint population normalization.
abbrev singletonPoolsProp : Prop :=
  blend 1 1 0 0 1 = blend 1 9 0 0 9 ∧
  blend 1 5 4 0 1 < blend 1 5 4 0 9

theorem singletonPools : singletonPoolsProp := by
  norm_num [singletonPoolsProp, blend]

#print axioms singletonPools

end ColBERT
