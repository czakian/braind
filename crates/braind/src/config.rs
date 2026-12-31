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
    pub bus: BusConfig,
    pub decide: brain_decide::DecideConfig,
    pub verify: VerifyConfig,
}

/// `[verify]` settings for local Charon/Aeneas/Lean replay (`verify` verb).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct VerifyConfig {
    /// Maximum concurrent verification replays (default 1, >= 1).
    pub max_concurrent_replays: usize,
    /// Maximum per-step wall-clock timeout in seconds (default 180, >= 1).
    pub replay_timeout_secs: u64,
    /// Memory cap in MiB passed to Lean via `-M` (default 4200, >= 256).
    pub memory_mib: u32,
    /// Optional override for the pinned Lean4/Aeneas toolchain data dir.
    pub data_dir: Option<std::path::PathBuf>,
}

impl Default for VerifyConfig {
    fn default() -> Self {
        VerifyConfig {
            max_concurrent_replays: 1,
            replay_timeout_secs: 180,
            memory_mib: 4200,
            data_dir: None,
        }
    }
}

impl VerifyConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.max_concurrent_replays < 1 {
            return Err("[verify] max_concurrent_replays must be at least 1".into());
        }
        if self.max_concurrent_replays > tokio::sync::Semaphore::MAX_PERMITS {
            return Err(format!(
                "[verify] max_concurrent_replays ({}) exceeds tokio::sync::Semaphore::MAX_PERMITS ({})",
                self.max_concurrent_replays,
                tokio::sync::Semaphore::MAX_PERMITS
            ));
        }
        if self.replay_timeout_secs < 1 {
            return Err("[verify] replay_timeout_secs must be at least 1".into());
        }
        if self.memory_mib < 256 {
            return Err("[verify] memory_mib must be at least 256".into());
        }
        Ok(())
    }

    /// Resolve and validate a per-call replay timeout against `[verify] replay_timeout_secs`.
    pub fn resolve_timeout_secs(&self, requested: Option<u64>) -> Result<u64, String> {
        match requested {
            None => Ok(self.replay_timeout_secs),
            Some(0) => Err("verify replay timeout_secs must be >= 1".into()),
            Some(t) if t > self.replay_timeout_secs => Err(format!(
                "verify replay timeout_secs {t} exceeds [verify] replay_timeout_secs ({})",
                self.replay_timeout_secs
            )),
            Some(t) => Ok(t),
        }
    }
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
/// when the binary was built with the `grpc` feature (a default), off
/// (exactly the pre-T1 daemon) when it was not. An explicit `enabled = true` in a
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
    /// Per-session Session-stream outbound queue capacity, in EVENT
    /// frames (T3b, item 30): the bounded fanout every event passes
    /// through before it is written to the stream. Control frames
    /// (Registered/Resync/Digest/Error) are not counted. Overflow
    /// policy lives in `crate::session_stream` — chat/presence_delta
    /// may coalesce-drop oldest with a Digest gap note, everything
    /// else backpressures the pump.
    pub session_buffer_events: usize,
    /// Allow binding `[grpc] bind` on a non-loopback interface (e.g. a
    /// Tailscale IP or `0.0.0.0` in a container). The listener requires
    /// the bearer token (`<home>/token`) on every RPC and `Session`
    /// stream wherever it is bound.
    pub allow_remote: bool,
    /// Client-side remote gRPC URL (e.g. `"http://100.89.137.107:27247"`).
    /// When set (or overridden by `BRAIND_GRPC_URL` / `--remote`), `braind
    /// shim` and `braind corpus import` dial the remote server with bearer
    /// authentication from `<home>/token` instead of a local daemon. An
    /// `https://` URL is dialled over TLS against the system trust roots;
    /// the daemon itself serves plaintext, so TLS needs a terminator in
    /// front of it.
    pub remote: Option<String>,
}

