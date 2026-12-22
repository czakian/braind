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

theorem budgetAdmit
    (rpmUsed rpmCap tpmUsed tpmCap rpdUsed rpdCap totalUsed totalCap reqTokens : U64) :
    budget.admit_budget rpmUsed rpmCap tpmUsed tpmCap rpdUsed rpdCap totalUsed totalCap reqTokens
      ⦃ budgetSpec rpmUsed.val rpmCap.val tpmUsed.val tpmCap.val
          rpdUsed.val rpdCap.val totalUsed.val totalCap.val reqTokens.val ⦄ := by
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

theorem booleanPairConsensus (pA pB maxSpread : U16) :
    consensus.adjudicate_boolean_pair pA pB maxSpread
      ⦃ pairBoolSpec pA.val pB.val maxSpread.val ⦄ := by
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

/-- Routes requiring formal Lean 4 or Charon/Aeneas extraction investment. -/
def isFormalRoute : triage.TriageAction → Bool
  | .PureLean4 | .AeneasLean4 | .AeneasPlusLean4 => true
  | _ => false

/-- Pure mathematical argmax over the five verification routes, breaking ties
    in favor of the earliest (most conservative) route achieving the peak score. -/
def conservativeArgmax (pTests pKani pLean pAeneas pBoth : Nat) : triage.TriageAction :=
  let peak := max (max (max (max pTests pKani) pLean) pAeneas) pBoth
  if pTests = peak then .TestsOnly
  else if pKani = peak then .BoundedKani
  else if pLean = peak then .PureLean4
  else if pAeneas = peak then .AeneasLean4
  else .AeneasPlusLean4

/-- Independent mathematical specification of verification-triage classification. -/
def expectedTriage (missing : Bool)
    (routeConf minConf pTests pKani pLean pAeneas pBoth roi minRoi : Nat) :
    triage.TriageAction :=
  if missing then .EscalateMissingEvidence
  else if routeConf < minConf then .EscalateLowConfidence
  else
    let winner := conservativeArgmax pTests pKani pLean pAeneas pBoth
    if roi < minRoi && isFormalRoute winner then .TestsOnly else winner

private theorem ite_ok {α : Type} (c : Prop) [Decidable c] (a b : α) :
    (if c then Result.ok a else Result.ok b) = Result.ok (if c then a else b) := by
  split <;> rfl

private theorem ite_pair_ok {α β : Type} (c : Prop) [Decidable c]
    (a1 : α) (b1 : β) (a2 : α) (b2 : β) :
    (if c then Result.ok (a1, b1) else Result.ok (a2, b2)) =
    Result.ok (if c then a1 else a2, if c then b1 else b2) := by
  split <;> rfl

private theorem u16_lt_iff (x y : U16) : (x < y) ↔ (x.val < y.val) := Iff.rfl

private theorem val_ite_u16 (c : Prop) [Decidable c] (x y : U16) :
    (if c then x else y).val = if c then x.val else y.val := by
  split <;> rfl

