//! tools/list snapshot contract test (M0, IMPROVEMENT-MILESTONES §4).
//!
//! The golden file is the tripwire M2's schema diet must update
//! deliberately: adding/removing a verb or editing a description or
//! schema fails here until the golden is regenerated and the token
//! delta recorded (`cargo run -p brain-evals --bin token-audit --
//! schema`). Normalised: object keys sorted recursively, pretty
//! printed, so key order never flakes the comparison.
//!
//! Regenerate (deliberately, with the M0 token audit in the same
//! change): UPDATE_GOLDEN=1 cargo test -p braind --test tools_list_snapshot

use serde_json::{Map, Value};

fn sorted(v: &Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut out = Map::new();
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            for k in keys {
                out.insert(k.clone(), sorted(&m[k]));
            }
            Value::Object(out)
        }
        Value::Array(a) => Value::Array(a.iter().map(sorted).collect()),
        other => other.clone(),
    }
}

fn golden_path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tools-list.golden.json")
}

#[test]
fn tools_list_matches_the_golden_snapshot() {
    let rendered = serde_json::to_string_pretty(&sorted(&braind::tools::schemas()))
        .expect("schemas serialise")
        + "\n";
    let path = golden_path();
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::create_dir_all(path.parent().expect("fixtures dir")).expect("create fixtures");
        std::fs::write(&path, &rendered).expect("write golden");
        return;
    }
    let golden = std::fs::read_to_string(&path).unwrap_or_else(|e| {
        panic!(
            "cannot read {}: {e} — generate it with UPDATE_GOLDEN=1",
            path.display()
        )
    });
    assert_eq!(
        rendered, golden,
        "tools/list changed: regenerate the golden deliberately \
         (UPDATE_GOLDEN=1 cargo test -p braind --test tools_list_snapshot) \
         and record the token delta with the M0 token audit"
    );
    // Membership is part of the contract, not just the bytes.
    let names: Vec<&str> = braind::tools::registry().iter().map(|t| t.name).collect();
    assert_eq!(
        names,
        [
            "attach", "detach", "discover", "delete", "think", "learn", "relearn", "forget",
            "plan", "state", "query", "bus", "decide", "verify"
        ]
    );
}
