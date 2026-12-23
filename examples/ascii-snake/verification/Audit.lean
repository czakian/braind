import ProofIndex
import SnakeProofs

run_cmd Lean.Elab.Command.liftTermElabM do
  printProofIndex #[
    `Snake.steerNoReverse,
    `Snake.nextHeadBoundsAndStep,
    `Snake.tailVacateLegal,
    `Snake.stepConservation,
    `Snake.placeFoodHaltsValidAndFree,
    `Snake.renderAsciiSafe
  ]
