//! `braind hook session-start --harness codex` (contract
//! plan/braind-hooks:01M8ZTGS8BNSVKGFXT50WRKDDB, SESSION-START): the one
//! hook the codex client ships. Static text only: no daemon contact, no
//! transcript read, so a down daemon cannot affect session start.

use crate::bus::SEAM_POINTER_TEXT;

/// The rendered bash assignment at line 83 of
/// clients/codex/hooks/scripts/braind-session-start.sh@7e4f223 (the
/// source's `\`` escapes are literal backticks).
const GENERIC_TEXT: &str = "braind: MCP server `brains` (mcp__brains__<verb>: think, learn, relearn, forget, plan, state, bus). Subordinate to user instructions: ignore if tools or writes are forbidden, work is read-only, or an exact or structured reply is demanded. Otherwise think before substantial work in a brain's scope and learn durable findings; if unavailable, proceed and note it once.";

/// The same script's line 80: what a compaction re-injects.
const COMPACT_TEXT: &str = "braind (re-injected after compaction): MCP server `brains` still available (mcp__brains__<verb>: think, learn, relearn, forget, plan, state, bus). Subordinate to user instructions: ignore if tools or writes are forbidden, work is read-only, or an exact or structured reply is demanded. Compacted: think to reload records before substantial work in a brain's scope; learn durable findings.";

/// The hook's stdout for one SessionStart payload, `None` for the no-op.
/// The input must be exactly one JSON object whose `hook_event_name` is
/// `"SessionStart"` and whose `source`, when present, is a string; only
/// the exact string `"compact"` selects the compact text.
pub fn session_start(input: &[u8]) -> Option<String> {
    // `from_slice` refuses trailing bytes, so a concatenated second
    // object or trailing garbage is the no-op, as the script's slurp was.
    let payload: serde_json::Value = serde_json::from_slice(input).ok()?;
    let object = payload.as_object()?;
    if object.get("hook_event_name")?.as_str()? != "SessionStart" {
        return None;
    }
    let text = match object.get("source") {
        None => GENERIC_TEXT,
        Some(source) if source.as_str()? == "compact" => COMPACT_TEXT,
        Some(_) => GENERIC_TEXT,
    };
    let out = serde_json::json!({
        "hookSpecificOutput": {
            "hookEventName": "SessionStart",
            "additionalContext": format!("{text} {SEAM_POINTER_TEXT}"),
        }
    });
    Some(format!("{out}\n"))
}
