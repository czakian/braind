//! T2b durable receipts (plan/braind-next item 28, gate G4): a
//! dropped gRPC reply retried after a daemon restart returns the
//! ORIGINAL result with exactly one effect; reusing a request_id
//! for a different payload refuses before dispatch; a
//! claimed-but-uncompleted receipt refuses as indeterminate and
//! never double-executes; the shim retries an indeterminate stream
//! failure under the SAME request_id and the harness sees one
//! success; an empty request_id keeps today's no-dedup behavior.
#![cfg(feature = "grpc")]

use std::sync::Arc;

use brain_embed::hash_embed::HashEmbedder;
use brain_store::{BraindHome, ReceiptClaim};
use braind::config::Config;
use braind::grpc::{
    collect, connect, receipt_payload_hash, serve_with, Client, Code, Request, VerbRequest,
};
use braind::state::AppState;
use serde_json::{json, Value};
use tonic::Status;

fn open_state(home: &std::path::Path) -> Arc<AppState> {
    let mut config = Config::default();
    config.origin.user = Some("tester".into());
    config.origin.host = Some("testhost".into());
    let e = Arc::new(HashEmbedder::new(64));
    AppState::open(BraindHome::new(home), config, e.clone(), e).unwrap()
}

async fn serve(state: Arc<AppState>) -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = serve_with(state, listener, 512).await;
    });
    (addr, handle)
}

/// One verb drained through `collect`. A transport refusal (the
/// receipts contract's already_exists / aborted) is the `Err`.
async fn verb_call(
    client: &mut Client,
    session: &str,
    verb: &str,
    args: Value,
    request_id: &str,
) -> Result<(Vec<u8>, bool), Status> {
    let req = Request::new(VerbRequest {
        session_id: session.to_string(),
        args_json: args.to_string(),
        request_id: request_id.to_string(),
    });
    let resp = match verb {
        "attach" => client.attach(req).await,
        "learn" => client.learn(req).await,
        "think" => client.think(req).await,
        other => panic!("test bug: no {other}"),
    }?;
    let (bytes, terminal) = collect(resp.into_inner()).await?;
    Ok((bytes, terminal.is_error))
}

async fn call_ok(
    client: &mut Client,
    session: &str,
    verb: &str,
    args: Value,
    request_id: &str,
) -> Value {
    let (bytes, is_error) = verb_call(client, session, verb, args, request_id)
        .await
        .unwrap_or_else(|s| panic!("{verb} transport error: {s}"));
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert!(!is_error, "{verb} refused: {body}");
    body
}

async fn attach_notes(client: &mut Client, session: &str, request_id: &str) {
    call_ok(
        client,
        session,
        "attach",
        json!({ "brains": ["notes"], "create": true, "write": "notes" }),
        request_id,
    )
    .await;
}

/// (a) G4: learn, drop the reply stream unread, restart the daemon
/// on the same home, retry the identical request — the ORIGINAL
/// ref comes back and exactly one record exists.
#[tokio::test]
async fn dropped_reply_retry_after_restart_returns_original_one_effect() {
    let home = tempfile::tempdir().unwrap();
    let session = "g4-session";
    let learn_args = json!({
        "title": "g4 durable fact", "kind": "fact",
        "body": "the receipt outlives the dropped reply"
    });

    let state = open_state(home.path());
    let (addr, server) = serve(state.clone()).await;
    let mut client = connect(&format!("http://{addr}")).await.unwrap();
    attach_notes(&mut client, session, "g4-attach").await;
    // The handler dispatches and commits the receipt BEFORE the
    // first chunk streams, so a response whose stream is dropped
    // unread is exactly the lost-reply case.
    let resp = client
        .learn(Request::new(VerbRequest {
            session_id: session.into(),
            args_json: learn_args.to_string(),
            request_id: "g4-learn".into(),
        }))
        .await
        .unwrap();
    drop(resp.into_inner());
    drop(client);
    server.abort();
    let _ = server.await;
    drop(state);

    // Restart on the same home: fresh AppState, fresh listener.
    let state = open_state(home.path());
    let (addr, _server) = serve(state.clone()).await;
    let mut client = connect(&format!("http://{addr}")).await.unwrap();
    let replayed = call_ok(
        &mut client,
        session,
        "learn",
        learn_args.clone(),
        "g4-learn",
    )
    .await;
    let original_ref = replayed["ref"].as_str().unwrap().to_string();

    // Exactly one effect: an independent same-title learn (a NEW
    // request_id) refuses as a duplicate and names the very ref
    // the replay returned — had the retry re-dispatched, IT would
    // have drawn this refusal instead of the original result.
    let (bytes, is_error) = verb_call(&mut client, session, "learn", learn_args, "g4-learn-again")
        .await
        .unwrap();
    assert!(is_error, "independent duplicate learn must still refuse");
    let refusal = String::from_utf8(bytes).unwrap();
    assert!(
        refusal.contains(&original_ref),
        "duplicate refusal must name the original ref {original_ref}: {refusal}"
    );
}

