//! `braind shim` (T2a, plan/braind-next item 22): the stdio MCP edge
//! over the tonic verb RPCs. `initialize`, `ping` and `tools/list` are
//! answered locally; every `tools/call` maps one of the closed eleven
//! verbs to its RPC under one shim-minted session, with agent-only
//! Attach registration before the first call. Refusals and oversized
//! replies ride through verbatim; a down daemon is a JSON-RPC error,
//! never a hang and never a queue.

#[cfg(not(feature = "grpc"))]
#[test]
fn non_grpc_shim_dispatch_refuses_loudly() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_braind"))
        .arg("shim")
        .output()
        .unwrap();
    assert!(!out.status.success(), "shim must refuse: {:?}", out.status);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("--features grpc"),
        "refusal must name the feature: {stderr}"
    );
}

#[cfg(feature = "grpc")]
mod grpc_tests {
    use std::sync::Arc;

    use brain_core::{BrainName, NameSpec};
    use brain_embed::hash_embed::HashEmbedder;
    use brain_store::{AttachmentState, BraindHome, RegisterAgent, Registry, SessionState};
    use braind::config::Config;
    use braind::grpc::serve_with;
    use braind::shim::{shim, ShimClient, ShimLabels};
    use braind::state::AppState;
    use braind::tools;
    use serde_json::{json, Value};

    const BUDGET: usize = 512;
    const TOKEN: &str = "shim-token";

    fn labels() -> ShimLabels {
        ShimLabels {
            harness: Some("muse-test".into()),
            model: Some("test-model".into()),
            harness_session: Some("hs-shim-1".into()),
            cwd: Some("/repo/shim-test".into()),
            persona: Some("personas:01SHIMTEST".into()),
            role: None,
            parent_agent_id: None,
            subscriptions: Vec::new(),
        }
    }

    /// A gRPC front-end over a fresh home (small frame budget, like
    /// grpc_g1); the same AppState answers direct dispatch.
    async fn daemon(home: &std::path::Path) -> (Arc<AppState>, std::net::SocketAddr) {
        let mut config = Config::default();
        config.origin.user = Some("tester".into());
        config.origin.host = Some("testhost".into());
        let e = Arc::new(HashEmbedder::new(64));
        let state = AppState::open(BraindHome::new(home), config, e.clone(), e).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let serve_state = state.clone();
        std::fs::write(serve_state.home.token_path(), TOKEN).unwrap();
        tokio::spawn(async move { serve_with(serve_state, listener, BUDGET).await.unwrap() });
        (state, addr)
    }

    fn client_for(addr: std::net::SocketAddr, labels: ShimLabels) -> ShimClient {
        ShimClient::new(format!("http://{addr}"), labels)
            .with_token(Some(TOKEN.into()))
            .unwrap()
    }

    fn request(id: u64, method: &str, params: Value) -> String {
        json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string()
    }

    fn call(id: u64, tool: &str, args: Value) -> String {
        request(id, "tools/call", json!({ "name": tool, "arguments": args }))
    }

