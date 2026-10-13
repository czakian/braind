//! A TEST daemon for `clients/claude-code/scripts/smoke.sh`'s live round
//! trip: the real router and verbs over a hash embedder (no models). Never
//! installed, never a real host's daemon: it takes an explicit home and
//! port, serves loopback only, and writes its own config — so it refuses
//! any home but a new or empty directory, or one it made before (marked by
//! `.smoke_daemon`).
//!
//!   cargo run -p braind --example smoke_daemon -- <home> <port>

use std::sync::Arc;

use brain_embed::hash_embed::HashEmbedder;
use brain_store::BraindHome;
use braind::config::Config;
use braind::state::AppState;

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let (Some(home), Some(port)) = (args.next(), args.next()) else {
        eprintln!("usage: smoke_daemon <home> <port>");
        std::process::exit(2);
    };
    let port: u16 = port.parse().expect("port");
    let home = std::path::PathBuf::from(home);
    std::fs::create_dir_all(&home).expect("home");
    let home = home.canonicalize().expect("home");
    let marker = home.join(".smoke_daemon");
    let empty = std::fs::read_dir(&home).expect("home").next().is_none();
    if !empty && !marker.exists() {
        eprintln!(
            "smoke_daemon: {} is not empty and not a smoke home — pass a new directory",
            home.display()
        );
        std::process::exit(2);
    }
    std::fs::write(&marker, "").expect("marker");
    let _lock = braind::acquire_daemon_lock(&home).expect("lock");
    std::fs::write(
        home.join("config.toml"),
        format!("[daemon]\nport = {port}\n[origin]\nuser = \"smoke\"\nhost = \"local\"\n"),
    )
    .expect("config");
    let config = Config::load(&home).expect("config");
    let token = braind::ensure_token(&home).expect("token");
    let e = Arc::new(HashEmbedder::new(64));
    let state = AppState::open(BraindHome::new(&home), config, e.clone(), e).expect("open");
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .expect("bind");
    eprintln!("smoke_daemon on 127.0.0.1:{port}");
    axum::serve(listener, braind::mcp::router(state, token))
        .await
        .expect("serve");
}
