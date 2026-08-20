//! braind daemon entry point (DESIGN-v1 §8).

use std::sync::Arc;

use brain_store::BraindHome;
use braind::config::Config;
use braind::state::AppState;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_target(false)
        .init();

    let home_path = std::env::var_os("BRAIND_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("HOME")
                .map(|h| std::path::PathBuf::from(h).join(".braind"))
                .unwrap_or_else(|| std::path::PathBuf::from(".braind"))
        });

    // Lock BEFORE any state opens: open() heals, and a losing second
    // daemon must be rejected before it can touch live data.
    let _lock = match braind::acquire_daemon_lock(&home_path) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("braind: {e}");
            std::process::exit(2);
        }
    };

    let config = match Config::load(&home_path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("braind: invalid config: {e}");
            std::process::exit(2);
        }
    };
    let token = match braind::ensure_token(&home_path) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("braind: cannot create token: {e}");
            std::process::exit(2);
        }
    };

    // One geometry per host (§5.1): the daemon serves the real encoders or
    // does not serve. Test harnesses inject a hash embedder at the library
    // seam; the binary never does.
    #[cfg(not(feature = "candle"))]
    {
        let _ = (&config, &token);
        eprintln!(
            "braind: built without the candle feature — no encoder, refusing to serve (§5.1)"
        );
        std::process::exit(2);
    }
    #[cfg(feature = "candle")]
    {
        let cache_dir = home_path.join("models");
        let models = match brain_embed::candle_embed::load(&cache_dir, None).await {
            Ok(m) => m,
            Err(e) => {
                eprintln!("braind: encoder failed to load: {e}");
                std::process::exit(2);
            }
        };
        serve(home_path, config, token, models.embedder, models.encoder).await;
    }
}

#[allow(dead_code)] // only reachable in candle builds
async fn serve(
    home_path: std::path::PathBuf,
    config: Config,
    token: String,
    embedder: Arc<dyn brain_embed::Embedder>,
    encoder: Arc<dyn brain_embed::LateInteractionEncoder>,
) {
    let home = BraindHome::new(home_path);
    let state = match AppState::open(home, config.clone(), embedder, encoder) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("braind: failed to open: {e}");
            std::process::exit(2);
        }
    };

    let addr = format!("{}:{}", config.daemon.bind, config.daemon.port);
    println!(
        "braind {} listening on http://{addr}/mcp (token: {})",
        env!("CARGO_PKG_VERSION"),
        state.home.token_path().display()
    );
    let listener = tokio::net::TcpListener::bind(&addr).await.expect("bind");
    axum::serve(listener, braind::mcp::router(state, token))
        .await
        .expect("serve");
}
