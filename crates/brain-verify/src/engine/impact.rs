//! Review guidance from selected dependencies in a receipt. The audit
//! index deliberately elides other dependencies. Never prune replay work
//! or confer proof status from this graph.
use super::*;
use std::collections::VecDeque;

fn related<'a>(claims: &'a [ClaimRecord], direct: &BTreeSet<&'a str>) -> BTreeSet<&'a str> {
    let mut users = BTreeMap::<&str, Vec<&str>>::new();
    for claim in claims {
        for dep in &claim.direct_selected_dependencies {
            users.entry(dep).or_default().push(&claim.theorem);
        }
    }
    let mut queue: VecDeque<_> = direct.iter().copied().collect();
    let mut reached = direct.clone();
    while let Some(next) = queue.pop_front() {
        if let Some(dependents) = users.get(next) {
            for &name in dependents {
                if reached.insert(name) {
                    queue.push_back(name);
                }
            }
        }
    }
    reached
}

impl FreshnessReport {
    /// Attach a review list for an exact target in the supplied receipt.
    /// Stale reports still describe that receipt's graph. Only attach
    /// diagnostic hints from the exact manifest which produced it.
    pub fn with_impact(
        &self,
        receipt: &VerificationReceipt,
        root: &Path,
        symbol: Option<&str>,
    ) -> Result<Value> {
        let mut output = serde_json::to_value(self)?;
        let Some(symbol) = symbol else {
            return Ok(output);
        };
        let target = symbol.replace("::", ".");
        let direct: BTreeSet<_> = receipt
            .verified_obligations
            .iter()
            .filter(|ob| {
                ob.target_symbol
                    .as_ref()
                    .is_some_and(|s| s.replace("::", ".") == target)
            })
            .map(|ob| ob.submitted_theorem.as_str())
            .collect();
        if direct.is_empty() {
            return Err(VerifyError::InvalidReceipt(format!(
                "no obligation for {symbol:?} in this receipt, use a full target_symbol"
            )));
        }
        let reached = related(&receipt.claims, &direct);
        let downstream: Vec<_> = reached.difference(&direct).copied().collect();
        let controls = if self.manifest_matches {
            let (manifest, _, bytes) =
                VerifyManifest::load(Path::new(&receipt.manifest_path), root)?;
            if sha256_hex(&bytes) != receipt.manifest_sha256 {
                return Err(VerifyError::InvalidManifest(
                    "manifest changed during inspection".into(),
                ));
            }
            Some(
                manifest
                    .negatives
                    .into_iter()
                    .filter_map(|neg| {
                        let expected = neg.expect_substring?;
                        let theorem = expected
                            .split(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '.' | '\''))
                            .find(|name| reached.contains(name))?;
                        Some(serde_json::json!({"name": neg.name, "mentions":theorem}))
                    })
                    .collect::<Vec<_>>(),
            )
        } else {
            None
        };
        output["impact"] = serde_json::json!({
            "target_symbol":symbol, "direct":direct, "downstream":downstream,
            "control_hints":controls, "scope":"selected_dependencies_only", "safe_to_skip_other_checks":false
        });
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_dependents_follow_diamonds_once_and_terminate_on_cycles() {
        let claim = |name: &str, deps: &[&str]| ClaimRecord {
            theorem: name.into(),
            statement: "p".into(),
            axioms: vec![],
            direct_selected_dependencies: deps.iter().map(|d| d.to_string()).collect(),
        };
        let claims = [
            claim("join", &["a", "b"]),
            claim("b", &["root", "join"]),
            claim("a", &["root"]),
            claim("unrelated", &["external"]),
        ];
        assert_eq!(
            related(&claims, &BTreeSet::from(["root"])),
            BTreeSet::from(["a", "b", "join", "root"])
        );
    }
}
