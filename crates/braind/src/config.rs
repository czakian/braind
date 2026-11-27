//! Minimal daemon config (DESIGN-v1 §2): `~/.braind/config.toml`.
//! Unknown keys are refused loudly — a typo must never silently revert a
//! setting to its default.

use std::net::{SocketAddr, ToSocketAddrs};
use std::path::Path;

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
pub struct Config {
    pub daemon: DaemonConfig,
    pub model: ModelConfig,
    pub origin: OriginConfig,
    pub grpc: GrpcConfig,
}

/// This host's origin (DESIGN-v1 §2): the first two segments of every
/// partition's canonical name. Unset fields derive from the environment
/// (`$USER`, the kernel hostname), sanitized into name segments.
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
pub struct OriginConfig {
    pub user: Option<String>,
    pub host: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct DaemonConfig {
    pub bind: String,
    pub port: u16,
    /// Idle sessions expire after this many seconds (expiry only costs the
    /// client a re-attach).
    pub session_ttl_secs: u64,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        DaemonConfig {
            bind: "127.0.0.1".into(),
            port: 27246,
            session_ttl_secs: 24 * 3600,
        }
    }
}

/// The host model pin (§5.1). The daemon serves its BUILT-IN pinned
/// models; setting any field here asserts what the operator expects —
/// a mismatch with the built-in pin refuses to start rather than being
/// silently ignored. `device` selects the compute device ("cpu",
/// "cuda:0", ...); unset defaults to cuda when compiled in, else cpu.
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
pub struct ModelConfig {
    pub model: Option<String>,
    pub revision: Option<String>,
    pub dim: Option<usize>,
    pub device: Option<String>,
}

/// Tonic's encoded-message ceiling for the gRPC front-end, both
/// directions (`grpc::MAX_MESSAGE_BYTES` is this value). It lives here
/// because `[grpc] frame_budget_bytes` validation needs it in builds
/// without the `grpc` feature too: a budget above the ceiling can
/// never be honored, since protobuf framing rides inside it.
pub const GRPC_MESSAGE_CEILING_BYTES: usize = 64 * 1024 * 1024;

/// The `braind.v1` gRPC front-end (plan/braind-next item 5), staged so a
/// config written before it existed still loads: binary before keys.
/// `enabled` is tri-state because enablement interacts with the build:
/// `None` (an old config, or `[grpc]` without the key) means AUTO — on
/// when the binary was built with `--features grpc`, off (exactly the
/// pre-T1 daemon) when it was not. An explicit `enabled = true` in a
/// build without the feature refuses loudly instead of being ignored.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct GrpcConfig {
    pub enabled: Option<bool>,
    pub bind: String,
    pub port: u16,
    /// Server-streaming reply frame budget: one `ReplyChunk.data` never
    /// exceeds this many bytes. The default (256 KiB) is sized under
    /// the worst cases a downstream JSON re-encoding can produce:
    /// every byte of a chunk escaping to six characters gives 1.5 MiB,
    /// under tonic's 4 MiB default message cap.
    pub frame_budget_bytes: usize,
}

impl Default for GrpcConfig {
    fn default() -> Self {
        GrpcConfig {
            enabled: None,
            bind: "127.0.0.1".into(),
            port: 27247,
            frame_budget_bytes: 256 * 1024,
        }
    }
}

impl GrpcConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.frame_budget_bytes == 0 {
            return Err("[grpc] frame_budget_bytes must be at least 1".into());
        }
        // The budget bounds ReplyChunk.data, but tonic caps the whole
        // ENCODED ReplyChunk at the ceiling; a budget above it could
        // never produce a sendable frame. Refuse it here rather than
        // failing a large reply at encode time. A budget AT the
        // ceiling loads: grpc subtracts framing headroom per reply.
        if self.frame_budget_bytes > GRPC_MESSAGE_CEILING_BYTES {
            return Err(format!(
                "[grpc] frame_budget_bytes {} exceeds the {GRPC_MESSAGE_CEILING_BYTES}-byte \
                 message ceiling; encoded frames could never fit it",
                self.frame_budget_bytes
            ));
        }
        Ok(())
    }
}

/// `bind:port` as one string, bracketing a bare IPv6 literal.
pub fn bind_addr(bind: &str, port: u16) -> String {
    if bind.contains(':') && !bind.starts_with('[') {
        format!("[{bind}]:{port}")
    } else {
        format!("{bind}:{port}")
    }
}

/// V1 bind policy: a listener's RESOLVED addresses must all be loopback
/// (v4 and v6) — a config bind string alone is not a boundary, so a
/// wildcard or a hostname resolving anywhere routable refuses.
pub fn validate_loopback(bind: &str, port: u16) -> Result<Vec<SocketAddr>, String> {
    let text = bind_addr(bind, port);
    let addrs: Vec<SocketAddr> = text
        .to_socket_addrs()
        .map_err(|e| format!("bind {text}: cannot resolve: {e}"))?
        .collect();
    if addrs.is_empty() {
        return Err(format!("bind {text}: resolves to no address"));
    }
    if let Some(a) = addrs.iter().find(|a| !a.ip().is_loopback()) {
        return Err(format!(
            "bind {text} resolves to non-loopback address {a}; v1 listeners must be loopback"
        ));
    }
    Ok(addrs)
}

/// Bind the first of `addrs` that binds, trying each in order — the
/// fallback `TcpListener::bind(&str)` gave before addresses were
/// resolved for loopback validation: a hostname resolving to two
/// loopback addresses must not abort startup when only the first
/// fails. Callers log `listener.local_addr()` to say which one won.
pub async fn bind_first(addrs: &[SocketAddr]) -> Result<tokio::net::TcpListener, String> {
    let mut attempted = Vec::new();
    for addr in addrs {
        match tokio::net::TcpListener::bind(addr).await {
            Ok(listener) => return Ok(listener),
            Err(e) => attempted.push(format!("{addr}: {e}")),
        }
    }
    Err(format!(
        "bind: no address bound ({})",
        if attempted.is_empty() {
            "no addresses given".to_string()
        } else {
            attempted.join("; ")
        }
    ))
}

impl Config {
    /// Whether `braind serve` starts the gRPC front-end beside `/mcp`,
    /// given whether this build compiled it in. See [`GrpcConfig`].
    pub fn grpc_enabled(&self, compiled_in: bool) -> Result<bool, String> {
        match self.grpc.enabled {
            Some(true) if !compiled_in => Err(
                "[grpc] enabled = true but this braind was built without the grpc feature; \
                 rebuild with --features grpc or set enabled = false"
                    .into(),
            ),
            Some(v) => Ok(v),
            None => Ok(compiled_in),
        }
    }

    /// Load from `<home>/config.toml`; a missing file is the defaults, a
    /// malformed or unknown-keyed file is a loud error.
    pub fn load(home: &Path) -> Result<Config, String> {
        let path = home.join("config.toml");
        match std::fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }
}
