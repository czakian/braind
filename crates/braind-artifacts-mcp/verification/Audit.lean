import ProofIndex
import Expiry

run_cmd Lean.Elab.Command.liftTermElabM do
  printProofIndex #[`Artifacts.expiry]
