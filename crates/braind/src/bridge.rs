//! `braind connect` — a stdio MCP server that relays every message to the
//! host daemon, for clients that cannot run a headersHelper (Codex, agy):
//! they register it as a stdio server, and the bearer token stays in the
//! home. One bridge process is one transport session, so each client's
//! attachments and write target are its own (DESIGN-v1 §8).

use serde_json::{json, Value};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};

use crate::client::McpClient;

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// Relay newline-delimited JSON-RPC from `input` to the daemon, and its
/// replies to `output`, one message at a time until `input` closes. A
/// request the daemon cannot answer (down, refusing the token) gets a
/// JSON-RPC error naming the cause, so the client sees why instead of
/// hanging; a notification that fails is reported on stderr.
pub async fn bridge<R, W>(client: &mut McpClient, input: R, mut output: W) -> std::io::Result<()>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut lines = input.lines();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Err(e) => Some(error(Value::Null, -32700, &format!("parse error: {e}"))),
            Ok(msg) => match client.forward(&msg).await {
                Ok(reply) => reply,
                Err(e) => match msg.get("id") {
                    Some(id) => Some(error(id.clone(), -32000, &format!("braind: {e}"))),
                    None => {
                        eprintln!("braind connect: {e}");
                        None
                    }
                },
            },
        };
        if let Some(reply) = reply {
            output.write_all(format!("{reply}\n").as_bytes()).await?;
            output.flush().await?;
        }
    }
    Ok(())
}
