import Kernels

open Aeneas Aeneas.Std kernels

private theorem ite_pos {α : Sort _} {c : Prop} [Decidable c] (hc : c) {a b : α} :
    (if c then a else b) = a := by
  split
  · rfl
  · rename_i h
    exact absurd hc h

private theorem ite_neg {α : Sort _} {c : Prop} [Decidable c] (hc : ¬c) {a b : α} :
    (if c then a else b) = b := by
  split
  · rename_i h
    exact absurd h hc
  · rfl

namespace Decide

/-- Independent mathematical specification of deterministic multi-ceiling quota
    admission and rejection-code precedence over natural numbers. -/
def budgetSpec
    (rpmUsed rpmCap tpmUsed tpmCap rpdUsed rpdCap totalUsed totalCap reqTokens : Nat) :
    core.result.Result (U64 × U64 × U64 × U64) U8 → Prop
  | .Ok (rpm', tpm', rpd', tot') =>
    0 < reqTokens ∧ reqTokens ≤ tpmCap ∧
    rpmUsed < rpmCap ∧ tpmUsed + reqTokens ≤ tpmCap ∧
    rpdUsed < rpdCap ∧ totalUsed + reqTokens ≤ totalCap ∧
    rpm'.val = rpmUsed + 1 ∧ tpm'.val = tpmUsed + reqTokens ∧
    rpd'.val = rpdUsed + 1 ∧ tot'.val = totalUsed + reqTokens
  | .Err code =>
    if reqTokens = 0 ∨ tpmCap < reqTokens then code.val = 1
    else if rpmCap ≤ rpmUsed then code.val = 2
    else if tpmCap < tpmUsed + reqTokens then code.val = 3
    else if rpdCap ≤ rpdUsed then code.val = 4
    else totalCap < totalUsed + reqTokens ∧ code.val = 5

abbrev budgetAdmitProp : Prop :=
  ∀ (rpmUsed rpmCap tpmUsed tpmCap rpdUsed rpdCap totalUsed totalCap reqTokens : U64),
    budget.admit_budget rpmUsed rpmCap tpmUsed tpmCap rpdUsed rpdCap totalUsed totalCap reqTokens
      ⦃ budgetSpec rpmUsed.val rpmCap.val tpmUsed.val tpmCap.val
          rpdUsed.val rpdCap.val totalUsed.val totalCap.val reqTokens.val ⦄

