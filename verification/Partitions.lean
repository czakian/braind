import Controls

open Aeneas Aeneas.Std kernels

namespace Search

variable {R : Type} [DecidableEq R]

-- 'rows' is the untruncated global order, with identities qualified by
-- partition. Its restriction to a brain must be that brain's local order.
def retained (brain : R → Nat) (limit : Nat) (rows : List R) (x : R) : Bool :=
  decide (x ∈ (rows.filter (fun y => decide (brain y = brain x))).take limit)

private theorem localRank (brain : R → Nat) (rows : List R) (limit : Nat)
    (x : R) (hx : x ∈ rows.take limit) : retained brain limit rows x = true := by
  unfold retained
  rw [decide_eq_true_eq]
  generalize hy : rows.take limit = head at *
  have within : (head.filter (fun y => decide (brain y = brain x))).length ≤ limit := by
    exact Nat.le_trans (List.length_filter_le _ _) (by rw [← hy, List.length_take]; omega)
  have sub : x ∈ head.filter (fun y => decide (brain y = brain x)) := by
    simp [hx]
  have splitRows : rows = head ++ rows.drop limit := by rw [← hy, List.take_append_drop]
  rw [splitRows, List.filter_append, List.take_append, List.take_of_length_le within]
  exact List.mem_append_left _ sub

-- Truncating each partition and merging preserves the entire ordered
-- prefix, including ties and the lookahead row. The merge is expressed
-- as a restriction of a fixed order, so it cannot re-score survivors.
abbrev mergePrefixProp : Prop :=
  ∀ {R : Type} [DecidableEq R] (brain : R → Nat) (rows : List R) (limit : Nat),
    (rows.filter (retained brain limit rows)).take limit = rows.take limit

theorem mergePrefix : mergePrefixProp := by
  intro R inst brain rows limit
  let keep := retained brain limit rows
  have all : (rows.take limit).filter keep = rows.take limit := by
    apply List.filter_eq_self.mpr
    exact localRank brain rows limit
  change (rows.filter keep).take limit = _
  have splitRows : rows.filter keep =
      rows.take limit ++ (rows.drop limit).filter keep := by
    conv => lhs; rw [← List.take_append_drop limit rows, List.filter_append, all]
  rw [splitRows]
  by_cases h : limit ≤ rows.length
  · rw [List.take_append_of_le_length (by simp [h]), List.take_take, Nat.min_self]
  · simp [List.drop_eq_nil_of_le (by omega : rows.length ≤ limit)]

#print axioms mergePrefix

-- Compose the machine arithmetic with the unbounded list theorem.
-- Rows have valid pointers and the order is stable during the read.
abbrev exactPageProp : Prop :=
  ∀ {R : Type} [DecidableEq R] (brain : R → Nat) (rows : List R) (off size : Usize),
    rows.length ≤ Usize.max →
    page.reach off size ⦃ limit =>
      ((rows.filter (retained brain limit.val rows)).take limit.val).drop off.val =
      (rows.take (off.val + max size.val 1 + 1)).drop off.val ⦄

theorem exactPage : exactPageProp := by
  intro R inst brain rows off size fits
  apply WP.spec_mono (pageLimit off size)
  intro limit h
  rw [mergePrefix, h]
  by_cases enough : off.val + max size.val 1 + 1 ≤ Usize.max
  · rw [min_eq_right enough]
  · rw [min_eq_left (by omega), List.take_of_length_le fits,
      List.take_of_length_le (by omega : rows.length ≤ off.val + max size.val 1 + 1)]

#print axioms exactPage

-- The order hypothesis matters. With K=1 an item dropped by dense
-- distance can win on MaxSim. Both values here are raw token scores.
abbrev densePruningCanLoseWinnerProp : Prop :=
  let denseOrder := [(0, 1), (1, 9)]
  let rerank := fun xs : List (Nat × Nat) => xs.map Prod.snd |>.foldl max 0
  rerank (denseOrder.take 1) < rerank denseOrder

theorem densePruningCanLoseWinner : densePruningCanLoseWinnerProp := by decide

#print axioms densePruningCanLoseWinner

end Search
