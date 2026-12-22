//! `decide` — stateless closed-set decision-model verb (`brain-decide`).
//!
//! Works with zero attached brains, acquires no brain lock, and never mutates
//! store state. Unknown keys refuse loudly via `deny_unknown_fields`.

use std::collections::BTreeMap;

use super::*;

pub(super) fn tools() -> Vec<Tool> {
    vec![tool!(
        "decide",
        "Evaluate closed-set boolean/choice/rubric questions over typed input blocks (stateless).",
        DecideArgs,
        decide
    )]
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DecideArgs {
    /// Decision provider profile name (default: `[decide] default`).
    #[serde(default)]
    profile: Option<String>,
    /// Typed input blocks forming the shared context evaluated once across all questions.
    blocks: Vec<brain_decide::InputBlock>,
    /// Closed-set questions keyed by caller-chosen IDs (1..=1000).
    questions: BTreeMap<String, brain_decide::DecisionQuestion>,
    /// Optional serialization format override for structured blocks.
    #[serde(default)]
    render_format: Option<brain_decide::RenderFormat>,
}

pub async fn decide(state: &AppState, _session_id: &str, args: Value) -> Result<Value> {
    let a: DecideArgs = parse_args(args)?;
    let req = brain_decide::DecisionRequest {
        blocks: a.blocks,
        questions: a.questions,
        render_format: a.render_format,
    };
    let provider = state
        .decide
        .get(a.profile.as_deref())
        .map_err(|e| refuse(e.to_string()))?;
    let resp = provider
        .decide(&req)
        .await
        .map_err(|e| refuse(e.to_string()))?;
    serde_json::to_value(&resp).map_err(|e| refuse(e.to_string()))
}
