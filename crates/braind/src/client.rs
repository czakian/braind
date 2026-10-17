//! A minimal MCP client of the local daemon (DESIGN-v1 §12: the non-serve
//! subcommands run as ordinary MCP clients). Loopback HTTP/1.1, one
//! request per connection, bearer token from the home — enough for the
//! daemon's plain-JSON streamable-HTTP endpoint without a client stack.

use std::path::Path;

use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::config::Config;

pub struct McpClient {
    addr: String,
    token: String,
    session: Option<String>,
    next_id: u64,
}

/// One HTTP response: status, the session header if any, the body.
struct Response {
    status: u16,
    session: Option<String>,
    body: Vec<u8>,
}

fn decode_chunked(mut raw: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let line_end = raw
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or("truncated chunked body")?;
        let size_text = std::str::from_utf8(&raw[..line_end]).map_err(|e| e.to_string())?;
        let size = usize::from_str_radix(size_text.split(';').next().unwrap_or("").trim(), 16)
            .map_err(|e| format!("bad chunk size {size_text:?}: {e}"))?;
        raw = &raw[line_end + 2..];
        if size == 0 {
            return Ok(out);
        }
        if raw.len() < size + 2 {
            return Err("truncated chunk".into());
        }
        out.extend_from_slice(&raw[..size]);
        raw = &raw[size + 2..];
    }
}

impl McpClient {
    /// The daemon this home serves: its configured address and its token.
    pub fn for_home(home: &Path, config: &Config) -> Result<Self, String> {
        let token = std::fs::read_to_string(home.join("token"))
            .map_err(|e| {
                format!(
                    "no daemon token under {} ({e}): is braind installed here?",
                    home.display()
                )
            })?
            .trim()
            .to_string();
        Ok(McpClient {
            addr: format!("{}:{}", config.daemon.bind, config.daemon.port),
            token,
            session: None,
            next_id: 1,
        })
    }

    async fn post(&self, body: &Value) -> Result<Response, String> {
        let payload = body.to_string();
        let mut req = format!(
            "POST /mcp HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\n\
             Content-Type: application/json\r\nAccept: application/json, text/event-stream\r\n\
             Content-Length: {}\r\nConnection: close\r\n",
            self.addr,
            self.token,
            payload.len()
        );
        if let Some(s) = &self.session {
            req.push_str(&format!("Mcp-Session-Id: {s}\r\n"));
        }
        req.push_str("\r\n");
        req.push_str(&payload);
        let mut stream = tokio::net::TcpStream::connect(&self.addr)
            .await
            .map_err(|e| {
                format!(
                    "cannot reach the daemon at {} ({e}): is braind running?",
                    self.addr
                )
            })?;
        stream
            .write_all(req.as_bytes())
            .await
            .map_err(|e| e.to_string())?;
        let mut raw = Vec::new();
        stream
            .read_to_end(&mut raw)
            .await
            .map_err(|e| e.to_string())?;
        let split = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or("malformed HTTP response")?;
        let head = String::from_utf8_lossy(&raw[..split]).to_string();
        let mut lines = head.lines();
        let status: u16 = lines
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|s| s.parse().ok())
            .ok_or("malformed status line")?;
        let mut session = None;
        let mut chunked = false;
        for l in lines {
            if let Some((k, v)) = l.split_once(':') {
                match k.trim().to_ascii_lowercase().as_str() {
                    "mcp-session-id" => session = Some(v.trim().to_string()),
                    "transfer-encoding" => chunked = v.to_ascii_lowercase().contains("chunked"),
                    _ => {}
                }
            }
        }
        let body = &raw[split + 4..];
        let body = if chunked {
            decode_chunked(body)?
        } else {
            body.to_vec()
        };
        Ok(Response {
            status,
            session,
            body,
        })
    }

    /// Send one JSON-RPC message as is: the daemon's reply, or `None` for
    /// an accepted notification (202). The session the daemon assigns at
    /// `initialize` rides every later message.
    pub async fn forward(&mut self, msg: &Value) -> Result<Option<Value>, String> {
        let resp = self.post(msg).await?;
        match resp.status {
            200 => {}
            202 => return Ok(None),
            401 => return Err("the daemon refused the token (401)".into()),
            s => return Err(format!("HTTP {s}: {}", String::from_utf8_lossy(&resp.body))),
        }
        if resp.session.is_some() {
            self.session = resp.session;
        }
        serde_json::from_slice(&resp.body)
            .map(Some)
            .map_err(|e| e.to_string())
    }

    async fn rpc(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let v = self
            .forward(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .await?
            .ok_or_else(|| format!("{method}: no reply"))?;
        if let Some(err) = v.get("error") {
            return Err(format!("{method}: {err}"));
        }
        Ok(v["result"].clone())
    }

    /// Open a transport session (`Mcp-Session-Id`).
    pub async fn initialize(&mut self) -> Result<(), String> {
        self.rpc(
            "initialize",
            json!({ "protocolVersion": "2025-03-26", "capabilities": {},
                    "clientInfo": { "name": "braind-cli", "version": env!("CARGO_PKG_VERSION") } }),
        )
        .await
        .map(|_| ())
    }

    /// Call one wire tool; a tool refusal is an `Err` with its reason.
    pub async fn call(&mut self, tool: &str, args: Value) -> Result<Value, String> {
        let result = self
            .rpc("tools/call", json!({ "name": tool, "arguments": args }))
            .await?;
        let text = result["content"][0]["text"].as_str().unwrap_or("{}");
        let body: Value = serde_json::from_str(text).unwrap_or(Value::Null);
        if result["isError"].as_bool().unwrap_or(false) {
            return Err(body["error"].as_str().unwrap_or(text).to_string());
        }
        Ok(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunked_bodies_decode() {
        let raw = b"5\r\nhello\r\n6;ext=1\r\n world\r\n0\r\n\r\n";
        assert_eq!(decode_chunked(raw).unwrap(), b"hello world");
        assert!(decode_chunked(b"5\r\nhel").is_err());
    }
}
