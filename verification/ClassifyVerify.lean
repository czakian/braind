import FoldVerify

open Aeneas Aeneas.Std kernels Result

namespace Verify

private theorem countZero (l : List Bool) :
    countPrefix l l.length = 0 ↔ true ∉ l := by
  induction l with
  | nil => simp [countPrefix]
  | cons a l ih => cases a <;> simp [countPrefix, ih]

private theorem countFull (l : List Bool) :
    countPrefix l l.length = l.length ↔ false ∉ l := by
  induction l with
  | nil => simp [countPrefix]
  | cons a l ih =>
    have bound := countPrefix_le_left l l.length
    cases a
    · simp [countPrefix]
      omega
    · simp only [List.length_cons, countPrefix]
      simp [Nat.add_comm 1, ih]

-- A match must come from a single record. The adapter never concatenates
-- records to construct this vector. Empty vectors cannot supply a witness.
abbrev matchesAnyProp : Prop :=
  ∀ h : Slice Bool, classify.any h ⦃ r => (r = true ↔ true ∈ h.val) ⦄

theorem matchesAny : matchesAnyProp := by
  intro h
  unfold classify.any
  apply WP.spec_bind (countTrue h)
  intro i hi
  simp only [WP.spec_ok]
  have hz : i = 0#usize ↔ true ∉ h.val := by
    rw [← countZero, ← show h.length = h.val.length from rfl, ← hi]
    scalar_tac
  simp [hz]

abbrev matchesAllProp : Prop :=
  ∀ h : Slice Bool, classify.all h ⦃ r => (r = true ↔ false ∉ h.val) ⦄

theorem matchesAll : matchesAllProp := by
  intro h
  unfold classify.all
  apply WP.spec_bind (countTrue h)
  intro i hi
  simp only [WP.spec_ok, decide_eq_true_eq]
  rw [← countFull, ← show h.length = h.val.length from rfl, ← hi]
  have := Slice.len_val h
  scalar_tac

-- Exact strings and conjunction boundaries are part of the policy.
-- Name the list so a failed equality goal does not itself emit every
-- resource and parser error string as diagnostic text.
private def expectedVeto : Slice Str :=
    Array.to_slice (Array.make 32#usize [toStr "(deterministic) timeout",
      toStr "maxheartbeats",
      toStr "maximum recursion depth",
      toStr "deep recursion",
      toStr "out of memory",
      toStr "excessive memory consumption",
      toStr "(kernel) deterministic timeout",
      toStr "(kernel) interrupted",
      toStr "unknown module prefix",
      toStr "unknown identifier",
      toStr "lean.unknownidentifier",
      toStr "unknown constant",
      toStr "lean.unknownconstant",
      toStr "unknown namespace",
      toStr "failed to read file",
      toStr "cannot open file",
      toStr "unknown package",
      toStr "bad import",
      toStr "internal exception",
      toStr "no such file or directory",
      toStr "error code:",
      toStr "permission denied",
      toStr "unexpected token",
      toStr "unexpected end of input",
      toStr "expected token",
      toStr "expected command",
      toStr "unterminated ",
      toStr "unknown option",
      toStr "panicked at ",
      toStr "kernel panic",
      toStr "internal panic",
      toStr "segmentation fault"])

