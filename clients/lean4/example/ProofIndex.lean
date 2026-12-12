import Lean

open Lean

/-- Inspect selected declarations in the current trusted Lean environment.
    The selected direct edges are a projection. They do not enumerate every import. -/
def printProofIndex (selected : Array Name) : MetaM Unit := do
  let mut claims := #[]
  for name in selected do
    let info ← getConstInfo name
    unless info.isTheorem do throwError "expected a theorem, got {name}"
    let deps := info.getUsedConstantsAsSet
    let axioms ← collectAxioms name
    for ax in axioms do
      unless #[`propext, `Classical.choice, `Quot.sound].contains ax do
        throwError "unapproved axiom {ax} in {name}"
    let statement ← Meta.ppExpr info.type
    claims := claims.push <| Json.mkObj [
      ("theorem", toJson name.toString),
      ("statement", toJson statement.pretty),
      ("axioms", toJson (axioms.map Name.toString)),
      ("directSelectedDependencies", toJson ((selected.filter deps.contains).map Name.toString))]
  IO.println (Json.mkObj [("lean", toJson Lean.versionString), ("claims", toJson claims)]).pretty
