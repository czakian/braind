import DecideVerify

open Aeneas Aeneas.Std kernels

namespace Verify

set_option linter.unusedSimpArgs false

def sig0Nat : triage.Signal → Nat
  | .Known v => v.val
  | .Absent => 0
  | .Unknown => 0

def missingBitNat : triage.Signal → Nat
  | .Known _ => 0
  | .Absent => 1
  | .Unknown => 1

def signalValid : triage.Signal → Bool
  | .Known v => decide (v.val ≤ 10000)
  | .Absent => true
  | .Unknown => true

def specValidate (inp : triage.TriageKernelInput) : Option U8 :=
  if !signalValid inp.non_vacuous then some 1#u8
  else if !signalValid inp.postcond_rejects_trivial then some 1#u8
  else if !signalValid inp.has_exec_oracle then some 1#u8
  else if !signalValid inp.has_metamorphic then some 1#u8
  else if !signalValid inp.payoff_elision then some 1#u8
  else if !signalValid inp.payoff_halting then some 1#u8
  else if !signalValid inp.payoff_retry then some 1#u8
  else if !signalValid inp.payoff_fast_path then some 1#u8
  else if !signalValid inp.payoff_upstream then some 1#u8
  else if !signalValid inp.blast_radius then some 1#u8
  else none

def fanInFactorNat : triage.ObsU32 → Nat
  | .Incomplete => 5000
  | .Complete n =>
    if n.val = 0 then 2500
    else if n.val = 1 then 5000
    else if n.val ≤ 3 then 7500
    else 10000

def wavg2Nat (a wa b wb : Nat) : Nat := (a * wa + b * wb) / (wa + wb)
def wavg3Nat (a wa b wb c wc : Nat) : Nat := (a * wa + b * wb + c * wc) / (wa + wb + wc)
def mulBpNat (x y : Nat) : Nat := (x * y) / 10000

/-! An unanswered signal (`Absent` or `Unknown`) is not a zero: it contributes no
term to a weighted mean, and a score whose dominant signal is unanswered is
unassessed. -/

def answered : triage.Signal → Bool
  | .Known _ => true
  | .Absent => false
  | .Unknown => false

/-- The `(value, weight)` terms a signal contributes to a weighted mean. -/
def term (s : triage.Signal) (w : Nat) : List (Nat × Nat) :=
  match s with
  | .Known v => [(v.val, w)]
  | .Absent => []
  | .Unknown => []

def meanNat (terms : List (Nat × Nat)) : Nat :=
  (terms.map fun t => t.1 * t.2).sum / (terms.map Prod.snd).sum

def scoreNat : triage.ScoreOut → Option Nat
  | .Unassessed => none
  | .Assessed v => some v.val

def aeneasWant (inp : triage.TriageKernelInput) : Option Nat :=
  match inp.coverage with
  | .Unknown => none
  | .Blocked => some 0
  | .SupportedConfirmed =>
    some (meanNat ((10000, 2) ::
      (term inp.non_vacuous 1 ++ term inp.postcond_rejects_trivial 1)))

def elisionWant (inp : triage.TriageKernelInput) : Option Nat :=
  if !inp.checks.opt_elision_complete then none
  else if !inp.checks.surviving_opt_any then some 0
  else if !answered inp.payoff_elision then none
  else some (mulBpNat
    (meanNat ((10000, 1) :: (term inp.payoff_elision 6 ++ term inp.blast_radius 3)))
    (fanInFactorNat inp.fan_in_obs))

def haltingWant (inp : triage.TriageKernelInput) : Option Nat :=
  match inp.loop_obs with
  | .Incomplete => none
  | .Complete hasLoops isRec =>
    if !hasLoops && !isRec then some 0
    else if !answered inp.payoff_halting then none
    else some (mulBpNat
      (meanNat ((10000, 1) :: (term inp.payoff_halting 6 ++ term inp.blast_radius 3)))
      (fanInFactorNat inp.fan_in_obs))

def retryWant (inp : triage.TriageKernelInput) : Option Nat :=
  if !answered inp.payoff_retry then none
  else some (meanNat (term inp.payoff_retry 7 ++ term inp.blast_radius 3))

def upstackWant (inp : triage.TriageKernelInput) : Option Nat :=
  match inp.fan_in_obs with
  | .Incomplete => none
  | .Complete _ =>
    if !answered inp.payoff_fast_path && !answered inp.payoff_upstream then none
    else some (mulBpNat
      (meanNat (term inp.payoff_fast_path 5 ++ term inp.payoff_upstream 5))
      (fanInFactorNat inp.fan_in_obs))

/-- The larger of the answered oracle and metamorphic signals, if any. -/
def propWant (inp : triage.TriageKernelInput) : Option Nat :=
  ((term inp.has_exec_oracle 1 ++ term inp.has_metamorphic 1).map Prod.fst).max?

def kaniWant (inp : triage.TriageKernelInput) : Option Nat :=
  match inp.coverage with
  | .Unknown => none
  | .SupportedConfirmed | .Blocked =>
    if inp.mut_rec_contract || inp.has_dyn then some 2500
    else if !inp.checks.mir_complete then none
    else
      let base := if inp.checks.known_any || inp.has_unsafe_body then 10000 else 5000
      some (meanNat ((base, 6) :: term inp.blast_radius 4))

def specEvalV2 (inp : triage.TriageKernelInput) (out : triage.TriageKernelOut) : Prop :=
  scoreNat out.aeneas_fit = aeneasWant inp ∧
  scoreNat out.check_elision_payoff = elisionWant inp ∧
  scoreNat out.halting_payoff = haltingWant inp ∧
  scoreNat out.envelope_retry_payoff = retryWant inp ∧
  scoreNat out.upstack_refinement_payoff = upstackWant inp ∧
  scoreNat out.proptest_fit = propWant inp ∧
  scoreNat out.kani_fit = kaniWant inp ∧
  out.fan_in_unknown = (match inp.fan_in_obs with | .Incomplete => true | .Complete _ => false) ∧
  out.missing_count.val =
    missingBitNat inp.non_vacuous + missingBitNat inp.postcond_rejects_trivial +
    missingBitNat inp.has_exec_oracle + missingBitNat inp.has_metamorphic +
    missingBitNat inp.payoff_elision + missingBitNat inp.payoff_halting +
    missingBitNat inp.payoff_retry + missingBitNat inp.payoff_fast_path +
    missingBitNat inp.payoff_upstream + missingBitNat inp.blast_radius

/-- The weight `known_weight` returns: zero for an unanswered signal. -/
private def weightNat (s : triage.Signal) (w : Nat) : Nat := if answered s then w else 0

private theorem weightNat_le (s : triage.Signal) (w : Nat) : weightNat s w ≤ w := by
  unfold weightNat; split <;> omega

private theorem is_known_eq (s : triage.Signal) : triage.is_known s = .ok (answered s) := by
  cases s <;> rfl

private theorem known_weight_eq (s : triage.Signal) (w : U16) :
    ∃ r : U16, triage.known_weight s w = .ok r ∧ r.val = weightNat s w.val := by
  cases s with
  | Absent => exact ⟨0#u16, rfl, rfl⟩
  | Unknown => exact ⟨0#u16, rfl, rfl⟩
  | Known _ => exact ⟨w, rfl, rfl⟩

/-! The kernel writes each mean with zero weights for unanswered signals; these
identify that arithmetic with the mean over the answered terms. -/

private theorem wavg3_mean (a wa : Nat) (s t : triage.Signal) (wb wc : Nat) :
    wavg3Nat a wa (sig0Nat s) (weightNat s wb) (sig0Nat t) (weightNat t wc) =
      meanNat ((a, wa) :: (term s wb ++ term t wc)) := by
  cases s <;> cases t <;>
    simp [wavg3Nat, meanNat, term, weightNat, answered, sig0Nat, Nat.add_assoc]

private theorem wavg3_mean_known (a wa wb : Nat) (s t : triage.Signal) (wc : Nat)
    (hs : answered s = true) :
    wavg3Nat a wa (sig0Nat s) wb (sig0Nat t) (weightNat t wc) =
      meanNat ((a, wa) :: (term s wb ++ term t wc)) := by
  have h : weightNat s wb = wb := by simp [weightNat, hs]
  rw [← wavg3_mean, h]