/// (b) The same request_id with a different payload refuses
/// `already_exists` before dispatch — the second payload's effect
/// never happens (a later honest attempt at it succeeds).
#[tokio::test]
async fn same_request_id_different_payload_refuses_and_dispatches_nothing() {
    let home = tempfile::tempdir().unwrap();
    let state = open_state(home.path());
    let (addr, _server) = serve(state.clone()).await;
    let mut client = connect(&format!("http://{addr}")).await.unwrap();
    let session = "mismatch-session";
    attach_notes(&mut client, session, "mm-attach").await;

    let first = json!({ "title": "first payload", "kind": "fact", "body": "one" });
    let second = json!({ "title": "second payload", "kind": "fact", "body": "two" });
    call_ok(&mut client, session, "learn", first, "mm-req").await;
    let status = verb_call(&mut client, session, "learn", second.clone(), "mm-req")
        .await
        .unwrap_err();
    assert_eq!(status.code(), Code::AlreadyExists, "{status}");
    assert!(status.message().contains("mm-req"), "{status}");

    // Nothing dispatched for the refused payload: under a fresh
    // request_id it lands cleanly (a dispatched copy would make
    // this a duplicate-title refusal).
    call_ok(&mut client, session, "learn", second, "mm-req-2").await;
}

/// (c) A claimed-but-not-completed receipt (the crash window
/// between claim and complete) refuses the retry as indeterminate
/// and never re-dispatches.
#[tokio::test]
async fn claimed_receipt_refuses_indeterminate_without_second_effect() {
    let home = tempfile::tempdir().unwrap();
    let state = open_state(home.path());
    let (addr, _server) = serve(state.clone()).await;
    let mut client = connect(&format!("http://{addr}")).await.unwrap();
    let session = "crash-session";
    attach_notes(&mut client, session, "crash-attach").await;

    let args = json!({ "title": "crash window fact", "kind": "fact", "body": "maybe" });
    let hash = receipt_payload_hash("learn", &args);
    let claim = state
        .registry
        .receipt_claim(session, "crash-req", "learn", &hash, chrono::Utc::now())
        .unwrap();
    assert_eq!(
        claim,
        ReceiptClaim::Fresh,
        "fixture: the crash-window claim"
    );

    let status = verb_call(&mut client, session, "learn", args.clone(), "crash-req")
        .await
        .unwrap_err();
    assert_eq!(status.code(), Code::Aborted, "{status}");
    assert!(
        status
            .message()
            .contains("outcome indeterminate for request_id crash-req"),
        "{status}"
    );

    // No second effect: the same learn under a new request_id
    // succeeds — the aborted retry created nothing.
    call_ok(&mut client, session, "learn", args, "crash-req-new").await;
}

/// (e) Empty request_id = today's behavior: no dedup, no receipt —
/// the identical double-learn draws the ordinary duplicate-title
/// refusal as an `is_error` result, not a replayed success.
#[tokio::test]
async fn empty_request_id_keeps_todays_no_dedup_behavior() {
    let home = tempfile::tempdir().unwrap();
    let state = open_state(home.path());
    let (addr, _server) = serve(state.clone()).await;
    let mut client = connect(&format!("http://{addr}")).await.unwrap();
    let session = "empty-session";
    attach_notes(&mut client, session, "").await;

    let args = json!({ "title": "empty id fact", "kind": "fact", "body": "x" });
    call_ok(&mut client, session, "learn", args.clone(), "").await;
    let (bytes, is_error) = verb_call(&mut client, session, "learn", args, "")
        .await
        .unwrap();
    assert!(
        is_error,
        "empty request_id must not replay the first result"
    );
    assert!(
        String::from_utf8(bytes).unwrap().contains("already exists"),
        "the ordinary duplicate-title refusal"
    );
    // And nothing was receipted under any key for this session.
    assert!(state.registry.receipt_get(session, "").unwrap().is_none());
}

