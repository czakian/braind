import SnakeKernel

open Aeneas Aeneas.Std snake_kernel

namespace Snake

set_option linter.unusedSimpArgs false
set_option maxHeartbeats 800000

def isOppBool : Dir → Dir → Bool
  | .Up, .Down => true
  | .Down, .Up => true
  | .Left, .Right => true
  | .Right, .Left => true
  | _, _ => false

abbrev steerNoReverseProp : Prop :=
  ∀ (cur req : Dir) (snakeLen : Usize),
    steer_dir cur req snakeLen ⦃ out =>
      (2 ≤ snakeLen.val → isOppBool cur out = false) ∧
      ((snakeLen.val < 2 ∨ isOppBool cur req = false) → out = req) ⦄

theorem steerNoReverse : steerNoReverseProp := by
  intro cur req snakeLen
  unfold steer_dir
  split
  · rename_i hcond
    have hgt1 : 1 < snakeLen.val := by
      have : 2 ≤ snakeLen.val := hcond
      omega
    cases cur <;> cases req <;>
      simp [is_opposite, isOppBool, WP.spec_ok, hgt1]
  · rename_i hcond
    simp only [WP.spec_ok]
    refine ⟨fun h => ?_, fun _ => trivial⟩
    have : ¬(2 ≤ snakeLen.val) := hcond
    omega

#print axioms steerNoReverse

def nextHeadSpec (head : Pos) (dir : Dir) (w h : Nat) : Option Pos → Prop
  | none =>
    w = 0 ∨ h = 0 ∨ w ≤ head.x.val ∨ h ≤ head.y.val ∨
    (match dir with
     | .Up => head.y.val = 0
     | .Down => h ≤ head.y.val + 1
     | .Left => head.x.val = 0
     | .Right => w ≤ head.x.val + 1)
  | some p =>
    0 < w ∧ 0 < h ∧ head.x.val < w ∧ head.y.val < h ∧
    p.x.val < w ∧ p.y.val < h ∧
    (match dir with
     | .Up => 0 < head.y.val ∧ p.x.val = head.x.val ∧ p.y.val + 1 = head.y.val
     | .Down => head.y.val + 1 < h ∧ p.x.val = head.x.val ∧ p.y.val = head.y.val + 1
     | .Left => 0 < head.x.val ∧ p.x.val + 1 = head.x.val ∧ p.y.val = head.y.val
     | .Right => head.x.val + 1 < w ∧ p.x.val = head.x.val + 1 ∧ p.y.val = head.y.val)

abbrev nextHeadBoundsAndStepProp : Prop :=
  ∀ (head : Pos) (dir : Dir) (width height : U16),
    next_head head dir width height ⦃ res => nextHeadSpec head dir width.val height.val res ⦄

