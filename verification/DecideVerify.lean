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

theorem cast_u16_u32 (x : U16) :
    ∃ r : U32, UScalar.cast .U32 x = r ∧ r.val = x.val := by
  refine ⟨UScalar.cast .U32 x, rfl, ?_⟩
  rw [UScalar.cast_val_eq]
  change x.val % 2 ^ 32 = x.val
  have hx : x.val < 65536 := by simpa [UScalarTy.numBits] using x.hBounds
  omega

theorem cast_u32_u16 (x : U32) (hx : x.val ≤ 10000) :
    (UScalar.cast .U16 x).val = x.val := by
  rw [UScalar.cast_val_eq]
  change x.val % 2 ^ 16 = x.val
  omega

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
