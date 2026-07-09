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

    // One daemon per host (§6): a REAL exclusive lock, held for the process
    // lifetime, taken BEFORE any brain state opens — open() performs crash
    // repair (torn-tail truncation, WAL replay into stores), so a losing
    // second daemon must be rejected before it can touch live data, not
    // after. The old pid-file write excluded nothing — a second daemon
    // (systemd restart racing a manual run) meant two writers per journal:
    // duplicate seqs, forked hash chains, silently dropped store commits.
    if let Err(e) = std::fs::create_dir_all(&home) {
        eprintln!("braind: cannot create {}: {e}", home.display());
        std::process::exit(2);
    }
    let lock_path = home.join("braind.lock");
    let lock_file = match std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
    {
        Ok(f) => f,
        Err(e) => {
            eprintln!("braind: cannot open {}: {e}", lock_path.display());
            std::process::exit(2);
        }
    };
    if lock_file.try_lock().is_err() {
        eprintln!(
            "braind: another daemon holds {} — refusing to start a second writer (§6 MRSW)",
            lock_path.display()
        );
        std::process::exit(2);
    }
    // Diagnostics only; the flock above is the exclusion.
    let _ = std::fs::write(&lock_path, std::process::id().to_string());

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
    drop(lock_file);
}

/// RUST_LOG-filtered stderr subscriber (default `info`). The daemon's
/// failure paths — vector-cache flush, manifest refresh, runner errors,
/// quarantined brains — all speak through `tracing`; a NoSubscriber made
/// every one of them silent in production.
fn tracing_subscriber_init() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .init();
}