// ── (d) shim-level retry over a flaky proxy ─────────────────────────

mod flaky {
    use std::pin::Pin;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    use braind::grpc::pb::braind_server::Braind;
    use braind::grpc::{
        chunk_result, collect, connect, ClientFrame, ReplyChunk, ServerFrame, VerbRequest,
    };
    use tokio_stream::Stream;
    use tonic::{Request, Response, Status, Streaming};

    pub type ReplyStream = Pin<Box<dyn Stream<Item = Result<ReplyChunk, Status>> + Send>>;
    pub type FrameStream = Pin<Box<dyn Stream<Item = Result<ServerFrame, Status>> + Send>>;

    /// A forwarding gRPC front-end over the real daemon. The FIRST
    /// learn it sees is drained to completion against the daemon
    /// (effect + receipt committed) and its stream then dropped
    /// with a transport error — the indeterminate outcome the shim
    /// must retry under the same request_id.
    pub struct Flaky {
        target: String,
        pub dropped: Arc<AtomicBool>,
    }

    impl Flaky {
        pub fn new(target: String) -> Self {
            Flaky {
                target,
                dropped: Arc::new(AtomicBool::new(false)),
            }
        }

        async fn forward(
            &self,
            verb: &str,
            request: Request<VerbRequest>,
        ) -> Result<Response<ReplyStream>, Status> {
            let inner = request.into_inner();
            let mut client = connect(&self.target)
                .await
                .map_err(|e| Status::unavailable(e.to_string()))?;
            let req = || Request::new(inner.clone());
            let resp = match verb {
                "attach" => client.attach(req()).await,
                "bus" => client.bus(req()).await,
                "detach" => client.detach(req()).await,
                "discover" => client.discover(req()).await,
                "delete" => client.delete(req()).await,
                "think" => client.think(req()).await,
                "learn" => client.learn(req()).await,
                "relearn" => client.relearn(req()).await,
                "forget" => client.forget(req()).await,
                "plan" => client.plan(req()).await,
                "state" => client.state(req()).await,
                "query" => client.query(req()).await,
                "decide" => client.decide(req()).await,
                "verify" => client.verify(req()).await,
                other => panic!("test bug: no {other}"),
            }?;
            let (bytes, terminal) = collect(resp.into_inner()).await?;
            if verb == "learn" && !self.dropped.swap(true, Ordering::SeqCst) {
                // Completed against the daemon, dropped on the wire.
                let dropped: Vec<Result<ReplyChunk, Status>> =
                    vec![Err(Status::unavailable("flaky fixture: stream dropped"))];
                return Ok(Response::new(
                    Box::pin(tokio_stream::iter(dropped)) as ReplyStream
                ));
            }
            let chunks = chunk_result(&bytes, 512, terminal.is_error, &terminal.request_id);
            Ok(Response::new(
                Box::pin(tokio_stream::iter(chunks.into_iter().map(Ok))) as ReplyStream,
            ))
        }
    }

    // Written out (no inner macro): `#[tonic::async_trait]` must
    // SEE the async methods when it rewrites the impl.
    #[tonic::async_trait]
    impl Braind for Flaky {
        type AttachStream = ReplyStream;
        async fn attach(
            &self,
            request: Request<VerbRequest>,
        ) -> Result<Response<Self::AttachStream>, Status> {
            self.forward("attach", request).await
        }

        type BusStream = ReplyStream;
        async fn bus(
            &self,
            request: Request<VerbRequest>,
        ) -> Result<Response<Self::BusStream>, Status> {
            self.forward("bus", request).await
        }

        type DecideStream = ReplyStream;
        async fn decide(
            &self,
            request: Request<VerbRequest>,
        ) -> Result<Response<Self::DecideStream>, Status> {
            self.forward("decide", request).await
        }

        type VerifyStream = ReplyStream;
        async fn verify(
            &self,
            request: Request<VerbRequest>,
        ) -> Result<Response<Self::VerifyStream>, Status> {
            self.forward("verify", request).await
        }

        type DetachStream = ReplyStream;
        async fn detach(
            &self,
            request: Request<VerbRequest>,
        ) -> Result<Response<Self::DetachStream>, Status> {
            self.forward("detach", request).await
        }

        type DiscoverStream = ReplyStream;
        async fn discover(
            &self,
            request: Request<VerbRequest>,
        ) -> Result<Response<Self::DiscoverStream>, Status> {
            self.forward("discover", request).await
        }