private theorem wavg2_mean_base (a wa : Nat) (t : triage.Signal) (wb : Nat) :
    wavg2Nat a wa (sig0Nat t) (weightNat t wb) = meanNat ((a, wa) :: term t wb) := by
  cases t <;> simp [wavg2Nat, meanNat, term, weightNat, answered, sig0Nat]

private theorem wavg2_mean (s t : triage.Signal) (wa wb : Nat) :
    wavg2Nat (sig0Nat s) (weightNat s wa) (sig0Nat t) (weightNat t wb) =
      meanNat (term s wa ++ term t wb) := by
  cases s <;> cases t <;> simp [wavg2Nat, meanNat, term, weightNat, answered, sig0Nat]

private theorem wavg2_mean_known (s t : triage.Signal) (wa wb : Nat) (hs : answered s = true) :
    wavg2Nat (sig0Nat s) wa (sig0Nat t) (weightNat t wb) = meanNat (term s wa ++ term t wb) := by
  have h : weightNat s wa = wa := by simp [weightNat, hs]
  rw [← wavg2_mean, h]

private theorem propWant_eq (inp : triage.TriageKernelInput) :
    propWant inp =
      if answered inp.has_exec_oracle || answered inp.has_metamorphic then
        some (max (sig0Nat inp.has_exec_oracle) (sig0Nat inp.has_metamorphic))
      else none := by
  unfold propWant
  cases inp.has_exec_oracle <;> cases inp.has_metamorphic <;>
    simp [term, answered, sig0Nat, List.max?_cons]

