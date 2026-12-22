//! `brain-decide` — pluggable closed-set decision-model abstraction.
//!
//! Evaluates batches of typed closed-set questions (`Boolean` / `Choice` / `Rubric`)
//! over a shared sequence of structured or multimodal [`types::InputBlock`]s,
//! returning calibrated probability distributions and confidence scores under
//! an Aeneas-extractable free-tier [`budget::BudgetGuard`].

pub mod budget;
pub mod budget_kernel;
pub mod config;
pub mod error;
pub mod eval_cases;
pub mod providers;
pub mod render;
pub mod types;

use async_trait::async_trait;

pub use budget::{BudgetGuard, BudgetLimits, BudgetSnapshot};
pub use config::{DecideConfig, DecisionRegistry, ProviderKind, ProviderProfileConfig};
pub use error::{DecideError, Result};
pub use providers::fixture::{validate_answers_for_request, FixtureProvider};
pub use providers::gemini::{GeminiDecisionsConfig, GeminiDecisionsProvider};
pub use providers::openai::{OpenAiCompatConfig, OpenAiCompatProvider};
pub use types::{
    CalibrationKind, CodeTraits, DecisionAnswer, DecisionQuestion, DecisionRequest,
    DecisionResponse, DecisionUsage, InputBlock, MediaSource, ProseRole, ProviderCapabilities,
    RenderFormat, SpecQuantifier,
};

#[async_trait]
pub trait DecisionProvider: Send + Sync {
    /// Configured profile identifier (e.g. `"gemini"`, `"local_vllm"`, `"fixture"`).
    fn name(&self) -> &str;

    /// Underlying model identifier (e.g. `"gemini-decision-2"`).
    fn model(&self) -> &str;

    /// Static capability contract for modality and batch gating.
    fn capabilities(&self) -> ProviderCapabilities;

    /// Evaluate all `request.questions` over `request.blocks` in one logical pass.
    async fn decide(&self, request: &DecisionRequest) -> Result<DecisionResponse>;
}