        type DeleteStream = ReplyStream;
        async fn delete(
            &self,
            request: Request<VerbRequest>,
        ) -> Result<Response<Self::DeleteStream>, Status> {
            self.forward("delete", request).await
        }

        type ThinkStream = ReplyStream;
        async fn think(
            &self,
            request: Request<VerbRequest>,
        ) -> Result<Response<Self::ThinkStream>, Status> {
            self.forward("think", request).await
        }

        type LearnStream = ReplyStream;
        async fn learn(
            &self,
            request: Request<VerbRequest>,
        ) -> Result<Response<Self::LearnStream>, Status> {
            self.forward("learn", request).await
        }

        type RelearnStream = ReplyStream;
        async fn relearn(
            &self,
            request: Request<VerbRequest>,
        ) -> Result<Response<Self::RelearnStream>, Status> {
            self.forward("relearn", request).await
        }

        type ForgetStream = ReplyStream;
        async fn forget(
            &self,
            request: Request<VerbRequest>,
        ) -> Result<Response<Self::ForgetStream>, Status> {
            self.forward("forget", request).await
        }

        type PlanStream = ReplyStream;
        async fn plan(
            &self,
            request: Request<VerbRequest>,
        ) -> Result<Response<Self::PlanStream>, Status> {
            self.forward("plan", request).await
        }

        type StateStream = ReplyStream;
        async fn state(
            &self,
            request: Request<VerbRequest>,
        ) -> Result<Response<Self::StateStream>, Status> {
            self.forward("state", request).await
        }

        type QueryStream = ReplyStream;
        async fn query(
            &self,
            request: Request<VerbRequest>,
        ) -> Result<Response<Self::QueryStream>, Status> {
            self.forward("query", request).await
        }

        type SessionStream = FrameStream;
        async fn session(
            &self,
            _request: Request<Streaming<ClientFrame>>,
        ) -> Result<Response<Self::SessionStream>, Status> {
            Err(Status::unimplemented("flaky fixture has no session stream"))
        }
    }
}

/// (d) The flaky front-end completes the first learn against the
/// daemon and drops its stream; the shim retries the SAME
/// request_id, the daemon replays the stored receipt, and the
/// harness sees exactly one success reply for one effect.
#[tokio::test]
async fn shim_retries_dropped_stream_same_request_id_one_effect() {
    use braind::grpc::pb::braind_server::BraindServer;
    use braind::shim::{shim, ShimClient, ShimLabels};

    let home = tempfile::tempdir().unwrap();
    let state = open_state(home.path());
    let (daemon_addr, _server) = serve(state.clone()).await;

    let flaky = flaky::Flaky::new(format!("http://{daemon_addr}"));
    let dropped = flaky.dropped.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let flaky_addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        tonic::transport::Server::builder()
            .add_service(BraindServer::new(flaky))
            .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener))
            .await
            .unwrap();
    });

    let mut client = ShimClient::new(format!("http://{flaky_addr}"), ShimLabels::default());
    let lines = [
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": { "name": "attach",
                            "arguments": { "brains": ["notes"], "create": true,
                                           "write": "notes" } } })
        .to_string(),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": { "name": "learn",
                            "arguments": { "title": "shim retry fact", "kind": "fact",
                                           "body": "one effect despite the drop" } } })
        .to_string(),
    ];
    let input = lines.join("\n") + "\n";
    let mut out = Vec::new();
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        shim(&mut client, input.as_bytes(), &mut out),
    )
    .await
    .expect("shim must not hang")
    .unwrap();
    let replies: Vec<Value> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(replies.len(), 2, "{replies:?}");
    assert!(
        dropped.load(std::sync::atomic::Ordering::SeqCst),
        "fixture must actually have dropped the first learn stream"
    );
    let learn = &replies[1];
    let text = learn["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(
        learn["result"]["isError"], false,
        "the harness sees ONE success after the retry: {learn}"
    );
    let learned: Value = serde_json::from_str(text).unwrap();
    let learned_ref = learned["ref"].as_str().unwrap().to_string();

    // One daemon effect: an independent same-title learn refuses
    // and names the ref the shim surfaced.
    let dup = braind::tools::dispatch(
        &state,
        client.session_id(),
        "learn",
        json!({ "title": "shim retry fact", "kind": "fact", "body": "again" }),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(
        dup.contains(&learned_ref),
        "exactly one record, the one replayed to the shim: {dup}"
    );
}
