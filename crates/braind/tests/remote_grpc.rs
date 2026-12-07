//! Remote gRPC client/server support: `[grpc] allow_remote`, `[grpc] remote`,
//! `BRAIND_GRPC_URL`, and mandatory bearer-token authentication on remote
//! listeners for both unary/server-streaming verb RPCs and the bidirectional
//! `Session` stream.

use braind::config::Config;

fn load(toml_text: &str) -> Config {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("config.toml"), toml_text).unwrap();
    Config::load(home.path()).unwrap()
}

#[test]
fn remote_config_resolution_and_validation() {
    // Default refuses non-loopback bind.
    let c = load("[grpc]\nbind = \"0.0.0.0\"\n");
    assert!(c.grpc.listener_addrs().is_err());

    // allow_remote = true allows non-loopback bind; local dial rewrites 0.0.0.0 -> 127.0.0.1.
    let c = load("[grpc]\nbind = \"0.0.0.0\"\nport = 27247\nallow_remote = true\n");
    let addrs = c.grpc.listener_addrs().unwrap();
    assert_eq!(addrs[0].port(), 27247);
    let (target, is_remote) = c.grpc.resolve_client_target(None, None).unwrap();
    assert_eq!(target, "http://127.0.0.1:27247");
    assert!(!is_remote);

    // Precedence: CLI --remote > BRAIND_GRPC_URL > [grpc] remote.
    let c = load("[grpc]\nremote = \"http://100.89.137.107:27247/\"\n");
    assert!(c.grpc.validate().is_ok());
    assert_eq!(
        c.grpc.resolve_client_target(None, None).unwrap(),
        ("http://100.89.137.107:27247".into(), true)
    );
    assert_eq!(
        c.grpc
            .resolve_client_target(None, Some("http://braind:27247/"))
            .unwrap(),
        ("http://braind:27247".into(), true)
    );
    assert_eq!(
        c.grpc
            .resolve_client_target(Some("https://override:27247"), Some("http://braind:27247"))
            .unwrap(),
        ("https://override:27247".into(), true)
    );

    // Invalid remote URLs refuse loudly.
    for bad in ["100.89.137.107:27247", "http://", "http://bad host:27247"] {
        let c = load(&format!("[grpc]\nremote = \"{bad}\"\n"));
        assert!(c.grpc.validate().is_err(), "{bad} should fail");
    }
}

#[cfg(feature = "grpc")]
mod grpc_auth_tests {
    use std::sync::Arc;
    use std::time::Duration;

    use brain_embed::hash_embed::HashEmbedder;
    use brain_store::BraindHome;
    use braind::config::Config;
    use braind::corpus::{Caller, GrpcCaller};
    use braind::grpc::{
        attach_bearer, connect, serve_with_auth, ClientFrame, Request, VerbRequest,
    };
    use braind::shim::{shim, ShimClient, ShimLabels};
    use braind::state::AppState;
    use serde_json::{json, Value};

    const SECRET: &str = "test-remote-bearer-token-0123456789abcdef";

    async fn authed_daemon(home: &std::path::Path) -> (Arc<AppState>, std::net::SocketAddr) {
        let mut config = Config::default();
        config.origin.user = Some("tester".into());
        config.origin.host = Some("remote-host".into());
        let e = Arc::new(HashEmbedder::new(64));
        let state = AppState::open(BraindHome::new(home), config, e.clone(), e).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let serve_state = state.clone();
        tokio::spawn(async move {
            serve_with_auth(serve_state, listener, 4096, Some(SECRET.into()))
                .await
                .unwrap()
        });
        (state, addr)
    }

    #[tokio::test]
    async fn bearer_auth_enforced_on_verbs_and_session_stream() {
        let home = tempfile::tempdir().unwrap();
        let (_state, addr) = authed_daemon(home.path()).await;
        let url = format!("http://{addr}");

        let mut raw = connect(&url).await.unwrap();
        // Missing token on verb RPC -> Unauthenticated.
        let err = raw
            .discover(Request::new(VerbRequest {
                session_id: "s1".into(),
                args_json: "{}".into(),
                request_id: String::new(),
            }))
            .await
            .unwrap_err();
        assert_eq!(err.code(), tonic::Code::Unauthenticated, "{err}");

        // Wrong token on verb RPC -> Unauthenticated.
        let bad_req = attach_bearer(
            Request::new(VerbRequest {
                session_id: "s1".into(),
                args_json: "{}".into(),
                request_id: String::new(),
            }),
            Some("wrong-token"),
        )
        .unwrap();
        let err = raw.discover(bad_req).await.unwrap_err();
        assert_eq!(err.code(), tonic::Code::Unauthenticated, "{err}");

        // Missing token on bidirectional Session stream -> Unauthenticated.
        let (_tx, rx) = tokio::sync::mpsc::channel::<ClientFrame>(4);
        let err = raw
            .session(Request::new(tokio_stream::wrappers::ReceiverStream::new(
                rx,
            )))
            .await
            .unwrap_err();
        assert_eq!(err.code(), tonic::Code::Unauthenticated, "{err}");

        // Valid token via ShimClient succeeds on verb RPC AND opens the Session stream.
        let mut client = ShimClient::new(
            url.clone(),
            ShimLabels {
                harness: Some("remote-test".into()),
                ..Default::default()
            },
        )
        .with_token(Some(SECRET.into()))
        .unwrap();
        let call = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": "discover", "arguments": {} }
        })
        .to_string();
        let mut out = Vec::new();
        shim(&mut client, format!("{call}\n").as_bytes(), &mut out)
            .await
            .unwrap();
        let reply: Value = serde_json::from_slice(&out).unwrap();
        assert!(
            reply.get("error").is_none(),
            "authed shim call failed: {reply}"
        );
        assert_eq!(reply["result"]["isError"], false);

        // Wait briefly for the background Session stream to authenticate and register.
        let mut stream_ok = false;
        for _ in 0..40 {
            if client.stream_agent_id().is_some() {
                stream_ok = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(
            stream_ok,
            "Session stream should authenticate with bearer token and receive agent_id"
        );

        // GrpcCaller::for_home refuses missing token on remote URL, succeeds when token is present.
        let client_home = tempfile::tempdir().unwrap();
        let mut cfg = Config::default();
        cfg.grpc.remote = Some(url.clone());
        let err = GrpcCaller::for_home(client_home.path(), &cfg, None)
            .err()
            .expect("missing token must refuse");
        assert!(err.contains("bearer token"), "{err}");

        std::fs::write(client_home.path().join("token"), SECRET).unwrap();
        let mut caller = GrpcCaller::for_home(client_home.path(), &cfg, None).unwrap();
        let discovered = caller.call("discover", json!({})).await.unwrap();
        assert!(discovered.get("brains").is_some(), "{discovered}");
    }
}
