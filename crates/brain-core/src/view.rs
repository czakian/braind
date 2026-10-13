//! View descriptors (DESIGN-v1 §8.3): how a QUESTION reaches the vector
//! space. A `view` record's prose body embeds; its typed `query` is one
//! read-only `SELECT` against a named partition, run at assembly through
//! the same path as `braind:query`. Nothing is ever stale because nothing
//! was stored — the result is computed when the descriptor is found.

use serde::{Deserialize, Serialize};

/// Longest view SQL: a descriptor names one repeatable question, not a
/// program.
pub const VIEW_MAX_SQL_BYTES: usize = 4096;
/// Most bound parameters a view may carry.
pub const VIEW_MAX_PARAMS: usize = 32;
/// Largest total size of a view's parameters (serialized): every
/// envelope echoes them.
pub const VIEW_MAX_PARAM_BYTES: usize = 4096;

/// A view's query — the same shape `braind:query` takes, so the echoed
/// query reruns verbatim (wider, with a higher `limit`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ViewQuery {
    /// The partition the query reads (default: the brain the view is
    /// learned into). Persisted under its canonical name (§2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brain: Option<String>,
    /// One SELECT; ?1, ?2, … bind `params` in order.
    pub sql: String,
    /// Positional scalar parameters (string, number, boolean, null).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<serde_json::Value>,
}

impl ViewQuery {
    /// The shape checks every write path applies before running the query
    /// once to prove it reads (the store refuses anything but a SELECT).
    pub fn check(&self) -> Result<(), String> {
        if self.sql.trim().is_empty() {
            return Err("view query sql is empty".into());
        }
        if self.sql.len() > VIEW_MAX_SQL_BYTES {
            return Err(format!(
                "view query sql is {} bytes (at most {VIEW_MAX_SQL_BYTES})",
                self.sql.len()
            ));
        }
        if self.params.len() > VIEW_MAX_PARAMS {
            return Err(format!(
                "view query has {} params (at most {VIEW_MAX_PARAMS})",
                self.params.len()
            ));
        }
        if let Some(p) = self.params.iter().find(|p| p.is_array() || p.is_object()) {
            return Err(format!("view query params must be scalars, got {p}"));
        }
        let bytes: usize = self.params.iter().map(|p| p.to_string().len()).sum();
        if bytes > VIEW_MAX_PARAM_BYTES {
            return Err(format!(
                "view query params total {bytes} bytes (at most {VIEW_MAX_PARAM_BYTES})"
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn view_queries_roundtrip_and_check_their_shape() {
        let q: ViewQuery = serde_json::from_value(json!({
            "brain": "plan/foo", "sql": "SELECT id FROM items WHERE status = ?1", "params": ["open"]
        }))
        .unwrap();
        assert!(q.check().is_ok());
        assert_eq!(serde_json::to_value(&q).unwrap()["params"], json!(["open"]));
        // The brain and params are optional and omitted when absent.
        let bare: ViewQuery = serde_json::from_value(json!({ "sql": "SELECT 1" })).unwrap();
        assert_eq!(
            serde_json::to_value(&bare).unwrap(),
            json!({ "sql": "SELECT 1" })
        );
        // Unknown keys refuse; bad shapes fail the check.
        assert!(serde_json::from_value::<ViewQuery>(json!({ "sql": "x", "limit": 3 })).is_err());
        for bad in [
            json!({ "sql": "  " }),
            json!({ "sql": "x".repeat(VIEW_MAX_SQL_BYTES + 1) }),
            json!({ "sql": "SELECT ?1", "params": [[1]] }),
            json!({ "sql": "SELECT 1", "params": vec![0; VIEW_MAX_PARAMS + 1] }),
            json!({ "sql": "SELECT length(?1)", "params": ["x".repeat(VIEW_MAX_PARAM_BYTES)] }),
        ] {
            let q: ViewQuery = serde_json::from_value(bad.clone()).unwrap();
            assert!(q.check().is_err(), "{bad}");
        }
    }
}