    /// Feed one batch of lines to the shim; its replies, parsed.
    async fn drive(client: &mut ShimClient, lines: &[String]) -> Vec<Value> {
        let input = lines.join("\n") + "\n";
        let mut out = Vec::new();
        shim(client, input.as_bytes(), &mut out).await.unwrap();
        String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn tool_body(reply: &Value) -> (Value, bool) {
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        (
            serde_json::from_str(text).unwrap(),
            reply["result"]["isError"].as_bool().unwrap(),
        )
    }

    fn tool_text(reply: &Value) -> &str {
        reply["result"]["content"][0]["text"].as_str().unwrap()
    }

    fn ok_body(reply: &Value) -> Value {
        let (body, is_error) = tool_body(reply);
        assert!(!is_error, "expected success, got {body}");
        body
    }

    fn init(id: u64) -> String {
        request(
            id,
            "initialize",
            json!({ "protocolVersion": "2025-06-18", "capabilities": {},
                    "clientInfo": { "name": "test", "version": "0" } }),
        )
    }

    /// (a) initialize/list local, then all eleven verbs round-trip over
    /// gRPC under the shim session; a second shim (fresh session) is
    /// refused the bare learn the first session's write target allows.
    #[tokio::test]
    async fn all_eleven_verbs_round_trip_and_second_shim_is_refused() {
        let home = tempfile::tempdir().unwrap();
        let (_state, addr) = daemon(home.path()).await;
        let mut client = client_for(addr, labels());

        let replies = drive(
            &mut client,
            &[
                init(1),
                json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }).to_string(),
                request(2, "tools/list", json!({})),
                request(3, "ping", json!({})),
                call(
                    4,
                    "attach",
                    json!({ "brains": ["notes", "plan/x"], "create": true, "write": "notes",
                            "description": "shim test notes" }),
                ),
                // No `brain`: lands only via the shim session's write target.
                call(
                    5,
                    "learn",
                    json!({ "title": "shim carries the session", "kind": "fact",
                            "body": "the shim session write target carries the bare learn" }),
                ),
            ],
        )
        .await;
        let ids: Vec<&Value> = replies.iter().map(|r| &r["id"]).collect();
        assert_eq!(ids, [&json!(1), &json!(2), &json!(3), &json!(4), &json!(5)]);
        assert_eq!(replies[0]["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(replies[0]["result"]["serverInfo"]["name"], "braind");
        let tools: Vec<&str> = replies[1]["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            tools,
            [
                "attach", "detach", "discover", "delete", "think", "learn", "relearn", "forget",
                "plan", "state", "query", "bus"
            ],
            "tools/list is the closed twelve from the local registry"
        );
        assert_eq!(replies[2]["result"], json!({}), "ping");
        ok_body(&replies[3]); // attach
        let learned = ok_body(&replies[4]);
        let r = learned["ref"].as_str().unwrap().to_string();

        let replies = drive(
            &mut client,
            &[
                call(
                    6,
                    "relearn",
                    json!({ "ref": r.clone(),
                            "changes": { "body": "second version from the shim" },
                            "reason": "shim test update" }),
                ),
                call(7, "think", json!({ "ref": r.clone(), "view": "record" })),
                call(
                    8,
                    "plan",
                    json!({ "brain": "plan/x", "op": "add", "item_type": "task",
                            "title": "shim item", "description": "added over the shim" }),
                ),
                call(
                    9,
                    "state",
                    json!({ "brain": "plan/x", "op": "declare", "collection": "decisions",
                            "schema": { "fields": [{ "name": "title", "kind": "string",
                                                     "required": true, "project": true }] },
                            "description": "shim decisions" }),
                ),
                call(
                    10,
                    "query",
                    json!({ "brain": "plan/x", "sql": "SELECT COUNT(*) AS n FROM items" }),
                ),
                call(11, "discover", json!({})),
                call(
                    12,
                    "forget",
                    json!({ "ref": r.clone(), "reason": "shim test done" }),
                ),
                call(13, "detach", json!({ "brains": ["notes"] })),
                call(
                    14,
                    "attach",
                    json!({ "brains": ["scratch"], "create": true }),
                ),
                call(
                    15,
                    "delete",
                    json!({ "brain": "scratch", "confirm": "scratch" }),
                ),
            ],
        )
        .await;
        assert_eq!(replies.len(), 10, "{replies:?}");
        assert_eq!(ok_body(&replies[0])["rev"], 2, "relearn");
        let rec = ok_body(&replies[1]);
        assert_eq!(rec["body"], "second version from the shim", "think");
        assert!(ok_body(&replies[2])["id"].is_i64(), "plan add");
        ok_body(&replies[3]); // state declare
        let q = ok_body(&replies[4]);
        assert_eq!(q["rows"][0][0], 1, "query: {q}");
        let discover = ok_body(&replies[5]);
        assert!(
            discover["brains"]
                .as_array()
                .unwrap()
                .iter()
                .any(|b| b["name"] == "notes"),
            "discover: {discover}"
        );
        // forget, detach, attach scratch.
        for reply in &replies[6..9] {
            ok_body(reply);
        }
        assert_eq!(ok_body(&replies[9])["deleted"], "scratch", "delete");

        // A second shim is a fresh session: no write target, so the same
        // bare learn is refused.
        let mut other = client_for(addr, labels());
        let replies = drive(
            &mut other,
            &[
                init(1),
                call(
                    2,
                    "learn",
                    json!({ "title": "other shim", "kind": "fact", "body": "x" }),
                ),
            ],
        )
        .await;
        let (body, is_error) = tool_body(&replies[1]);
        assert!(is_error, "a fresh shim session has no write target: {body}");
    }

    /// (b) The oversized quote + U+0001 fixture returns as
    /// content[0].text byte-identical to direct dispatch.
    #[tokio::test]
    async fn oversized_fixture_returns_byte_identical_text() {
        let home = tempfile::tempdir().unwrap();
        let (state, addr) = daemon(home.path()).await;
        let mut client = client_for(addr, labels());
        let body_text = format!("he said \"hi\" {} — café", "\u{0001}".repeat(5000));
        let replies = drive(
            &mut client,
            &[
                call(
                    1,
                    "attach",
                    json!({ "brains": ["notes"], "create": true, "write": "notes" }),
                ),
                // kind source: cap-exempt, like grpc_g1's fixture.
                call(
                    2,
                    "learn",
                    json!({ "title": "quote fixture", "kind": "source", "body": body_text.clone() }),
                ),
            ],
        )
        .await;
        let r = ok_body(&replies[1])["ref"].as_str().unwrap().to_string();
        let replies = drive(
            &mut client,
            &[call(3, "think", json!({ "ref": r, "view": "record" }))],
        )
        .await;
        let text = tool_text(&replies[0]);
        assert!(text.len() > BUDGET, "fixture reply must be oversized");
        let direct = tools::dispatch(
            &state,
            client.session_id(),
            "think",
            json!({ "ref": r, "view": "record" }),
        )
        .await
        .unwrap();
        assert_eq!(
            text,
            direct.to_string(),
            "content[0].text must be the reassembled result_json verbatim"
        );
        let (rec, is_error) = tool_body(&replies[0]);
        assert!(!is_error);
        assert_eq!(rec["body"], body_text.as_str());
    }

    /// (c) Tool refusals arrive as isError with text identical to direct
    /// dispatch; unknown tool / unknown method / `not json` match the
    /// legacy MCP codes and text.
    #[tokio::test]
    async fn refusals_and_rpc_errors_match_legacy() {
        let home = tempfile::tempdir().unwrap();
        let (state, addr) = daemon(home.path()).await;
        let mut client = client_for(addr, labels());
        let learn_args = json!({ "title": "no target", "kind": "fact", "body": "x" });
        let delete_args = json!({ "brain": "notes", "confirm": "nope" });
        let replies = drive(
            &mut client,
            &[
                call(1, "learn", learn_args.clone()),
                call(2, "delete", delete_args.clone()),
                call(3, "wat", json!({})),
                request(4, "bogus/method", json!({})),
                "not json".into(),
            ],
        )
        .await;
        assert_eq!(replies.len(), 5, "{replies:?}");

        // Learn without a write target, delete with a wrong confirm:
        // isError, refusal bytes identical to direct dispatch's error.
        for (idx, (verb, args)) in [("learn", &learn_args), ("delete", &delete_args)]
            .iter()
            .enumerate()
        {
            let direct_err = tools::dispatch(&state, "direct-refusal", verb, (*args).clone())
                .await
                .unwrap_err()
                .to_string();
            let (_, is_error) = tool_body(&replies[idx]);
            assert!(is_error, "{verb}: {}", replies[idx]);
            assert_eq!(
                tool_text(&replies[idx]),
                json!({ "error": direct_err }).to_string(),
                "{verb} refusal must be verbatim"
            );
        }

        // Unknown tool: the dispatch refusal synthesized verbatim.
        let direct_err = tools::dispatch(&state, "direct-refusal", "wat", json!({}))
            .await
            .unwrap_err()
            .to_string();
        let (_, is_error) = tool_body(&replies[2]);
        assert!(is_error, "unknown tool: {}", replies[2]);
        assert_eq!(
            tool_text(&replies[2]),
            json!({ "error": direct_err }).to_string()
        );
        assert_eq!(
            tool_text(&replies[2]),
            "{\"error\":\"unknown tool \\\"wat\\\"\"}"
        );

        // Unknown JSON-RPC method and unparseable line: legacy codes.
        assert_eq!(replies[3]["error"]["code"], -32601);
        assert_eq!(
            replies[3]["error"]["message"],
            "unknown method \"bogus/method\""
        );
        assert_eq!(replies[4]["id"], Value::Null);
        assert_eq!(replies[4]["error"]["code"], -32700);
        assert!(
            replies[4]["error"]["message"]
                .as_str()
                .unwrap()
                .starts_with("parse error:"),
            "{}",
            replies[4]
        );
    }

    /// (d) Down daemon: a tools/call request gets a JSON-RPC error
    /// naming the unreachable daemon, a notification gets no reply, and
    /// the loop keeps answering (locally answered methods included).
    #[tokio::test]
    async fn down_daemon_is_an_error_reply_not_a_hang() {
        // A port nothing listens on: bind one, then let it go.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let mut client = client_for(addr, labels());
        let replies = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            drive(
                &mut client,
                &[
                    json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }).to_string(),
                    json!({ "jsonrpc": "2.0", "method": "tools/call",
                            "params": { "name": "think", "arguments": { "query": "x" } } })
                    .to_string(),
                    call(7, "think", json!({ "query": "x" })),
                    call(8, "discover", json!({})),
                    request(9, "tools/list", json!({})),
                ],
            ),
        )
        .await
        .expect("the shim must not hang on a down daemon");
        let ids: Vec<&Value> = replies.iter().map(|r| &r["id"]).collect();
        assert_eq!(
            ids,
            [&json!(7), &json!(8), &json!(9)],
            "notifications get no reply"
        );
        for reply in &replies[..2] {
            assert_eq!(reply["error"]["code"], -32000, "{reply}");
            let msg = reply["error"]["message"].as_str().unwrap();
            assert!(msg.contains("cannot reach the daemon"), "{msg}");
        }
        assert_eq!(
            replies[2]["result"]["tools"].as_array().unwrap().len(),
            12,
            "tools/list is answered locally even with the daemon down"
        );
    }

    /// (e) Registration precedes the first tools/call: the roster row
    /// from discover{agents:true} carries the shim labels, and the
    /// agent-only attach created no brains and no records.
    #[tokio::test]
    async fn agent_registration_is_visible_in_the_roster() {
        let home = tempfile::tempdir().unwrap();
        let (_state, addr) = daemon(home.path()).await;
        let mut client = client_for(addr, labels());
        let replies = drive(
            &mut client,
            &[call(1, "discover", json!({ "agents": true }))],
        )
        .await;
        let discover = ok_body(&replies[0]);
        assert_eq!(
            discover["brains"].as_array().unwrap().len(),
            0,
            "registration creates no partitions (hence no records): {discover}"
        );
        let agents = discover["agents"].as_array().unwrap();
        assert_eq!(agents.len(), 1, "{discover}");
        let me = &agents[0];
        assert_eq!(me["session_id"], client.session_id());
        assert_eq!(me["harness"], "muse-test");
        assert_eq!(me["model"], "test-model");
        assert_eq!(me["harness_session"], "hs-shim-1");
        assert_eq!(me["cwd"], "/repo/shim-test");
        assert_eq!(me["persona"], "personas:01SHIMTEST");
        assert_eq!(me["present"], true);
        assert!(!me["agent_id"].as_str().unwrap().is_empty(), "{me}");
    }

    /// Inject a retained-but-expired registered session (backdated
    /// heartbeat + state write, past the 24h TTL) BEFORE the daemon
    /// opens, like state.rs tests: its old scope names `notes` as
    /// attachment and write target.
    fn seed_expired(home: &std::path::Path, session_id: &str) {
        let old = chrono::Utc::now() - chrono::Duration::hours(25);
        let reg = Registry::open(&home.join("registry.sqlite")).unwrap();
        reg.register(
            &RegisterAgent {
                session_id: session_id.into(),
                harness: Some("muse-test".into()),
                ..Default::default()
            },
            old,
        )
        .unwrap();
        reg.upsert_state(&SessionState {
            session_id: session_id.into(),
            attachments: vec![AttachmentState {
                spec: NameSpec::parse("notes").unwrap(),
                window: None,
            }],
            write_target: Some(BrainName::parse("notes").unwrap()),
            subscriptions: vec!["bus/".into()],
            cursor_blob: Some(vec![9, 8, 7]),
            updated_at: old,
        })
        .unwrap();
    }

    /// (f) T4b (item 31): a shim presenting an expired session id
    /// gets the loud expired line at startup registration (printed
    /// to stderr before the first tools/call is served, recorded in
    /// `expired_notices`), nothing is auto-reattached, and its first
    /// bare learn is refused `no write target` — never silently
    /// landed in the expired session's old brain.
    #[tokio::test]
    async fn expired_at_start_shim_is_loud_and_bare_learn_refused() {
        let home = tempfile::tempdir().unwrap();
        seed_expired(home.path(), "sess-expired-shim");
        let (state, addr) = daemon(home.path()).await;
        assert_eq!(
            state.restore_status("sess-expired-shim").unwrap(),
            braind::state::RestoreStatus::Expired,
            "precondition: seeded id is expired"
        );
        let mut client = ShimClient::with_session_id(
            format!("http://{addr}"),
            labels(),
            "sess-expired-shim".into(),
        )
        .with_token(Some(TOKEN.into()))
        .unwrap();
        let replies = drive(
            &mut client,
            &[
                init(1),
                call(
                    2,
                    "learn",
                    json!({ "title": "must not land", "kind": "fact", "body": "x" }),
                ),
            ],
        )
        .await;
        let notices = client.expired_notices();
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(notices[0].contains("sess-expired-shim"), "{}", notices[0]);
        assert!(notices[0].contains("expired"), "{}", notices[0]);
        assert!(notices[0].contains("re-attach required"), "{}", notices[0]);
        let (body, is_error) = tool_body(&replies[1]);
        assert!(is_error, "bare learn must be refused: {body}");
        assert!(
            body["error"].as_str().unwrap().contains("no write target"),
            "{body}"
        );
        let s = state.session("sess-expired-shim");
        assert!(
            s.write_target.is_none() && s.attachments.is_empty(),
            "no auto-reattach, no fabricated target: {s:?}"
        );
        // Retained recovery state still merged through the rebuild.
        assert_eq!(s.cursor_blob.as_deref(), Some(&[9u8, 8, 7][..]));
        assert_eq!(s.subscriptions, ["bus/"]);

        // Control: a fresh shim's registration stays silent.
        let mut fresh = client_for(addr, labels());
        let _ = drive(&mut fresh, &[call(1, "discover", json!({}))]).await;
        assert!(
            fresh.expired_notices().is_empty(),
            "{:?}",
            fresh.expired_notices()
        );
    }

    /// The twelfth verb (M1) reaches its RPC through the shim:
    /// tools/list advertises `bus`, so a publish must round-trip,
    /// not synthesize the unknown-tool refusal.
    #[tokio::test]
    async fn bus_verb_round_trips_through_the_shim() {
        let home = tempfile::tempdir().unwrap();
        let (_state, addr) = daemon(home.path()).await;
        let mut client = client_for(addr, labels());
        let replies = drive(
            &mut client,
            &[
                call(
                    1,
                    "attach",
                    json!({ "brains": ["room"], "create": true, "write": "room",
                            "description": "shim bus test room" }),
                ),
                call(
                    2,
                    "bus",
                    json!({ "op": "publish", "brain": "room", "class": "chat",
                            "body": "hello via shim" }),
                ),
            ],
        )
        .await;
        ok_body(&replies[0]); // attach
        let published = ok_body(&replies[1]);
        let reference = published["ref"].as_str().unwrap().to_string();
        assert!(
            reference.starts_with("room:events:"),
            "bus publish ref: {reference}"
        );
        let replies = drive(
            &mut client,
            &[call(3, "think", json!({ "ref": reference }))],
        )
        .await;
        assert!(
            tool_text(&replies[0]).contains("hello via shim"),
            "follow via shim: {}",
            tool_text(&replies[0])
        );
    }

    // A shim can start before the daemon has ever written the token:
    // it reads the file once it exists rather than staying locked out.
    #[tokio::test]
    async fn a_shim_started_before_the_token_exists_picks_it_up() {
        let home = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mut client =
            ShimClient::for_shim(home.path(), format!("http://{addr}"), labels()).unwrap();

        let mut config = Config::default();
        config.origin.user = Some("tester".into());
        config.origin.host = Some("testhost".into());
        let e = Arc::new(HashEmbedder::new(64));
        let state = AppState::open(BraindHome::new(home.path()), config, e.clone(), e).unwrap();
        std::fs::write(state.home.token_path(), TOKEN).unwrap();
        tokio::spawn(async move { serve_with(state, listener, BUDGET).await.unwrap() });

        let replies = drive(&mut client, &[call(1, "discover", json!({}))]).await;
        ok_body(&replies[0]);
    }

    // A batch or a bare value is answered locally with an error; a
    // client is never left waiting for replies that cannot come.
    #[tokio::test]
    async fn batches_and_bare_values_are_refused_not_dropped() {
        let mut client = ShimClient::new("http://127.0.0.1:1".into(), labels());
        let batch = json!([{ "jsonrpc": "2.0", "id": 1, "method": "ping" }]).to_string();
        let replies = drive(&mut client, &[batch, "42".into()]).await;
        assert_eq!(replies.len(), 2, "{replies:?}");
        for reply in &replies {
            assert_eq!(reply["error"]["code"], -32600, "{reply}");
            assert_eq!(reply["id"], Value::Null, "{reply}");
        }
    }
}
