import ProofIndex
import Partitions
import MaxSim
import DecideVerify
import TriageVerify
import ScanVerify
import FoldVerify
import ClassifyVerify
import EqVerify

run_cmd Lean.Elab.Command.liftTermElabM do
  printProofIndex #[
    `Delivery.firstGap,
    `Search.pageLimit,
    `Search.mergePrefix,
    `Search.exactPage,
    `Search.densePruningCanLoseWinner,
    `ColBERT.score,
    `ColBERT.best_le,
    `ColBERT.dominates,
    `ColBERT.jointRerank,
    `ColBERT.singletonPools,
    `Decide.budgetAdmit,
    `Decide.booleanPairConsensus,
    `Verify.hasAnyCheckIff,
    `Verify.triageEvalV2,
    `Verify.aeneasFitBounds,
    `Verify.checkElisionBounds,
    `Verify.haltingBounds,
    `Verify.kaniFitPrecedence,
    `Verify.poolSignalPairSpec,
    `Verify.obligationPrecedesSpec,
    `Verify.freshnessAdmit,
    `Verify.containsToken,
    `Verify.countTrue,
    `Verify.bytesEqual,
    `Verify.matchesAny,
    `Verify.matchesAll,
    `Verify.markerTables,
    `Verify.affirmativeShape,
    `Verify.classifyError,
    `Verify.acceptRecords,
    `Verify.scheduledRejection,
    `Verify.processGate,
    `Verify.blindSpot,
    `Verify.baselineClean,
    `Verify.workerLimit,
    `Verify.contiguousCommit,
    `Verify.nextRevision
  ]
