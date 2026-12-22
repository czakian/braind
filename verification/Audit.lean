import ProofIndex
import Partitions
import MaxSim
import DecideVerify

run_cmd Lean.Elab.Command.liftTermElabM do
  printProofIndex #[`Delivery.firstGap, `Search.pageLimit, `Search.mergePrefix,
    `Search.exactPage, `Search.densePruningCanLoseWinner, `ColBERT.score,
    `ColBERT.best_le, `ColBERT.dominates, `ColBERT.jointRerank, `ColBERT.singletonPools,
    `Decide.budgetAdmit, `Verify.triageClassify, `Verify.lowConfidenceFailsClosed,
    `Verify.freshnessAdmit]