private theorem running_argmax_eq (a b c d e : Nat) :
    (let a1 := if a < b then triage.TriageAction.BoundedKani else .TestsOnly
     let b1 := if a < b then b else a
     let a2 := if b1 < c then triage.TriageAction.PureLean4 else a1
     let b2 := if b1 < c then c else b1
     let a3 := if b2 < d then triage.TriageAction.AeneasLean4 else a2
     let b3 := if b2 < d then d else b2
     if b3 < e then triage.TriageAction.AeneasPlusLean4 else a3) =
    conservativeArgmax a b c d e := by
  dsimp only [conservativeArgmax]
  set a1 : triage.TriageAction := if a < b then .BoundedKani else .TestsOnly with ha1
  set b1 : Nat := if a < b then b else a with hb1
  have hv1 : b1 = max a b := by
    rw [hb1]
    split <;> omega
  set a2 : triage.TriageAction := if b1 < c then .PureLean4 else a1 with ha2
  set b2 : Nat := if b1 < c then c else b1 with hb2
  have hv2 : b2 = max (max a b) c := by
    rw [hb2]
    split <;> omega
  set a3 : triage.TriageAction := if b2 < d then .AeneasLean4 else a2 with ha3
  set b3 : Nat := if b2 < d then d else b2 with hb3
  have hv3 : b3 = max (max (max a b) c) d := by
    rw [hb3]
    split <;> omega
  set peak := max (max (max (max a b) c) d) e
  by_cases h1 : a = peak
  · have hnb : ¬a < b := by omega
    have hnc : ¬b1 < c := by omega
    have hnd : ¬b2 < d := by omega
    have hne : ¬b3 < e := by omega
    rw [ite_neg hne, ha3, ite_neg hnd, ha2, ite_neg hnc, ha1, ite_neg hnb, ite_pos h1]
  · by_cases h2 : b = peak
    · have hab : a < b := by omega
      have hnc : ¬b1 < c := by omega
      have hnd : ¬b2 < d := by omega
      have hne : ¬b3 < e := by omega
      rw [ite_neg hne, ha3, ite_neg hnd, ha2, ite_neg hnc, ha1, ite_pos hab,
        ite_neg h1, ite_pos h2]
    · by_cases h3 : c = peak
      · have hsc : b1 < c := by omega
        have hnd : ¬b2 < d := by omega
        have hne : ¬b3 < e := by omega
        rw [ite_neg hne, ha3, ite_neg hnd, ha2, ite_pos hsc,
          ite_neg h1, ite_neg h2, ite_pos h3]
      · by_cases h4 : d = peak
        · have hsd : b2 < d := by omega
          have hne : ¬b3 < e := by omega
          rw [ite_neg hne, ha3, ite_pos hsd,
            ite_neg h1, ite_neg h2, ite_neg h3, ite_pos h4]
        · have hse : b3 < e := by omega
          rw [ite_pos hse, ite_neg h1, ite_neg h2, ite_neg h3, ite_neg h4]

theorem triageClassify (missing : Bool)
    (routeConf minConf pTests pKani pLean pAeneas pBoth roi minRoi : U16) :
    triage.classify_triage missing routeConf minConf pTests pKani pLean pAeneas pBoth roi minRoi
      ⦃ fun act => act = expectedTriage missing routeConf.val minConf.val
          pTests.val pKani.val pLean.val pAeneas.val pBoth.val roi.val minRoi.val ⦄ := by
  unfold triage.classify_triage
  cases missing
  · simp only [Bool.false_eq_true, ↓reduceIte]
    split
    · rename_i hLow
      change routeConf.val < minConf.val at hLow
      simp only [WP.spec_ok, expectedTriage, Bool.false_eq_true, ↓reduceIte, ite_pos hLow]
    · rename_i hConf
      change ¬routeConf.val < minConf.val at hConf
      simp only [ite_pair_ok, bind_ok, uncurry]
      simp only [ite_ok, bind_ok, gt_iff_lt, u16_lt_iff, val_ite_u16,
        expectedTriage, Bool.false_eq_true, ↓reduceIte, ite_neg hConf]
      have hArgmax := running_argmax_eq pTests.val pKani.val pLean.val pAeneas.val pBoth.val
      dsimp only at hArgmax
      rw [hArgmax]
      split
      · rename_i hRoi
        simp only [decide_eq_true hRoi, Bool.true_and]
        cases conservativeArgmax pTests.val pKani.val pLean.val pAeneas.val pBoth.val <;>
          simp only [WP.spec_ok, isFormalRoute, Bool.false_eq_true, ↓reduceIte]
      · rename_i hRoiOk
        simp only [WP.spec_ok, decide_eq_false hRoiOk, Bool.false_and, Bool.false_eq_true,
          ↓reduceIte]
  · simp only [↓reduceIte, WP.spec_ok, expectedTriage]

#print axioms triageClassify

