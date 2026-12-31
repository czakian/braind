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
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use brain_embed::hash_embed::HashEmbedder;
    use brain_store::BraindHome;
    use braind::config::Config;
    use braind::corpus::{Caller, GrpcCaller};
    use braind::grpc::pb::{client_frame, RegisterFrame};
    use braind::grpc::{
        attach_bearer, client_endpoint, connect, connect_with, serve_with, serve_with_auth,
        serve_with_liveness, Client, ClientFrame, Liveness, Request, ServerFrame, VerbRequest,
    };
    use braind::shim::{shim, ShimClient, ShimLabels};
    use braind::state::AppState;
    use serde_json::{json, Value};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    const SECRET: &str = "test-remote-bearer-token-0123456789abcdef";

    async fn bound_state(
        home: &std::path::Path,
    ) -> (Arc<AppState>, tokio::net::TcpListener, std::net::SocketAddr) {
        let mut config = Config::default();
        config.origin.user = Some("tester".into());
        config.origin.host = Some("remote-host".into());
        let e = Arc::new(HashEmbedder::new(64));
        let state = AppState::open(BraindHome::new(home), config, e.clone(), e).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        (state, listener, addr)
    }

    async fn authed_daemon(home: &std::path::Path) -> (Arc<AppState>, std::net::SocketAddr) {
        let (state, listener, addr) = bound_state(home).await;
        let serve_state = state.clone();
        tokio::spawn(async move {
            serve_with_auth(serve_state, listener, 4096, SECRET.into())
                .await
                .unwrap()
        });
        (state, addr)
    }

    #[tokio::test]
    async fn a_loopback_listener_refuses_calls_without_the_token() {
        let home = tempfile::tempdir().unwrap();
        let token = braind::ensure_token(home.path()).unwrap();
        let (state, listener, addr) = bound_state(home.path()).await;
        tokio::spawn(async move { serve_with(state, listener, 4096).await.unwrap() });

        let mut raw = connect(&format!("http://{addr}")).await.unwrap();
        let request = || {
            Request::new(VerbRequest {
                session_id: "s1".into(),
                args_json: "{}".into(),
                request_id: String::new(),
            })
        };
        let err = raw
            .discover(request())
            .await
            .expect_err("a call without the token must be refused");
        assert_eq!(err.code(), tonic::Code::Unauthenticated, "{err}");
        let (_tx, rx) = tokio::sync::mpsc::channel::<ClientFrame>(4);
        let err = raw
            .session(Request::new(tokio_stream::wrappers::ReceiverStream::new(
                rx,
            )))
            .await
            .expect_err("a Session stream without the token must be refused");
        assert_eq!(err.code(), tonic::Code::Unauthenticated, "{err}");
        raw.discover(attach_bearer(request(), Some(&token)).unwrap())
            .await
            .expect("the home's token is accepted");
    }

    /// A peer that records the bytes of every connection and never
    /// answers: it hangs up once the dialler has gone quiet.
    async fn recording_peer() -> (std::net::SocketAddr, Arc<Mutex<Vec<Vec<u8>>>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let record = seen.clone();
        tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let record = record.clone();
                tokio::spawn(async move {
                    let slot = {
                        let mut all = record.lock().unwrap();
                        all.push(Vec::new());
                        all.len() - 1
                    };
                    let mut buf = [0u8; 4096];
                    while let Ok(Ok(n @ 1..)) =
                        tokio::time::timeout(Duration::from_millis(500), socket.read(&mut buf))
                            .await
                    {
                        record.lock().unwrap()[slot].extend_from_slice(&buf[..n]);
                    }
                });
            }
        });
        (addr, seen)
    }

    #[tokio::test]
    async fn https_remote_never_sends_the_token_in_the_clear() {
        let (addr, seen) = recording_peer().await;
        let mut client = ShimClient::new(format!("https://{addr}"), ShimLabels::default())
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
        tokio::time::timeout(
            Duration::from_secs(30),
            shim(&mut client, format!("{call}\n").as_bytes(), &mut out),
        )
        .await
        .expect("an unanswering peer must not hang the shim")
        .unwrap();
        let reply: Value = serde_json::from_slice(&out).unwrap();
        assert!(reply.get("error").is_some(), "{reply}");

        let connections = seen.lock().unwrap().clone();
        assert!(!connections.is_empty(), "the peer was never dialled");
        for bytes in connections.iter().filter(|b| !b.is_empty()) {
            assert!(
                !bytes.starts_with(b"PRI * HTTP/2.0"),
                "an https remote was dialled in cleartext HTTP/2"
            );
            assert!(
                !bytes.windows(SECRET.len()).any(|w| w == SECRET.as_bytes()),
                "the bearer token crossed the wire in the clear"
            );
            assert_eq!(bytes[0], 0x16, "expected a TLS handshake record");
        }
        assert!(
            connections.iter().any(|b| !b.is_empty()),
            "no TLS handshake was attempted"
        );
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

    /// A TCP proxy that can stop forwarding in both directions while
    /// keeping every socket open: what a peer that lost power or a
    /// dropped route looks like from either end.
    async fn silenceable_proxy(
        target: std::net::SocketAddr,
    ) -> (std::net::SocketAddr, Arc<AtomicBool>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let silent = Arc::new(AtomicBool::new(false));
        let flag = silent.clone();
        tokio::spawn(async move {
            loop {
                let (inbound, _) = listener.accept().await.unwrap();
                let outbound = tokio::net::TcpStream::connect(target).await.unwrap();
                let (from_client, to_client) = inbound.into_split();
                let (from_server, to_server) = outbound.into_split();
                for (mut from, mut to) in [(from_client, to_server), (from_server, to_client)] {
                    let silent = flag.clone();
                    tokio::spawn(async move {
                        let mut buf = [0u8; 4096];
                        while let Ok(n @ 1..) = from.read(&mut buf).await {
                            if !silent.load(Ordering::SeqCst)
                                && to.write_all(&buf[..n]).await.is_err()
                            {
                                break;
                            }
                        }
                        // Holding both halves keeps a silenced
                        // connection open after one side gives up.
                        if silent.load(Ordering::SeqCst) {
                            std::future::pending::<()>().await;
                        }
                    });
                }
            }
        });
        (addr, silent)
    }

    fn quick() -> Liveness {
        Liveness {
            ping_interval: Duration::from_millis(200),
            ping_timeout: Duration::from_millis(400),
            ..Liveness::default()
        }
    }

    type FrameSender = tokio::sync::mpsc::Sender<ClientFrame>;

    /// A registered, wake-capable `Session` stream on `client`.
    async fn registered_stream(
        client: &mut Client,
        session: &str,
    ) -> (FrameSender, tonic::Streaming<ServerFrame>) {
        let (tx, rx) = tokio::sync::mpsc::channel(4);
        tx.send(ClientFrame {
            frame: Some(client_frame::Frame::Register(RegisterFrame {
                session_id: session.into(),
                harness: "liveness".into(),
                wake_capable: true,
                wake_adapter: "codex".into(),
                ..Default::default()
            })),
        })
        .await
        .unwrap();
        let request = attach_bearer(
            Request::new(tokio_stream::wrappers::ReceiverStream::new(rx)),
            Some(SECRET),
        )
        .unwrap();
        let mut inbound = client.session(request).await.unwrap().into_inner();
        inbound
            .message()
            .await
            .unwrap()
            .expect("a Registered frame");
        (tx, inbound)
    }

    // The daemon drops a client that stops answering, ending its Session
    // stream and with it the liveness the stream refreshed.
    #[tokio::test]
    async fn daemon_drops_a_silent_client() {
        let home = tempfile::tempdir().unwrap();
        let (state, listener, addr) = bound_state(home.path()).await;
        let serve_state = state.clone();
        tokio::spawn(async move {
            serve_with_liveness(serve_state, listener, 4096, SECRET.into(), quick())
                .await
                .unwrap()
        });
        let (proxy, silent) = silenceable_proxy(addr).await;
        let mut client = connect(&format!("http://{proxy}")).await.unwrap();
        let _stream = registered_stream(&mut client, "goes-silent").await;
        assert!(state.session_snapshot("goes-silent").wake_capable);

        // An idle but answering client outlives several ping rounds.
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(state.session_snapshot("goes-silent").wake_capable);

        silent.store(true, Ordering::SeqCst);
        tokio::time::timeout(Duration::from_secs(10), async {
            while state.session_snapshot("goes-silent").wake_capable {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("the daemon must end a silent client's stream");
    }

    // A client notices a daemon that stopped answering: the held stream
    // ends and a call fails, rather than waiting on TCP for minutes.
    #[tokio::test]
    async fn client_drops_a_silent_daemon() {
        let home = tempfile::tempdir().unwrap();
        let (_state, addr) = authed_daemon(home.path()).await;
        let (proxy, silent) = silenceable_proxy(addr).await;
        let mut client = connect_with(&format!("http://{proxy}"), quick())
            .await
            .unwrap();
        let (_tx, mut inbound) = registered_stream(&mut client, "loses-daemon").await;

        silent.store(true, Ordering::SeqCst);
        let ended = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                match inbound.message().await {
                    Ok(Some(_)) => {}
                    other => break other.is_err(),
                }
            }
        })
        .await
        .expect("the stream to a silent daemon must end");
        assert!(ended, "a lost connection is an error, not a clean close");

        let request = attach_bearer(
            Request::new(VerbRequest {
                session_id: "loses-daemon".into(),
                args_json: "{}".into(),
                request_id: String::new(),
            }),
            Some(SECRET),
        )
        .unwrap();
        tokio::time::timeout(Duration::from_secs(15), client.discover(request))
            .await
            .expect("a call to a silent daemon must not hang")
            .expect_err("a silent daemon cannot answer");
    }

    #[test]
    fn client_channels_bound_the_connect_and_probe_idle_connections() {
        let endpoint = client_endpoint("http://127.0.0.1:1", Liveness::default()).unwrap();
        assert!(endpoint.get_connect_timeout().is_some());
        assert!(endpoint.get_tcp_keepalive().is_some());
    }
}