abbrev markerTablesProp : Prop :=
  classify.VETO = expectedVeto ∧
  classify.STRUCTURED =
    Array.to_slice (Array.make 10#usize [Array.to_slice (Array.make 2#usize [toStr "Function expected at", toStr "but this term has type"]),
      Array.to_slice (Array.make 2#usize [toStr "Tactic `decide` proved that the proposition", toStr "is false"]),
      Array.to_slice (Array.make 3#usize [toStr "Type mismatch", toStr "has type", toStr "but is expected to have type"]),
      Array.to_slice (Array.make 2#usize [toStr "Application type mismatch", toStr "in the application"]),
      Array.to_slice (Array.make 2#usize [toStr "failed to synthesize", toStr "type class"]),
      Array.to_slice (Array.make 2#usize [toStr "omega could not prove", toStr "goal"]),
      Array.to_slice (Array.make 4#usize [toStr "scalar_tac failed to prove the goal below.",
        toStr "Note that scalar_tac is almost equivalent to:",
        toStr "scalar_tac_preprocess; omega",
        toStr "Goal: "]),
      Array.to_slice (Array.make 2#usize [toStr "Invalid alternative", toStr "Expected"]),
      Array.to_slice (Array.make 2#usize [toStr "'change' tactic failed, pattern", toStr "is not definitionally equal to target"]),
      Array.to_slice (Array.make 2#usize [toStr "Not a definitional equality", toStr "right-hand side"])]) ∧
  classify.ATOMIC =
    Array.to_slice (Array.make 4#usize [toStr "declaration uses 'sorry'",
      toStr "declaration uses `sorry`",
      toStr "`simp` made no progress",
      toStr "No goals to be solved"]) ∧
  classify.KERNEL =
    Array.to_slice (Array.make 10#usize [toStr "(kernel) declaration type mismatch",
      toStr "(kernel) declaration has metavariables",
      toStr "(kernel) declaration has free variables",
      toStr "(kernel) function expected",
      toStr "(kernel) type expected",
      toStr "(kernel) let-declaration type mismatch",
      toStr "(kernel) type mismatch at",
      toStr "(kernel) application type mismatch",
      toStr "(kernel) invalid projection",
      toStr "(kernel) type of theorem "]) ∧
  classify.ENGINE =
    Array.to_slice (Array.make 3#usize [toStr "obligation ",
      toStr "unapproved axiom",
      toStr "expected a theorem, got"]) ∧
  classify.TACTIC =
    Array.to_slice (Array.make 2#usize [Array.to_slice (Array.make 2#usize [toStr "tactic `", toStr "failed"]),
      Array.to_slice (Array.make 2#usize [toStr "tactic '", toStr "failed"])]) ∧
  classify.MISSING =
    Array.to_slice (Array.make 2#usize [toStr "object file",
      toStr "does not exist"]) ∧
  classify.PANIC = toStr "PANIC at " ∧
  classify.GOALS = toStr "unsolved goals" ∧
  classify.TURNSTILE = Array.to_slice (Array.make 3#usize [226#u8, 138#u8, 162#u8])

theorem markerTables : markerTablesProp := by
  unfold markerTablesProp
  repeat' first | apply And.intro | rfl'

abbrev affirmativeShapeProp : Prop :=
  ∀ s a e audit t g turn : Bool,
    classify.affirmative s a e audit t g turn =
      ok (s || a || (audit && e) || t || (g && turn))

theorem affirmativeShape : affirmativeShapeProp := by
  intro s a e audit t g turn
  cases s <;> cases a <;> cases e <;> cases audit <;> cases t <;> cases g <;> rfl

abbrev classifyErrorProp : Prop :=
  ∀ veto origin shape ancillary report : Bool,
    classify.classify veto origin shape ancillary report =
      ok (if veto then (false, false, false)
          else if ancillary then (true, false, false)
          else if report then (true, false, true)
          else (origin && shape, origin && shape, origin && shape))

theorem classifyError : classifyErrorProp := by
  intro v o s a r
  cases v <;> cases o <;> cases s <;> cases a <;> cases r <;>
    simp [classify.classify, bind_ok]

abbrev acceptRecordsProp : Prop :=
  ∀ (flags : Slice Bool) (missing branch : Bool),
    classify.accept_records flags missing branch
      ⦃ r => (r = true ↔ true ∈ flags.val ∧ (missing = true → branch = true)) ⦄

theorem acceptRecords : acceptRecordsProp := by
  intro flags missing branch
  unfold classify.accept_records
  apply WP.spec_bind (matchesAny flags)
  intro b hb
  cases b <;> cases missing <;> cases branch <;> simp_all [WP.spec_ok]

abbrev scheduledRejectionProp : Prop :=
  ∀ (pos idx owner : Usize) (matched : Bool),
    classify.scheduled_rejection pos idx owner matched
      ⦃ r => (r = true ↔ (pos.val < idx.val → idx = owner ∧ matched = true)) ⦄

theorem scheduledRejection : scheduledRejectionProp := by
  intro pos idx owner matched
  unfold classify.scheduled_rejection
  split
  · simp [WP.spec_ok]
    scalar_tac
  · split <;> simp_all [WP.spec_ok]

abbrev processGateProp : Prop :=
  ∀ clean success one : Bool,
    classify.process clean success one =
      ok (if clean then (if success then (true, false) else (false, one)) else (false, false))

theorem processGate : processGateProp := by
  intro c s o
  cases c <;> cases s <;> cases o <;> simp [classify.process, bind_ok]

abbrev blindSpotProp : Prop :=
  ∀ c a r o same : Bool,
    classify.blind_spot c a r o same = ok (!(same || c || a || r || o))

theorem blindSpot : blindSpotProp := by
  intro c a r o s
  cases c <;> cases a <;> cases r <;> cases o <;> cases s <;> rfl

abbrev baselineCleanProp : Prop :=
  ∀ c a r m o b : Bool,
    classify.baseline_clean c a r m o b = ok (!(c || a || r || m || o || b))

theorem baselineClean : baselineCleanProp := by
  intro c a r m o b
  cases c <;> cases a <;> cases r <;> cases m <;> cases o <;> cases b <;> rfl

abbrev contiguousCommitProp : Prop :=
  ∀ prev next : U64,
    revision.contiguous_commit prev next
      ⦃ r => (r = true ↔ 0 < prev.val ∧ next.val = prev.val + 1) ⦄

theorem contiguousCommit : contiguousCommitProp := by
  intro prev next
  unfold revision.contiguous_commit
  split
  · simp [WP.spec_ok]
    scalar_tac
  · split
    · simp [WP.spec_ok]
      scalar_tac
    · step as ⟨delta, hdelta⟩
      simp
      scalar_tac

abbrev nextRevisionProp : Prop :=
  ∀ n : I64, revision.next_revision n
    ⦃ r => match r with
      | some v => 0 ≤ n.val ∧ v.val = n.val + 1
      | none => n.val < 0 ∨ n.val = 9223372036854775807 ⦄

theorem nextRevision : nextRevisionProp := by
  intro n
  unfold revision.next_revision
  rw [show core.num.I64.MAX = 9223372036854775807#i64 from rfl]
  split
  · simp [WP.spec_ok]
    scalar_tac
  · split
    · simp [WP.spec_ok]
      scalar_tac
    · step as ⟨v, hv⟩
      scalar_tac

abbrev workerLimitProp : Prop :=
  ∀ jobs slots controls : Usize,
    classify.worker_limit jobs slots controls
      ⦃ r => r.val = min controls.val (min jobs.val slots.val) ⦄

theorem workerLimit : workerLimitProp := by
  intro jobs slots controls
  unfold classify.worker_limit
  split <;> simp [bind_ok] <;> split <;> simp [WP.spec_ok] <;> scalar_tac

end Verify
