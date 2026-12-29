//! Schedule an exact negative witness first. These edges are Lean's imports,
//! not the selected theorem references in index.json. No graph edge (or
//! missing edge) is evidence that a proof passed or a control was caught.
use super::*;
use crate::manifest::{LeanModuleSpec, NegativeMutationSpec};

const MARKER: &str = "__brain_verify_imports ";
type Edges = Vec<(String, Vec<String>)>;
type Owners = Vec<(String, String)>;

pub(super) fn enabled(manifest: &VerifyManifest) -> bool {
    manifest.rust_extract.is_some()
        && manifest.lean_modules.iter().all(|m| m.emit_olean)
        && manifest.negatives.iter().any(|n| requested(n).is_some())
}

// Use the successful positive driver's environment. Avoid parsing Lean
// source, assuming a theorem lives with its proposition, or loading any
// .olean from a prior replay. Keep the audit JSON unchanged.
pub(super) fn emit(driver: &mut String, manifest: &VerifyManifest, selected: &[String]) {
    let modules = manifest
        .lean_modules
        .iter()
        .map(|m| format!("`{}", m.name))
        .collect::<Vec<_>>()
        .join(", ");
    driver.push_str(&format!(
        "  let localModules : Array Name := #[{modules}]\n  let selectedTheorems : Array Name := #[{}]\n",
        selected.join(", ")
    ));
    driver.push_str(
        r#"  let env ← getEnv
  let mut edges := #[]
  for bvName in localModules do
    if let some i := env.allImportedModuleNames.idxOf? bvName then
      let deps := env.header.moduleData[i]!.imports.map fun imp => imp.module.toString
      edges := edges.push (bvName.toString, deps)
  let mut owners := #[]
  for bvName in selectedTheorems do
    if let some i := env.getModuleIdxFor? bvName then
      owners := owners.push (bvName.toString, env.allImportedModuleNames[i]!.toString)
"#,
    );
    driver.push_str(&format!(
        "  IO.println (\"{MARKER}\" ++ (toJson (edges, owners)).compress)\n"
    ));
}

fn requested(neg: &NegativeMutationSpec) -> Option<&str> {
    neg.expect_substring
        .as_deref()?
        .strip_prefix(diagnostics::SORRY_REPORT)
}

pub(super) struct Imports {
    dependencies: Vec<Vec<usize>>,
    owners: BTreeMap<String, usize>,
    direct: BTreeMap<String, Vec<String>>,
}

pub(super) fn split<'a>(stdout: &'a str, modules: &[LeanModuleSpec]) -> (&'a str, Option<Imports>) {
    let Some((prefix, json)) = stdout.split_once('\n') else {
        return (stdout, None);
    };
    let Some(raw) = prefix.strip_prefix(MARKER) else {
        return (stdout, None);
    };
    (json, Imports::parse(raw, modules))
}

impl Imports {
    fn parse(raw: &str, modules: &[LeanModuleSpec]) -> Option<Self> {
        let (edges, owners): (Edges, Owners) = serde_json::from_str(raw).ok()?;
        if edges.len() != modules.len() {
            return None;
        }
        let positions: BTreeMap<_, _> = modules
            .iter()
            .enumerate()
            .map(|(i, m)| (m.name.as_str(), i))
            .collect();
        let mut dependencies = Vec::new();
        for (i, (name, deps)) in edges.iter().enumerate() {
            if modules[i].name != *name || !modules[i].emit_olean {
                return None;
            }
            // External libraries come from the same pinned LEAN_PATH.
            let local: Vec<_> = deps
                .iter()
                .filter_map(|d| positions.get(d.as_str()).copied())
                .collect();
            if local.iter().any(|&j| j >= i) {
                return None;
            }
            dependencies.push(local);
        }
        let mut unique = BTreeMap::new();
        for (name, module) in owners {
            if unique
                .insert(name, *positions.get(module.as_str())?)
                .is_some()
            {
                return None;
            }
        }
        Some(Self {
            dependencies,
            owners: unique,
            direct: edges.into_iter().collect(),
        })
    }

    pub(super) fn matches(
        &self,
        module: &str,
        local: &BTreeSet<String>,
        names: &BTreeSet<String>,
    ) -> bool {
        self.direct.get(module).is_some_and(|deps| {
            deps.iter()
                .filter(|d| names.contains(*d))
                .cloned()
                .collect::<BTreeSet<_>>()
                == *local
        })
    }

    pub(super) fn owner(&self, neg: &NegativeMutationSpec) -> Option<usize> {
        self.owners.get(requested(neg)?).copied()
    }

    pub(super) fn plan(
        &self,
        manifest: &VerifyManifest,
        generated: &[String],
        neg: &NegativeMutationSpec,
    ) -> Option<Plan> {
        let theorem = requested(neg)?;
        if generated.is_empty()
            || !manifest
                .obligations
                .iter()
                .any(|ob| ob.submitted_theorem == theorem)
        {
            return None;
        }
        let target = *self.owners.get(theorem)?;
        let modules = &manifest.lean_modules;
        let mut required = vec![false; modules.len()];
        // Generated modules and the helper must succeed before any credit.
        for name in generated {
            required[modules.iter().position(|m| m.name == *name)?] = true;
        }
        for (i, m) in modules.iter().enumerate() {
            required[i] |= m.name == "ProofIndex";
        }
        let order = schedule(&self.dependencies, required, target)?;
        Some(Plan { target, order })
    }
}

pub(super) struct Plan {
    target: usize,
    pub order: Vec<usize>,
}

