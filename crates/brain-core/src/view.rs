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

// A view's query — the same shape `braind:query` takes, so the echoed
// query reruns verbatim (wider, with a higher `limit`).
/// One read-only SELECT run live at think.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ViewQuery {
    // The partition the query reads (default: the brain the view is
    // learned into). Persisted under its canonical name (§2).
    /// Brain read (default: the view's brain).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brain: Option<String>,
    /// One SELECT; ?1, ?2 bind params in order.
    pub sql: String,
    /// Positional scalars (string, number, boolean, null).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<serde_json::Value>,
}

/// Stable reference for a view query (M3): `vq1:` + first 16 hex of
/// SHA-256 over the query's canonical JSON serialisation. Search
/// envelopes carry this instead of echoing the full query; `follow`
/// recomputes it from the stored query and refuses a mismatch, so a
/// tampered reference never runs a substituted query.
pub fn query_ref(query: &ViewQuery) -> String {
    use sha2::{Digest, Sha256};
    let canonical = serde_json::to_string(query).unwrap_or_default();
    let digest = Sha256::digest(canonical.as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    format!("vq1:{}", &hex[..16])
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
        // M3: the query reference is stable across serialisation
        // round-trips and sensitive to any query field.
        let roundtripped: ViewQuery =
            serde_json::from_str(&serde_json::to_string(&q).unwrap()).unwrap();
        assert_eq!(query_ref(&q), query_ref(&roundtripped));
        assert!(query_ref(&q).starts_with("vq1:"));
        assert_eq!(query_ref(&q).len(), 20);
        let mut other = q.clone();
        other.sql = "SELECT 2".into();
        assert_ne!(query_ref(&q), query_ref(&other));
        let mut other_params = q.clone();
        other_params.params = vec![json!("closed")];
        assert_ne!(query_ref(&q), query_ref(&other_params));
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