private theorem validate_signal_eq (s : triage.Signal) :
    triage.validate_signal s =
      .ok (if signalValid s then .Ok () else .Err 1#u8) := by
  cases s with
  | Absent => simp [triage.validate_signal, signalValid]
  | Unknown => simp [triage.validate_signal, signalValid]
  | Known v =>
    unfold triage.validate_signal signalValid
    by_cases h : v.val ≤ 10000
    · have hng : ¬v > 10000#u16 := by change ¬10000 < v.val; omega
      simp [h, hng]
    · have hg : v > 10000#u16 := by change 10000 < v.val; omega
      simp [h, hg]

private theorem sig0_eq (s : triage.Signal) :
    ∃ r : U16, triage.sig0 s = .ok r ∧ r.val = sig0Nat s := by
  cases s with
  | Absent => exact ⟨0#u16, rfl, rfl⟩
  | Unknown => exact ⟨0#u16, rfl, rfl⟩
  | Known v => exact ⟨v, rfl, rfl⟩

private theorem missing_bit_eq (s : triage.Signal) :
    ∃ r : U8, triage.missing_bit s = .ok r ∧ r.val = missingBitNat s := by
  cases s with
  | Absent => exact ⟨1#u8, rfl, rfl⟩
  | Unknown => exact ⟨1#u8, rfl, rfl⟩
  | Known _ => exact ⟨0#u8, rfl, rfl⟩

private theorem sig0_le_of_valid (s : triage.Signal) (hv : signalValid s = true) :
    sig0Nat s ≤ 10000 := by
  cases s with
  | Absent => simp [sig0Nat]
  | Unknown => simp [sig0Nat]
  | Known v =>
    simp only [signalValid, decide_eq_true_eq] at hv
    simp [sig0Nat, hv]

private theorem fan_in_eq (f : triage.ObsU32) :
    ∃ r : U16, triage.fan_in_factor_bp f = .ok r ∧ r.val = fanInFactorNat f := by
  cases f with
  | Incomplete => exact ⟨5000#u16, rfl, rfl⟩
  | Complete n =>
    unfold triage.fan_in_factor_bp fanInFactorNat
    by_cases h0 : n = 0#u32
    · subst h0; exact ⟨2500#u16, by simp, by simp⟩
    · have h0v : n.val ≠ 0 := fun e => h0 (UScalar.val_eq_imp _ _ e)
      by_cases h1 : n = 1#u32
      · subst h1; exact ⟨5000#u16, by simp, by simp⟩
      · have h1v : n.val ≠ 1 := fun e => h1 (UScalar.val_eq_imp _ _ e)
        by_cases h3 : n ≤ 3#u32
        · have h3v : n.val ≤ 3 := h3
          exact ⟨7500#u16, by simp [h0, h1, h3], by simp [h0v, h1v, h3v]⟩
        · have h3v : ¬n.val ≤ 3 := h3
          exact ⟨10000#u16, by simp [h0, h1, h3], by simp [h0v, h1v, h3v]⟩

private theorem fan_in_bounds (f : triage.ObsU32) :
    2500 ≤ fanInFactorNat f ∧ fanInFactorNat f ≤ 10000 := by
  cases f with
  | Incomplete => simp [fanInFactorNat]
  | Complete n =>
    unfold fanInFactorNat
    by_cases h0 : n.val = 0
    · simp only [h0, ↓reduceIte]; decide
    · by_cases h1 : n.val = 1
      · simp only [h0, h1, ↓reduceIte]; decide
      · by_cases h3 : n.val ≤ 3
        · simp only [h0, h1, h3, ↓reduceIte]; decide
        · simp only [h0, h1, h3, ↓reduceIte]; decide

private theorem wavg2_spec (a wa b wb : U16)
    (ha : a.val ≤ 10000) (hb : b.val ≤ 10000)
    (hw : wa.val + wb.val > 0) (hw_cap : wa.val + wb.val ≤ 100) :
    triage.wavg2 a wa b wb ⦃ r =>
      r.val = wavg2Nat a.val wa.val b.val wb.val ∧ r.val ≤ 10000 ⦄ := by
  unfold triage.wavg2 wavg2Nat
  obtain ⟨a32, ha_eq, ha_v⟩ := cast_u16_u32 a
  obtain ⟨wa32, hwa_eq, hwa_v⟩ := cast_u16_u32 wa
  obtain ⟨b32, hb_eq, hb_v⟩ := cast_u16_u32 b
  obtain ⟨wb32, hwb_eq, hwb_v⟩ := cast_u16_u32 wb
  rw [ha_eq, hwa_eq, hb_eq, hwb_eq]
  dsimp only [lift]
  simp only [bind_ok]
  step as ⟨p1, hp1⟩
  step as ⟨p2, hp2⟩
  step as ⟨num, hnum⟩
  step as ⟨den, hden⟩
  step as ⟨q, hq⟩
  have hle : (a.val * wa.val + b.val * wb.val) / (wa.val + wb.val) ≤ 10000 := by
    apply Nat.div_le_of_le_mul; nlinarith
  have hqv : q.val = (a.val * wa.val + b.val * wb.val) / (wa.val + wb.val) := by
    rw [hq, hnum, hden, hp1, hp2, ha_v, hwa_v, hb_v, hwb_v]
  rw [cast_u32_u16 q (by omega), hqv]
  exact ⟨rfl, hle⟩

private theorem wavg3_spec (a wa b wb c wc : U16)
    (ha : a.val ≤ 10000) (hb : b.val ≤ 10000) (hc : c.val ≤ 10000)
    (hw : wa.val + wb.val + wc.val > 0) (hw_cap : wa.val + wb.val + wc.val ≤ 100) :
    triage.wavg3 a wa b wb c wc ⦃ r =>
      r.val = wavg3Nat a.val wa.val b.val wb.val c.val wc.val ∧ r.val ≤ 10000 ⦄ := by
  unfold triage.wavg3 wavg3Nat
  obtain ⟨a32, ha_eq, ha_v⟩ := cast_u16_u32 a
  obtain ⟨wa32, hwa_eq, hwa_v⟩ := cast_u16_u32 wa
  obtain ⟨b32, hb_eq, hb_v⟩ := cast_u16_u32 b
  obtain ⟨wb32, hwb_eq, hwb_v⟩ := cast_u16_u32 wb
  obtain ⟨c32, hc_eq, hc_v⟩ := cast_u16_u32 c
  obtain ⟨wc32, hwc_eq, hwc_v⟩ := cast_u16_u32 wc
  rw [ha_eq, hwa_eq, hb_eq, hwb_eq, hc_eq, hwc_eq]
  dsimp only [lift]
  simp only [bind_ok]
  step as ⟨p1, hp1⟩
  step as ⟨p2, hp2⟩
  step as ⟨s12, hs12⟩
  step as ⟨p3, hp3⟩
  step as ⟨num, hnum⟩
  step as ⟨d12, hd12⟩
  step as ⟨den, hden⟩
  step as ⟨q, hq⟩
  have hle : (a.val * wa.val + b.val * wb.val + c.val * wc.val) / (wa.val + wb.val + wc.val) ≤ 10000 := by
    apply Nat.div_le_of_le_mul; nlinarith
  have hqv : q.val = (a.val * wa.val + b.val * wb.val + c.val * wc.val) / (wa.val + wb.val + wc.val) := by
    rw [hq, hnum, hden, hs12, hd12, hp1, hp2, hp3, ha_v, hwa_v, hb_v, hwb_v, hc_v, hwc_v]
  rw [cast_u32_u16 q (by omega), hqv]
  exact ⟨rfl, hle⟩

private theorem mul_bp_spec (x y : U16) (hx : x.val ≤ 10000) (hy : y.val ≤ 10000) :
    triage.mul_bp x y ⦃ r =>
      r.val = mulBpNat x.val y.val ∧ r.val ≤ 10000 ⦄ := by
  unfold triage.mul_bp mulBpNat
  obtain ⟨x32, hx_eq, hx_v⟩ := cast_u16_u32 x
  obtain ⟨y32, hy_eq, hy_v⟩ := cast_u16_u32 y
  rw [hx_eq, hy_eq]
  dsimp only [lift]
  simp only [bind_ok]
  step as ⟨p, hp⟩
  step as ⟨q, hq⟩
  have hle : (x.val * y.val) / 10000 ≤ 10000 := by
    apply Nat.div_le_of_le_mul; nlinarith
  have hqv : q.val = (x.val * y.val) / 10000 := by rw [hq, hp, hx_v, hy_v]
  rw [cast_u32_u16 q (by omega), hqv]
  exact ⟨rfl, hle⟩

abbrev hasAnyCheckIffProp : Prop :=
  ∀ (d o b p u x : U32),
    triage.has_any_check_counts d o b p u x ⦃ r =>
      r = false ↔ (d.val = 0 ∧ o.val = 0 ∧ b.val = 0 ∧ p.val = 0 ∧ u.val = 0 ∧ x.val = 0) ⦄

theorem hasAnyCheckIff : hasAnyCheckIffProp := by
  intro d o b p u x
  unfold triage.has_any_check_counts
  by_cases hd : d = 0#u32
  · subst hd
    by_cases ho : o = 0#u32
    · subst ho
      by_cases hb : b = 0#u32
      · subst hb
        by_cases hp : p = 0#u32
        · subst hp
          by_cases hu : u = 0#u32
          · subst hu
            by_cases hx : x = 0#u32
            · subst hx; simp [WP.spec_ok]
            · have hxv : x.val ≠ 0 := fun e => hx (UScalar.val_eq_imp _ _ e)
              simp [hx, hxv, WP.spec_ok]
          · have huv : u.val ≠ 0 := fun e => hu (UScalar.val_eq_imp _ _ e)
            simp [hu, huv, WP.spec_ok]
        · have hpv : p.val ≠ 0 := fun e => hp (UScalar.val_eq_imp _ _ e)
          simp [hp, hpv, WP.spec_ok]
      · have hbv : b.val ≠ 0 := fun e => hb (UScalar.val_eq_imp _ _ e)
        simp [hb, hbv, WP.spec_ok]
    · have hov : o.val ≠ 0 := fun e => ho (UScalar.val_eq_imp _ _ e)
      simp [ho, hov, WP.spec_ok]
  · have hdv : d.val ≠ 0 := fun e => hd (UScalar.val_eq_imp _ _ e)
    simp [hd, hdv, WP.spec_ok]

#print axioms hasAnyCheckIff

abbrev triageEvalV2Prop : Prop :=
  ∀ (inp : triage.TriageKernelInput),
    triage.eval_triage_v2 inp ⦃ res =>
      match specValidate inp with
      | some e => res = .Err e
      | none => match res with | .Ok out => specEvalV2 inp out | .Err _ => False ⦄

set_option maxHeartbeats 800000 in
theorem triageEvalV2 : triageEvalV2Prop := by
  intro inp
  unfold triage.eval_triage_v2
  have hv_all : ∀ s, (if signalValid s then core.result.Result.Ok () else core.result.Result.Err 1#u8) =
    match signalValid s with | true => .Ok () | false => .Err 1#u8 := by intro s; cases signalValid s <;> rfl
  simp only [validate_signal_eq, hv_all]
  cases h0 : signalValid inp.non_vacuous
  · simp [specValidate, h0, core.result.Result.Insts.CoreOpsTry.branch,
      core.result.Result.Insts.CoreOpsTry_traitFromResidualResult.from_residual, WP.spec_ok]
  cases h1 : signalValid inp.postcond_rejects_trivial
  · simp [specValidate, h0, h1, core.result.Result.Insts.CoreOpsTry.branch,
      core.result.Result.Insts.CoreOpsTry_traitFromResidualResult.from_residual, WP.spec_ok]
  cases h2 : signalValid inp.has_exec_oracle
  · simp [specValidate, h0, h1, h2, core.result.Result.Insts.CoreOpsTry.branch,
      core.result.Result.Insts.CoreOpsTry_traitFromResidualResult.from_residual, WP.spec_ok]
  cases h3 : signalValid inp.has_metamorphic
  · simp [specValidate, h0, h1, h2, h3, core.result.Result.Insts.CoreOpsTry.branch,
      core.result.Result.Insts.CoreOpsTry_traitFromResidualResult.from_residual, WP.spec_ok]
  cases h4 : signalValid inp.payoff_elision
  · simp [specValidate, h0, h1, h2, h3, h4, core.result.Result.Insts.CoreOpsTry.branch,
      core.result.Result.Insts.CoreOpsTry_traitFromResidualResult.from_residual, WP.spec_ok]
  cases h5 : signalValid inp.payoff_halting
  · simp [specValidate, h0, h1, h2, h3, h4, h5, core.result.Result.Insts.CoreOpsTry.branch,
      core.result.Result.Insts.CoreOpsTry_traitFromResidualResult.from_residual, WP.spec_ok]
  cases h6 : signalValid inp.payoff_retry
  · simp [specValidate, h0, h1, h2, h3, h4, h5, h6, core.result.Result.Insts.CoreOpsTry.branch,
      core.result.Result.Insts.CoreOpsTry_traitFromResidualResult.from_residual, WP.spec_ok]
  cases h7 : signalValid inp.payoff_fast_path
  · simp [specValidate, h0, h1, h2, h3, h4, h5, h6, h7, core.result.Result.Insts.CoreOpsTry.branch,
      core.result.Result.Insts.CoreOpsTry_traitFromResidualResult.from_residual, WP.spec_ok]
  cases h8 : signalValid inp.payoff_upstream
  · simp [specValidate, h0, h1, h2, h3, h4, h5, h6, h7, h8, core.result.Result.Insts.CoreOpsTry.branch,
      core.result.Result.Insts.CoreOpsTry_traitFromResidualResult.from_residual, WP.spec_ok]
  cases h9 : signalValid inp.blast_radius
  · simp [specValidate, h0, h1, h2, h3, h4, h5, h6, h7, h8, h9, core.result.Result.Insts.CoreOpsTry.branch,
      core.result.Result.Insts.CoreOpsTry_traitFromResidualResult.from_residual, WP.spec_ok]
  simp only [specValidate, h0, h1, h2, h3, h4, h5, h6, h7, h8, h9, Bool.not_true,
    Bool.false_eq_true, ↓reduceIte, core.result.Result.Insts.CoreOpsTry.branch, bind_ok]
  have hb0 := sig0_le_of_valid _ h0
  have hb1 := sig0_le_of_valid _ h1
  have hb2 := sig0_le_of_valid _ h2
  have hb3 := sig0_le_of_valid _ h3
  have hb4 := sig0_le_of_valid _ h4
  have hb5 := sig0_le_of_valid _ h5
  have hb6 := sig0_le_of_valid _ h6
  have hb7 := sig0_le_of_valid _ h7
  have hb8 := sig0_le_of_valid _ h8
  have hb9 := sig0_le_of_valid _ h9
  have hm_le : ∀ s, missingBitNat s ≤ 1 := by intro s; cases s <;> simp [missingBitNat]
  obtain ⟨mb0, hmb0, hmb0v⟩ := missing_bit_eq inp.non_vacuous
  obtain ⟨mb1, hmb1, hmb1v⟩ := missing_bit_eq inp.postcond_rejects_trivial
  obtain ⟨mb2, hmb2, hmb2v⟩ := missing_bit_eq inp.has_exec_oracle
  obtain ⟨mb3, hmb3, hmb3v⟩ := missing_bit_eq inp.has_metamorphic
  obtain ⟨mb4, hmb4, hmb4v⟩ := missing_bit_eq inp.payoff_elision
  obtain ⟨mb5, hmb5, hmb5v⟩ := missing_bit_eq inp.payoff_halting
  obtain ⟨mb6, hmb6, hmb6v⟩ := missing_bit_eq inp.payoff_retry
  obtain ⟨mb7, hmb7, hmb7v⟩ := missing_bit_eq inp.payoff_fast_path
  obtain ⟨mb8, hmb8, hmb8v⟩ := missing_bit_eq inp.payoff_upstream
  obtain ⟨mb9, hmb9, hmb9v⟩ := missing_bit_eq inp.blast_radius
  have := hm_le inp.non_vacuous; have := hm_le inp.postcond_rejects_trivial
  have := hm_le inp.has_exec_oracle; have := hm_le inp.has_metamorphic
  have := hm_le inp.payoff_elision; have := hm_le inp.payoff_halting
  have := hm_le inp.payoff_retry; have := hm_le inp.payoff_fast_path
  have := hm_le inp.payoff_upstream; have := hm_le inp.blast_radius
  rw [hmb0, hmb1, hmb2, hmb3, hmb4, hmb5, hmb6, hmb7, hmb8, hmb9]
  simp only [bind_ok]
  step as ⟨m01, hm01⟩
  step as ⟨m02, hm02⟩
  step as ⟨m03, hm03⟩
  step as ⟨m04, hm04⟩
  step as ⟨m05, hm05⟩
  step as ⟨m06, hm06⟩
  step as ⟨m07, hm07⟩
  step as ⟨m08, hm08⟩
  step as ⟨miss, hmiss⟩
  have hmiss_eq : miss.val =
      missingBitNat inp.non_vacuous + missingBitNat inp.postcond_rejects_trivial +
      missingBitNat inp.has_exec_oracle + missingBitNat inp.has_metamorphic +
      missingBitNat inp.payoff_elision + missingBitNat inp.payoff_halting +
      missingBitNat inp.payoff_retry + missingBitNat inp.payoff_fast_path +
      missingBitNat inp.payoff_upstream + missingBitNat inp.blast_radius := by
    rw [hmiss, hm08, hm07, hm06, hm05, hm04, hm03, hm02, hm01,
      hmb0v, hmb1v, hmb2v, hmb3v, hmb4v, hmb5v, hmb6v, hmb7v, hmb8v, hmb9v]
  obtain ⟨s0, hs0, hs0v⟩ := sig0_eq inp.non_vacuous
  obtain ⟨s1, hs1, hs1v⟩ := sig0_eq inp.postcond_rejects_trivial
  obtain ⟨s2, hs2, hs2v⟩ := sig0_eq inp.has_exec_oracle
  obtain ⟨s3, hs3, hs3v⟩ := sig0_eq inp.has_metamorphic
  obtain ⟨s4, hs4, hs4v⟩ := sig0_eq inp.payoff_elision
  obtain ⟨s5, hs5, hs5v⟩ := sig0_eq inp.payoff_halting
  obtain ⟨s6, hs6, hs6v⟩ := sig0_eq inp.payoff_retry
  obtain ⟨s7, hs7, hs7v⟩ := sig0_eq inp.payoff_fast_path
  obtain ⟨s8, hs8, hs8v⟩ := sig0_eq inp.payoff_upstream
  obtain ⟨s9, hs9, hs9v⟩ := sig0_eq inp.blast_radius
  obtain ⟨f_bp, hf_eq, hf_val⟩ := fan_in_eq inp.fan_in_obs
  have ⟨hf_lo, hf_hi⟩ := fan_in_bounds inp.fan_in_obs
  have hfb : f_bp.val ≤ 10000 := by omega
  have hmax_spec :
      (if s2 >= s3 then Result.ok s2 else Result.ok s3) ⦃ pRes =>
        pRes.val = max (sig0Nat inp.has_exec_oracle) (sig0Nat inp.has_metamorphic) ⦄ := by
    by_cases hge : s3.val ≤ s2.val
    · have hge' : s2 >= s3 := hge
      simp only [hge', ↓reduceIte, WP.spec_ok]; omega
    · have hge' : ¬(s2 >= s3) := hge
      simp only [hge', ↓reduceIte, WP.spec_ok]; omega
  -- Helper lemmas for each monadic block, kept directly in WP.spec form.
  have haen_spec :
      (match inp.coverage with
        | .SupportedConfirmed => do
          let i18 ← triage.sig0 inp.non_vacuous
          let i19 ← triage.known_weight inp.non_vacuous 1#u16
          let i20 ← triage.sig0 inp.postcond_rejects_trivial
          let i21 ← triage.known_weight inp.postcond_rejects_trivial 1#u16
          let i22 ← triage.wavg3 10000#u16 2#u16 i18 i19 i20 i21
          Result.ok (triage.Coverage.SupportedConfirmed, triage.ScoreOut.Assessed i22)
        | .Blocked => Result.ok (triage.Coverage.Blocked, triage.ScoreOut.Assessed 0#u16)
        | .Unknown => Result.ok (triage.Coverage.Unknown, triage.ScoreOut.Unassessed))
      ⦃ p => p.1 = inp.coverage ∧ scoreNat p.2 = aeneasWant inp ⦄ := by
    unfold aeneasWant
    cases inp.coverage
    · obtain ⟨w0, hw0, hw0v⟩ := known_weight_eq inp.non_vacuous 1#u16
      obtain ⟨w1, hw1, hw1v⟩ := known_weight_eq inp.postcond_rejects_trivial 1#u16
      have h1 : (1#u16).val = 1 := rfl
      have h2 : (2#u16).val = 2 := rfl
      have := weightNat_le inp.non_vacuous (1#u16).val
      have := weightNat_le inp.postcond_rejects_trivial (1#u16).val
      simp only [hs0, hs1, hw0, hw1, bind_ok]
      apply WP.spec_bind (wavg3_spec 10000#u16 2#u16 s0 w0 s1 w1
        (by decide) (by omega) (by omega) (by omega) (by omega))
      intro r hr
      simp only [WP.spec_ok, scoreNat, true_and]
      rw [hr.1, hs0v, hs1v, hw0v, hw1v]
      exact congrArg some (wavg3_mean 10000 2 _ _ 1 1)
    · simp [WP.spec_ok, scoreNat]
    · simp [WP.spec_ok, scoreNat]
  obtain ⟨w93, hw93, hw93v⟩ := known_weight_eq inp.blast_radius 3#u16
  have hbl3 := weightNat_le inp.blast_radius 3
  have hw93v' : w93.val = weightNat inp.blast_radius 3 := hw93v
  have h1 : (1#u16).val = 1 := rfl
  have h3 : (3#u16).val = 3 := rfl
  have h6 : (6#u16).val = 6 := rfl
  have h7 : (7#u16).val = 7 := rfl
  have h10k : (10000#u16).val = 10000 := rfl
  -- The block shared by the elision and halting payoffs.
  have hpayoff (sg : triage.Signal) (s : U16) (hsv : s.val = sig0Nat sg)
      (hsb : sig0Nat sg ≤ 10000) (hans : answered sg = true) :
      (do
        let w ← triage.wavg3 10000#u16 1#u16 s 6#u16 s9 w93
        let m ← triage.mul_bp w f_bp
        Result.ok (triage.ScoreOut.Assessed m))
      ⦃ o => scoreNat o = some (mulBpNat
        (meanNat ((10000, 1) :: (term sg 6 ++ term inp.blast_radius 3)))
        (fanInFactorNat inp.fan_in_obs)) ⦄ := by
    apply WP.spec_bind (wavg3_spec 10000#u16 1#u16 s 6#u16 s9 w93
      (by decide) (by omega) (by omega) (by omega) (by omega))
    intro w hw
    apply WP.spec_bind (mul_bp_spec w f_bp hw.2 hfb)
    intro m hm
    simp only [WP.spec_ok, scoreNat]
    rw [hm.1, hw.1, hf_val, hsv, hs9v, hw93v', h1, h6, h10k,
      wavg3_mean_known 10000 1 6 sg inp.blast_radius 3 hans]
  have helis_spec :
      (if inp.checks.opt_elision_complete then
        if inp.checks.surviving_opt_any then do
          let b ← triage.is_known inp.payoff_elision
          if b then do
            let i18 ← triage.sig0 inp.payoff_elision
            let i19 ← triage.sig0 inp.blast_radius
            let i20 ← triage.known_weight inp.blast_radius 3#u16
            let i21 ← triage.wavg3 10000#u16 1#u16 i18 6#u16 i19 i20
            let i22 ← triage.mul_bp i21 f_bp
            Result.ok (triage.ScoreOut.Assessed i22)
          else Result.ok triage.ScoreOut.Unassessed
        else Result.ok (triage.ScoreOut.Assessed 0#u16)
      else Result.ok triage.ScoreOut.Unassessed)
      ⦃ eRes => scoreNat eRes = elisionWant inp ⦄ := by
    unfold elisionWant
    cases hc1 : inp.checks.opt_elision_complete
    · simp [WP.spec_ok, scoreNat]
    · cases hc2 : inp.checks.surviving_opt_any
      · simp [WP.spec_ok, scoreNat]
      · simp only [↓reduceIte, Bool.not_true, Bool.false_eq_true, is_known_eq, bind_ok]
        cases hans : answered inp.payoff_elision
        · simp [WP.spec_ok, scoreNat]
        · simp only [↓reduceIte, Bool.not_true, Bool.false_eq_true, hs4, hs9, hw93, bind_ok]
          exact hpayoff _ s4 hs4v hb4 hans
  have hhalt_spec :
      (match inp.loop_obs with
        | .Incomplete => Result.ok triage.ScoreOut.Unassessed
        | .Complete has_loops is_recursive =>
          if has_loops then do
            let b ← triage.is_known inp.payoff_halting
            if b then do
              let i18 ← triage.sig0 inp.payoff_halting
              let i19 ← triage.sig0 inp.blast_radius
              let i20 ← triage.known_weight inp.blast_radius 3#u16
              let i21 ← triage.wavg3 10000#u16 1#u16 i18 6#u16 i19 i20
              let i22 ← triage.mul_bp i21 f_bp
              Result.ok (triage.ScoreOut.Assessed i22)
            else Result.ok triage.ScoreOut.Unassessed
          else if is_recursive then do
            let b ← triage.is_known inp.payoff_halting
            if b then do
              let i18 ← triage.sig0 inp.payoff_halting
              let i19 ← triage.sig0 inp.blast_radius
              let i20 ← triage.known_weight inp.blast_radius 3#u16
              let i21 ← triage.wavg3 10000#u16 1#u16 i18 6#u16 i19 i20
              let i22 ← triage.mul_bp i21 f_bp
              Result.ok (triage.ScoreOut.Assessed i22)
            else Result.ok triage.ScoreOut.Unassessed
          else Result.ok (triage.ScoreOut.Assessed 0#u16))
      ⦃ hRes => scoreNat hRes = haltingWant inp ⦄ := by
    unfold haltingWant
    cases inp.loop_obs with
    | Incomplete => simp only [WP.spec_ok, scoreNat]
    | Complete hl hr =>
      cases hl <;> cases hr
      · simp [WP.spec_ok, scoreNat]
      all_goals (
        simp only [↓reduceIte, Bool.not_true, Bool.not_false, Bool.false_and, Bool.true_and,
          Bool.false_eq_true, is_known_eq, bind_ok]
        cases hans : answered inp.payoff_halting
        · simp [WP.spec_ok, scoreNat]
        · simp only [↓reduceIte, Bool.not_true, Bool.false_eq_true, hs5, hs9, hw93, bind_ok]
          exact hpayoff _ s5 hs5v hb5 hans)
  have hretry_spec :
      (if answered inp.payoff_retry then do
        let i18 ← triage.sig0 inp.payoff_retry
        let i19 ← triage.sig0 inp.blast_radius
        let i20 ← triage.known_weight inp.blast_radius 3#u16
        let i21 ← triage.wavg2 i18 7#u16 i19 i20
        Result.ok (triage.ScoreOut.Assessed i21)
      else Result.ok triage.ScoreOut.Unassessed)
      ⦃ rRes => scoreNat rRes = retryWant inp ⦄ := by
    unfold retryWant
    cases hans : answered inp.payoff_retry
    · simp [WP.spec_ok, scoreNat]
    · simp only [↓reduceIte, Bool.not_true, Bool.false_eq_true, hs6, hs9, hw93, bind_ok]
      apply WP.spec_bind (wavg2_spec s6 7#u16 s9 w93 (by omega) (by omega) (by omega) (by omega))
      intro r hr
      simp only [WP.spec_ok, scoreNat]
      rw [hr.1, hs6v, hs9v, hw93v', h7,
        wavg2_mean_known inp.payoff_retry inp.blast_radius 7 3 hans]
  have hup_spec (ou : triage.ObsU32) (hou : ou = inp.fan_in_obs) :
      (match ou with
        | .Incomplete => Result.ok triage.ScoreOut.Unassessed
        | .Complete _ => do
          let b1 ← triage.is_known inp.payoff_fast_path
          if b1 then do
            let i18 ← triage.sig0 inp.payoff_fast_path
            let i19 ← triage.known_weight inp.payoff_fast_path 5#u16
            let i20 ← triage.sig0 inp.payoff_upstream
            let i21 ← triage.known_weight inp.payoff_upstream 5#u16
            let i22 ← triage.wavg2 i18 i19 i20 i21
            let i23 ← triage.mul_bp i22 f_bp
            Result.ok (triage.ScoreOut.Assessed i23)
          else do
            let b2 ← triage.is_known inp.payoff_upstream
            if b2 then do
              let i18 ← triage.sig0 inp.payoff_fast_path
              let i19 ← triage.known_weight inp.payoff_fast_path 5#u16
              let i20 ← triage.sig0 inp.payoff_upstream
              let i21 ← triage.known_weight inp.payoff_upstream 5#u16
              let i22 ← triage.wavg2 i18 i19 i20 i21
              let i23 ← triage.mul_bp i22 f_bp
              Result.ok (triage.ScoreOut.Assessed i23)
            else Result.ok triage.ScoreOut.Unassessed)
      ⦃ uRes => scoreNat uRes = upstackWant inp ⦄ := by
    subst hou
    unfold upstackWant
    cases hfi : inp.fan_in_obs with
    | Incomplete => simp only [WP.spec_ok, scoreNat]
    | Complete n =>
      obtain ⟨wf, hwf, hwfv⟩ := known_weight_eq inp.payoff_fast_path 5#u16
      obtain ⟨wu, hwu, hwuv⟩ := known_weight_eq inp.payoff_upstream 5#u16
      have h5 : (5#u16).val = 5 := rfl
      rw [h5] at hwfv hwuv
      have hfle := weightNat_le inp.payoff_fast_path 5
      have hule := weightNat_le inp.payoff_upstream 5
      have hmean (hpos : wf.val + wu.val > 0) :
          (do
            let i18 ← triage.sig0 inp.payoff_fast_path
            let i19 ← triage.known_weight inp.payoff_fast_path 5#u16
            let i20 ← triage.sig0 inp.payoff_upstream
            let i21 ← triage.known_weight inp.payoff_upstream 5#u16
            let i22 ← triage.wavg2 i18 i19 i20 i21
            let i23 ← triage.mul_bp i22 f_bp
            Result.ok (triage.ScoreOut.Assessed i23))
          ⦃ uRes => scoreNat uRes = some (mulBpNat
            (meanNat (term inp.payoff_fast_path 5 ++ term inp.payoff_upstream 5))
            (fanInFactorNat (.Complete n))) ⦄ := by
        simp only [hs7, hs8, hwf, hwu, bind_ok]
        apply WP.spec_bind (wavg2_spec s7 wf s8 wu (by omega) (by omega) hpos (by omega))
        intro w hw
        apply WP.spec_bind (mul_bp_spec w f_bp hw.2 hfb)
        intro m hm
        simp only [WP.spec_ok, scoreNat]
        rw [hm.1, hw.1, hf_val, hfi, hs7v, hs8v, hwfv, hwuv, wavg2_mean]
      simp only [is_known_eq, bind_ok]
      cases hfa : answered inp.payoff_fast_path
      · cases hua : answered inp.payoff_upstream
        · simp [WP.spec_ok, scoreNat]
        · simp only [↓reduceIte, Bool.not_true, Bool.not_false, Bool.and_false, Bool.false_eq_true]
          refine hmean ?_
          have : wu.val = 5 := by simp [hwuv, weightNat, hua]
          omega
      · simp only [↓reduceIte, Bool.not_true, Bool.false_and, Bool.false_eq_true]
        refine hmean ?_
        have : wf.val = 5 := by simp [hwfv, weightNat, hfa]
        omega
  have hprop_spec :
      (if answered inp.has_exec_oracle then do
        let i18 ← if s2 >= s3 then Result.ok s2 else Result.ok s3
        Result.ok (triage.ScoreOut.Assessed i18)
      else do
        let b2 ← triage.is_known inp.has_metamorphic
        if b2 then do
          let i18 ← if s2 >= s3 then Result.ok s2 else Result.ok s3
          Result.ok (triage.ScoreOut.Assessed i18)
        else Result.ok triage.ScoreOut.Unassessed)
      ⦃ pRes => scoreNat pRes = propWant inp ⦄ := by
    have hmax :
        (do
          let i18 ← if s2 >= s3 then Result.ok s2 else Result.ok s3
          Result.ok (triage.ScoreOut.Assessed i18))
        ⦃ pRes => scoreNat pRes =
          some (max (sig0Nat inp.has_exec_oracle) (sig0Nat inp.has_metamorphic)) ⦄ := by
      apply WP.spec_bind hmax_spec
      intro r hr
      simp only [WP.spec_ok, scoreNat, hr]
    rw [propWant_eq]
    simp only [is_known_eq, bind_ok]
    cases ho : answered inp.has_exec_oracle
    · cases hm : answered inp.has_metamorphic
      · simp [WP.spec_ok, scoreNat]
      · simp only [↓reduceIte, Bool.or_true, Bool.false_eq_true]
        exact hmax
    · simp only [↓reduceIte, Bool.true_or]
      exact hmax
  -- Reduce the outer `fan_in_obs` match so `ou = inp.fan_in_obs` and `fan_in_unknown` are concrete.
  have hfi_pair :
      (match inp.fan_in_obs with
        | .Incomplete => Result.ok (triage.ObsU32.Incomplete, true)
        | .Complete _ => Result.ok (inp.fan_in_obs, false))
      ⦃ p => p.1 = inp.fan_in_obs ∧
        p.2 = (match inp.fan_in_obs with | .Incomplete => true | .Complete _ => false) ⦄ := by
    cases inp.fan_in_obs <;> simp only [WP.spec_ok, and_self]
  apply WP.spec_bind hfi_pair
  rintro ⟨ou, fan_in_unknown⟩ ⟨hou, hfu⟩
  dsimp only at hou hfu ⊢
  rw [hou]
  have hf_bp_spec : triage.fan_in_factor_bp inp.fan_in_obs ⦃ x => x = f_bp ⦄ := by
    simp only [hf_eq, WP.spec_ok]
  apply WP.spec_bind hf_bp_spec
  rintro f_bp' rfl
  apply WP.spec_bind haen_spec
  rintro ⟨c, aRes⟩ ⟨hc, ha_s⟩
  dsimp only at hc ha_s ⊢
  rw [hc]
  apply WP.spec_bind helis_spec
  intro eRes he_s
  apply WP.spec_bind hhalt_spec
  intro hRes hh_s
  simp only [is_known_eq inp.payoff_retry, bind_ok]
  apply WP.spec_bind hretry_spec
  intro retR hret_s
  apply WP.spec_bind (hup_spec inp.fan_in_obs rfl)
  intro uRes hu_s
  apply WP.spec_bind (show triage.sig0 inp.has_exec_oracle ⦃ x => x = s2 ⦄ by simp only [hs2, WP.spec_ok])
  rintro _ rfl
  apply WP.spec_bind (show triage.sig0 inp.has_metamorphic ⦃ x => x = s3 ⦄ by simp only [hs3, WP.spec_ok])
  rintro _ rfl
  simp only [is_known_eq inp.has_exec_oracle, bind_ok]
  apply WP.spec_bind hprop_spec
  intro pRes hp_s
  let mkOut (kf : triage.ScoreOut) : core.result.Result triage.TriageKernelOut U8 :=
    core.result.Result.Ok {
      aeneas_fit := aRes
      check_elision_payoff := eRes
      halting_payoff := hRes
      envelope_retry_payoff := retR
      upstack_refinement_payoff := uRes
      proptest_fit := pRes
      kani_fit := kf
      fan_in_unknown := fan_in_unknown
      missing_count := miss
    }
  have hmk (kf : triage.ScoreOut) (hk : scoreNat kf = kaniWant inp) :
      (Result.ok (mkOut kf)) ⦃ res => match res with
        | core.result.Result.Ok out => specEvalV2 inp out
        | core.result.Result.Err _ => False ⦄ := by
    simp only [WP.spec_ok, mkOut]
    exact ⟨ha_s, he_s, hh_s, hret_s, hu_s, hp_s, hk, hfu, hmiss_eq⟩
  obtain ⟨w94, hw94, hw94v⟩ := known_weight_eq inp.blast_radius 4#u16
  have h4 : (4#u16).val = 4 := rfl
  rw [h4] at hw94v
  have hbl4 := weightNat_le inp.blast_radius 4
  have hbranch (hnotU : inp.coverage ≠ triage.Coverage.Unknown) :
      (if inp.mut_rec_contract = true then
        Result.ok (mkOut (triage.ScoreOut.Assessed 2500#u16))
      else if inp.has_dyn = true then
        Result.ok (mkOut (triage.ScoreOut.Assessed 2500#u16))
      else if inp.checks.mir_complete = true then do
        let base ←
          if inp.checks.known_any = true then Result.ok 10000#u16
          else if inp.has_unsafe_body = true then Result.ok 10000#u16
          else Result.ok 5000#u16
        let i18 ← triage.sig0 inp.blast_radius
        let i19 ← triage.known_weight inp.blast_radius 4#u16
        let i20 ← triage.wavg2 base 6#u16 i18 i19
        Result.ok (mkOut (triage.ScoreOut.Assessed i20))
      else
        Result.ok (mkOut triage.ScoreOut.Unassessed))
      ⦃ res => match res with | core.result.Result.Ok out => specEvalV2 inp out | core.result.Result.Err _ => False ⦄ := by
    have h6 : (6#u16).val = 6 := rfl
    have h2500 : (2500#u16).val = 2500 := rfl
    have hwant : kaniWant inp =
        if inp.mut_rec_contract || inp.has_dyn then some 2500
        else if !inp.checks.mir_complete then none
        else some (meanNat
          ((if inp.checks.known_any || inp.has_unsafe_body then 10000 else 5000, 6) ::
            term inp.blast_radius 4)) := by
      unfold kaniWant
      cases hcov : inp.coverage
      · rfl
      · rfl
      · exact absurd hcov hnotU
    have hscored (base : U16) (hb : base.val ≤ 10000)
        (hbase : base.val = if inp.checks.known_any || inp.has_unsafe_body then 10000 else 5000)
        (hm : inp.mut_rec_contract = false) (hd : inp.has_dyn = false)
        (hmir : inp.checks.mir_complete = true) :
        (do
          let i20 ← triage.wavg2 base 6#u16 s9 w94
          Result.ok (mkOut (triage.ScoreOut.Assessed i20)))
        ⦃ res => match res with
          | core.result.Result.Ok out => specEvalV2 inp out
          | core.result.Result.Err _ => False ⦄ := by
      apply WP.spec_bind (wavg2_spec base 6#u16 s9 w94 hb (by omega) (by omega) (by omega))
      intro r hr
      apply hmk
      rw [hwant]
      simp only [hm, hd, hmir, Bool.or_self, Bool.false_eq_true, Bool.not_true, ↓reduceIte, scoreNat]
      rw [hr.1, hbase, hs9v, hw94v, h6, wavg2_mean_base]
    cases hm : inp.mut_rec_contract <;> cases hd : inp.has_dyn
    · simp only [Bool.false_eq_true, ↓reduceIte]
      cases hmir : inp.checks.mir_complete
      · simp only [Bool.false_eq_true, ↓reduceIte]
        apply hmk
        rw [hwant]
        simp [hm, hd, hmir, scoreNat]
      · simp only [↓reduceIte, hs9, hw94]
        cases hkn : inp.checks.known_any <;> cases huns : inp.has_unsafe_body
        all_goals (
          simp only [Bool.false_eq_true, ↓reduceIte, bind_ok]
          exact hscored _ (by decide) (by simp [hkn, huns]) hm hd hmir)
    all_goals (
      simp only [↓reduceIte, Bool.false_eq_true]
      apply hmk
      rw [hwant]
      simp [hm, hd, scoreNat])
  have hfinal :
      (match inp.coverage with
        | triage.Coverage.SupportedConfirmed =>
          if inp.mut_rec_contract = true then Result.ok (mkOut (triage.ScoreOut.Assessed 2500#u16))
          else if inp.has_dyn = true then Result.ok (mkOut (triage.ScoreOut.Assessed 2500#u16))
          else if inp.checks.mir_complete = true then do
            let base ←
              if inp.checks.known_any = true then Result.ok 10000#u16
              else if inp.has_unsafe_body = true then Result.ok 10000#u16
              else Result.ok 5000#u16
            let i18 ← triage.sig0 inp.blast_radius
            let i19 ← triage.known_weight inp.blast_radius 4#u16
            let i20 ← triage.wavg2 base 6#u16 i18 i19
            Result.ok (mkOut (triage.ScoreOut.Assessed i20))
          else Result.ok (mkOut triage.ScoreOut.Unassessed)
        | triage.Coverage.Blocked =>
          if inp.mut_rec_contract = true then Result.ok (mkOut (triage.ScoreOut.Assessed 2500#u16))
          else if inp.has_dyn = true then Result.ok (mkOut (triage.ScoreOut.Assessed 2500#u16))
          else if inp.checks.mir_complete = true then do
            let base ←
              if inp.checks.known_any = true then Result.ok 10000#u16
              else if inp.has_unsafe_body = true then Result.ok 10000#u16
              else Result.ok 5000#u16
            let i18 ← triage.sig0 inp.blast_radius
            let i19 ← triage.known_weight inp.blast_radius 4#u16
            let i20 ← triage.wavg2 base 6#u16 i18 i19
            Result.ok (mkOut (triage.ScoreOut.Assessed i20))
          else Result.ok (mkOut triage.ScoreOut.Unassessed)
        | triage.Coverage.Unknown =>
          Result.ok (mkOut triage.ScoreOut.Unassessed))
      ⦃ (res : core.result.Result triage.TriageKernelOut U8) => match res with | core.result.Result.Ok out => specEvalV2 inp out | core.result.Result.Err _ => False ⦄ := by
    cases hcov : inp.coverage
    · exact hbranch (by simp [hcov])
    · exact hbranch (by simp [hcov])
    · exact hmk _ (by simp [kaniWant, hcov, scoreNat])
  exact hfinal

#print axioms triageEvalV2

private theorem specValidate_signals {inp : triage.TriageKernelInput} (hv : specValidate inp = none) :
    signalValid inp.non_vacuous = true ∧
    signalValid inp.postcond_rejects_trivial = true ∧
    signalValid inp.has_exec_oracle = true ∧
    signalValid inp.has_metamorphic = true ∧
    signalValid inp.payoff_elision = true ∧
    signalValid inp.payoff_halting = true ∧
    signalValid inp.payoff_retry = true ∧
    signalValid inp.payoff_fast_path = true ∧
    signalValid inp.payoff_upstream = true ∧
    signalValid inp.blast_radius = true := by
  unfold specValidate at hv
  cases h0 : signalValid inp.non_vacuous <;> simp [h0] at hv
  cases h1 : signalValid inp.postcond_rejects_trivial <;> simp [h1] at hv
  cases h2 : signalValid inp.has_exec_oracle <;> simp [h2] at hv
  cases h3 : signalValid inp.has_metamorphic <;> simp [h3] at hv
  cases h4 : signalValid inp.payoff_elision <;> simp [h4] at hv
  cases h5 : signalValid inp.payoff_halting <;> simp [h5] at hv
  cases h6 : signalValid inp.payoff_retry <;> simp [h6] at hv
  cases h7 : signalValid inp.payoff_fast_path <;> simp [h7] at hv
  cases h8 : signalValid inp.payoff_upstream <;> simp [h8] at hv
  cases h9 : signalValid inp.blast_radius <;> simp [h9] at hv
  exact ⟨rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl⟩

private theorem meanNat_le_10000 (terms : List (Nat × Nat)) (h : ∀ t ∈ terms, t.1 ≤ 10000) :
    meanNat terms ≤ 10000 := by
  unfold meanNat
  apply Nat.div_le_of_le_mul
  induction terms with
  | nil => simp
  | cons t ts ih =>
    simp only [List.map_cons, List.sum_cons]
    have := ih (fun x hx => h x (List.mem_cons_of_mem _ hx))
    have ht := h t (by simp)
    nlinarith

private theorem term_le_10000 (s : triage.Signal) (w : Nat) (hv : signalValid s = true) :
    ∀ t ∈ term s w, t.1 ≤ 10000 := by
  cases s with
  | Absent => simp [term]
  | Unknown => simp [term]
  | Known v =>
    simp only [signalValid, decide_eq_true_eq] at hv
    simp [term, hv]

private theorem mean_two_signals_le_10000 (a wa : Nat) (s t : triage.Signal) (wb wc : Nat)
    (ha : a ≤ 10000) (hs : signalValid s = true) (ht : signalValid t = true) :
    meanNat ((a, wa) :: (term s wb ++ term t wc)) ≤ 10000 := by
  apply meanNat_le_10000
  intro x hx
  rcases List.mem_cons.mp hx with rfl | hx
  · exact ha
  · rcases List.mem_append.mp hx with hx | hx
    · exact term_le_10000 s wb hs x hx
    · exact term_le_10000 t wc ht x hx

private theorem mulBpNat_le_10000 {x y : Nat} (hx : x ≤ 10000) (hy : y ≤ 10000) :
    mulBpNat x y ≤ 10000 := by
  unfold mulBpNat
  apply Nat.div_le_of_le_mul
  nlinarith

abbrev aeneasFitBoundsProp : Prop :=
  ∀ (inp : triage.TriageKernelInput),
    specValidate inp = none →
    triage.eval_triage_v2 inp ⦃ res =>
      match res with
      | .Err _ => False
      | .Ok out =>
        match inp.coverage with
        | .Unknown => out.aeneas_fit = .Unassessed
        | .Blocked => out.aeneas_fit = .Assessed 0#u16
        | .SupportedConfirmed =>
          match out.aeneas_fit with
          | .Unassessed => False
          | .Assessed v => 5000 ≤ v.val ∧ v.val ≤ 10000 ⦄

theorem aeneasFitBounds : aeneasFitBoundsProp := by
  intro inp hvalid
  have hsig := specValidate_signals hvalid
  apply WP.spec_mono (triageEvalV2 inp)
  intro res hres
  rw [hvalid] at hres
  cases res with
  | Err _ => exact hres
  | Ok out =>
    have ha := hres.1
    unfold aeneasWant at ha
    cases hcov : inp.coverage <;> simp only [hcov] at ha ⊢
    · cases hf : out.aeneas_fit <;> simp only [hf, scoreNat] at ha ⊢
      · simp at ha
      · have hv := Option.some.inj ha
        have h0 := sig0_le_of_valid _ hsig.1
        have h1 := sig0_le_of_valid _ hsig.2.1
        rw [hv]
        revert h0 h1
        cases inp.non_vacuous <;> cases inp.postcond_rejects_trivial <;>
          simp [meanNat, term, sig0Nat] <;> omega
    · cases hf : out.aeneas_fit <;> simp only [hf, scoreNat] at ha ⊢
      · simp at ha
      · rename_i v
        have hv : v.val = (0#u16).val := Option.some.inj ha
        exact congrArg triage.ScoreOut.Assessed (UScalar.val_eq_imp _ _ hv)
    · cases hf : out.aeneas_fit <;> simp only [hf, scoreNat] at ha ⊢
      exact absurd ha (by simp)

#print axioms aeneasFitBounds

abbrev checkElisionBoundsProp : Prop :=
  ∀ (inp : triage.TriageKernelInput),
    specValidate inp = none →
    triage.eval_triage_v2 inp ⦃ res =>
      match res with
      | .Err _ => False
      | .Ok out =>
        if !inp.checks.opt_elision_complete then out.check_elision_payoff = .Unassessed
        else if !inp.checks.surviving_opt_any then out.check_elision_payoff = .Assessed 0#u16
        else if !answered inp.payoff_elision then out.check_elision_payoff = .Unassessed
        else match out.check_elision_payoff with
          | .Unassessed => False
          | .Assessed v => v.val ≤ 10000 ⦄

private theorem score_none {o : triage.ScoreOut} (h : scoreNat o = none) : o = .Unassessed := by
  cases o <;> simp [scoreNat] at h ⊢

private theorem score_zero {o : triage.ScoreOut} (h : scoreNat o = some 0) :
    o = .Assessed 0#u16 := by
  cases o with
  | Unassessed => simp [scoreNat] at h
  | Assessed v =>
    have hv : v.val = (0#u16).val := Option.some.inj h
    exact congrArg triage.ScoreOut.Assessed (UScalar.val_eq_imp _ _ hv)

private theorem score_bounded {n : Nat} (hn : n ≤ 10000) (o : triage.ScoreOut) :
    scoreNat o = some n →
    match o with
    | .Unassessed => False
    | .Assessed v => v.val ≤ 10000 := by
  intro h
  cases o with
  | Unassessed => simp [scoreNat] at h
  | Assessed v =>
    have hv : v.val = n := Option.some.inj h
    simpa [hv] using hn

theorem checkElisionBounds : checkElisionBoundsProp := by
  intro inp hvalid
  have hsig := specValidate_signals hvalid
  apply WP.spec_mono (triageEvalV2 inp)
  intro res hres
  rw [hvalid] at hres
  cases res with
  | Err _ => exact hres
  | Ok out =>
    have he := hres.2.1
    unfold elisionWant at he
    cases hc1 : inp.checks.opt_elision_complete <;>
      simp only [hc1, Bool.not_false, Bool.not_true, Bool.false_eq_true, ↓reduceIte] at he ⊢
    · exact score_none he
    · cases hc2 : inp.checks.surviving_opt_any <;>
        simp only [hc2, Bool.not_false, Bool.not_true, Bool.false_eq_true, ↓reduceIte] at he ⊢
      · exact score_zero he
      · cases hans : answered inp.payoff_elision <;>
          simp only [hans, Bool.not_false, Bool.not_true, Bool.false_eq_true, ↓reduceIte] at he ⊢
        · exact score_none he
        · exact score_bounded (mulBpNat_le_10000
            (mean_two_signals_le_10000 _ _ _ _ _ _ (by decide)
              hsig.2.2.2.2.1 hsig.2.2.2.2.2.2.2.2.2)
            (fan_in_bounds inp.fan_in_obs).2) _ he

#print axioms checkElisionBounds

abbrev haltingBoundsProp : Prop :=
  ∀ (inp : triage.TriageKernelInput),
    specValidate inp = none →
    triage.eval_triage_v2 inp ⦃ res =>
      match res with
      | .Err _ => False
      | .Ok out =>
        match inp.loop_obs with
        | .Incomplete => out.halting_payoff = .Unassessed
        | .Complete false false => out.halting_payoff = .Assessed 0#u16
        | .Complete _ _ =>
          if !answered inp.payoff_halting then out.halting_payoff = .Unassessed
          else match out.halting_payoff with
            | .Unassessed => False
            | .Assessed v => v.val ≤ 10000 ⦄

theorem haltingBounds : haltingBoundsProp := by
  intro inp hvalid
  have hsig := specValidate_signals hvalid
  apply WP.spec_mono (triageEvalV2 inp)
  intro res hres
  rw [hvalid] at hres
  cases res with
  | Err _ => exact hres
  | Ok out =>
    have hh := hres.2.2.1
    unfold haltingWant at hh
    cases hl : inp.loop_obs with
    | Incomplete =>
      simp only [hl] at hh ⊢
      exact score_none hh
    | Complete a b =>
      cases a <;> cases b <;>
        simp only [hl, Bool.not_false, Bool.not_true, Bool.true_and, Bool.false_and,
          Bool.false_eq_true, ↓reduceIte] at hh ⊢
      · exact score_zero hh
      all_goals (
        cases hans : answered inp.payoff_halting <;>
          simp only [hans, Bool.not_false, Bool.not_true, Bool.false_eq_true, ↓reduceIte] at hh ⊢
        · exact score_none hh
        · exact score_bounded (mulBpNat_le_10000
            (mean_two_signals_le_10000 _ _ _ _ _ _ (by decide)
              hsig.2.2.2.2.2.1 hsig.2.2.2.2.2.2.2.2.2)
            (fan_in_bounds inp.fan_in_obs).2) _ hh)

#print axioms haltingBounds

abbrev kaniFitPrecedenceProp : Prop :=
  ∀ (inp : triage.TriageKernelInput),
    specValidate inp = none →
    triage.eval_triage_v2 inp ⦃ res =>
      match res with
      | .Err _ => False
      | .Ok out =>
        match inp.coverage with
        | .Unknown => out.kani_fit = .Unassessed
        | .SupportedConfirmed | .Blocked =>
          if inp.mut_rec_contract || inp.has_dyn then out.kani_fit = .Assessed 2500#u16
          else if !inp.checks.mir_complete then out.kani_fit = .Unassessed
          else match out.kani_fit with
            | .Unassessed => False
            | .Assessed v => v.val ≤ 10000 ⦄

theorem kaniFitPrecedence : kaniFitPrecedenceProp := by
  intro inp hvalid
  have hsig := specValidate_signals hvalid
  apply WP.spec_mono (triageEvalV2 inp)
  intro res hres
  rw [hvalid] at hres
  cases res with
  | Err _ => exact hres
  | Ok out =>
    have hk := hres.2.2.2.2.2.2.1
    unfold kaniWant at hk
    cases hcov : inp.coverage <;> simp only [hcov] at hk ⊢
    case Unknown => exact score_none hk
    all_goals (
      cases hm : inp.mut_rec_contract || inp.has_dyn <;>
        simp only [hm, Bool.false_eq_true, ↓reduceIte] at hk ⊢
      · cases hmir : inp.checks.mir_complete <;>
          simp only [hmir, Bool.not_false, Bool.not_true, Bool.false_eq_true, ↓reduceIte] at hk ⊢
        · exact score_none hk
        · refine score_bounded (meanNat_le_10000 _ ?_) _ hk
          intro x hx
          rcases List.mem_cons.mp hx with rfl | hx
          · dsimp only; split <;> decide
          · exact term_le_10000 _ _ hsig.2.2.2.2.2.2.2.2.2 x hx
      · cases hf : out.kani_fit <;> simp only [hf, scoreNat] at hk ⊢
        · simp at hk
        · rename_i v
          have hv : v.val = (2500#u16).val := Option.some.inj hk
          exact congrArg triage.ScoreOut.Assessed (UScalar.val_eq_imp _ _ hv))

#print axioms kaniFitPrecedence

end Verify
