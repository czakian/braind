import Init

theorem seriesContract {A₁ G₁ A₂ G₂ : Prop}
    (left : A₁ → G₁) (wire : G₁ → A₂)
    (right : A₂ → G₂) : A₁ → G₂ :=
  fun h => right (wire (left h))

#print axioms seriesContract
