//! braind daemon. Phase 0 stub: loads config and reports; the axum + rmcp
//! server, session registry, and scheduler land in Phase 3–4 (docs/PLAN.md).

use brain_core::config::Config;

fn main() {
    let config_path = dirs_config_path();
    let config = match std::fs::read_to_string(&config_path) {
        Ok(s) => Config::from_toml(&s).unwrap_or_else(|e| {
            eprintln!("braind: invalid config at {}: {e}", config_path.display());
            std::process::exit(2);
        }),
        Err(_) => Config::default(),
    };
    println!(
        "braind {} (phase 0 stub) — would bind http://{}:{}/mcp",
        env!("CARGO_PKG_VERSION"),
        config.daemon.bind,
        config.daemon.port
    );
}

fn dirs_config_path() -> std::path::PathBuf {
    std::env::var_os("BRAIND_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("HOME")
                .map(|h| std::path::PathBuf::from(h).join(".braind"))
                .unwrap_or_else(|| std::path::PathBuf::from(".braind"))
        })
        .join("config.toml")
}