theorem budgetAdmit : budgetAdmitProp := by
  intro rpmUsed rpmCap tpmUsed tpmCap rpdUsed rpdCap totalUsed totalCap reqTokens
  unfold budget.admit_budget
  split
  · rename_i hZero
    subst hZero
    have h1 : (0#u64).val = 0 ∨ tpmCap.val < (0#u64).val := Or.inl rfl
    simp only [WP.spec_ok, budgetSpec, ite_pos h1]
    rfl
  · rename_i hNonZero
    have hReqNe : reqTokens.val ≠ 0 := fun eq => hNonZero (UScalar.val_eq_imp _ _ eq)
    split
    · rename_i hGtCap
      change tpmCap.val < reqTokens.val at hGtCap
      have h1 : reqTokens.val = 0 ∨ tpmCap.val < reqTokens.val := Or.inr hGtCap
      simp only [WP.spec_ok, budgetSpec, ite_pos h1]
      rfl
    · rename_i hLeCap
      change ¬tpmCap.val < reqTokens.val at hLeCap
      have hNot1 : ¬(reqTokens.val = 0 ∨ tpmCap.val < reqTokens.val) := by omega
      split
      · rename_i hRpm
        change rpmCap.val ≤ rpmUsed.val at hRpm
        simp only [WP.spec_ok, budgetSpec, ite_neg hNot1, ite_pos hRpm]
        rfl
      · rename_i hRpmOk
        change ¬rpmCap.val ≤ rpmUsed.val at hRpmOk
        split
        · rename_i hTpmUsedGt
          change tpmCap.val < tpmUsed.val at hTpmUsedGt
          have hTpmOver : tpmCap.val < tpmUsed.val + reqTokens.val := by omega
          simp only [WP.spec_ok, budgetSpec, ite_neg hNot1, ite_neg hRpmOk, ite_pos hTpmOver]
          rfl
        · rename_i hTpmUsedLe
          change ¬tpmCap.val < tpmUsed.val at hTpmUsedLe
          step as ⟨remTpm, hRemTpm⟩
          split
          · rename_i hTpmRem
            change remTpm.val < reqTokens.val at hTpmRem
            have hTpmOver : tpmCap.val < tpmUsed.val + reqTokens.val := by omega
            simp only [WP.spec_ok, budgetSpec, ite_neg hNot1, ite_neg hRpmOk, ite_pos hTpmOver]
            rfl
          · rename_i hTpmOk
            change ¬remTpm.val < reqTokens.val at hTpmOk
            have hNot3 : ¬tpmCap.val < tpmUsed.val + reqTokens.val := by omega
            split
            · rename_i hRpd
              change rpdCap.val ≤ rpdUsed.val at hRpd
              simp only [WP.spec_ok, budgetSpec, ite_neg hNot1, ite_neg hRpmOk,
                ite_neg hNot3, ite_pos hRpd]
              rfl
            · rename_i hRpdOk
              change ¬rpdCap.val ≤ rpdUsed.val at hRpdOk
              split
              · rename_i hTotUsedGt
                change totalCap.val < totalUsed.val at hTotUsedGt
                have hTotOver : totalCap.val < totalUsed.val + reqTokens.val := by omega
                simp only [WP.spec_ok, budgetSpec, ite_neg hNot1, ite_neg hRpmOk,
                  ite_neg hNot3, ite_neg hRpdOk]
                exact ⟨hTotOver, rfl⟩
              · rename_i hTotUsedLe
                change ¬totalCap.val < totalUsed.val at hTotUsedLe
                step as ⟨remTot, hRemTot⟩
                split
                · rename_i hTotRem
                  change remTot.val < reqTokens.val at hTotRem
                  have hTotOver : totalCap.val < totalUsed.val + reqTokens.val := by omega
                  simp only [WP.spec_ok, budgetSpec, ite_neg hNot1, ite_neg hRpmOk,
                    ite_neg hNot3, ite_neg hRpdOk]
                  exact ⟨hTotOver, rfl⟩
                · rename_i hTotOk
                  change ¬remTot.val < reqTokens.val at hTotOk
                  step as ⟨rpm', hRpm'⟩
                  step as ⟨tpm', hTpm'⟩
                  step as ⟨rpd', hRpd'⟩
                  step as ⟨tot', hTot'⟩
                  simp only [budgetSpec]
                  exact ⟨by omega, by omega, by omega, by omega, by omega, by omega,
                    by omega, by omega, by omega, by omega⟩

#print axioms budgetAdmit

/-- Independent mathematical specification of pairwise boolean-probability
    consensus over basis points (`0..=10_000`). -/
def pairBoolSpec (a b maxSpread : Nat) :
    core.result.Result consensus.PairVerdict U8 → Prop
  | .Err code => (10000 < a ∨ 10000 < b ∨ 10000 < maxSpread) ∧ code.val = 1
  | .Ok verdict =>
    a ≤ 10000 ∧ b ≤ 10000 ∧ maxSpread ≤ 10000 ∧
    let spread := if a ≥ b then a - b else b - a
    verdict =
      if spread ≤ maxSpread then
        if 5000 ≤ a ∧ 5000 ≤ b then .AgreedTrue
        else if a < 5000 ∧ b < 5000 then .AgreedFalse
        else .Divergent
      else .Divergent

abbrev booleanPairConsensusProp : Prop :=
  ∀ (pA pB maxSpread : U16),
    consensus.adjudicate_boolean_pair pA pB maxSpread
      ⦃ pairBoolSpec pA.val pB.val maxSpread.val ⦄

theorem booleanPairConsensus : booleanPairConsensusProp := by
  intro pA pB maxSpread
  unfold consensus.adjudicate_boolean_pair
  split
  · rename_i hA
    change 10000 < pA.val at hA
    simp only [WP.spec_ok, pairBoolSpec]
    exact ⟨Or.inl hA, rfl⟩
  · rename_i hAOk
    change ¬10000 < pA.val at hAOk
    split
    · rename_i hB
      change 10000 < pB.val at hB
      simp only [WP.spec_ok, pairBoolSpec]
      exact ⟨Or.inr (Or.inl hB), rfl⟩
    · rename_i hBOk
      change ¬10000 < pB.val at hBOk
      split
      · rename_i hS
        change 10000 < maxSpread.val at hS
        simp only [WP.spec_ok, pairBoolSpec]
        exact ⟨Or.inr (Or.inr hS), rfl⟩
      · rename_i hSOk
        change ¬10000 < maxSpread.val at hSOk
        split
        · rename_i hGe
          change pB.val ≤ pA.val at hGe
          step as ⟨spread, hSpread⟩
          split
          · rename_i hSpOk
            change spread.val ≤ maxSpread.val at hSpOk
            have hSpLe : pA.val - pB.val ≤ maxSpread.val := by omega
            split
            · rename_i hA5
              change 5000 ≤ pA.val at hA5
              split
              · rename_i hB5
                change 5000 ≤ pB.val at hB5
                simp only [WP.spec_ok, pairBoolSpec, ite_pos hGe, ite_pos hSpLe]
                exact ⟨by omega, by omega, by omega, by simp [hA5, hB5]⟩
              · rename_i hBNot5
                change ¬5000 ≤ pB.val at hBNot5
                simp only [WP.spec_ok, pairBoolSpec, ite_pos hGe, ite_pos hSpLe]
                exact ⟨by omega, by omega, by omega, by
                  have hlt : ¬(5000 ≤ pA.val ∧ 5000 ≤ pB.val) := fun h => hBNot5 h.2
                  have hlt2 : ¬(pA.val < 5000 ∧ pB.val < 5000) := by omega
                  simp [hlt, hlt2]⟩
            · rename_i hANot5
              change ¬5000 ≤ pA.val at hANot5
              split
              · rename_i hBLt5
                change pB.val < 5000 at hBLt5
                simp only [WP.spec_ok, pairBoolSpec, ite_pos hGe, ite_pos hSpLe]
                exact ⟨by omega, by omega, by omega, by
                  have h1 : ¬(5000 ≤ pA.val ∧ 5000 ≤ pB.val) := fun h => hANot5 h.1
                  have h2 : pA.val < 5000 ∧ pB.val < 5000 := by omega
                  simp [h1, h2]⟩
              · rename_i hBNotLt5
                change ¬pB.val < 5000 at hBNotLt5
                simp only [WP.spec_ok, pairBoolSpec, ite_pos hGe, ite_pos hSpLe]
                exact ⟨by omega, by omega, by omega, by omega⟩
          · rename_i hSpBad
            change ¬spread.val ≤ maxSpread.val at hSpBad
            have hSpGt : ¬(pA.val - pB.val ≤ maxSpread.val) := by omega
            simp only [WP.spec_ok, pairBoolSpec, ite_pos hGe, ite_neg hSpGt]
            exact ⟨by omega, by omega, by omega, trivial⟩
        · rename_i hLt
          change ¬pB.val ≤ pA.val at hLt
          step as ⟨spread, hSpread⟩
          split
          · rename_i hSpOk
            change spread.val ≤ maxSpread.val at hSpOk
            have hSpLe : pB.val - pA.val ≤ maxSpread.val := by omega
            split
            · rename_i hA5
              change 5000 ≤ pA.val at hA5
              split
              · rename_i hB5
                change 5000 ≤ pB.val at hB5
                simp only [WP.spec_ok, pairBoolSpec, ite_neg hLt, ite_pos hSpLe]
                exact ⟨by omega, by omega, by omega, by simp [hA5, hB5]⟩
              · rename_i hBNot5
                change ¬5000 ≤ pB.val at hBNot5
                simp only [WP.spec_ok, pairBoolSpec, ite_neg hLt, ite_pos hSpLe]
                exact ⟨by omega, by omega, by omega, by omega⟩
            · rename_i hANot5
              change ¬5000 ≤ pA.val at hANot5
              split
              · rename_i hBLt5
                change pB.val < 5000 at hBLt5
                simp only [WP.spec_ok, pairBoolSpec, ite_neg hLt, ite_pos hSpLe]
                exact ⟨by omega, by omega, by omega, by
                  have h1 : ¬(5000 ≤ pA.val ∧ 5000 ≤ pB.val) := fun h => hANot5 h.1
                  have h2 : pA.val < 5000 ∧ pB.val < 5000 := by omega
                  simp [h1, h2]⟩
              · rename_i hBNotLt5
                change ¬pB.val < 5000 at hBNotLt5
                simp only [WP.spec_ok, pairBoolSpec, ite_neg hLt, ite_pos hSpLe]
                exact ⟨by omega, by omega, by omega, by
                  have h1 : ¬(5000 ≤ pA.val ∧ 5000 ≤ pB.val) := fun h => hANot5 h.1
                  have h2 : ¬(pA.val < 5000 ∧ pB.val < 5000) := fun h => hBNotLt5 h.2
                  simp [h1, h2]⟩
          · rename_i hSpBad
            change ¬spread.val ≤ maxSpread.val at hSpBad
            have hSpGt : ¬(pB.val - pA.val ≤ maxSpread.val) := by omega
            simp only [WP.spec_ok, pairBoolSpec, ite_neg hLt, ite_neg hSpGt]
            exact ⟨by omega, by omega, by omega, trivial⟩

#print axioms booleanPairConsensus

end Decide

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

def scoreNat : triage.ScoreOut → Option Nat
  | .Unassessed => none
  | .Assessed v => some v.val

def specEvalV2 (inp : triage.TriageKernelInput) :
    triage.TriageKernelOut → Prop
  | out =>
    let f := fanInFactorNat inp.fan_in_obs
    let miss :=
      missingBitNat inp.non_vacuous + missingBitNat inp.postcond_rejects_trivial +
      missingBitNat inp.has_exec_oracle + missingBitNat inp.has_metamorphic +
      missingBitNat inp.payoff_elision + missingBitNat inp.payoff_halting +
      missingBitNat inp.payoff_retry + missingBitNat inp.payoff_fast_path +
      missingBitNat inp.payoff_upstream + missingBitNat inp.blast_radius
    let aeneasWant : Option Nat := match inp.coverage with
      | .Unknown => none
      | .Blocked => some 0
      | .SupportedConfirmed =>
        some (wavg3Nat 10000 2 (sig0Nat inp.non_vacuous) 1 (sig0Nat inp.postcond_rejects_trivial) 1)
    let elisionWant : Option Nat :=
      if !inp.checks.opt_elision_complete then none
      else if !inp.checks.surviving_opt_any then some 0
      else some (mulBpNat (wavg3Nat 10000 1 (sig0Nat inp.payoff_elision) 6 (sig0Nat inp.blast_radius) 3) f)
    let haltingWant : Option Nat := match inp.loop_obs with
      | .Incomplete => none
      | .Complete hasLoops isRec =>
        if !hasLoops && !isRec then some 0
        else some (mulBpNat (wavg3Nat 10000 1 (sig0Nat inp.payoff_halting) 6 (sig0Nat inp.blast_radius) 3) f)
    let retryWant : Option Nat :=
      some (wavg2Nat (sig0Nat inp.payoff_retry) 7 (sig0Nat inp.blast_radius) 3)
    let upstackWant : Option Nat := match inp.fan_in_obs with
      | .Incomplete => none
      | .Complete _ =>
        some (mulBpNat (wavg2Nat (sig0Nat inp.payoff_fast_path) 5 (sig0Nat inp.payoff_upstream) 5) f)
    let propWant : Option Nat :=
      some (max (sig0Nat inp.has_exec_oracle) (sig0Nat inp.has_metamorphic))
    let kaniWant : Option Nat := match inp.coverage with
      | .Unknown => none
      | .SupportedConfirmed | .Blocked =>
        if inp.mut_rec_contract || inp.has_dyn then some 2500
        else if !inp.checks.mir_complete then none
        else
          let base := if inp.checks.known_any || inp.has_unsafe_body then 10000 else 5000
          some (wavg2Nat base 6 (sig0Nat inp.blast_radius) 4)
    scoreNat out.aeneas_fit = aeneasWant ∧
    scoreNat out.check_elision_payoff = elisionWant ∧
    scoreNat out.halting_payoff = haltingWant ∧
    scoreNat out.envelope_retry_payoff = retryWant ∧
    scoreNat out.upstack_refinement_payoff = upstackWant ∧
    scoreNat out.proptest_fit = propWant ∧
    scoreNat out.kani_fit = kaniWant ∧
    out.fan_in_unknown = (match inp.fan_in_obs with | .Incomplete => true | .Complete _ => false) ∧
    out.missing_count.val = miss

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

private theorem cast_u16_u32 (x : U16) :
    ∃ r : U32, UScalar.cast .U32 x = r ∧ r.val = x.val := by
  refine ⟨UScalar.cast .U32 x, rfl, ?_⟩
  rw [UScalar.cast_val_eq]
  change x.val % 2 ^ 32 = x.val
  have hx : x.val < 65536 := by simpa [UScalarTy.numBits] using x.hBounds
  omega

private theorem cast_u32_u16 (x : U32) (hx : x.val ≤ 10000) :
    (UScalar.cast .U16 x).val = x.val := by
  rw [UScalar.cast_val_eq]
  change x.val % 2 ^ 16 = x.val
  omega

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
          let i19 ← triage.sig0 inp.postcond_rejects_trivial
          let i20 ← triage.wavg3 10000#u16 2#u16 i18 1#u16 i19 1#u16
          Result.ok (triage.Coverage.SupportedConfirmed, triage.ScoreOut.Assessed i20)
        | .Blocked => Result.ok (triage.Coverage.Blocked, triage.ScoreOut.Assessed 0#u16)
        | .Unknown => Result.ok (triage.Coverage.Unknown, triage.ScoreOut.Unassessed))
      ⦃ p => p.1 = inp.coverage ∧
        scoreNat p.2 = (match inp.coverage with
          | .Unknown => none
          | .Blocked => some 0
          | .SupportedConfirmed => some (wavg3Nat 10000 2 (sig0Nat inp.non_vacuous) 1 (sig0Nat inp.postcond_rejects_trivial) 1)) ⦄ := by
    cases inp.coverage
    · simp only [hs0, hs1, bind_ok]
      apply WP.spec_bind (wavg3_spec 10000#u16 2#u16 s0 1#u16 s1 1#u16
        (by decide) (by omega) (by omega) (by decide) (by decide))
      intro r hr
      simp [WP.spec_ok, scoreNat, hr.1, hs0v, hs1v]
    · simp [WP.spec_ok, scoreNat]
    · simp [WP.spec_ok, scoreNat]
  have helis_spec :
      (if inp.checks.opt_elision_complete then do
        let i18 ← if inp.checks.surviving_opt_any then do
          let i19 ← triage.sig0 inp.payoff_elision
          let i20 ← triage.sig0 inp.blast_radius
          let i21 ← triage.wavg3 10000#u16 1#u16 i19 6#u16 i20 3#u16
          triage.mul_bp i21 f_bp
        else Result.ok 0#u16
        Result.ok (triage.ScoreOut.Assessed i18)
      else Result.ok triage.ScoreOut.Unassessed)
      ⦃ eRes => scoreNat eRes = (if !inp.checks.opt_elision_complete then none
        else if !inp.checks.surviving_opt_any then some 0
        else some (mulBpNat (wavg3Nat 10000 1 (sig0Nat inp.payoff_elision) 6 (sig0Nat inp.blast_radius) 3) (fanInFactorNat inp.fan_in_obs))) ⦄ := by
    cases hc1 : inp.checks.opt_elision_complete
    · simp only [Bool.false_eq_true, ↓reduceIte, Bool.not_false, WP.spec_ok, scoreNat]
    · cases hc2 : inp.checks.surviving_opt_any
      · simp [WP.spec_ok, scoreNat]
      · simp only [↓reduceIte, Bool.not_true, Bool.false_eq_true, hs4, hs9, bind_ok, bind_tc_ok]
        have hinner :
            (do
              let w ← triage.wavg3 10000#u16 1#u16 s4 6#u16 s9 3#u16
              triage.mul_bp w f_bp)
            ⦃ m => m.val = mulBpNat (wavg3Nat 10000 1 (sig0Nat inp.payoff_elision) 6 (sig0Nat inp.blast_radius) 3) (fanInFactorNat inp.fan_in_obs) ⦄ := by
          apply WP.spec_bind (wavg3_spec 10000#u16 1#u16 s4 6#u16 s9 3#u16
            (by decide) (by omega) (by omega) (by decide) (by decide))
          intro w hw
          apply WP.spec_mono (mul_bp_spec w f_bp hw.2 hfb)
          intro m hm
          rw [hm.1, hw.1, hf_val, hs4v, hs9v]; rfl
        apply WP.spec_bind hinner
        intro m hm
        simp only [WP.spec_ok, scoreNat, hm]
  have hhalt_spec :
      (match inp.loop_obs with
        | .Incomplete => Result.ok triage.ScoreOut.Unassessed
        | .Complete has_loops is_recursive => do
          let i18 ← if has_loops then do
            let i19 ← triage.sig0 inp.payoff_halting
            let i20 ← triage.sig0 inp.blast_radius
            let i21 ← triage.wavg3 10000#u16 1#u16 i19 6#u16 i20 3#u16
            triage.mul_bp i21 f_bp
          else if is_recursive then do
            let i19 ← triage.sig0 inp.payoff_halting
            let i20 ← triage.sig0 inp.blast_radius
            let i21 ← triage.wavg3 10000#u16 1#u16 i19 6#u16 i20 3#u16
            triage.mul_bp i21 f_bp
          else Result.ok 0#u16
          Result.ok (triage.ScoreOut.Assessed i18))
      ⦃ hRes => scoreNat hRes = (match inp.loop_obs with
        | .Incomplete => none
        | .Complete hasLoops isRec =>
          if !hasLoops && !isRec then some 0
          else some (mulBpNat (wavg3Nat 10000 1 (sig0Nat inp.payoff_halting) 6 (sig0Nat inp.blast_radius) 3) (fanInFactorNat inp.fan_in_obs))) ⦄ := by
    cases inp.loop_obs with
    | Incomplete => simp only [WP.spec_ok, scoreNat]
    | Complete hl hr =>
      cases hl <;> cases hr
      · simp [WP.spec_ok, scoreNat]
      all_goals (
        simp only [↓reduceIte, Bool.not_true, Bool.not_false, Bool.false_and, Bool.true_and,
          Bool.false_eq_true, hs5, hs9, bind_ok, bind_tc_ok]
        have hinner :
            (do
              let w ← triage.wavg3 10000#u16 1#u16 s5 6#u16 s9 3#u16
              triage.mul_bp w f_bp)
            ⦃ m => m.val = mulBpNat (wavg3Nat 10000 1 (sig0Nat inp.payoff_halting) 6 (sig0Nat inp.blast_radius) 3) (fanInFactorNat inp.fan_in_obs) ⦄ := by
          apply WP.spec_bind (wavg3_spec 10000#u16 1#u16 s5 6#u16 s9 3#u16
            (by decide) (by omega) (by omega) (by decide) (by decide))
          intro w hw
          apply WP.spec_mono (mul_bp_spec w f_bp hw.2 hfb)
          intro m hm
          rw [hm.1, hw.1, hf_val, hs5v, hs9v]; rfl
        apply WP.spec_bind hinner
        intro m hm
        simp only [WP.spec_ok, scoreNat, hm])
  have hup_spec (ou : triage.ObsU32) (hou : ou = inp.fan_in_obs) :
      (match ou with
        | .Incomplete => Result.ok triage.ScoreOut.Unassessed
        | .Complete _ => do
          let i21 ← triage.sig0 inp.payoff_fast_path
          let i22 ← triage.sig0 inp.payoff_upstream
          let i23 ← triage.wavg2 i21 5#u16 i22 5#u16
          let i24 ← triage.mul_bp i23 f_bp
          Result.ok (triage.ScoreOut.Assessed i24))
      ⦃ uRes => scoreNat uRes = (match inp.fan_in_obs with
        | .Incomplete => none
        | .Complete _ =>
          some (mulBpNat (wavg2Nat (sig0Nat inp.payoff_fast_path) 5 (sig0Nat inp.payoff_upstream) 5) (fanInFactorNat inp.fan_in_obs))) ⦄ := by
    subst hou
    cases hfi : inp.fan_in_obs with
    | Incomplete => simp only [WP.spec_ok, scoreNat]
    | Complete n =>
      simp only [hs7, hs8, bind_ok]
      apply WP.spec_bind (wavg2_spec s7 5#u16 s8 5#u16
        (by omega) (by omega) (by decide) (by decide))
      intro w hw
      apply WP.spec_bind (mul_bp_spec w f_bp hw.2 hfb)
      intro m hm
      simp [hfi, WP.spec_ok, scoreNat, hm.1, hw.1, hf_val, hs7v, hs8v]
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
  simp only [hs6, hs9, bind_ok]
  apply WP.spec_bind (wavg2_spec s6 7#u16 s9 3#u16 (by omega) (by omega) (by decide) (by decide))
  rintro retR ⟨hret_v, _⟩
  apply WP.spec_bind (hup_spec inp.fan_in_obs rfl)
  intro uRes hu_s
  apply WP.spec_bind (show triage.sig0 inp.has_exec_oracle ⦃ x => x = s2 ⦄ by simp only [hs2, WP.spec_ok])
  rintro _ rfl
  apply WP.spec_bind (show triage.sig0 inp.has_metamorphic ⦃ x => x = s3 ⦄ by simp only [hs3, WP.spec_ok])
  rintro _ rfl
  apply WP.spec_bind hmax_spec
  intro pRes hp_s
  let mkOut (kf : triage.ScoreOut) : core.result.Result triage.TriageKernelOut U8 :=
    core.result.Result.Ok {
      aeneas_fit := aRes
      check_elision_payoff := eRes
      halting_payoff := hRes
      envelope_retry_payoff := triage.ScoreOut.Assessed retR
      upstack_refinement_payoff := uRes
      proptest_fit := triage.ScoreOut.Assessed pRes
      kani_fit := kf
      fan_in_unknown := fan_in_unknown
      missing_count := miss
    }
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
        let i22 ← triage.wavg2 base 6#u16 s9 4#u16
        Result.ok (mkOut (triage.ScoreOut.Assessed i22))
      else
        Result.ok (mkOut triage.ScoreOut.Unassessed))
      ⦃ res => match res with | core.result.Result.Ok out => specEvalV2 inp out | core.result.Result.Err _ => False ⦄ := by
    have h7 : (7#u16).val = 7 := rfl
    have h3 : (3#u16).val = 3 := rfl
    have h6 : (6#u16).val = 6 := rfl
    have h4 : (4#u16).val = 4 := rfl
    have h5k : (5000#u16).val = 5000 := rfl
    have h10k : (10000#u16).val = 10000 := rfl
    have h2500 : (2500#u16).val = 2500 := rfl
    cases hm : inp.mut_rec_contract <;> cases hd : inp.has_dyn
    · cases hmir : inp.checks.mir_complete
      · simp only [Bool.false_eq_true, ↓reduceIte, Bool.or_self, Bool.not_false,
          WP.spec_ok, mkOut, specEvalV2, scoreNat, hret_v, hp_s, hmiss_eq, hfu, hs6v, hs9v,
          h7, h3]
        refine ⟨ha_s, he_s, hh_s, trivial, hu_s, trivial, ?_, trivial, trivial⟩
        cases hcov : inp.coverage
        · simp [hm, hd, hmir]
        · simp [hm, hd, hmir]
        · exact absurd hcov hnotU
      · cases hkn : inp.checks.known_any <;> cases huns : inp.has_unsafe_body
        · simp only [Bool.false_eq_true, ↓reduceIte, Bool.or_self, Bool.not_true, bind_ok]
          apply WP.spec_bind (wavg2_spec 5000#u16 6#u16 s9 4#u16
            (by decide) (by omega) (by decide) (by decide))
          rintro w ⟨hw_v, _⟩
          simp only [WP.spec_ok, mkOut, specEvalV2, scoreNat, hret_v, hp_s, hmiss_eq, hfu,
            hm, hd, hmir, hkn, huns, hw_v, hs6v, hs9v, h7, h3, h6, h4, h5k,
            Bool.or_self, Bool.false_eq_true, Bool.not_true, ↓reduceIte]
          refine ⟨ha_s, he_s, hh_s, trivial, hu_s, trivial, ?_, trivial, trivial⟩
          cases hcov : inp.coverage
          · simp [hm, hd, hmir, hkn, huns]
          · simp [hm, hd, hmir, hkn, huns]
          · exact absurd hcov hnotU
        · simp only [Bool.false_eq_true, ↓reduceIte, Bool.or_self, Bool.or_true, Bool.not_true, bind_ok]
          apply WP.spec_bind (wavg2_spec 10000#u16 6#u16 s9 4#u16
            (by decide) (by omega) (by decide) (by decide))
          rintro w ⟨hw_v, _⟩
          simp only [WP.spec_ok, mkOut, specEvalV2, scoreNat, hret_v, hp_s, hmiss_eq, hfu,
            hm, hd, hmir, hkn, huns, hw_v, hs6v, hs9v, h7, h3, h6, h4, h10k,
            Bool.or_self, Bool.or_true, Bool.false_eq_true, Bool.not_true, ↓reduceIte]
          refine ⟨ha_s, he_s, hh_s, trivial, hu_s, trivial, ?_, trivial, trivial⟩
          cases hcov : inp.coverage
          · simp [hm, hd, hmir, hkn, huns]
          · simp [hm, hd, hmir, hkn, huns]
          · exact absurd hcov hnotU
        · simp only [Bool.false_eq_true, ↓reduceIte, Bool.or_self, Bool.or_false, Bool.true_or, Bool.not_true, bind_ok]
          apply WP.spec_bind (wavg2_spec 10000#u16 6#u16 s9 4#u16
            (by decide) (by omega) (by decide) (by decide))
          rintro w ⟨hw_v, _⟩
          simp only [WP.spec_ok, mkOut, specEvalV2, scoreNat, hret_v, hp_s, hmiss_eq, hfu,
            hm, hd, hmir, hkn, huns, hw_v, hs6v, hs9v, h7, h3, h6, h4, h10k,
            Bool.or_self, Bool.or_false, Bool.true_or, Bool.false_eq_true, Bool.not_true, ↓reduceIte]
          refine ⟨ha_s, he_s, hh_s, trivial, hu_s, trivial, ?_, trivial, trivial⟩
          cases hcov : inp.coverage
          · simp [hm, hd, hmir, hkn, huns]
          · simp [hm, hd, hmir, hkn, huns]
          · exact absurd hcov hnotU
        · simp only [Bool.false_eq_true, ↓reduceIte, Bool.or_self, Bool.or_true, Bool.true_or, Bool.not_true, bind_ok]
          apply WP.spec_bind (wavg2_spec 10000#u16 6#u16 s9 4#u16
            (by decide) (by omega) (by decide) (by decide))
          rintro w ⟨hw_v, _⟩
          simp only [WP.spec_ok, mkOut, specEvalV2, scoreNat, hret_v, hp_s, hmiss_eq, hfu,
            hm, hd, hmir, hkn, huns, hw_v, hs6v, hs9v, h7, h3, h6, h4, h10k,
            Bool.or_self, Bool.or_true, Bool.true_or, Bool.false_eq_true, Bool.not_true, ↓reduceIte]
          refine ⟨ha_s, he_s, hh_s, trivial, hu_s, trivial, ?_, trivial, trivial⟩
          cases hcov : inp.coverage
          · simp [hm, hd, hmir, hkn, huns]
          · simp [hm, hd, hmir, hkn, huns]
          · exact absurd hcov hnotU
    all_goals
      simp only [↓reduceIte, Bool.false_eq_true, Bool.or_true, Bool.true_or, WP.spec_ok, mkOut,
        specEvalV2, scoreNat, hret_v, hp_s, hmiss_eq, hfu, hm, hd, hs6v, hs9v, h7, h3, h2500]
      refine ⟨ha_s, he_s, hh_s, trivial, hu_s, trivial, ?_, trivial, trivial⟩
      cases hcov : inp.coverage
      · simp [hm, hd]
      · simp [hm, hd]
      · exact absurd hcov hnotU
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
            let i22 ← triage.wavg2 base 6#u16 s9 4#u16
            Result.ok (mkOut (triage.ScoreOut.Assessed i22))
          else Result.ok (mkOut triage.ScoreOut.Unassessed)
        | triage.Coverage.Blocked =>
          if inp.mut_rec_contract = true then Result.ok (mkOut (triage.ScoreOut.Assessed 2500#u16))
          else if inp.has_dyn = true then Result.ok (mkOut (triage.ScoreOut.Assessed 2500#u16))
          else if inp.checks.mir_complete = true then do
            let base ←
              if inp.checks.known_any = true then Result.ok 10000#u16
              else if inp.has_unsafe_body = true then Result.ok 10000#u16
              else Result.ok 5000#u16
            let i22 ← triage.wavg2 base 6#u16 s9 4#u16
            Result.ok (mkOut (triage.ScoreOut.Assessed i22))
          else Result.ok (mkOut triage.ScoreOut.Unassessed)
        | triage.Coverage.Unknown =>
          Result.ok (mkOut triage.ScoreOut.Unassessed))
      ⦃ (res : core.result.Result triage.TriageKernelOut U8) => match res with | core.result.Result.Ok out => specEvalV2 inp out | core.result.Result.Err _ => False ⦄ := by
    cases hcov : inp.coverage
    · exact hbranch (by simp [hcov])
    · exact hbranch (by simp [hcov])
    · have h7 : (7#u16).val = 7 := rfl
      have h3 : (3#u16).val = 3 := rfl
      simp only [WP.spec_ok, mkOut, specEvalV2, scoreNat, hcov, hret_v,
        hp_s, hmiss_eq, hfu, hs6v, hs9v, h7, h3]
      simp only [scoreNat, hcov] at ha_s
      simp only [scoreNat] at he_s hh_s hu_s
      exact ⟨ha_s, he_s, hh_s, trivial, hu_s, trivial, trivial, trivial, trivial⟩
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

private theorem wavg3Nat_le_10000 {a wa b wb c wc : Nat}
    (ha : a ≤ 10000) (hb : b ≤ 10000) (hc : c ≤ 10000) (_hw : 0 < wa + wb + wc) :
    wavg3Nat a wa b wb c wc ≤ 10000 := by
  unfold wavg3Nat
  apply Nat.div_le_of_le_mul
  nlinarith

private theorem wavg2Nat_le_10000 {a wa b wb : Nat}
    (ha : a ≤ 10000) (hb : b ≤ 10000) (_hw : 0 < wa + wb) :
    wavg2Nat a wa b wb ≤ 10000 := by
  unfold wavg2Nat
  apply Nat.div_le_of_le_mul
  nlinarith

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
    cases hcov : inp.coverage <;> simp only [hcov] at ha ⊢
    · cases hf : out.aeneas_fit <;> simp only [hf, scoreNat] at ha ⊢
      · simp at ha
      · have hv := Option.some.inj ha
        have h0 := sig0_le_of_valid _ hsig.1
        have h1 := sig0_le_of_valid _ hsig.2.1
        rw [hv]; unfold wavg3Nat; constructor <;> omega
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
        else match out.check_elision_payoff with
          | .Unassessed => False
          | .Assessed v => v.val ≤ 10000 ⦄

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
    cases hc1 : inp.checks.opt_elision_complete <;> simp only [hc1, Bool.not_false, Bool.not_true, ↓reduceIte] at he ⊢
    · cases hf : out.check_elision_payoff <;> simp [hf, scoreNat] at he ⊢
    · cases hc2 : inp.checks.surviving_opt_any <;> simp only [hc2, Bool.not_false, Bool.not_true, ↓reduceIte] at he ⊢
      · cases hf : out.check_elision_payoff <;> simp only [hf, scoreNat] at he ⊢
        · simp at he
        · rename_i v
          simp only [Bool.false_eq_true, ↓reduceIte] at he
          have hv : v.val = (0#u16).val := Option.some.inj he
          exact congrArg triage.ScoreOut.Assessed (UScalar.val_eq_imp _ _ hv)
      · cases hf : out.check_elision_payoff <;> simp only [hf, scoreNat] at he ⊢
        · simp at he
        · have hv := Option.some.inj he
          have h4 := sig0_le_of_valid _ hsig.2.2.2.2.1
          have h9 := sig0_le_of_valid _ hsig.2.2.2.2.2.2.2.2.2
          rw [hv]
          exact mulBpNat_le_10000 (wavg3Nat_le_10000 (by decide) h4 h9 (by decide)) (fan_in_bounds inp.fan_in_obs).2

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
          match out.halting_payoff with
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
    cases hl : inp.loop_obs with
    | Incomplete =>
      simp only [hl] at hh ⊢
      cases hf : out.halting_payoff <;> simp [hf, scoreNat] at hh ⊢
    | Complete a b =>
      cases a <;> cases b <;> simp only [hl, Bool.not_false, Bool.not_true, Bool.true_and, Bool.false_and, ↓reduceIte] at hh ⊢
      · cases hf : out.halting_payoff <;> simp only [hf, scoreNat] at hh ⊢
        · simp at hh
        · rename_i v
          have hv : v.val = (0#u16).val := Option.some.inj hh
          exact congrArg triage.ScoreOut.Assessed (UScalar.val_eq_imp _ _ hv)
      all_goals (
        cases hf : out.halting_payoff <;> simp only [hf, scoreNat] at hh ⊢
        · simp at hh
        · have hv := Option.some.inj hh
          have h5 := sig0_le_of_valid _ hsig.2.2.2.2.2.1
          have h9 := sig0_le_of_valid _ hsig.2.2.2.2.2.2.2.2.2
          rw [hv]
          exact mulBpNat_le_10000 (wavg3Nat_le_10000 (by decide) h5 h9 (by decide)) (fan_in_bounds inp.fan_in_obs).2)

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
    cases hcov : inp.coverage <;> simp only [hcov] at hk ⊢
    case Unknown => cases hf : out.kani_fit <;> simp [hf, scoreNat] at hk ⊢
    all_goals (
      cases hm : inp.mut_rec_contract || inp.has_dyn <;> simp only [hm, ↓reduceIte] at hk ⊢
      · cases hmir : inp.checks.mir_complete <;> simp only [hmir, Bool.not_false, Bool.not_true, ↓reduceIte] at hk ⊢
        · cases hf : out.kani_fit <;> simp [hf, scoreNat] at hk ⊢
        · cases hf : out.kani_fit <;> simp only [hf, scoreNat] at hk ⊢
          · simp at hk
          · have hv := Option.some.inj hk
            have h9 := sig0_le_of_valid _ hsig.2.2.2.2.2.2.2.2.2
            rw [hv]
            exact wavg2Nat_le_10000 (by split <;> decide) h9 (by decide)
      · cases hf : out.kani_fit <;> simp only [hf, scoreNat] at hk ⊢
        · simp at hk
        · rename_i v
          have hv : v.val = (2500#u16).val := Option.some.inj hk
          exact congrArg triage.ScoreOut.Assessed (UScalar.val_eq_imp _ _ hv))

#print axioms kaniFitPrecedence

abbrev poolSignalPairSpecProp : Prop :=
  ∀ (pA pB maxSpread : U16),
    triage.pool_signal_pair pA pB maxSpread ⦃ res =>
      match res with
      | .Err code => (10000 < pA.val ∨ 10000 < pB.val ∨ 10000 < maxSpread.val) ∧ code.val = 1
      | .Ok ps =>
        pA.val ≤ 10000 ∧ pB.val ≤ 10000 ∧ maxSpread.val ≤ 10000 ∧
        ps.spread_bps.val = (if pA.val ≥ pB.val then pA.val - pB.val else pB.val - pA.val) ∧
        ps.pooled_mean_bps.val = (pA.val + pB.val) / 2 ∧
        ps.answer_disagreement = ((5000 ≤ pA.val) != (5000 ≤ pB.val)) ∧
        ps.excessive_spread = decide (ps.spread_bps.val > maxSpread.val) ∧
        ps.uncertain_pooled_mean = decide (3500 < ps.pooled_mean_bps.val ∧ ps.pooled_mean_bps.val < 6500) ⦄

theorem poolSignalPairSpec : poolSignalPairSpecProp := by
  intro pA pB maxSpread
  unfold triage.pool_signal_pair
  by_cases hA : 10000 < pA.val
  · have : pA > 10000#u16 := hA
    simp [this, WP.spec_ok, hA]
  by_cases hB : 10000 < pB.val
  · have hA' : ¬pA > 10000#u16 := hA
    have : pB > 10000#u16 := hB
    simp [hA', this, WP.spec_ok, hB]
  by_cases hS : 10000 < maxSpread.val
  · have hA' : ¬pA > 10000#u16 := hA
    have hB' : ¬pB > 10000#u16 := hB
    have : maxSpread > 10000#u16 := hS
    simp [hA', hB', this, WP.spec_ok, hS]
  have hA' : ¬pA > 10000#u16 := hA
  have hB' : ¬pB > 10000#u16 := hB
  have hS' : ¬maxSpread > 10000#u16 := hS
  simp only [hA', hB', hS', ↓reduceIte]
  by_cases hge : pB.val ≤ pA.val
  · have hge' : pA >= pB := hge
    simp only [hge', ↓reduceIte]
    step as ⟨sp, hsp⟩
    obtain ⟨a32, ha_eq, ha32⟩ := cast_u16_u32 pA
    obtain ⟨b32, hb_eq, hb32⟩ := cast_u16_u32 pB
    rw [ha_eq, hb_eq]
    dsimp only [lift]
    simp only [bind_ok]
    step as ⟨sum32, hsum32⟩
    step as ⟨mean32, hmean32⟩
    have hm_val := cast_u32_u16 mean32 (by omega)
    split
    · rename_i hgt
      have hgt' : 3500 < mean32.val := by
        change 3500 < (UScalar.cast .U16 mean32).val at hgt; omega
      simp only [WP.spec_ok]
      refine ⟨by omega, by omega, by omega, by omega, by rw [hm_val]; omega, rfl, rfl, ?_⟩
      simp [hm_val, hgt']
    · rename_i hngt
      have hngt' : ¬3500 < mean32.val := by
        change ¬3500 < (UScalar.cast .U16 mean32).val at hngt; omega
      simp only [WP.spec_ok]
      refine ⟨by omega, by omega, by omega, by omega, by rw [hm_val]; omega, rfl, rfl, ?_⟩
      simp [hm_val, hngt']
  · have hge' : ¬(pA >= pB) := hge
    simp only [hge', ↓reduceIte]
    step as ⟨sp, hsp⟩
    obtain ⟨a32, ha_eq, ha32⟩ := cast_u16_u32 pA
    obtain ⟨b32, hb_eq, hb32⟩ := cast_u16_u32 pB
    rw [ha_eq, hb_eq]
    dsimp only [lift]
    simp only [bind_ok]
    step as ⟨sum32, hsum32⟩
    step as ⟨mean32, hmean32⟩
    have hm_val := cast_u32_u16 mean32 (by omega)
    split
    · rename_i hgt
      have hgt' : 3500 < mean32.val := by
        change 3500 < (UScalar.cast .U16 mean32).val at hgt; omega
      simp only [WP.spec_ok]
      refine ⟨by omega, by omega, by omega, by omega, by rw [hm_val]; omega, rfl, rfl, ?_⟩
      simp [hm_val, hgt']
    · rename_i hngt
      have hngt' : ¬3500 < mean32.val := by
        change ¬3500 < (UScalar.cast .U16 mean32).val at hngt; omega
      simp only [WP.spec_ok]
      refine ⟨by omega, by omega, by omega, by omega, by rw [hm_val]; omega, rfl, rfl, ?_⟩
      simp [hm_val, hngt']

#print axioms poolSignalPairSpec

abbrev obligationPrecedesSpecProp : Prop :=
  ∀ (tA : U8) (mA : Bool) (sA : triage.ScoreOut) (tB : U8) (mB : Bool) (sB : triage.ScoreOut),
    triage.obligation_precedes tA mA sA tB mB sB ⦃ r =>
      r = true ↔
        (tA.val > tB.val) ∨
        (tA.val = tB.val ∧ mA = true ∧ mB = false) ∨
        (tA.val = tB.val ∧ mA = mB ∧ match sA, sB with
          | .Assessed va, .Assessed vb => va.val > vb.val
          | .Assessed _, .Unassessed => true
          | .Unassessed, _ => false) ⦄

theorem obligationPrecedesSpec : obligationPrecedesSpecProp := by
  intro tA mA sA tB mB sB
  unfold triage.obligation_precedes
  by_cases ht : tA != tB
  · have hne : tA.val ≠ tB.val := by
      simp only [bne_iff_ne, ne_eq] at ht
      intro e; exact ht (UScalar.val_eq_imp _ _ e)
    simp [ht, hne, WP.spec_ok]
  · have heq : tA.val = tB.val := by
      simp only [bne_iff_ne, ne_eq, not_not] at ht
      exact congrArg UScalar.val ht
    simp only [ht, heq, gt_iff_lt, lt_self_iff_false, false_or]
    cases mA <;> cases mB <;> cases sA <;> cases sB <;>
      simp [WP.spec_ok]

#print axioms obligationPrecedesSpec

/-- Independent mathematical specification of proof-receipt freshness admission. -/
def freshnessSpec (inputs : Nat) (proved stdAxioms negOk obOk inOk : Bool) :
    core.result.Result Bool U8 → Prop
  | .Err e => inputs = 0 ∧ e.val = 1
  | .Ok b =>
    0 < inputs ∧
    (b = true ↔
      (proved = true ∧ stdAxioms = true ∧ negOk = true ∧ obOk = true ∧ inOk = true))

abbrev freshnessAdmitProp : Prop :=
  ∀ (inputs : U32) (proved stdAxioms negOk obOk inOk : Bool),
    freshness.check_receipt_freshness inputs proved stdAxioms negOk obOk inOk
      ⦃ freshnessSpec inputs.val proved stdAxioms negOk obOk inOk ⦄

theorem freshnessAdmit : freshnessAdmitProp := by
  intro inputs proved stdAxioms negOk obOk inOk
  unfold freshness.check_receipt_freshness
  split
  · rename_i hZero
    subst hZero
    simp only [WP.spec_ok, freshnessSpec]
    exact ⟨rfl, rfl⟩
  · rename_i hNonZero
    have hPos : 0 < inputs.val := by
      have hNe : inputs.val ≠ 0 := fun eq => hNonZero (UScalar.val_eq_imp _ _ eq)
      omega
    cases proved
    · simp only [Bool.false_eq_true, ↓reduceIte, WP.spec_ok, freshnessSpec]
      exact ⟨hPos, ⟨False.elim, fun h => h.1⟩⟩
    · cases stdAxioms
      · simp only [↓reduceIte, Bool.false_eq_true, WP.spec_ok, freshnessSpec]
        exact ⟨hPos, ⟨False.elim, fun h => h.2.1⟩⟩
      · cases negOk
        · simp only [↓reduceIte, Bool.false_eq_true, WP.spec_ok, freshnessSpec]
          exact ⟨hPos, ⟨False.elim, fun h => h.2.2.1⟩⟩
        · cases obOk
          · simp only [↓reduceIte, Bool.false_eq_true, WP.spec_ok, freshnessSpec]
            exact ⟨hPos, ⟨False.elim, fun h => h.2.2.2.1⟩⟩
          · cases inOk
            · simp only [↓reduceIte, Bool.false_eq_true, WP.spec_ok, freshnessSpec]
              exact ⟨hPos, ⟨False.elim, fun h => h.2.2.2.2⟩⟩
            · simp only [↓reduceIte, WP.spec_ok, freshnessSpec, and_self]
              exact ⟨hPos, trivial⟩

#print axioms freshnessAdmit

end Verify
