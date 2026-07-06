//! braind daemon (§7.1): one process per host owning all brain data;
//! everything else is an MCP client of it.

use braind::mcp;
use braind::state::AppState;

#[tokio::main]
async fn main() {
    tracing_subscriber_init();
    let home = std::env::var_os("BRAIND_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("HOME")
                .map(|h| std::path::PathBuf::from(h).join(".braind"))
                .unwrap_or_else(|| std::path::PathBuf::from(".braind"))
        });

    // Fail hard rather than serve degraded (§5.1): there is exactly one
    // retrieval path — candle dense + colbert. `open` returns Err when no
    // encoder loads, so a daemon without the one geometry never starts.
    let state = match AppState::open(&home).await {
        Ok(s) => s,
        Err(e) => {
            eprintln!("braind: failed to open {}: {e}", home.display());
            std::process::exit(2);
        }
    };

    // One daemon per host (§6): advisory lock.
    let lock_path = home.join("braind.lock");
    if let Err(e) = std::fs::write(&lock_path, std::process::id().to_string()) {
        eprintln!("braind: cannot take {}: {e}", lock_path.display());
        std::process::exit(2);
    }

    // Lifecycle scheduler (§12.2): cadence-spawned runner agents.
    braind::scheduler::spawn(state.clone());

    let addr = format!("{}:{}", state.config.daemon.bind, state.config.daemon.port);
    println!(
        "braind {} listening on http://{addr}/mcp (token: {})",
        env!("CARGO_PKG_VERSION"),
        home.join("token").display()
    );
    let listener = tokio::net::TcpListener::bind(&addr).await.expect("bind");
    axum::serve(listener, mcp::router(state))
        .await
        .expect("serve");
}

fn tracing_subscriber_init() {
    // Minimal: RUST_LOG-style filtering arrives with the metrics ticket.
    let _ = tracing::subscriber::set_global_default(tracing::subscriber::NoSubscriber::default());
}
