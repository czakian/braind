import Std

namespace Routes
variable {V : Type} {edge : V → V → Nat → Prop}

-- Directed walks carry their actual total cost, including repeated visits.
inductive Walk (edge : V → V → Nat → Prop) : V → V → Nat → Prop
  | stop (s : V) : Walk edge s s 0
  | step {s u t w c} : edge s u w → Walk edge u t c → Walk edge s t (w + c)

-- A potential is an independently checkable lower bound on every route.
theorem lower (p : V → Nat)
    (localBound : ∀ s t w, edge s t w → p t ≤ p s + w)
    {s t c} (route : Walk edge s t c) : p t ≤ p s + c := by
  induction route with
  | stop => simp
  | step e _ ih =>
    have := localBound _ _ _ e
    omega

theorem shortest (p : V → Nat)
    (localBound : ∀ s t w, edge s t w → p t ≤ p s + w)
    {s t candidate} (witness : Walk edge s t candidate)
    (tight : p t = p s + candidate) :
    Walk edge s t candidate ∧ ∀ c, Walk edge s t c → candidate ≤ c := by
  refine ⟨witness, fun c route => ?_⟩
  have := lower p localBound route
  omega

-- Turn the local inequality around for a schedule of precedence constraints.
theorem precedence (time : V → Nat)
    (ordered : ∀ s t w, edge s t w → time s + w ≤ time t)
    {s t c} (chain : Walk edge s t c) : time s + c ≤ time t := by
  induction chain with
  | stop => simp
  | step e _ ih =>
    have := ordered _ _ _ e
    omega

-- A frontier closed under *all* outgoing transitions certifies nonreachability.
theorem unreachable (inside : V → Prop)
    (closed : ∀ s t w, inside s → edge s t w → inside t)
    {s t} (start : inside s) (outside : ¬ inside t) :
    ¬ ∃ c, Walk edge s t c := by
  rintro ⟨c, path⟩
  apply outside
  clear outside
  induction path with
  | stop => exact start
  | step e _ ih => exact ih (closed _ _ _ start e)

namespace Mission
inductive Site | depot | pickup | delivery
open Site
inductive link : Site → Site → Nat → Prop
  | short : link depot pickup 1
  | long : link depot pickup 4
  | finish : link pickup delivery 2

def price : Site → Nat
  | depot => 0
  | pickup => 1
  | delivery => 3

theorem best : Walk link depot delivery 3 ∧
    ∀ c, Walk link depot delivery c → 3 ≤ c := by
  apply shortest price
  · intro s t w e
    cases e <;> decide
  · exact Walk.step link.short (Walk.step link.finish (.stop delivery))
  · rfl

-- Both prefixes fit a capacity of five. Only the cheaper one can finish.
theorem lostHistory :
    Walk link depot pickup 1 ∧ Walk link depot pickup 4 ∧
    link pickup delivery 2 ∧ 1 ≤ 5 ∧ 4 ≤ 5 ∧ 1 + 2 ≤ 5 ∧ ¬ (4 + 2 ≤ 5) := by
  exact ⟨.step .short (.stop pickup), .step .long (.stop pickup), .finish,
    by decide, by decide, by decide, by decide⟩

-- A location-only policy cannot give a correct decision for both histories.
theorem needResource :
    ¬ ∃ allow : Site → Prop, ∀ c, Walk link depot pickup c → c ≤ 5 →
      (allow pickup ↔ c + 2 ≤ 5) := by
  rintro ⟨allow, valid⟩
  obtain ⟨a, b, _, ha, hb, ok, bad⟩ := lostHistory
  exact bad ((valid 4 b hb).mp ((valid 1 a ha).mpr ok))

end Mission
#print axioms shortest
#print axioms precedence
#print axioms unreachable
#print axioms Mission.best
#print axioms Mission.needResource
end Routes