theorem nextHeadBoundsAndStep : nextHeadBoundsAndStepProp := by
  intro head dir width height
  unfold next_head
  by_cases hw0 : width = 0#u16
  · subst hw0; simp [WP.spec_ok, nextHeadSpec]
  have hwPos : 0 < width.val := by
    have : width.val ≠ 0 := fun e => hw0 (UScalar.val_eq_imp _ _ e)
    omega
  simp only [hw0, ↓reduceIte]
  by_cases hh0 : height = 0#u16
  · subst hh0; simp [WP.spec_ok, nextHeadSpec]
  have hhPos : 0 < height.val := by
    have : height.val ≠ 0 := fun e => hh0 (UScalar.val_eq_imp _ _ e)
    omega
  simp only [hh0, ↓reduceIte]
  by_cases hx : head.x.val ≥ width.val
  · have hx' : head.x >= width := hx
    simp only [hx', ↓reduceIte, WP.spec_ok, nextHeadSpec]; omega
  have hx' : ¬(head.x >= width) := hx
  simp only [hx', ↓reduceIte]
  by_cases hy : head.y.val ≥ height.val
  · have hy' : head.y >= height := hy
    simp only [hy', ↓reduceIte, WP.spec_ok, nextHeadSpec]; omega
  have hy' : ¬(head.y >= height) := hy
  simp only [hy', ↓reduceIte]
  have h0u16 : (0#u16).val = 0 := rfl
  cases dir
  · by_cases hy0 : head.y = 0#u16
    · have hy0v : head.y.val = 0 := congrArg UScalar.val hy0
      simp only [hy0, ↓reduceIte, WP.spec_ok, nextHeadSpec, hy0v, h0u16]
      exact Or.inr (Or.inr (Or.inr (Or.inr trivial)))
    · have hyPos : 0 < head.y.val := by
        have : head.y.val ≠ 0 := fun e => hy0 (UScalar.val_eq_imp _ _ e)
        omega
      simp only [hy0, ↓reduceIte]
      step as ⟨ny, hny⟩
      simp only [WP.spec_ok, nextHeadSpec]
      have hny' : ny.val = head.y.val - 1 := hny
      exact ⟨hwPos, hhPos, by omega, by omega, by omega, by omega, hyPos, trivial, by omega⟩
  · step as ⟨hm1, hhm1⟩
    by_cases hbot : head.y.val ≥ hm1.val
    · have hbot' : head.y >= hm1 := hbot
      simp only [hbot', ↓reduceIte, WP.spec_ok, nextHeadSpec]; omega
    · have hbot' : ¬(head.y >= hm1) := hbot
      simp only [hbot', ↓reduceIte]
      step as ⟨ny, hny⟩
      simp only [WP.spec_ok, nextHeadSpec]
      have hny' : ny.val = head.y.val + 1 := hny
      exact ⟨hwPos, hhPos, by omega, by omega, by omega, by omega, by omega, trivial, hny'⟩
  · by_cases hx0 : head.x = 0#u16
    · have hx0v : head.x.val = 0 := congrArg UScalar.val hx0
      simp only [hx0, ↓reduceIte, WP.spec_ok, nextHeadSpec, hx0v, h0u16]
      exact Or.inr (Or.inr (Or.inr (Or.inr trivial)))
    · have hxPos : 0 < head.x.val := by
        have : head.x.val ≠ 0 := fun e => hx0 (UScalar.val_eq_imp _ _ e)
        omega
      simp only [hx0, ↓reduceIte]
      step as ⟨nx, hnx⟩
      simp only [WP.spec_ok, nextHeadSpec]
      have hnx' : nx.val = head.x.val - 1 := hnx
      exact ⟨hwPos, hhPos, by omega, by omega, by omega, by omega, hxPos, by omega, trivial⟩
  · step as ⟨wm1, hwm1⟩
    split
    · simp only [WP.spec_ok, nextHeadSpec]
      rename_i hrt
      have : head.x.val ≥ wm1.val := hrt
      omega
    · rename_i hrt
      have : ¬(head.x.val ≥ wm1.val) := hrt
      step as ⟨nx, hnx⟩
      simp only [WP.spec_ok, nextHeadSpec]
      have hnx' : nx.val = head.x.val + 1 := hnx
      exact ⟨hwPos, hhPos, by omega, by omega, by omega, by omega, by omega, hnx', trivial⟩

#print axioms nextHeadBoundsAndStep

def pureNextHead (head : Pos) (dir : Dir) (width height : U16) : Option Pos :=
  if width.val = 0 ∨ height.val = 0 ∨ width.val ≤ head.x.val ∨ height.val ≤ head.y.val then none
  else match dir with
    | .Up =>
      if h0 : head.y.val = 0 then none
      else some { head with y := UScalar.ofNatCore (ty := .U16) (head.y.val - 1) (by have := head.y.hBounds; simp [U16.max, U16.numBits] at *; omega) }
    | .Down =>
      if h1 : height.val ≤ head.y.val + 1 then none
      else some { head with y := UScalar.ofNatCore (ty := .U16) (head.y.val + 1) (by have := height.hBounds; simp [U16.max, U16.numBits] at *; omega) }
    | .Left =>
      if h0 : head.x.val = 0 then none
      else some { head with x := UScalar.ofNatCore (ty := .U16) (head.x.val - 1) (by have := head.x.hBounds; simp [U16.max, U16.numBits] at *; omega) }
    | .Right =>
      if h1 : width.val ≤ head.x.val + 1 then none
      else some { head with x := UScalar.ofNatCore (ty := .U16) (head.x.val + 1) (by have := width.hBounds; simp [U16.max, U16.numBits] at *; omega) }

private theorem next_head_eq (head : Pos) (dir : Dir) (width height : U16) :
    next_head head dir width height ⦃ opt => opt = pureNextHead head dir width height ⦄ := by
  unfold next_head pureNextHead
  by_cases hw0 : width = 0#u16
  · have hw0v : width.val = 0 := congrArg UScalar.val hw0
    simp [hw0, hw0v, WP.spec_ok]
  have hwPos : 0 < width.val := by
    have : width.val ≠ 0 := fun e => hw0 (UScalar.val_eq_imp _ _ e); omega
  simp only [hw0, ↓reduceIte]
  by_cases hh0 : height = 0#u16
  · have hh0v : height.val = 0 := congrArg UScalar.val hh0
    simp [hh0, hh0v, WP.spec_ok]
  have hhPos : 0 < height.val := by
    have : height.val ≠ 0 := fun e => hh0 (UScalar.val_eq_imp _ _ e); omega
  simp only [hh0, ↓reduceIte]
  by_cases hx : head.x.val ≥ width.val
  · have hx' : head.x >= width := hx
    have hbad : width.val = 0 ∨ height.val = 0 ∨ width.val ≤ head.x.val ∨ height.val ≤ head.y.val := Or.inr (Or.inr (Or.inl hx))
    simp only [hx', hbad, ↓reduceIte, WP.spec_ok]
  have hx' : ¬(head.x >= width) := hx
  simp only [hx', ↓reduceIte]
  by_cases hy : head.y.val ≥ height.val
  · have hy' : head.y >= height := hy
    have hbad : width.val = 0 ∨ height.val = 0 ∨ width.val ≤ head.x.val ∨ height.val ≤ head.y.val := Or.inr (Or.inr (Or.inr hy))
    simp only [hy', hbad, ↓reduceIte, WP.spec_ok]
  have hy' : ¬(head.y >= height) := hy
  have hnbad : ¬(width.val = 0 ∨ height.val = 0 ∨ width.val ≤ head.x.val ∨ height.val ≤ head.y.val) := by omega
  simp only [hy', hnbad, ↓reduceIte]
  cases dir
  · by_cases hy0 : head.y = 0#u16
    · have hy0v : head.y.val = 0 := congrArg UScalar.val hy0
      simp [hy0, hy0v, WP.spec_ok]
    · have hyPos : 0 < head.y.val := by
        have : head.y.val ≠ 0 := fun e => hy0 (UScalar.val_eq_imp _ _ e); omega
      have hy0v : head.y.val ≠ 0 := by omega
      simp only [hy0, hy0v, ↓reduceIte, ↓reduceDIte]
      step as ⟨ny, hny⟩
      simp only [WP.spec_ok, Option.some.injEq]
      congr 1; apply UScalar.val_eq_imp; simp [hny]
  · step as ⟨hm1, hhm1⟩
    by_cases hbot : head.y.val ≥ hm1.val
    · have hbot' : head.y >= hm1 := hbot
      have hge : height.val ≤ head.y.val + 1 := by omega
      simp only [hbot', hge, ↓reduceIte, ↓reduceDIte, WP.spec_ok]
    · have hbot' : ¬(head.y >= hm1) := hbot
      have hnge : ¬(height.val ≤ head.y.val + 1) := by omega
      simp only [hbot', hnge, ↓reduceIte, ↓reduceDIte]
      step as ⟨ny, hny⟩
      simp only [WP.spec_ok, Option.some.injEq]
      congr 1; apply UScalar.val_eq_imp; simp [hny]
  · by_cases hx0 : head.x = 0#u16
    · have hx0v : head.x.val = 0 := congrArg UScalar.val hx0
      simp [hx0, hx0v, WP.spec_ok]
    · have hxPos : 0 < head.x.val := by
        have : head.x.val ≠ 0 := fun e => hx0 (UScalar.val_eq_imp _ _ e); omega
      have hx0v : head.x.val ≠ 0 := by omega
      simp only [hx0, hx0v, ↓reduceIte, ↓reduceDIte]
      step as ⟨nx, hnx⟩
      simp only [WP.spec_ok, Option.some.injEq]
      congr 1; apply UScalar.val_eq_imp; simp [hnx]
  · step as ⟨wm1, hwm1⟩
    by_cases hrt : head.x.val ≥ wm1.val
    · have hrt' : head.x >= wm1 := hrt
      have hge : width.val ≤ head.x.val + 1 := by omega
      simp only [hrt', hge, ↓reduceIte, ↓reduceDIte, WP.spec_ok]
    · have hrt' : ¬(head.x >= wm1) := hrt
      have hnge : ¬(width.val ≤ head.x.val + 1) := by omega
      simp only [hrt', hnge, ↓reduceIte, ↓reduceDIte]
      step as ⟨nx, hnx⟩
      simp only [WP.spec_ok, Option.some.injEq]
      congr 1; apply UScalar.val_eq_imp; simp [hnx]

def containsRange (body : Slice Pos) (target : Pos) (lo hi : Nat) : Prop :=
  ∃ k : Nat, lo ≤ k ∧ k < hi ∧ ∃ (hk : k < body.val.length),
    (body.val[k]'hk).x.val = target.x.val ∧ (body.val[k]'hk).y.val = target.y.val

private theorem contains_pos_spec (body : Slice Pos) (target : Pos) (checkLen : Usize) :
    contains_pos body target checkLen ⦃ b =>
      b = true ↔ containsRange body target 0 (min checkLen.val body.val.length) ⦄ := by
  unfold contains_pos
  have hlen : (Slice.len body).val = body.val.length := rfl
  let limit : Usize := if checkLen < Slice.len body then checkLen else Slice.len body
  have hlim_eq :
      (if checkLen < Slice.len body then Result.ok checkLen else Result.ok (Slice.len body)) =
        Result.ok limit := by
    by_cases h : checkLen < Slice.len body <;> simp [limit, h]
  have hlim_val : limit.val = min checkLen.val body.val.length := by
    by_cases h : checkLen < Slice.len body
    · have hv : checkLen.val < body.val.length := h
      simp [limit, h]; omega
    · have hv : ¬checkLen.val < body.val.length := h
      simp [limit, h, hlen]; omega
  have hlim_le : limit.val ≤ body.val.length := by omega
  simp only [hlim_eq, bind_ok]
  unfold contains_pos_loop
  apply loop.spec_decr_nat (fun i : Usize => limit.val - i.val)
    (fun i => i.val ≤ limit.val ∧
      (containsRange body target 0 limit.val ↔ containsRange body target i.val limit.val))
  · intro i ⟨hi, hiff⟩
    unfold contains_pos_loop.body
    by_cases hlt : i.val < limit.val
    · have hlt' : i < limit := hlt
      simp only [hlt', ↓reduceIte]
      have hidx : i.val < body.val.length := by omega
      step as ⟨cell, hcell⟩
      have hcell_eq : cell = body.val[i.val]'hidx := hcell
      by_cases hxeq : cell.x = target.x
      · simp only [hxeq, ↓reduceIte]
        by_cases hyeq : cell.y = target.y
        · simp only [hyeq, ↓reduceIte, WP.spec_ok]
          have hx_v : (body.val[i.val]'hidx).x.val = target.x.val := by rw [← hcell_eq, hxeq]
          have hy_v : (body.val[i.val]'hidx).y.val = target.y.val := by rw [← hcell_eq, hyeq]
          have hit : containsRange body target i.val limit.val :=
            ⟨i.val, Nat.le_refl _, hlt, hidx, hx_v, hy_v⟩
          have hit0 : containsRange body target 0 limit.val := hiff.mpr hit
          rw [hlim_val] at hit0
          simp [hit0]
        · simp only [hyeq, ↓reduceIte]
          step as ⟨i1, hi1⟩
          refine ⟨by omega, ?_, by omega⟩
          rw [hiff]
          constructor
          · rintro ⟨k, hklo, hkhi, hk, hkx, hky⟩
            by_cases heq : k = i.val
            · subst heq
              exfalso; apply hyeq; apply UScalar.val_eq_imp
              rw [hcell_eq]; exact hky
            · exact ⟨k, by omega, hkhi, hk, hkx, hky⟩
          · rintro ⟨k, hklo, hkhi, hk, hkx, hky⟩
            exact ⟨k, by omega, hkhi, hk, hkx, hky⟩
      · simp only [hxeq, ↓reduceIte]
        step as ⟨i1, hi1⟩
        refine ⟨by omega, ?_, by omega⟩
        rw [hiff]
        constructor
        · rintro ⟨k, hklo, hkhi, hk, hkx, hky⟩
          by_cases heq : k = i.val
          · subst heq
            exfalso; apply hxeq; apply UScalar.val_eq_imp
            rw [hcell_eq]; exact hkx
          · exact ⟨k, by omega, hkhi, hk, hkx, hky⟩
        · rintro ⟨k, hklo, hkhi, hk, hkx, hky⟩
          exact ⟨k, by omega, hkhi, hk, hkx, hky⟩
    · have hlt' : ¬(i < limit) := hlt
      simp only [hlt', ↓reduceIte, WP.spec_ok]
      have hnone : ¬containsRange body target 0 limit.val := by
        intro hc
        obtain ⟨k, hklo, hkhi, _⟩ := hiff.mp hc
        omega
      rw [hlim_val] at hnone
      simp [hnone]
  · exact ⟨Nat.zero_le _, Iff.rfl⟩

private theorem usize_max_ge : 65536 ≤ Usize.max := by
  rcases Usize.bounds_eq with h | h <;>
    simp [h, U32.max, U32.numBits, U64.max, U64.numBits]

private theorem usize_pow_gt : 65536 < 2 ^ UScalarTy.Usize.numBits := by
  have hge := usize_max_ge
  have hm : UScalar.max .Usize = Usize.max := UScalar.max_USize_eq
  rw [← hm, UScalar.max] at hge
  change 65536 ≤ 2 ^ UScalarTy.Usize.numBits - 1 at hge
  omega

private theorem cast_u16_usize (x : U16) (_hx : x.val ≤ 256) :
    (UScalar.cast .Usize x).val = x.val := by
  rw [UScalar.cast_val_eq]
  have hmax := usize_pow_gt
  have hx16 : x.val < 65536 := by simpa [UScalarTy.numBits] using x.hBounds
  change x.val % 2 ^ UScalarTy.Usize.numBits = x.val
  exact Nat.mod_eq_of_lt (by omega)

private theorem cast_u16_u32 (x : U16) :
    (UScalar.cast .U32 x).val = x.val := by
  rw [UScalar.cast_val_eq]
  change x.val % 2 ^ 32 = x.val
  have hx : x.val < 65536 := by simpa [UScalarTy.numBits] using x.hBounds
  omega

private theorem cast_u32_u16 (x : U32) (hx : x.val < 65536) :
    (UScalar.cast .U16 x).val = x.val := by
  rw [UScalar.cast_val_eq]
  change x.val % 2 ^ 16 = x.val
  omega

open Classical in
def stepConservationSpec (body : Slice Pos) (dir : Dir) (food : Pos)
    (width height : U16) (score : U32) (res : core.result.Result StepSummary U8) : Prop :=
  let w := width.val
  let h := height.val
  let len := body.val.length
  let area := w * h
  if w = 0 ∨ h = 0 ∨ 256 < w ∨ 256 < h ∨ len = 0 ∨ area < len then
    res = .Err 1#u8
  else
    ∃ (hlen : 0 < len),
      match pureNextHead (body.val[0]'hlen) dir width height with
      | none =>
        ∃ s, res = .Ok s ∧ s.status = .CrashedWall ∧ s.new_len.val = len ∧
          s.score = score ∧ s.ate_food = false
      | some nh =>
        let ate := decide (nh.x = food.x) && decide (nh.y = food.y)
        let checkLen := if ate then len else len - 1
        if containsRange body nh 0 checkLen then
          ∃ s, res = .Ok s ∧ s.status = .CrashedSelf ∧ s.new_len.val = len ∧
            s.score = score ∧ s.ate_food = false
        else if ate then
          if score = core.num.U32.MAX then
            res = .Err 2#u8
          else
            ∃ s, res = .Ok s ∧ s.ate_food = true ∧ s.score.val = score.val + 1 ∧
              s.new_len.val = (if len < area then len + 1 else area) ∧
              (s.status = .Won ↔ s.new_len.val = area) ∧
              (s.status = .Running ↔ s.new_len.val ≠ area)
        else
          ∃ s, res = .Ok s ∧ s.status = .Running ∧ s.ate_food = false ∧
            s.new_len.val = len ∧ s.score = score

abbrev stepConservationProp : Prop :=
  ∀ (body : Slice Pos) (dir : Dir) (food : Pos) (width height : U16) (score : U32),
    step_snake body dir food width height score ⦃ res =>
      stepConservationSpec body dir food width height score res ⦄

set_option linter.unusedTactic false in
set_option linter.unreachableTactic false in
theorem stepConservation : stepConservationProp := by
  intro body dir food width height score
  unfold step_snake
  by_cases hw0 : width = 0#u16
  · subst hw0; simp [WP.spec_ok, stepConservationSpec]
  have hwPos : 0 < width.val := by
    have : width.val ≠ 0 := fun e => hw0 (UScalar.val_eq_imp _ _ e); omega
  simp only [hw0, ↓reduceIte]
  by_cases hh0 : height = 0#u16
  · subst hh0; simp [WP.spec_ok, stepConservationSpec]
  have hhPos : 0 < height.val := by
    have : height.val ≠ 0 := fun e => hh0 (UScalar.val_eq_imp _ _ e); omega
  simp only [hh0, ↓reduceIte]
  by_cases hwHi : 256 < width.val
  · have hwHi' : width > MAX_BOARD_DIM := by unfold MAX_BOARD_DIM; exact hwHi
    simp [hwHi', WP.spec_ok, stepConservationSpec, hwHi]
  have hwHi' : ¬(width > MAX_BOARD_DIM) := by unfold MAX_BOARD_DIM; exact hwHi
  simp only [hwHi', ↓reduceIte]
  by_cases hhHi : 256 < height.val
  · have hhHi' : height > MAX_BOARD_DIM := by unfold MAX_BOARD_DIM; exact hhHi
    simp [hhHi', WP.spec_ok, stepConservationSpec, hhHi]
  have hhHi' : ¬(height > MAX_BOARD_DIM) := by unfold MAX_BOARD_DIM; exact hhHi
  simp only [hhHi', ↓reduceIte]
  have hw_le : width.val ≤ 256 := by omega
  have hh_le : height.val ≤ 256 := by omega
  have hw_u := cast_u16_usize width hw_le
  have hh_u := cast_u16_usize height hh_le
  have harea_le : width.val * height.val ≤ 65536 := by nlinarith
  have husize_ge := usize_max_ge
  dsimp only [lift]
  simp only [bind_ok]
  step as ⟨area', harea'⟩
  have harea'_v : area'.val = width.val * height.val := by rw [harea', hw_u, hh_u]
  by_cases hlen0 : Slice.len body = 0#usize
  · have hl0 : body.val.length = 0 := congrArg UScalar.val hlen0
    simp only [hlen0, ↓reduceIte, WP.spec_ok, stepConservationSpec, hl0, or_true, true_or]
  have hlenPos : 0 < body.val.length := by
    have : body.val.length ≠ 0 := fun e => hlen0 (UScalar.val_eq_imp _ _ e); omega
  simp only [hlen0, ↓reduceIte]
  by_cases hlenGt : body.val.length > area'.val
  · have hlenGt' : Slice.len body > area' := hlenGt
    simp only [hlenGt', ↓reduceIte, WP.spec_ok, stepConservationSpec]
    have : width.val * height.val < body.val.length := by omega
    simp [this]
  have hlenGt' : ¬(Slice.len body > area') := hlenGt
  simp only [hlenGt', ↓reduceIte]
  have hnotBad : ¬(width.val = 0 ∨ height.val = 0 ∨ 256 < width.val ∨ 256 < height.val ∨
      body.val.length = 0 ∨ width.val * height.val < body.val.length) := by omega
  step as ⟨head, hhead⟩
  have hhead_eq : head = body.val[0]'hlenPos := hhead
  apply WP.spec_bind (next_head_eq head dir width height)
  intro opt hopt
  cases opt with
  | none =>
    simp only [WP.spec_ok, stepConservationSpec, hnotBad, ↓reduceIte]
    refine ⟨hlenPos, ?_⟩
    rw [← hhead_eq, ← hopt]
    exact ⟨_, rfl, rfl, rfl, rfl, rfl⟩
  | some nh =>
    have hchk : ∃ (ate : Bool),
        (if nh.x = food.x then Result.ok (decide (nh.y = food.y)) else Result.ok false) = Result.ok ate ∧
        ate = (decide (nh.x = food.x) && decide (nh.y = food.y)) := by
      by_cases hx : nh.x = food.x <;> by_cases hy : nh.y = food.y <;> simp [hx, hy]
    obtain ⟨ate, hate_eq, hate_v⟩ := hchk
    simp only [hate_eq, bind_ok]
    have hcl_spec :
        collision_check_len (Slice.len body) ate ⦃ cl =>
          cl.val = (if ate then body.val.length else body.val.length - 1) ⦄ := by
      unfold collision_check_len
      cases ate
      · have hpos : Slice.len body > 0#usize := by change (0#usize).val < body.val.length; exact hlenPos
        simp only [Bool.false_eq_true, ↓reduceIte, hpos]
        first
        | (step as ⟨cl, hcl⟩; simp only [WP.spec_ok, hcl]; rfl)
        | (simp only [WP.spec_ok]; omega)
      · simp [WP.spec_ok]
    apply WP.spec_bind hcl_spec
    intro cl hcl_v
    apply WP.spec_bind (contains_pos_spec body nh cl)
    intro hit hhit
    have hmin : min cl.val body.val.length = (if ate then body.val.length else body.val.length - 1) := by
      cases ate <;> simp [hcl_v]
    rw [hmin] at hhit
    by_cases hb : hit = true
    · subst hb
      simp only [↓reduceIte, WP.spec_ok, stepConservationSpec, hnotBad]
      refine ⟨hlenPos, ?_⟩
      rw [← hhead_eq, ← hopt]
      have hcr : containsRange body nh 0 (if (decide (nh.x = food.x) && decide (nh.y = food.y)) = true then body.val.length else body.val.length - 1) := by
        rw [← hate_v]; exact hhit.mp rfl
      dsimp only
      simp only [hcr, ↓reduceIte]
      exact ⟨_, rfl, rfl, rfl, rfl, rfl⟩
    · have hb_false : hit = false := by cases hit <;> simp_all
      subst hb_false
      have hncr : ¬containsRange body nh 0 (if (decide (nh.x = food.x) && decide (nh.y = food.y)) = true then body.val.length else body.val.length - 1) := by
        rw [← hate_v]; intro hc; have := hhit.mpr hc; cases this
      simp only [Bool.false_eq_true, ↓reduceIte]
      cases hate_b : ate
      · simp only [Bool.false_eq_true, ↓reduceIte, WP.spec_ok, stepConservationSpec, hnotBad]
        have hfb : (decide (nh.x = food.x) && decide (nh.y = food.y)) = false := by rw [← hate_v, hate_b]
        refine ⟨hlenPos, ?_⟩
        rw [← hhead_eq, ← hopt]
        dsimp only
        rw [ite_eq_right (by simpa [hfb] using hncr), ite_eq_right (by simp [hfb])]
        exact ⟨_, rfl, rfl, rfl, rfl, rfl⟩
      · simp only [↓reduceIte]
        have htb : (decide (nh.x = food.x) && decide (nh.y = food.y)) = true := by rw [← hate_v, hate_b]
        by_cases hsmax : score = core.num.U32.MAX
        · simp only [hsmax, ↓reduceIte, WP.spec_ok, stepConservationSpec, hnotBad]
          refine ⟨hlenPos, ?_⟩
          rw [← hhead_eq, ← hopt]
          dsimp only
          rw [ite_eq_right (by simpa [htb] using hncr), ite_eq_left (by simp [htb])]
          exact trivial
        · simp only [hsmax, ↓reduceIte]
          have hsc_lt : score.val < U32.max := by
            have hne : score.val ≠ U32.max :=
              fun e => hsmax (UScalar.val_eq_imp score core.num.U32.MAX (by simpa [core.num.U32.MAX, U32.rMax, U32.max, U32.numBits] using e))
            have hle : score.val ≤ U32.max := by
              have := score.hBounds; simp [U32.max, U32.numBits, UScalarTy.numBits] at *; omega
            omega
          have hnl_spec :
              (if Slice.len body < area' then Slice.len body + 1#usize else Result.ok area') ⦃ nl =>
                nl.val = (if body.val.length < width.val * height.val then body.val.length + 1 else width.val * height.val) ⦄ := by
            by_cases hlt : body.val.length < area'.val
            · have hlt' : Slice.len body < area' := hlt
              simp only [hlt', ↓reduceIte]
              step as ⟨nl, hnl⟩
              have hltw : body.val.length < width.val * height.val := by omega
              simp only [WP.spec_ok, hnl, hltw, ↓reduceIte]
              rfl
            · have hlt' : ¬(Slice.len body < area') := hlt
              simp only [hlt', ↓reduceIte, WP.spec_ok]
              have hnlw : ¬(body.val.length < width.val * height.val) := by omega
              simp only [hnlw, ↓reduceIte, harea'_v]
          apply WP.spec_bind hnl_spec
          intro nl hnl_v
          step as ⟨ns, hns⟩
          by_cases hwon : nl = area'
          · have hwon_v : nl.val = width.val * height.val := by rw [hwon, harea'_v]
            simp only [hwon, ↓reduceIte, WP.spec_ok, stepConservationSpec, hnotBad]
            refine ⟨hlenPos, ?_⟩
            rw [← hhead_eq, ← hopt]
            dsimp only
            rw [ite_eq_right (by simpa [htb] using hncr), ite_eq_left (by simp [htb]), ite_eq_right hsmax]
            exact ⟨_, rfl, rfl, hns, by dsimp only; exact harea'_v.trans (hwon_v.symm.trans hnl_v), by simp [hwon_v, harea'_v], by simp [hwon_v, harea'_v]⟩
          · have hwon_ne : nl.val ≠ width.val * height.val := by
              rw [← harea'_v]; intro e; exact hwon (UScalar.val_eq_imp _ _ e)
            simp only [hwon, ↓reduceIte, WP.spec_ok, stepConservationSpec, hnotBad]
            refine ⟨hlenPos, ?_⟩
            rw [← hhead_eq, ← hopt]
            dsimp only
            rw [ite_eq_right (by simpa [htb] using hncr), ite_eq_left (by simp [htb]), ite_eq_right hsmax]
            exact ⟨_, rfl, rfl, hns, hnl_v, by simp [hwon_ne], by simp [hwon_ne]⟩

#print axioms stepConservation

abbrev tailVacateLegalProp : Prop :=
  ∀ (body : Slice Pos) (dir : Dir) (food : Pos) (width height : U16) (score : U32) (nh : Pos)
    (h2 : 2 ≤ body.val.length) (hw : 0 < width.val ∧ width.val ≤ 256)
    (hh : 0 < height.val ∧ height.val ≤ 256) (hfit : body.val.length ≤ width.val * height.val)
    (hnh : pureNextHead (body.val[0]'(by omega)) dir width height = some nh)
    (htail : nh = body.val[body.val.length - 1]'(by omega))
    (hnot_food : ¬(nh.x = food.x ∧ nh.y = food.y))
    (hfree : ¬containsRange body nh 0 (body.val.length - 1)),
    step_snake body dir food width height score ⦃ res =>
      ∃ s, res = .Ok s ∧ s.status = .Running ∧ s.ate_food = false ∧
        s.new_len.val = body.val.length ∧ s.score = score ⦄

theorem tailVacateLegal : tailVacateLegalProp := by
  intro body dir food width height score nh h2 hw hh hfit hnh _htail hnot_food hfree
  apply WP.spec_mono (stepConservation body dir food width height score)
  intro res hres
  unfold stepConservationSpec at hres
  have hnotBad : ¬(width.val = 0 ∨ height.val = 0 ∨ 256 < width.val ∨ 256 < height.val ∨
      body.val.length = 0 ∨ width.val * height.val < body.val.length) := by omega
  simp only [hnotBad, ↓reduceIte] at hres
  obtain ⟨hlen, hspec⟩ := hres
  rw [hnh] at hspec
  have hnot_ate : (decide (nh.x = food.x) && decide (nh.y = food.y)) = false := by
    by_cases hx : nh.x = food.x <;> by_cases hy : nh.y = food.y
    · exact absurd ⟨hx, hy⟩ hnot_food
    · simp [hx, hy]
    · simp [hx]
    · simp [hx]
  simp [hnot_ate, hfree] at hspec
  exact hspec

#print axioms tailVacateLegal

abbrev placeFoodHaltsValidAndFreeProp : Prop :=
  ∀ (body : Slice Pos) (width height startX startY : U16),
    place_food body width height startX startY ⦃ res =>
      match res with
      | none => True
      | some p =>
        0 < width.val ∧ width.val ≤ 256 ∧ 0 < height.val ∧ height.val ≤ 256 ∧
        p.x.val < width.val ∧ p.y.val < height.val ∧
        ¬containsRange body p 0 body.val.length ⦄

theorem placeFoodHaltsValidAndFree : placeFoodHaltsValidAndFreeProp := by
  intro body width height startX startY
  unfold place_food
  by_cases hw0 : width = 0#u16
  · subst hw0; simp [WP.spec_ok]
  have hwPos : 0 < width.val := by
    have : width.val ≠ 0 := fun e => hw0 (UScalar.val_eq_imp _ _ e); omega
  simp only [hw0, ↓reduceIte]
  by_cases hh0 : height = 0#u16
  · subst hh0; simp [WP.spec_ok]
  have hhPos : 0 < height.val := by
    have : height.val ≠ 0 := fun e => hh0 (UScalar.val_eq_imp _ _ e); omega
  simp only [hh0, ↓reduceIte]
  by_cases hwHi : 256 < width.val
  · have hwHi' : width > MAX_BOARD_DIM := by unfold MAX_BOARD_DIM; exact hwHi
    simp [hwHi', WP.spec_ok]
  have hwHi' : ¬(width > MAX_BOARD_DIM) := by unfold MAX_BOARD_DIM; exact hwHi
  simp only [hwHi', ↓reduceIte]
  by_cases hhHi : 256 < height.val
  · have hhHi' : height > MAX_BOARD_DIM := by unfold MAX_BOARD_DIM; exact hhHi
    simp [hhHi', WP.spec_ok]
  have hhHi' : ¬(height > MAX_BOARD_DIM) := by unfold MAX_BOARD_DIM; exact hhHi
  simp only [hhHi', ↓reduceIte]
  have hw_le : width.val ≤ 256 := by omega
  have hh_le : height.val ≤ 256 := by omega
  have hw32_v := cast_u16_u32 width
  have hh32_v := cast_u16_u32 height
  dsimp only [lift]
  simp only [bind_ok]
  step as ⟨total, htotal⟩
  have htot_v : total.val = width.val * height.val := by rw [htotal, hw32_v, hh32_v]
  step as ⟨sx16, hsx16⟩
  have hsx_lt : sx16.val < width.val := by rw [hsx16]; exact Nat.mod_lt _ hwPos
  have hsx32_v := cast_u16_u32 sx16
  step as ⟨sy16, hsy16⟩
  have hsy_lt : sy16.val < height.val := by rw [hsy16]; exact Nat.mod_lt _ hhPos
  have hsy32_v := cast_u16_u32 sy16
  step as ⟨rowOff, hrowOff⟩
  have hrow_v : rowOff.val = sy16.val * width.val := by rw [hrowOff, hsy32_v, hw32_v]
  step as ⟨startIdx, hstartIdx⟩
  have hstart_lt : startIdx.val < total.val := by
    rw [hstartIdx, hrow_v, hsx32_v, htot_v]; nlinarith
  unfold place_food_loop
  apply loop.spec_decr_nat (fun st : U32 => total.val - st.val)
    (fun st => st.val ≤ total.val)
  · intro st hst
    unfold place_food_loop.body
    by_cases hlt : st.val < total.val
    · have hlt' : st < total := hlt
      simp only [hlt', ↓reduceIte]
      step as ⟨sum, hsum⟩
      have hidx_spec :
          (if sum >= total then sum - total else Result.ok sum) ⦃ idx => idx.val < total.val ⦄ := by
        by_cases hge : sum.val ≥ total.val
        · have hge' : sum >= total := hge
          simp only [hge', ↓reduceIte]
          step as ⟨idx, hidx⟩
          omega
        · have hge' : ¬(sum >= total) := hge
          simp only [hge', ↓reduceIte, WP.spec_ok]; omega
      apply WP.spec_bind hidx_spec
      intro idx hidx_lt
      step as ⟨cx32, hcx32⟩
      have hcx_lt : cx32.val < width.val := by
        rw [hcx32, hw32_v]; exact Nat.mod_lt _ hwPos
      have hcx16_v := cast_u32_u16 cx32 (by omega)
      dsimp only [lift]
      simp only [bind_ok]
      step as ⟨cy32, hcy32⟩
      have hcy_lt : cy32.val < height.val := by
        rw [hcy32, hw32_v]
        exact Nat.div_lt_of_lt_mul (by rw [← htot_v]; exact hidx_lt)
      have hcy16_v := cast_u32_u16 cy32 (by omega)
      apply WP.spec_bind (contains_pos_spec body { x := UScalar.cast .U16 cx32, y := UScalar.cast .U16 cy32 } (Slice.len body))
      intro hit hhit
      by_cases hb : hit = true
      · subst hb
        simp only [↓reduceIte]
        step as ⟨st1, hst1⟩
        exact ⟨by omega, by omega⟩
      · have hbf : hit = false := by cases hit <;> simp_all
        subst hbf
        simp only [Bool.false_eq_true, ↓reduceIte, WP.spec_ok]
        have hncr : ¬containsRange body { x := UScalar.cast .U16 cx32, y := UScalar.cast .U16 cy32 } 0 body.val.length := by
          intro hc
          have hmin : min (Slice.len body).val body.val.length = body.val.length := Nat.min_self _
          rw [hmin] at hhit
          have := hhit.mpr hc
          cases this
        exact ⟨hwPos, hw_le, hhPos, hh_le, by rw [hcx16_v]; exact hcx_lt,
          by rw [hcy16_v]; exact hcy_lt, hncr⟩
    · have hlt' : ¬(st < total) := hlt
      simp [hlt', WP.spec_ok]
  · exact Nat.zero_le _

#print axioms placeFoodHaltsValidAndFree

private theorem required_ascii_bytes_spec (width height : U16) :
    required_ascii_bytes width height ⦃ opt =>
      match opt with
      | none => width.val = 0 ∨ height.val = 0 ∨ 256 < width.val ∨ 256 < height.val
      | some n => 0 < width.val ∧ width.val ≤ 256 ∧ 0 < height.val ∧ height.val ≤ 256 ∧
          n.val = (height.val + 2) * (width.val + 3) ⦄ := by
  unfold required_ascii_bytes
  by_cases hw0 : width = 0#u16
  · subst hw0; simp [WP.spec_ok]
  have hwPos : 0 < width.val := by
    have : width.val ≠ 0 := fun e => hw0 (UScalar.val_eq_imp _ _ e); omega
  simp only [hw0, ↓reduceIte]
  by_cases hh0 : height = 0#u16
  · subst hh0; simp [WP.spec_ok]
  have hhPos : 0 < height.val := by
    have : height.val ≠ 0 := fun e => hh0 (UScalar.val_eq_imp _ _ e); omega
  simp only [hh0, ↓reduceIte]
  by_cases hwHi : 256 < width.val
  · have hwHi' : width > MAX_BOARD_DIM := by unfold MAX_BOARD_DIM; exact hwHi
    simp [hwHi', WP.spec_ok, hwHi]
  have hwHi' : ¬(width > MAX_BOARD_DIM) := by unfold MAX_BOARD_DIM; exact hwHi
  simp only [hwHi', ↓reduceIte]
  by_cases hhHi : 256 < height.val
  · have hhHi' : height > MAX_BOARD_DIM := by unfold MAX_BOARD_DIM; exact hhHi
    simp [hhHi', WP.spec_ok, hhHi]
  have hhHi' : ¬(height > MAX_BOARD_DIM) := by unfold MAX_BOARD_DIM; exact hhHi
  simp only [hhHi', ↓reduceIte]
  have hw_le : width.val ≤ 256 := by omega
  have hh_le : height.val ≤ 256 := by omega
  have hw_u := cast_u16_usize width hw_le
  have hh_u := cast_u16_usize height hh_le
  have hmax_u := usize_max_ge
  dsimp only [lift]
  simp only [bind_ok]
  step as ⟨rb, hrb⟩
  step as ⟨tr, htr⟩
  have htot_le : tr.val * rb.val ≤ Usize.max := by
    rw [htr, hrb, hh_u, hw_u]
    have hmul_le : (height.val + 2) * (width.val + 3) ≤ 258 * 259 :=
      Nat.mul_le_mul (by omega) (by omega)
    have : 258 * 259 = 66822 := by decide
    have h66822 : 66822 ≤ Usize.max := by
      rcases Usize.bounds_eq with h | h <;>
        simp [h, U32.max, U32.numBits, U64.max, U64.numBits]
    omega
  step as ⟨tot, htot⟩
  exact ⟨hwPos, hw_le, hhPos, hh_le, by rw [htot, htr, hrb, hh_u, hw_u]⟩

private theorem fill_dashes_spec (out : Slice U8) (pos w col : Usize)
    (hbound : pos.val + (w.val - col.val) ≤ out.val.length) (hcol : col.val ≤ w.val) :
    render_ascii_loop0 out pos w col ⦃ p =>
      p.1.val.length = out.val.length ∧ p.2.val = pos.val + (w.val - col.val) ⦄ := by
  unfold render_ascii_loop0
  apply loop.spec_decr_nat (fun s : Slice U8 × Usize × Usize => w.val - s.2.2.val)
    (fun s => s.1.val.length = out.val.length ∧ s.2.2.val ≤ w.val ∧
      s.2.1.val + (w.val - s.2.2.val) = pos.val + (w.val - col.val))
  · rintro ⟨cur, cpos, c⟩ ⟨hlen, hcw, hsum⟩
    dsimp only at hlen hcw hsum ⊢
    unfold render_ascii_loop0.body
    by_cases hlt : c.val < w.val
    · have hlt' : c < w := hlt
      simp only [hlt', ↓reduceIte]
      have hidx : cpos.val < cur.val.length := by omega
      step as ⟨cur', hcur'⟩
      step as ⟨cpos1, hcpos1⟩
      step as ⟨c1, hc1⟩
      exact ⟨by simp [hcur', Slice.set_length, hlen], by omega, by omega, by omega⟩
    · have hlt' : ¬(c < w) := hlt
      simp only [hlt', ↓reduceIte, WP.spec_ok]
      exact ⟨hlen, by omega⟩
  · exact ⟨rfl, hcol, rfl⟩

private theorem fill_dashes2_spec (out : Slice U8) (pos w col : Usize)
    (hbound : pos.val + (w.val - col.val) ≤ out.val.length) (hcol : col.val ≤ w.val) :
    render_ascii_loop2 out pos w col ⦃ p =>
      p.1.val.length = out.val.length ∧ p.2.val = pos.val + (w.val - col.val) ⦄ := by
  unfold render_ascii_loop2
  apply loop.spec_decr_nat (fun s : Slice U8 × Usize × Usize => w.val - s.2.2.val)
    (fun s => s.1.val.length = out.val.length ∧ s.2.2.val ≤ w.val ∧
      s.2.1.val + (w.val - s.2.2.val) = pos.val + (w.val - col.val))
  · rintro ⟨cur, cpos, c⟩ ⟨hlen, hcw, hsum⟩
    dsimp only at hlen hcw hsum ⊢
    unfold render_ascii_loop2.body
    by_cases hlt : c.val < w.val
    · have hlt' : c < w := hlt
      simp only [hlt', ↓reduceIte]
      have hidx : cpos.val < cur.val.length := by omega
      step as ⟨cur', hcur'⟩
      step as ⟨cpos1, hcpos1⟩
      step as ⟨c1, hc1⟩
      exact ⟨by simp [hcur', Slice.set_length, hlen], by omega, by omega, by omega⟩
    · have hlt' : ¬(c < w) := hlt
      simp only [hlt', ↓reduceIte, WP.spec_ok]
      exact ⟨hlen, by omega⟩
  · exact ⟨rfl, hcol, rfl⟩

private theorem render_row_cells_spec (body : Slice Pos) (food : Pos) (out : Slice U8)
    (pos w y x : Usize)
    (hbound : pos.val + (w.val - x.val) ≤ out.val.length) (hx : x.val ≤ w.val) :
    render_ascii_loop1_loop0 body food out pos w y x ⦃ p =>
      p.2.1.val.length = out.val.length ∧ p.2.2.val = pos.val + (w.val - x.val) ⦄ := by
  unfold render_ascii_loop1_loop0
  apply loop.spec_decr_nat (fun s : Pos × Slice U8 × Usize × Usize => w.val - s.2.2.2.val)
    (fun s => s.2.1.val.length = out.val.length ∧ s.2.2.2.val ≤ w.val ∧
      s.2.2.1.val + (w.val - s.2.2.2.val) = pos.val + (w.val - x.val))
  · rintro ⟨f, cur, cpos, cx⟩ ⟨hlen, hcxw, hsum⟩
    dsimp only at hlen hcxw hsum ⊢
    unfold render_ascii_loop1_loop0.body
    by_cases hlt : cx.val < w.val
    · have hlt' : cx < w := hlt
      simp only [hlt', ↓reduceIte]
      dsimp only [lift]
      simp only [bind_ok]
      have hch : ∃ ch_out : Pos × U8, True := ⟨(f, 32#u8), trivial⟩
      have hbody_ch :
          (let b := (Slice.len body > 0#usize)
           if b then do
             let p ← Slice.index_usize body 0#usize
             if p.x = UScalar.cast .U16 cx then
               if p.y = UScalar.cast .U16 y then Result.ok (f, 64#u8)
               else do
                 let b1 ← contains_pos body { x := UScalar.cast .U16 cx, y := UScalar.cast .U16 y } (Slice.len body)
                 if b1 then Result.ok (f, 111#u8)
                 else do
                   let i3 ← if f.x = UScalar.cast .U16 cx then if f.y = UScalar.cast .U16 y then Result.ok 42#u8 else Result.ok 32#u8 else Result.ok 32#u8
                   Result.ok (f, i3)
             else do
               let b1 ← contains_pos body { x := UScalar.cast .U16 cx, y := UScalar.cast .U16 y } (Slice.len body)
               if b1 then Result.ok (f, 111#u8)
               else do
                 let i3 ← if f.x = UScalar.cast .U16 cx then if f.y = UScalar.cast .U16 y then Result.ok 42#u8 else Result.ok 32#u8 else Result.ok 32#u8
                 Result.ok (f, i3)
           else do
             let b1 ← contains_pos body { x := UScalar.cast .U16 cx, y := UScalar.cast .U16 y } (Slice.len body)
             if b1 then Result.ok (f, 111#u8)
             else do
               let i3 ← if f.x = UScalar.cast .U16 cx then if f.y = UScalar.cast .U16 y then Result.ok 42#u8 else Result.ok 32#u8 else Result.ok 32#u8
               Result.ok (f, i3)) ⦃ _ => True ⦄ := by
        have hfb : ∀ c, (contains_pos body c (Slice.len body) >>= fun b1 =>
            if b1 then Result.ok (f, 111#u8)
            else (if f.x = c.x then if f.y = c.y then Result.ok 42#u8 else Result.ok 32#u8 else Result.ok 32#u8) >>= fun i3 =>
              Result.ok (f, i3)) ⦃ _ => True ⦄ := by
          intro c
          apply WP.spec_bind (contains_pos_spec body c (Slice.len body))
          intro b1 _
          cases b1
          · by_cases hx1 : f.x = c.x <;> by_cases hy1 : f.y = c.y <;> simp [hx1, hy1, WP.spec_ok]
          · simp [WP.spec_ok]
        by_cases hne : Slice.len body > 0#usize
        · have h0 : 0 < body.val.length := hne
          simp only [hne, ↓reduceIte]
          step as ⟨p, _⟩
          by_cases px : p.x = UScalar.cast .U16 cx
          · by_cases py : p.y = UScalar.cast .U16 y
            · simp [px, py, WP.spec_ok]
            · simp only [px, py, ↓reduceIte]; exact hfb _
          · simp only [px, ↓reduceIte]; exact hfb _
        · simp only [hne, ↓reduceIte]; exact hfb _
      apply WP.spec_bind hbody_ch
      rintro ⟨f1, ch⟩ _
      have hidx : cpos.val < cur.val.length := by omega
      step as ⟨cur', hcur'⟩
      step as ⟨cpos1, hcpos1⟩
      step as ⟨cx1, hcx1⟩
      exact ⟨by simp [hcur', Slice.set_length, hlen], by omega, by omega, by omega⟩
    · have hlt' : ¬(cx < w) := hlt
      simp only [hlt', ↓reduceIte, WP.spec_ok]
      exact ⟨hlen, by omega⟩
  · exact ⟨rfl, hx, rfl⟩

private theorem render_rows_spec (body : Slice Pos) (food : Pos) (out : Slice U8)
    (pos w h y : Usize)
    (hbound : pos.val + (h.val - y.val) * (w.val + 3) ≤ out.val.length)
    (hy : y.val ≤ h.val) :
    render_ascii_loop1 body food out pos w h y ⦃ p =>
      p.1.val.length = out.val.length ∧ p.2.val = pos.val + (h.val - y.val) * (w.val + 3) ⦄ := by
  unfold render_ascii_loop1
  apply loop.spec_decr_nat (fun s : Pos × Slice U8 × Usize × Usize => h.val - s.2.2.2.val)
    (fun s => s.2.1.val.length = out.val.length ∧ s.2.2.2.val ≤ h.val ∧
      s.2.2.1.val + (h.val - s.2.2.2.val) * (w.val + 3) = pos.val + (h.val - y.val) * (w.val + 3))
  · rintro ⟨f, cur, cpos, cy⟩ ⟨hlen, hcyh, hsum⟩
    dsimp only at hlen hcyh hsum ⊢
    unfold render_ascii_loop1.body
    by_cases hlt : cy.val < h.val
    · have hlt' : cy < h := hlt
      simp only [hlt', ↓reduceIte]
      have hmul_pos : 1 * (w.val + 3) ≤ (h.val - cy.val) * (w.val + 3) :=
        Nat.mul_le_mul_right _ (by omega)
      have hidx0 : cpos.val < cur.val.length := by omega
      step as ⟨s0, hs0⟩
      step as ⟨pos1, hpos1⟩
      apply WP.spec_bind (render_row_cells_spec body f s0 pos1 w cy 0#usize (by
        have hlen_s0 : s0.val.length = cur.val.length := by
          change s0.length = cur.length; simp [hs0, Slice.set_length]
        have h0u : (0#usize).val = 0 := rfl
        rw [hlen_s0, h0u]; omega) (Nat.zero_le _))
      rintro ⟨f1, out1, pos2⟩ ⟨hout1, hpos2⟩
      have hidx1 : pos2.val < out1.val.length := by
        have h0u : (0#usize).val = 0 := rfl
        have hlen_s0 : s0.val.length = cur.val.length := by
          change s0.length = cur.length; simp [hs0, Slice.set_length]
        dsimp only at hout1 hpos2; rw [h0u] at hpos2; omega
      step as ⟨out2, hout2⟩
      step as ⟨pos3, hpos3⟩
      have hidx2 : pos3.val < out2.val.length := by
        have hlen_o2 : out2.val.length = out1.val.length := by
          change out2.length = out1.length; simp [hout2, Slice.set_length]
        have h0u : (0#usize).val = 0 := rfl
        have hlen_s0 : s0.val.length = cur.val.length := by
          change s0.length = cur.length; simp [hs0, Slice.set_length]
        dsimp only at hout1 hpos2; rw [h0u] at hpos2; omega
      step as ⟨s1, hs1⟩
      step as ⟨pos4, hpos4⟩
      step as ⟨cy1, hcy1⟩
      have hlen_s1 : s1.val.length = out.val.length := by
        change s1.length = out.length
        dsimp only at hout1
        simp [hs1, hout2, hout1, hs0, Slice.set_length, hlen]
      refine ⟨hlen_s1, by omega, ?_, by omega⟩
      have h0u : (0#usize).val = 0 := rfl
      dsimp only at hpos2; rw [h0u] at hpos2
      have hcy1_eq : cy1.val = cy.val + 1 := hcy1
      have hstep_mul : (h.val - cy1.val) * (w.val + 3) + (w.val + 3) = (h.val - cy.val) * (w.val + 3) := by
        have : h.val - cy.val = (h.val - cy1.val) + 1 := by omega
        rw [this, Nat.add_mul, Nat.one_mul]
      omega
    · have hlt' : ¬(cy < h) := hlt
      simp only [hlt', ↓reduceIte, WP.spec_ok]
      have heq0 : h.val - cy.val = 0 := by omega
      rw [heq0] at hsum
      exact ⟨hlen, by omega⟩
  · exact ⟨rfl, hy, rfl⟩

abbrev renderAsciiSafeProp : Prop :=
  ∀ (width height : U16) (body : Slice Pos) (food : Pos) (out : Slice U8),
    render_ascii width height body food out ⦃ pair =>
      pair.2.val.length = out.val.length ∧
      if width.val = 0 ∨ height.val = 0 ∨ 256 < width.val ∨ 256 < height.val then
        pair.1 = .Err 1#u8
      else if out.val.length < (height.val + 2) * (width.val + 3) then
        pair.1 = .Err 2#u8
      else
        ∃ n, pair.1 = .Ok n ∧ n.val = (height.val + 2) * (width.val + 3) ⦄

theorem renderAsciiSafe : renderAsciiSafeProp := by
  intro width height body food out
  unfold render_ascii
  apply WP.spec_bind (required_ascii_bytes_spec width height)
  intro opt hopt
  cases opt with
  | none =>
    simp only [WP.spec_ok]
    exact ⟨trivial, by simp [hopt]⟩
  | some need =>
    obtain ⟨hwPos, hwLe, hhPos, hhLe, hneed⟩ := hopt
    have hnotBad : ¬(width.val = 0 ∨ height.val = 0 ∨ 256 < width.val ∨ 256 < height.val) := by omega
    by_cases hshort : out.val.length < need.val
    · have hshort' : Slice.len out < need := hshort
      simp only [hshort', ↓reduceIte, WP.spec_ok]
      have : out.val.length < (height.val + 2) * (width.val + 3) := by omega
      exact ⟨trivial, by simp [hnotBad, this]⟩
    · have hshort' : ¬(Slice.len out < need) := hshort
      have hge : (height.val + 2) * (width.val + 3) ≤ out.val.length := by omega
      have hnotShort : ¬(out.val.length < (height.val + 2) * (width.val + 3)) := by omega
      simp only [hshort', ↓reduceIte]
      have hw_u := cast_u16_usize width hwLe
      have hh_u := cast_u16_usize height hhLe
      have h0u : (0#usize).val = 0 := rfl
      dsimp only [lift]
      simp only [bind_ok]
      have hmin_len : 2 * (width.val + 3) ≤ out.val.length := by nlinarith
      step as ⟨s0, hs0⟩
      have hlen_s0 : s0.val.length = out.val.length := by
        change s0.length = out.length; simp [hs0, Slice.set_length]
      step as ⟨p0, hp0⟩
      apply WP.spec_bind (fill_dashes_spec s0 p0 (UScalar.cast .Usize width) 0#usize (by
        rw [hlen_s0, hp0, hw_u, h0u]; omega) (Nat.zero_le _))
      rintro ⟨out1, pos1⟩ ⟨hout1, hpos1⟩
      dsimp only at hout1 hpos1
      rw [h0u] at hpos1
      have hlen_o1 : out1.val.length = out.val.length := by rw [hout1, hlen_s0]
      step as ⟨out2, hout2⟩
      step as ⟨pos2, hpos2⟩
      step as ⟨s1, hs1⟩
      step as ⟨pos3, hpos3⟩
      have hpos3_eq : pos3.val = width.val + 3 := by rw [hpos3, hpos2, hpos1, hp0, hw_u]; omega
      have hlen_s1 : s1.val.length = out.val.length := by
        change s1.length = out.length; simp [hs1, hout2, Slice.set_length, hlen_o1]
      have hrows_bound : pos3.val + (UScalar.cast .Usize height).val * ((UScalar.cast .Usize width).val + 3) ≤ s1.val.length := by
        rw [hlen_s1, hpos3_eq, hw_u, hh_u]; nlinarith
      apply WP.spec_bind (render_rows_spec body food s1 pos3 (UScalar.cast .Usize width) (UScalar.cast .Usize height) 0#usize hrows_bound (Nat.zero_le _))
      rintro ⟨out3, pos4⟩ ⟨hout3, hpos4⟩
      dsimp only at hout3 hpos4
      rw [h0u] at hpos4
      have htail_pos : pos4.val = (height.val + 1) * (width.val + 3) := by
        rw [hpos4, hpos3_eq, hw_u, hh_u, Nat.sub_zero]; ring
      have hlen3 : out3.val.length = out.val.length := by rw [hout3, hlen_s1]
      have hrem_ge : width.val + 3 ≤ out.val.length - pos4.val := by
        rw [htail_pos]
        have hneed_split : (height.val + 2) * (width.val + 3) = (height.val + 1) * (width.val + 3) + (width.val + 3) := by ring
        omega
      have hidx_s2 : pos4.val < out3.val.length := by omega
      step as ⟨s2, hs2⟩
      step as ⟨pos5, hpos5⟩
      have hlen_s2 : s2.val.length = out.val.length := by
        change s2.length = out.length; simp [hs2, Slice.set_length, hlen3]
      apply WP.spec_bind (fill_dashes2_spec s2 pos5 (UScalar.cast .Usize width) 0#usize (by
        rw [hlen_s2, hpos5, hw_u, h0u]; omega) (Nat.zero_le _))
      rintro ⟨out4, pos6⟩ ⟨hout4, hpos6⟩
      dsimp only at hout4 hpos6
      rw [h0u] at hpos6
      have hlen4 : out4.val.length = out.val.length := by rw [hout4, hlen_s2]
      have hidx_o5 : pos6.val < out4.val.length := by omega
      step as ⟨out5, hout5⟩
      step as ⟨pos7, hpos7⟩
      have hlen5 : out5.val.length = out.val.length := by
        change out5.length = out.length; simp [hout5, Slice.set_length, hlen4]
      have hidx_o6 : pos7.val < out5.val.length := by omega
      step as ⟨out6, hout6⟩
      step as ⟨pos8, hpos8⟩
      refine ⟨by change out6.length = out.length; simp [hout6, Slice.set_length, hlen5], ?_⟩
      simp only [hnotBad, hnotShort, ↓reduceIte]
      exact ⟨pos8, rfl, by rw [hpos8, hpos7, hpos6, hpos5, htail_pos, hw_u, Nat.sub_zero]; ring⟩

#print axioms renderAsciiSafe

end Snake