impl Plan {
    // When jumping over siblings, only the requested owner's independent
    // failure AND the exact declared secondary diagnostic can end the run.
    pub(super) fn validate(
        &self,
        neg: &NegativeMutationSpec,
        module: usize,
        records: &[String],
    ) -> Result<()> {
        let exact = records
            .iter()
            .any(|r| Some(r) == neg.expect_substring.as_ref());
        if !self
            .order
            .iter()
            .position(|&i| i == module)
            .is_some_and(|step| policy::scheduled_rejection(step, module, self.target, exact))
        {
            return Err(VerifyError::NegativeMismatch {
                name: neg.name.clone(),
                detail: format!("dependency-directed run did not reject the exact requested theorem: {records:?}"),
            });
        }
        Ok(())
    }
}

// Stable topological partition. All local edges point strictly backwards.
// A surviving target still visits every deferred sibling before the audit.
fn schedule(
    dependencies: &[Vec<usize>],
    mut required: Vec<bool>,
    target: usize,
) -> Option<Vec<usize>> {
    if required[target..].iter().any(|&b| b) {
        return None;
    }
    required[target] = true;
    for i in (0..=target).rev() {
        if required[i] {
            for &dep in &dependencies[i] {
                required[dep] = true;
            }
        }
    }
    if required[..target].iter().all(|&b| b) {
        return None;
    }
    let (mut first, rest): (Vec<_>, Vec<_>) = (0..required.len()).partition(|&i| required[i]);
    first.extend(rest);
    Some(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Compare every DAG in manifest order on five vertices with an
    // independent reachability search. A survivor must still see every
    // vertex exactly once, in a valid build order.
    #[test]
    fn ordered_closure_matches_reachability() {
        const N: usize = 5;
        for mask in 0..(1 << (N * (N - 1) / 2)) {
            let mut edges = vec![Vec::new(); N];
            let mut bit = 1;
            for (i, deps) in edges.iter_mut().enumerate() {
                for j in 0..i {
                    if mask & bit != 0 {
                        deps.push(j);
                    }
                    bit <<= 1;
                }
            }
            for owner in 1..N {
                for mandatory in 0..(1 << owner) {
                    let flags: Vec<_> = (0..N).map(|i| mandatory & (1 << i) != 0).collect();
                    let mut todo: Vec<_> = (0..owner).filter(|&i| flags[i]).collect();
                    todo.push(owner);
                    let mut reached = BTreeSet::new();
                    while let Some(node) = todo.pop() {
                        if reached.insert(node) {
                            todo.extend(&edges[node]);
                        }
                    }
                    let plan = schedule(&edges, flags, owner);
                    assert_eq!(plan.is_none(), reached.len() == owner + 1);
                    let order = plan.unwrap_or_else(|| (0..N).collect());
                    assert_eq!(order.len(), N);
                    let mut built = BTreeSet::new();
                    for (step, &i) in order.iter().enumerate() {
                        assert!(edges[i].iter().all(|dep| built.contains(dep)));
                        assert_eq!(step < i, (0..i).any(|prev| !built.contains(&prev)));
                        assert!(built.insert(i));
                        if i == owner {
                            assert_eq!(built, reached);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn malformed_graph_or_non_topological_order_disables_planning() {
        let modules = ["A", "B"].map(|s| LeanModuleSpec {
            name: s.into(),
            emit_olean: true,
        });
        for raw in [
            "garbage",
            r#"[[["A",[]]],[]]"#,
            r#"[[["B",[]],["A",[]]],[]]"#,
            r#"[[["A",["B"]],["B",[]]],[]]"#,
            r#"[[["A",[]],["B",["B"]]],[]]"#,
            r#"[[["A",[]],["B",[]]],[["x","A"],["x","B"]]]"#,
            r#"[[["A",[]],["B",[]]],[["x","Other"]]]"#,
        ] {
            assert!(Imports::parse(raw, &modules).is_none(), "{raw}");
        }
        let (json, graph) = split("unexpected\n{}", &modules);
        assert_eq!(json, "unexpected\n{}");
        assert!(graph.is_none());
        let (json, graph) = split(
            "__brain_verify_imports [[[\"A\",[\"Init\"]],[\"B\",[\"A\"]]],[[\"x\",\"B\"]]]\n{}",
            &modules,
        );
        assert_eq!(json, "{}");
        let graph = graph.unwrap();
        assert_eq!(graph.dependencies, [vec![], vec![0]]);
        assert_eq!(graph.owners["x"], 1);
        assert!(schedule(&graph.dependencies, vec![false, true], 0).is_none());
    }

    #[test]
    fn only_exact_owner_can_end_a_reordered_prefix() {
        let plan = Plan {
            target: 3,
            order: vec![0, 2, 3, 1, 4],
        };
        let exact = format!("{}a", diagnostics::SORRY_REPORT);
        let neg = NegativeMutationSpec {
            name: "control".into(),
            file: "x.rs".into(),
            find: "1".into(),
            replace: "2".into(),
            expect_substring: Some(exact.clone()),
        };
        let records = vec![exact.clone()];
        assert!(plan.validate(&neg, 3, &records).is_ok());
        assert!(plan.validate(&neg, 2, &records).is_err());
        assert!(plan.validate(&neg, 3, &[format!("{exact}bc")]).is_err());
        assert!(plan.validate(&neg, 3, &[]).is_err());
        assert!(plan.validate(&neg, 5, &records).is_err());
    }
}