/// Default `[grpc] session_buffer_events`: deep enough that a
/// normally-draining client never coalesces, small enough that a
/// stalled one backpressures the pump instead of growing memory.
pub const DEFAULT_SESSION_BUFFER_EVENTS: usize = 256;

impl Default for GrpcConfig {
    fn default() -> Self {
        GrpcConfig {
            enabled: None,
            bind: "127.0.0.1".into(),
            port: 27247,
            frame_budget_bytes: 256 * 1024,
            session_buffer_events: DEFAULT_SESSION_BUFFER_EVENTS,
            allow_remote: false,
            remote: None,
        }
    }
}

/// Normalize and validate an explicit remote gRPC URL (`http://...` or
/// `https://...` with a non-empty host and no whitespace).
pub fn normalize_remote_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let rest = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))
        .ok_or_else(|| {
            format!(
                "invalid remote gRPC URL {raw:?}: must start with http:// or https:// \
                 (e.g. http://100.x.y.z:27247)"
            )
        })?;
    if rest.is_empty() || rest.chars().any(char::is_whitespace) || rest.starts_with('/') {
        return Err(format!("invalid remote gRPC URL {raw:?}: missing host"));
    }
    Ok(trimmed.to_string())
}

impl GrpcConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.frame_budget_bytes == 0 {
            return Err("[grpc] frame_budget_bytes must be at least 1".into());
        }
        if self.session_buffer_events == 0 {
            return Err("[grpc] session_buffer_events must be at least 1".into());
        }
        if let Some(remote) = &self.remote {
            normalize_remote_url(remote)?;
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

    /// Resolve `[grpc] bind:port` for the server listener: enforces loopback
    /// unless `allow_remote = true`.
    pub fn listener_addrs(&self) -> Result<Vec<SocketAddr>, String> {
        if self.allow_remote {
            resolve_bind(&self.bind, self.port)
        } else {
            validate_loopback(&self.bind, self.port)
        }
    }

    /// The remote daemon a client command was pointed at, if any: CLI
    /// `--remote` > `BRAIND_GRPC_URL` > `[grpc] remote`, blanks ignored.
    pub fn selected_remote<'a>(
        &'a self,
        cli_remote: Option<&'a str>,
        env_remote: Option<&'a str>,
    ) -> Option<&'a str> {
        [cli_remote, env_remote, self.remote.as_deref()]
            .into_iter()
            .flatten()
            .map(str::trim)
            .find(|s| !s.is_empty())
    }

    /// Resolve the gRPC target URL for client commands (`shim`, `corpus import`).
    /// Precedence: CLI `--remote` > `BRAIND_GRPC_URL` > `[grpc] remote` > local
    /// `[grpc] bind:port`. Returns `(url, is_remote)` where `is_remote` is true
    /// when a remote URL or non-loopback bind target was selected (requiring
    /// `<home>/token`). When dialing a local unspecified bind (`0.0.0.0`/`::`),
    /// rewrites to loopback (`127.0.0.1`/`[::1]`).
    pub fn resolve_client_target(
        &self,
        cli_remote: Option<&str>,
        env_remote: Option<&str>,
    ) -> Result<(String, bool), String> {
        if let Some(raw) = self.selected_remote(cli_remote, env_remote) {
            return Ok((normalize_remote_url(raw)?, true));
        }
        let addrs = self.listener_addrs()?;
        let addr = addrs[0];
        let dial = if addr.ip().is_unspecified() {
            match addr {
                SocketAddr::V4(v4) => SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, v4.port())),
                SocketAddr::V6(v6) => SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, v6.port())),
            }
        } else {
            addr
        };
        let is_remote = !dial.ip().is_loopback();
        Ok((format!("http://{dial}"), is_remote))
    }
}

