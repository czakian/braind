import ProofIndex
import Partitions
import MaxSim

run_cmd Lean.Elab.Command.liftTermElabM do
  printProofIndex #[`Delivery.firstGap, `Search.pageLimit, `Search.mergePrefix,
    `Search.exactPage, `Search.densePruningCanLoseWinner, `ColBERT.score,
    `ColBERT.best_le, `ColBERT.dominates, `ColBERT.jointRerank, `ColBERT.singletonPools]