theorem lowConfidenceFailsClosed (missing : Bool)
    (routeConf minConf pTests pKani pLean pAeneas pBoth roi minRoi : U16) :
    triage.classify_triage missing routeConf minConf pTests pKani pLean pAeneas pBoth roi minRoi
      ⦃ fun act =>
          (missing = false ∧ routeConf.val < minConf.val →
            act = .EscalateLowConfidence) ∧
          (missing = false ∧ minConf.val ≤ routeConf.val ∧ roi.val < minRoi.val →
            act ≠ .PureLean4 ∧ act ≠ .AeneasLean4 ∧ act ≠ .AeneasPlusLean4) ⦄ := by
  apply WP.spec_mono
    (triageClassify missing routeConf minConf pTests pKani pLean pAeneas pBoth roi minRoi)
  intro act hAct
  subst hAct
  constructor
  · rintro ⟨hMiss, hLow⟩
    simp only [expectedTriage, hMiss, Bool.false_eq_true, ↓reduceIte, ite_pos hLow]
  · rintro ⟨hMiss, hConf, hRoi⟩
    have hNotLow : ¬routeConf.val < minConf.val := by omega
    simp only [expectedTriage, hMiss, Bool.false_eq_true, ↓reduceIte, ite_neg hNotLow,
      decide_eq_true hRoi, Bool.true_and]
    cases conservativeArgmax pTests.val pKani.val pLean.val pAeneas.val pBoth.val <;>
      simp only [isFormalRoute, ↓reduceIte, ne_eq, reduceCtorEq, not_false_eq_true, and_self]

#print axioms lowConfidenceFailsClosed

/-- Independent mathematical specification of proof-receipt freshness admission. -/
def freshnessSpec (inputs : Nat) (proved stdAxioms negOk obOk inOk : Bool) :
    core.result.Result Bool U8 → Prop
  | .Err e => inputs = 0 ∧ e.val = 1
  | .Ok b =>
    0 < inputs ∧
    (b = true ↔
      (proved = true ∧ stdAxioms = true ∧ negOk = true ∧ obOk = true ∧ inOk = true))

theorem freshnessAdmit (inputs : U32) (proved stdAxioms negOk obOk inOk : Bool) :
    freshness.check_receipt_freshness inputs proved stdAxioms negOk obOk inOk
      ⦃ freshnessSpec inputs.val proved stdAxioms negOk obOk inOk ⦄ := by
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

/-- Numeric strength order used to prove fail-closed pairwise triage adjudication. -/
def actionRank : triage.TriageAction → Nat
  | .TestsOnly => 0
  | .BoundedKani => 1
  | .PureLean4 => 2
  | .AeneasLean4 => 3
  | .AeneasPlusLean4 => 4
  | .EscalateLowConfidence => 5
  | .EscalateMissingEvidence => 6

/-- Fail-closed pairwise adjudication never drops an escalation from either
    model, agrees when both match, and selects the stronger route on
    non-escalating disagreement. -/
theorem triagePairFailClosed (a b : triage.TriageAction) :
    triage.adjudicate_triage_pair a b
      ⦃ fun res =>
          (a = .EscalateMissingEvidence ∨ b = .EscalateMissingEvidence →
            res = .Escalated .EscalateMissingEvidence) ∧
          ((a ≠ .EscalateMissingEvidence ∧ b ≠ .EscalateMissingEvidence) ∧
            (a = .EscalateLowConfidence ∨ b = .EscalateLowConfidence) →
            res = .Escalated .EscalateLowConfidence) ∧
          (a ≠ .EscalateMissingEvidence ∧ b ≠ .EscalateMissingEvidence ∧
            a ≠ .EscalateLowConfidence ∧ b ≠ .EscalateLowConfidence →
            (a = b → res = .Agreed a) ∧
            (a ≠ b →
              match res with
              | .DisagreedConservative chosen =>
                (chosen = a ∨ chosen = b) ∧
                actionRank chosen = max (actionRank a) (actionRank b)
              | _ => False)) ⦄ := by
  cases a <;> cases b <;>
    simp [triage.adjudicate_triage_pair, triage.TriageAction.Insts.CoreCmpPartialEqTriageAction.eq,
      triage.TriageAction.read_discriminant, triage.route_strength, actionRank, WP.spec_ok]

#print axioms triagePairFailClosed

end Verify
