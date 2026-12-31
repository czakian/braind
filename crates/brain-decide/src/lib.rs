//! `brain-decide` — pluggable closed-set decision-model abstraction.
//!
//! Evaluates batches of typed closed-set questions (`Boolean` / `Choice` / `Rubric`)
//! over a shared sequence of structured or multimodal [`types::InputBlock`]s.
//! Provider calls are unthrottled by default (`BudgetLimits::unbounded()`);
//! upstream account spend and rate limits govern live API usage directly.

pub mod budget;
pub mod budget_kernel;
pub mod compare;
pub mod config;
pub mod consensus_kernel;
pub mod coord;
pub mod error;
pub mod eval_cases;
pub mod providers;
pub mod render;
pub mod types;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use async_trait::async_trait;

pub use budget::{BudgetGuard, BudgetLimits, BudgetSnapshot, OwnedBudgetReservation};
pub use compare::{
    decide_many, prob_to_bps, validate_profile_list, ComparisonSummary, MultiDecisionResponse,
    PairVerdictWire, QuestionComparison, DEFAULT_PAIR_MAX_SPREAD_BPS, MAX_COMPARE_PROFILES,
};
pub use config::{DecideConfig, DecisionRegistry, ProviderKind, ProviderProfileConfig};
pub use consensus_kernel::{adjudicate_boolean_pair, PairVerdict};
pub use coord::{
    acquire_replay_slot, resolve_coord_dir, CoordConfig, ReplaySlotGuard, COORD_CONFIG_FILE,
    COORD_DIR_ENV, DEFAULT_MAX_CONCURRENT_REPLAYS, MAX_ALLOWED_CONCURRENT_REPLAYS,
};
pub use error::{DecideError, Result};
pub use providers::fixture::{validate_answers_for_request, FixtureProvider};
pub use providers::gemini::{GeminiDecisionsConfig, GeminiDecisionsProvider};
pub use providers::openai::{OpenAiCompatConfig, OpenAiCompatProvider};
pub use providers::openai_decisions::{
    OpenAiDecisionsConfig, OpenAiDecisionsProvider, DEFAULT_OPENAI_DECISIONS_ENDPOINT,
    DEFAULT_OPENAI_DECISION_MODEL, MAX_OPENAI_DECISIONS_QUESTIONS, MAX_OPENAI_SCORE_LEVELS,
};
pub use render::OpenAiRenderedPart;
pub use types::{
    validate_json_block_data, CalibrationKind, CodeTraits, DecisionAnswer, DecisionQuestion,
    DecisionRequest, DecisionResponse, DecisionUsage, InputBlock, MediaSource, ProseRole,
    ProviderCapabilities, RenderFormat, SpecQuantifier, MAX_INPUT_JSON_BYTES, MAX_INPUT_JSON_DEPTH,
    MAX_INPUT_JSON_VALUES,
};

type PreparedFuture = Pin<Box<dyn Future<Output = Result<DecisionResponse>> + Send + 'static>>;
type PreparedRunner = Box<dyn FnOnce(Option<OwnedBudgetReservation>) -> PreparedFuture + Send + 'static>;

/// Fully validated, locally prepared provider call with an optional pre-send
/// budget reservation. Dropping a `PreparedDecision` before calling `execute()`
/// rolls back its reservation; once `execute()` begins, network failures or
/// cancellations keep the conservative reservation charged.
pub struct PreparedDecision {
    reservation: Option<OwnedBudgetReservation>,
    run: Option<PreparedRunner>,
}

impl PreparedDecision {
    pub fn new<F>(reservation: Option<OwnedBudgetReservation>, run: F) -> Self
    where
        F: FnOnce(Option<OwnedBudgetReservation>) -> PreparedFuture + Send + 'static,
    {
        Self {
            reservation,
            run: Some(Box::new(run)),
        }
    }

    pub async fn execute(mut self) -> Result<DecisionResponse> {
        let res = self.reservation.take();
        let run = self.run.take().expect("PreparedDecision run already consumed");
        run(res).await
    }
}

impl Drop for PreparedDecision {
    fn drop(&mut self) {
        if let Some(res) = self.reservation.take() {
            res.rollback_before_send();
        }
    }
}

#[async_trait]
pub trait DecisionProvider: Send + Sync + 'static {
    /// Configured profile identifier (e.g. `"gemini"`, `"openai"`, `"local_vllm"`, `"fixture"`).
    fn name(&self) -> &str;

    /// Underlying model identifier (e.g. `"gemini-decision-2"`, `"gpt-6-luna"`).
    fn model(&self) -> &str;

    /// URL requests are posted to, or `None` for a provider with no network I/O.
    fn endpoint(&self) -> Option<&str> {
        None
    }

    /// Static capability contract for modality and batch gating.
    fn capabilities(&self) -> ProviderCapabilities;

    /// Validate request compatibility and credential availability without network
    /// I/O or consuming budget reservations.
    fn preflight(&self, request: &DecisionRequest) -> Result<()> {
        request.validate()
    }

    /// Perform full local validation, credential/header checks, payload build,
    /// and budget admission without initiating any network I/O. Multi-provider
    /// callers prepare all providers first so any local or budget failure rolls
    /// back earlier reservations cleanly before any request is dispatched.
    fn prepare(self: Arc<Self>, request: &DecisionRequest) -> Result<PreparedDecision> {
        self.preflight(request)?;
        let req = request.clone();
        Ok(PreparedDecision::new(None, move |_res| {
            Box::pin(async move { self.decide(&req).await })
        }))
    }

    /// Evaluate all `request.questions` over `request.blocks` in one logical pass.
    async fn decide(&self, request: &DecisionRequest) -> Result<DecisionResponse>;
}