/// The bounded space event log (E4, item 34), staged like `[grpc]`:
/// binary before keys — a config written before the bus existed loads
/// with the frozen defaults, and a partial `[bus]` section overrides
/// per key. These caps refuse NEW BUS traffic only; ledger/knowledge
/// writes never pass through them (a refused publish leaves its
/// outbox row unpublished and the state write successful).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct BusConfig {
    /// Per-event body ceiling, bytes.
    pub max_body_bytes: usize,
    /// Sustained per-space ingest, events per minute (enforced as an
    /// average over a 10-minute window).
    pub rate_per_min: u64,
    /// Burst allowance: events in any 60 seconds.
    pub burst: u64,
    /// Live replay window, count half: newest events kept live.
    pub live_max_events: u64,
    /// Live replay window, age half: days kept live.
    pub live_days: u64,
    /// Digest page size (E5 inbox/digest; carried here so the section
    /// is complete before E5 lands).
    pub digest_max_items: usize,
    /// Digest token budget (E5; see `digest_max_items`).
    pub digest_token_budget: usize,
    /// Docket claim lease (D2, item 36): seconds a claim may sit
    /// in_progress before the lazy expiry sweep releases it.
    pub docket_lease_secs: u64,
    /// Docket hop cap (D2): an item whose hop_count reaches this
    /// refuses new claims (delegation depth).
    pub max_hops: i64,
    /// Docket slot cap (D2): live claims (in progress, blocked within
    /// lease, awaiting review) one agent may hold per partition before
    /// another claim refuses.
    pub max_claims_per_agent: i64,
    /// Wake mode: off | seam | on (default on for real-verified
    /// adapters only — codex + supervised stream-json + muse with a
    /// live session target, see DESIGN 15.1).
    #[serde(default)]
    pub wake: WakeMode,
}

/// N3 `[bus] wake` mode (A5/A8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WakeMode {
    Off,
    Seam,
    #[default]
    On,
}

impl WakeMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            WakeMode::Off => "off",
            WakeMode::Seam => "seam",
            WakeMode::On => "on",
        }
    }
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" => Ok(WakeMode::Off),
            "seam" => Ok(WakeMode::Seam),
            "on" => Ok(WakeMode::On),
            other => Err(format!("[bus] wake must be off|seam|on, got {other:?}")),
        }
    }
}

impl Default for BusConfig {
    fn default() -> Self {
        let caps = brain_store::bus::BusCaps::default();
        BusConfig {
            max_body_bytes: caps.max_body_bytes,
            rate_per_min: caps.rate_per_min,
            burst: caps.burst,
            live_max_events: caps.live_max_events,
            live_days: caps.live_days,
            digest_max_items: 20,
            digest_token_budget: 1024,
            docket_lease_secs: 3600,
            // Frozen beside brain_store::ledger::DocketGuards::default.
            max_hops: 5,
            max_claims_per_agent: 4,
            wake: WakeMode::On,
        }
    }
}

impl BusConfig {
    /// The store-side docket guards (D2) these settings thread into
    /// claim transitions.
    pub fn guards(&self) -> brain_store::ledger::DocketGuards {
        brain_store::ledger::DocketGuards {
            max_hops: self.max_hops,
            max_claims_per_agent: self.max_claims_per_agent,
        }
    }

