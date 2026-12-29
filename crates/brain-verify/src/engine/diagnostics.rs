//! Secondary Lean 4.36 messages seen after failed proof elaboration.
//! Neither a linter nor a user-authored axiom report is a proof rejection.
use crate::manifest::ObligationSpec;

pub(super) const SORRY_REPORT: &str = "unapproved axiom sorryAx in ";

#[derive(serde::Deserialize)]
pub(super) struct Diagnostic {
    pub severity: String,
    pub data: String,
    kind: String,
}

impl Diagnostic {
    /// Lean 4.36 emits most elaboration failures anonymously. Typed
    /// diagnostics must agree with their own format. No linter can serve
    /// as a primary, even if an identifier contains a rejection message.
    pub fn primary_origin(&self) -> bool {
        match self.kind.as_str() {
            "[anonymous]" => {
                !self.data.starts_with("declaration uses ")
                    && !self.data.starts_with(super::policy::GOALS)
            }
            "Tactic.unsolvedGoals" => self.data.starts_with(super::policy::GOALS),
            "hasSorry" => self.data == "declaration uses `sorry`",
            _ => false,
        }
    }

    // Lean.Elab.Tactic.Rewrite reports this alongside the type mismatch
    // when an extracted equation's argument types change.
    pub fn failed_equation_rewrite(&self) -> bool {
        self.kind == "[anonymous]"
            && self
                .data
                .strip_prefix("Failed to rewrite using equation theorems for `")
                .and_then(|s| s.strip_suffix('`'))
                .is_some_and(|name| crate::manifest::validate_lean_ident(name, "equation").is_ok())
    }

    pub fn unused_simp_argument(&self) -> bool {
        self.kind == "linter.unusedSimpArgs"
            && self.data.starts_with("This simp argument is unused:\n")
            && self
                .data
                .contains("Hint: Omit it from the simp argument list.")
            && self.data.trim_end().ends_with(
                "Note: This linter can be disabled with `set_option linter.unusedSimpArgs false`",
            )
    }

    // Coverage's Bool -> Unit mutant leaves the two Boolean branches
    // invalid. Lean also reports these two exhaustive-match consequences.
    pub fn missing_unit_case(&self) -> bool {
        self.kind == "[anonymous]"
            && matches!(
                self.data.as_str(),
                "Missing cases:\n_" | "Alternative `unit` has not been provided"
            )
    }

    pub fn invalid_unit_alternative(&self) -> bool {
        self.kind == "[anonymous]"
            && matches!(
                self.data.as_str(),
                "Invalid alternative name `false`: Expected `unit`"
                    | "Invalid alternative name `true`: Expected `unit`"
            )
    }

    /// Coverage proofs report the affected theorems with collectAxioms after
    /// an earlier error caused Lean to insert sorryAx. Match the entire name.
    pub fn reports_declared_sorry(&self, obligations: &[ObligationSpec]) -> bool {
        self.kind == "[anonymous]"
            && self
                .data
                .strip_prefix(SORRY_REPORT)
                .is_some_and(|name| obligations.iter().any(|ob| ob.submitted_theorem == name))
    }
}

#[cfg(test)]
mod tests {
    use super::super::{classify_negative_lean_json, CmdOutcome};
    use crate::manifest::ObligationSpec;
    use serde_json::json;

    #[test]
    fn secondary_errors_need_independent_rejection_and_exact_origin() {
        let ob: ObligationSpec = toml::from_str(
            r#"
            id = "check"
            obligation_kind = "rust_impl"
            target_symbol = "kernels.check"
            expected_prop_module = "CoverageProof"
            expected_prop_name = "CoverageProof.exactProp"
            submitted_theorem = "CoverageProof.exact"
        "#,
        )
        .unwrap();
        let error = |kind: &str, data: &str| {
            json!({"severity":"error","kind":kind,"data":data}).to_string()
        };
        let primary = error("Tactic.unsolvedGoals", "unsolved goals\n⊢ False");
        let report = "unapproved axiom sorryAx in CoverageProof.exact";
        let sorry = error("[anonymous]", report);
        let message = "This simp argument is unused:\n  h\n\nHint: Omit it from the simp argument list.\n\nNote: This linter can be disabled with `set_option linter.unusedSimpArgs false`";
        let linter = error("linter.unusedSimpArgs", message);
        let check = |records: &[&str]| {
            let out = CmdOutcome {
                success: false,
                exit_code: 1,
                timed_out: false,
                killed_by_signal: false,
                stdout: records.join("\n"),
                stderr: String::new(),
                stdout_truncated: false,
                stderr_truncated: false,
                pipes_open: false,
            };
            classify_negative_lean_json("m", "lean CoverageProof", &out, std::slice::from_ref(&ob))
        };
        let (records, _) = check(&[&sorry, &linter, &primary]).unwrap().unwrap();
        assert_eq!(records, [report, "unsolved goals\n⊢ False"]);
        let missing = error("[anonymous]", "Missing cases:\n_");
        let unit = error("[anonymous]", "Alternative `unit` has not been provided");
        let invalid = error(
            "[anonymous]",
            "Invalid alternative name `false`: Expected `unit`",
        );
        assert!(check(&[&missing, &unit]).is_err());
        assert!(check(&[&primary, &missing, &unit]).is_err());
        let (search, _) = check(&[&missing, &unit, &invalid]).unwrap().unwrap();
        assert_eq!(
            search,
            ["Invalid alternative name `false`: Expected `unit`"]
        );
        assert!(check(&[&linter, &sorry]).is_err());
        assert!(check(&[&linter]).is_err());
        assert!(check(&[&sorry]).is_err());
        let equation = "Failed to rewrite using equation theorems for `foo_loop`";
        let rewrite = error("[anonymous]", equation);
        assert!(check(&[&rewrite]).is_err());
        assert_eq!(
            check(&[&primary, &rewrite]).unwrap().unwrap().0,
            ["unsolved goals\n⊢ False"]
        );
        for other in [
            error("linter.unusedVariables", "No goals to be solved"),
            error("linter.unusedVariables", equation),
            error("[anonymous]", &format!("{equation} more")),
            error("[anonymous]", "Docstring mismatch\nTactic `decide` proved that the proposition\n  False\nis false"),
            error("[anonymous]", &format!("{report}_other")),
            error("other", report),
            error("[anonymous]", message),
            error("linter.unusedSimpArgs", "unused"),
            error("[anonymous]", "out of memory"),
            error("[anonymous]", "unknown identifier"),
        ] {
            assert!(check(&[&primary, &other]).is_err(), "{other}");
        }
    }
}