    /// The store-side caps these settings thread into append/sweep.
    pub fn caps(&self) -> brain_store::bus::BusCaps {
        brain_store::bus::BusCaps {
            max_body_bytes: self.max_body_bytes,
            rate_per_min: self.rate_per_min,
            burst: self.burst,
            live_max_events: self.live_max_events,
            live_days: self.live_days,
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        let nonzero = [
            ("max_body_bytes", self.max_body_bytes as u64),
            ("rate_per_min", self.rate_per_min),
            ("burst", self.burst),
            ("live_max_events", self.live_max_events),
            ("digest_max_items", self.digest_max_items as u64),
            ("digest_token_budget", self.digest_token_budget as u64),
            ("docket_lease_secs", self.docket_lease_secs),
        ];
        for (key, v) in [
            ("max_hops", self.max_hops),
            ("max_claims_per_agent", self.max_claims_per_agent),
        ] {
            if v < 1 {
                return Err(format!("[bus] {key} must be at least 1"));
            }
        }
        for (key, v) in nonzero {
            if v == 0 {
                return Err(format!("[bus] {key} must be at least 1"));
            }
        }
        // The store refuses an oversized body against its fixed
        // ceiling at emit time too; a cap above the frozen event-body
        // max could never be honored end to end.
        if self.max_body_bytes > brain_store::EVENT_BODY_MAX {
            return Err(format!(
                "[bus] max_body_bytes {} exceeds the {}-byte event-body ceiling",
                self.max_body_bytes,
                brain_store::EVENT_BODY_MAX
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

/// Resolve `bind:port` to one or more socket addresses (used when
/// `[grpc] allow_remote = true` permits binding on Tailscale/LAN/0.0.0.0).
pub fn resolve_bind(bind: &str, port: u16) -> Result<Vec<SocketAddr>, String> {
    let text = bind_addr(bind, port);
    let addrs: Vec<SocketAddr> = text
        .to_socket_addrs()
        .map_err(|e| format!("bind {text}: cannot resolve: {e}"))?
        .collect();
    if addrs.is_empty() {
        return Err(format!("bind {text}: resolves to no address"));
    }
    Ok(addrs)
}

/// V1 bind policy: a listener's RESOLVED addresses must all be loopback
/// (v4 and v6) — a config bind string alone is not a boundary, so a
/// wildcard or a hostname resolving anywhere routable refuses.
pub fn validate_loopback(bind: &str, port: u16) -> Result<Vec<SocketAddr>, String> {
    let text = bind_addr(bind, port);
    let addrs = resolve_bind(bind, port)?;
    if let Some(a) = addrs.iter().find(|a| !a.ip().is_loopback()) {
        return Err(format!(
            "bind {text} resolves to non-loopback address {a}; v1 listeners must be loopback \
             (set [grpc] allow_remote = true to bind a remote/container interface with bearer auth)"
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

    /// Validate `[bus]`, `[verify]`, and `[decide]` (fail fast on invalid profiles).
    pub fn validate(&self) -> Result<(), String> {
        self.validate_with_home(None)
    }

    pub fn validate_with_home(&self, home: Option<&Path>) -> Result<(), String> {
        self.bus.validate()?;
        self.verify.validate()?;
        brain_decide::DecisionRegistry::from_config(&self.decide, home)
            .map_err(|e| format!("[decide] {e}"))?;
        Ok(())
    }

    /// Load from `<home>/config.toml`; a missing file is the defaults, a
    /// malformed or unknown-keyed file is a loud error.
    pub fn load(home: &Path) -> Result<Config, String> {
        let path = home.join("config.toml");
        let config: Config = match std::fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Config::default(),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        config
            .validate_with_home(Some(home))
            .map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // E4: a pre-bus config loads unchanged (binary before keys).
    #[test]
    fn bus_defaults_are_frozen_and_pre_bus_configs_load() {
        let d = BusConfig::default();
        assert_eq!(
            (
                d.max_body_bytes,
                d.rate_per_min,
                d.burst,
                d.live_max_events,
                d.live_days,
                d.digest_max_items,
                d.digest_token_budget
            ),
            (65536, 60, 300, 100_000, 90, 20, 1024)
        );
        let pre_bus: Config = toml::from_str("[daemon]\nport = 1234\n").unwrap();
        assert_eq!(pre_bus.bus.rate_per_min, 60);
        assert_eq!(pre_bus.daemon.port, 1234);
        // A partial section overrides per key, the rest stays frozen.
        let partial: Config = toml::from_str("[bus]\nburst = 9\n").unwrap();
        assert_eq!(partial.bus.burst, 9);
        assert_eq!(partial.bus.live_days, 90);
        assert_eq!(
            partial.bus.caps(),
            brain_store::bus::BusCaps {
                burst: 9,
                ..Default::default()
            }
        );
        // D2 (item 36): the same ONE [bus] section carries the docket
        // lease/guards at their frozen defaults, overridable per key.
        assert_eq!(
            (d.docket_lease_secs, d.max_hops, d.max_claims_per_agent),
            (3600, 5, 4)
        );
        assert_eq!(pre_bus.bus.docket_lease_secs, 3600);
        assert_eq!(
            d.guards(),
            brain_store::ledger::DocketGuards::default(),
            "config defaults and store defaults are one frozen pair"
        );
        let tuned: Config =
            toml::from_str("[bus]\ndocket_lease_secs = 60\nmax_hops = 2\n").unwrap();
        assert_eq!(tuned.bus.docket_lease_secs, 60);
        assert_eq!(tuned.bus.guards().max_hops, 2);
        assert_eq!(tuned.bus.guards().max_claims_per_agent, 4);
        let zero: Config = toml::from_str("[bus]\ndocket_lease_secs = 0\n").unwrap();
        assert!(zero
            .bus
            .validate()
            .unwrap_err()
            .contains("[bus] docket_lease_secs"));
        let zero: Config = toml::from_str("[bus]\nmax_hops = 0\n").unwrap();
        assert!(zero.bus.validate().unwrap_err().contains("[bus] max_hops"));
        // Wake defaults on (real-verified adapters only),
        // parses off/seam, refuses garbage.
        assert_eq!(d.wake, WakeMode::On);
        let off: Config = toml::from_str("[bus]\nwake = \"off\"\n").unwrap();
        assert_eq!(off.bus.wake, WakeMode::Off);
        assert!(toml::from_str::<Config>("[bus]\nwake = \"loud\"\n").is_err());
        // Unknown keys and unusable values refuse loudly.
        assert!(toml::from_str::<Config>("[bus]\nburstt = 9\n").is_err());
        let zero: Config = toml::from_str("[bus]\nburst = 0\n").unwrap();
        assert!(zero.bus.validate().unwrap_err().contains("[bus] burst"));
        let over: Config = toml::from_str("[bus]\nmax_body_bytes = 65537\n").unwrap();
        assert!(over.bus.validate().is_err());
    }

    #[test]
    fn verify_and_decide_config_defaults_and_validation() {
        let d = Config::default();
        assert_eq!(d.verify.max_concurrent_replays, 1);
        assert_eq!(d.verify.replay_timeout_secs, 180);
        assert_eq!(d.verify.memory_mib, 4200);
        assert!(d.verify.data_dir.is_none());
        assert!(d.validate().is_ok());

        let max_p = VerifyConfig {
            max_concurrent_replays: tokio::sync::Semaphore::MAX_PERMITS,
            ..VerifyConfig::default()
        };
        assert!(max_p.validate().is_ok());
        let over_p = VerifyConfig {
            max_concurrent_replays: tokio::sync::Semaphore::MAX_PERMITS + 1,
            ..VerifyConfig::default()
        };
        assert!(over_p.validate().unwrap_err().contains("MAX_PERMITS"));

        assert_eq!(d.verify.resolve_timeout_secs(None).unwrap(), 180);
        assert_eq!(d.verify.resolve_timeout_secs(Some(180)).unwrap(), 180);
        assert!(d.verify.resolve_timeout_secs(Some(0)).is_err());
        assert!(d.verify.resolve_timeout_secs(Some(181)).is_err());

        for bad_toml in [
            "[verify]\nmax_concurrent_replays = 0\n",
            "[verify]\nreplay_timeout_secs = 0\n",
            "[verify]\nmemory_mib = 255\n",
            "[verify]\nunknown_key = 1\n",
            "[decide]\ndefault = \"nonexistent\"\n",
            "[decide]\nunknown_key = 1\n",
        ] {
            let parsed: Result<Config, _> = toml::from_str(bad_toml);
            match parsed {
                Err(_) => {}
                Ok(cfg) => assert!(cfg.validate().is_err(), "expected error for {bad_toml}"),
            }
        }
    }
}
