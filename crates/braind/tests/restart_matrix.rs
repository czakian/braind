//! G3 restart matrix (T4c, plan/braind-next item 38, epic 10's
//! gate): the COMPOSED shim+daemon restart behavior at process
//! level. The R2 `state.rs` unit tests, item 20's connect tests
//! (tests/bridge.rs) and item 29's shim-resume tests
//! (tests/shim_resume.rs) prove the pieces; this file proves the
//! matrix item 10 promises, with two sessions A/B that are
//! indistinguishable except by their relaunch slot — SAME cwd
//! (one work dir, one registered `cwd` label), distinct slots,
//! distinct attach sets and window overrides (A: unbounded
//! `Some(None)` on its write brain + a no-override default
//! attachment; B: `Some(Some(7))` days), distinct write targets,
//! distinct subscriptions, and distinct acked cursor blobs
//! (seeded through `AppState::ack_cursor`, the E2 ack path).
//!
//! Cells: (1) shim-only restart, (2) daemon-only restart
//! (AppState dropped + reopened on the same home/ports — the
//! accepted `braind serve` equivalent, as in tests/shim_resume.rs,
//! since the real binary's serve needs the pinned models),
//! (3) both (daemon restarted under LIVE shims, then the shims
//! themselves killed + relaunched), (4) B expired past a small
//! `session_ttl_secs` (registry rows backdated while the daemon
//! is down, like tests/daemon.rs) — loud rebuild, scope cleared,
//! cursor/subscriptions retained, A unaffected, manual re-attach
//! completes, (5) A's write brain deleted (the `delete` tool's
//! R2 sweep, via an operator shim) while A/B are down — the
//! cleared target never resurrects across further restarts.
//! Every cell asserts NO cross-restore: each session's bare learn
//! lands in its OWN brain, stamped with its OWN agent provenance
//! (T4a), and its think scope never surfaces the other's record.
//! The children under test are the REAL `braind shim`/`connect`
//! binaries under one parent stub (item 20/29 harness pattern).

#[cfg(feature = "grpc")]
mod grpc_tests {
    use std::collections::BTreeMap;
    use std::path::Path;
    use std::sync::Arc;

    use brain_core::BrainName;
    use brain_embed::hash_embed::HashEmbedder;
    use brain_store::{BraindHome, Cursor};
    use braind::config::Config;
    use braind::grpc::serve_with;
    use braind::state::{AppState, RestoreStatus};
    use serde_json::{json, Value};

    const TOKEN: &str = "test-token";
    const BUDGET: usize = 64 * 1024;

    // ── daemon fixture (dual transport, restartable) ────────────────────

    /// A dual-transport daemon over one AppState: HTTP `/mcp` for
    /// `braind connect` children, gRPC for `braind shim` children,
    /// on fixed ephemeral ports a children-visible config names.
    /// `stop` + `start_again` (or `restart`) drop all in-memory
    /// state and reopen the SAME home on the SAME ports, so only
    /// R2-durable session state can survive.
    struct Daemon {
        config: Config,
        state: Option<Arc<AppState>>,
        tasks: Vec<tokio::task::JoinHandle<()>>,
    }

    impl Daemon {
        async fn start(home: &Path, session_ttl_secs: u64) -> Daemon {
            let http = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let grpc = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let mut config = Config::default();
            config.origin.user = Some("tester".into());
            config.origin.host = Some("testhost".into());
            config.daemon.bind = "127.0.0.1".into();
            config.daemon.port = http.local_addr().unwrap().port();
            config.daemon.session_ttl_secs = session_ttl_secs;
            config.grpc.bind = "127.0.0.1".into();
            config.grpc.port = grpc.local_addr().unwrap().port();
            std::fs::write(
                home.join("config.toml"),
                format!(
                    "[daemon]\nbind = \"127.0.0.1\"\nport = {}\nsession_ttl_secs = {}\n\n\
                     [grpc]\nbind = \"127.0.0.1\"\nport = {}\n\n\
                     [origin]\nuser = \"tester\"\nhost = \"testhost\"\n",
                    config.daemon.port, session_ttl_secs, config.grpc.port
                ),
            )
            .unwrap();
            std::fs::write(home.join("token"), format!("{TOKEN}\n")).unwrap();
            let mut d = Daemon {
                config,
                state: None,
                tasks: Vec::new(),
            };
            d.serve(home, http, grpc);
            d
        }

        fn serve(
            &mut self,
            home: &Path,
            http: tokio::net::TcpListener,
            grpc: tokio::net::TcpListener,
        ) {
            let e = Arc::new(HashEmbedder::new(64));
            let state =
                AppState::open(BraindHome::new(home), self.config.clone(), e.clone(), e).unwrap();
            let http_state = state.clone();
            self.tasks.push(tokio::spawn(async move {
                let _ = axum::serve(http, braind::mcp::router(http_state, TOKEN.into())).await;
            }));
            let grpc_state = state.clone();
            self.tasks.push(tokio::spawn(async move {
                let _ = serve_with(grpc_state, grpc, BUDGET).await;
            }));
            self.state = Some(state);
        }

        fn state(&self) -> Arc<AppState> {
            self.state.clone().expect("daemon is up")
        }

        /// Stop both front-ends and drop all in-memory state.
        async fn stop(&mut self) {
            for t in self.tasks.drain(..) {
                t.abort();
                let _ = t.await;
            }
            self.state = None;
        }

        /// Reopen the same home on the same ports (R2 rehydrate).
        async fn start_again(&mut self, home: &Path) {
            // The just-aborted listeners need a moment to release
            // their ports; retry the rebind briefly.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            let (http, grpc) = loop {
                let bound = async {
                    let h = tokio::net::TcpListener::bind(("127.0.0.1", self.config.daemon.port))
                        .await
                        .ok()?;
                    let g = tokio::net::TcpListener::bind(("127.0.0.1", self.config.grpc.port))
                        .await
                        .ok()?;
                    Some((h, g))
                }
                .await;
                match bound {
                    Some(pair) => break pair,
                    None => {
                        assert!(
                            std::time::Instant::now() < deadline,
                            "daemon ports never freed for restart"
                        );
                        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                    }
                }
            };
            self.serve(home, http, grpc);
        }

        async fn restart(&mut self, home: &Path) {
            self.stop().await;
            self.start_again(home).await;
        }
    }

    impl Drop for Daemon {
        fn drop(&mut self) {
            for t in self.tasks.drain(..) {
                t.abort();
            }
        }
    }

    // ── parent stub + child processes ───────────────────────────────────

    /// One parent stub process in ONE shared working directory:
    /// every child it launches shares this parent (pid + start
    /// time — the relaunch key's left half) AND this cwd (the
    /// same-cwd pair condition), while command, slot and the
    /// per-session registration labels vary per launch. Launch
    /// lines: `cmd slot persona hsess fifo out err pidfile`.
    struct ParentStub {
        child: std::process::Child,
        stdin: std::process::ChildStdin,
        dir: std::path::PathBuf,
        n: usize,
    }

    struct ChildProc {
        pid: u32,
        writer: Option<std::fs::File>,
        out: std::path::PathBuf,
        err: std::path::PathBuf,
        read: usize,
    }

    impl ParentStub {
        fn start(home: &Path, cwd: &Path) -> ParentStub {
            use std::process::{Command, Stdio};
            let dir = home.join("stub");
            std::fs::create_dir_all(&dir).unwrap();
            let script = dir.join("stub.sh");
            std::fs::write(
                &script,
                "#!/bin/sh\n\
                 cd \"$3\" || exit 1\n\
                 while IFS=' ' read -r cmd slot persona hsess fifo out err pidfile; do\n\
                 if [ \"$cmd\" = reap ]; then wait \"$slot\" 2>/dev/null; continue; fi\n\
                 [ -z \"$cmd\" ] && continue\n\
                 BRAIND_HOME=\"$2\" BRAIND_CONNECT_SLOT=\"$slot\" BRAIND_SHIM_HARNESS=muse-test \
                 BRAIND_SHIM_PERSONA=\"$persona\" BRAIND_SHIM_HARNESS_SESSION=\"$hsess\" \
                 BRAIND_SHIM_CWD=\"$3\" \"$1\" \"$cmd\" <\"$fifo\" >\"$out\" 2>\"$err\" &\n\
                 echo $! > \"$pidfile\"\n\
                 done\n",
            )
            .unwrap();
            let mut child = Command::new("/bin/sh")
                .arg(&script)
                .arg(env!("CARGO_BIN_EXE_braind"))
                .arg(home)
                .arg(cwd)
                .env_remove("BRAIND_CONNECT_SLOT")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let stdin = child.stdin.take().unwrap();
            ParentStub {
                child,
                stdin,
                dir,
                n: 0,
            }
        }

        fn launch(&mut self, cmd: &str, slot: &str, persona: &str, hsess: &str) -> ChildProc {
            use std::io::Write as _;
            self.n += 1;
            let base = self.dir.join(format!("c{}", self.n));
            let fifo = base.with_extension("fifo");
            let out = base.with_extension("out");
            let err = base.with_extension("err");
            let pidfile = base.with_extension("pid");
            let status = std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap();
            assert!(status.success(), "mkfifo {fifo:?}");
            writeln!(
                self.stdin,
                "{cmd} {slot} {persona} {hsess} {} {} {} {}",
                fifo.display(),
                out.display(),
                err.display(),
                pidfile.display()
            )
            .unwrap();
            self.stdin.flush().unwrap();
            let pid = wait_for("pidfile", || {
                std::fs::read_to_string(&pidfile)
                    .ok()?
                    .trim()
                    .parse::<u32>()
                    .ok()
            });
            // Opening the fifo for writing unblocks the shell redirect
            // and keeps the child's stdin open (a LIVE child).
            let writer = std::fs::OpenOptions::new().write(true).open(&fifo).unwrap();
            ChildProc {
                pid,
                writer: Some(writer),
                out,
                err,
                read: 0,
            }
        }

        fn shim(&mut self, spec: &Spec) -> ChildProc {
            self.launch("shim", spec.slot, spec.persona, spec.hsess)
        }

        fn connect(&mut self, spec: &Spec) -> ChildProc {
            self.launch("connect", spec.slot, spec.persona, spec.hsess)
        }

        /// Have the stub (the child's actual parent) reap it: after
        /// this, `/proc/<pid>` must be gone, not merely a zombie.
        fn reap(&mut self, pid: u32) {
            use std::io::Write as _;
            writeln!(self.stdin, "reap {pid} - - - - - -").unwrap();
            self.stdin.flush().unwrap();
        }
    }

    impl Drop for ParentStub {
        fn drop(&mut self) {
            let _ = self.child.kill();
        }
    }

    fn wait_for_death(pid: u32, zombie_is_dead: bool) {
        wait_for("child death", || {
            match std::fs::read(format!("/proc/{pid}/stat")) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(()),
                Err(e) => panic!("observing child {pid} death: {e}"),
                Ok(bytes) => {
                    let close = bytes
                        .iter()
                        .rposition(|&b| b == b')')
                        .unwrap_or_else(|| panic!("unparseable /proc/{pid}/stat"));
                    let state = bytes[close + 1..].iter().find(|b| !b.is_ascii_whitespace());
                    if zombie_is_dead && state == Some(&b'Z') {
                        Some(())
                    } else {
                        None
                    }
                }
            }
        });
    }

    fn wait_for<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            if let Some(v) = f() {
                return v;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for {what}"
            );
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
    }

    impl ChildProc {
        /// Send requests; collect exactly one reply per id-bearing line.
        fn exchange(&mut self, lines: &[String]) -> Vec<Value> {
            use std::io::Write as _;
            let want = lines
                .iter()
                .filter(|l| serde_json::from_str::<Value>(l).is_ok_and(|v| v.get("id").is_some()))
                .count();
            let w = self.writer.as_mut().expect("child is live");
            for l in lines {
                writeln!(w, "{l}").unwrap();
            }
            w.flush().unwrap();
            let mut replies = Vec::new();
            wait_for("child replies", || {
                let text = std::fs::read_to_string(&self.out).unwrap_or_default();
                let fresh: Vec<Value> = text
                    .lines()
                    .skip(self.read)
                    .filter(|l| !l.trim().is_empty())
                    .map(|l| {
                        serde_json::from_str(l).unwrap_or_else(|e| panic!("bad reply {l:?}: {e}"))
                    })
                    .collect();
                if fresh.len() >= want {
                    self.read += fresh.len();
                    replies = fresh;
                    Some(())
                } else {
                    None
                }
            });
            replies
        }

        fn stderr(&self) -> String {
            std::fs::read_to_string(&self.err).unwrap_or_default()
        }

        fn wait_stderr(&self, needle: &str) {
            let needle = needle.to_string();
            wait_for("child stderr line", || {
                if self.stderr().contains(&needle) {
                    Some(())
                } else {
                    None
                }
            });
        }

        /// SIGKILL and PROVE that is what killed it: stdin stays
        /// open until death is confirmed, so the graceful EOF
        /// exit cannot be what released the claim flock.
        fn kill(&mut self, stub: &mut ParentStub) {
            assert!(
                self.writer.is_some(),
                "stdin must be held open until death is proven"
            );
            let status = std::process::Command::new("kill")
                .args(["-9", &self.pid.to_string()])
                .status()
                .unwrap();
            assert!(
                status.success(),
                "SIGKILL delivery to child {} must succeed: {status}",
                self.pid
            );
            wait_for_death(self.pid, true);
            stub.reap(self.pid);
            wait_for_death(self.pid, false);
            self.writer.take();
        }
    }

    // ── JSON-RPC line helpers ───────────────────────────────────────────

    fn request(id: u64, method: &str, params: Value) -> String {
        json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string()
    }

    fn call(id: u64, tool: &str, args: Value) -> String {
        request(id, "tools/call", json!({ "name": tool, "arguments": args }))
    }

    fn init_lines() -> Vec<String> {
        vec![
            request(
                1,
                "initialize",
                json!({ "protocolVersion": "2025-06-18", "capabilities": {},
                        "clientInfo": { "name": "test", "version": "0" } }),
            ),
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }).to_string(),
        ]
    }

    fn tool_body(reply: &Value) -> (Value, bool) {
        let text = reply["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("tool reply without text: {reply}"));
        (
            serde_json::from_str(text).unwrap(),
            reply["result"]["isError"].as_bool().unwrap(),
        )
    }

    // ── the pair: specs, establishment, restored-pair assertions ────────

    /// One matrix session's fixture: everything that must come
    /// back as ITS OWN and nobody else's after a restart.
    struct Spec {
        slot: &'static str,
        persona: &'static str,
        hsess: &'static str,
        /// Write-target brain.
        brain: &'static str,
        /// A second, no-window-override attachment (A only).
        extra: Option<&'static str>,
        /// The wire `window` arg for `brain`: 0 = unbounded.
        attach_window: u32,
        subs: &'static [&'static str],
        pre_title: &'static str,
        pre_query: &'static str,
        cursor_seq: i64,
    }

    const A: Spec = Spec {
        slot: "alpha",
        persona: "agent-a",
        hsess: "hs-a",
        brain: "notes-a",
        extra: Some("refs-a"),
        attach_window: 0, // unbounded: Some(None)
        subs: &["alpha/", "topic-a"],
        pre_title: "alpha pre fact",
        pre_query: "zebrafish alpha lantern",
        cursor_seq: 3,
    };

    const B: Spec = Spec {
        slot: "beta",
        persona: "agent-b",
        hsess: "hs-b",
        brain: "notes-b",
        extra: None,
        attach_window: 7, // Some(Some(7)) days
        subs: &["beta/"],
        pre_title: "beta pre fact",
        pre_query: "quokka beta lantern",
        cursor_seq: 7,
    };

    /// Daemon-assigned identity captured at establishment.
    struct Ids {
        session: String,
        agent: String,
        cursor: Vec<u8>,
    }

    /// Registration labels identical to the shim env, so an
    /// explicit agent attach never re-labels the session.
    /// `with_subs` carries the subscription set (only the
    /// establishing/rebuilding attach sets it; probes omit it and
    /// must observe the retained set in the ack).
    fn agent_args(spec: &Spec, cwd: &str, with_subs: bool) -> Value {
        let mut agent = json!({
            "harness": "muse-test",
            "persona": spec.persona,
            "harness_session": spec.hsess,
            "cwd": cwd,
        });
        if with_subs {
            agent["subscriptions"] = json!(spec.subs);
        }
        agent
    }

    fn attached_json(spec: &Spec) -> Value {
        match spec.extra {
            Some(extra) => json!([spec.brain, extra]),
            None => json!([spec.brain]),
        }
    }

    /// The `window_for` triple-state this spec's write brain must
    /// report on the restored session.
    fn expected_window(spec: &Spec) -> Option<Option<u32>> {
        if spec.attach_window == 0 {
            Some(None)
        } else {
            Some(Some(spec.attach_window))
        }
    }

    /// One session's first shim: create+attach its write brain
    /// with its window override and full registration (labels +
    /// subscriptions), attach its extra default-window brain when
    /// it has one, and learn its pre-restart fact(s). Returns the
    /// daemon-assigned agent_id from the establishing ack.
    fn establish_one(stub: &mut ParentStub, spec: &Spec, cwd: &str) -> (ChildProc, String) {
        let mut c = stub.shim(spec);
        let mut lines = init_lines();
        lines.push(call(
            2,
            "attach",
            json!({ "brains": [spec.brain], "create": true, "write": spec.brain,
                    "window": spec.attach_window,
                    "description": format!("{} test brain", spec.brain),
                    "agent": agent_args(spec, cwd, true) }),
        ));
        if let Some(extra) = spec.extra {
            lines.push(call(
                3,
                "attach",
                json!({ "brains": [extra], "create": true,
                        "description": format!("{extra} test brain") }),
            ));
        }
        lines.push(call(
            4,
            "learn",
            json!({ "title": spec.pre_title, "kind": "fact",
                    "body": format!("{} content", spec.pre_query) }),
        ));
        if let Some(extra) = spec.extra {
            lines.push(call(
                5,
                "learn",
                json!({ "brain": extra, "title": "alpha refs fact", "kind": "fact",
                        "body": "marlin alpha refs content" }),
            ));
        }
        let replies = c.exchange(&lines);
        assert_eq!(replies[0]["result"]["serverInfo"]["name"], "braind");
        let (ack, err) = tool_body(&replies[1]);
        assert!(!err, "{} establishing attach: {ack}", spec.slot);
        assert_eq!(ack["write"], spec.brain, "{ack}");
        assert_eq!(ack["agent"]["cwd"], cwd, "same-cwd label: {ack}");
        assert_eq!(ack["agent"]["persona"], spec.persona, "{ack}");
        assert_eq!(ack["agent"]["subscriptions"], json!(spec.subs), "{ack}");
        let agent = ack["agent"]["agent_id"]
            .as_str()
            .unwrap_or_else(|| panic!("{} agent_id: {ack}", spec.slot))
            .to_string();
        for r in &replies[2..] {
            let (body, err) = tool_body(r);
            assert!(!err, "{} establishment: {body}", spec.slot);
        }
        let (_, learn_reply) =
            replies.split_at(replies.len() - if spec.extra.is_some() { 2 } else { 1 });
        let (learned, _) = tool_body(&learn_reply[0]);
        assert!(
            learned["ref"]
                .as_str()
                .unwrap()
                .starts_with(&format!("{}:", spec.brain)),
            "{} pre-restart learn lands in its own brain: {learned}",
            spec.slot
        );
        (c, agent)
    }

    /// Resolve a session's daemon-side id from the durable
    /// registry (by its unique write target) and seed its
    /// distinct acked cursor through the E2 ack path.
    fn resolve_and_seed(daemon: &Daemon, spec: &Spec, agent: String) -> Ids {
        let state = daemon.state();
        let target = BrainName::parse(spec.brain).unwrap();
        let session = state
            .registry
            .restore_all()
            .unwrap()
            .into_iter()
            .find(|r| {
                r.state
                    .as_ref()
                    .is_some_and(|s| s.write_target.as_ref() == Some(&target))
            })
            .unwrap_or_else(|| panic!("{} durable session row", spec.slot))
            .session_id;
        let mut pos = BTreeMap::new();
        pos.insert(
            BrainName::parse(&format!("tester/testhost/{}", spec.brain)).unwrap(),
            spec.cursor_seq,
        );
        let cursor = Cursor::from_positions(pos).unwrap().encode();
        state.ack_cursor(&session, None, cursor.clone()).unwrap();
        Ids {
            session,
            agent,
            cursor,
        }
    }

    fn establish_pair(
        stub: &mut ParentStub,
        daemon: &Daemon,
        cwd: &str,
    ) -> (ChildProc, ChildProc, Ids, Ids) {
        let (a, agent_a) = establish_one(stub, &A, cwd);
        let (b, agent_b) = establish_one(stub, &B, cwd);
        assert_ne!(agent_a, agent_b, "distinct agents for the pair");
        let ids_a = resolve_and_seed(daemon, &A, agent_a);
        let ids_b = resolve_and_seed(daemon, &B, agent_b);
        assert_ne!(ids_a.session, ids_b.session);
        assert_ne!(ids_a.cursor, ids_b.cursor);
        (a, b, ids_a, ids_b)
    }

    /// The stored origin string of a record's current version —
    /// the T4a provenance stamp's read-back seam (think's record
    /// view does not surface it; same pattern as tests/daemon.rs).
    async fn stored_origin(state: &Arc<AppState>, brain: &str, record_ref: &str) -> Value {
        let brain = state
            .brain(&BrainName::parse(brain).unwrap())
            .await
            .unwrap();
        let entity = record_ref.split(':').nth(1).expect("brain:entity ref");
        let shadow = brain.partition.resolve(entity).unwrap().expect("shadow");
        let rows = brain
            .knowledge
            .fetch_records(std::slice::from_ref(&shadow.current_version_id))
            .await
            .unwrap();
        serde_json::from_str(&rows[0].origin).unwrap()
    }

    /// Provenance stamp names THIS session's agent — never the
    /// same-cwd neighbour's.
    async fn assert_provenance(daemon: &Daemon, spec: &Spec, ids: &Ids, record_ref: &str) {
        let o = stored_origin(&daemon.state(), spec.brain, record_ref).await;
        assert_eq!(
            o["session"], ids.session,
            "{} stamp session: {o}",
            spec.slot
        );
        assert_eq!(
            o["agent"]["agent_id"], ids.agent,
            "{} stamp agent: {o}",
            spec.slot
        );
        assert_eq!(o["agent"]["persona"], spec.persona, "{o}");
        assert_eq!(o["agent"]["harness_session"], spec.hsess, "{o}");
        assert_eq!(o["agent"]["harness"], "muse-test", "{o}");
    }

    /// A bare learn (init already exchanged on this child) lands
    /// in the session's OWN write brain, provenance-stamped.
    async fn bare_learn_lands(
        c: &mut ChildProc,
        daemon: &Daemon,
        spec: &Spec,
        ids: &Ids,
        title: &str,
    ) {
        let replies = c.exchange(&[call(
            20,
            "learn",
            json!({ "title": title, "kind": "fact", "body": "post-restart write" }),
        )]);
        let (body, err) = tool_body(&replies[0]);
        assert!(
            !err,
            "{} bare learn must restore its target: {body}",
            spec.slot
        );
        let r = body["ref"].as_str().unwrap().to_string();
        assert!(
            r.starts_with(&format!("{}:", spec.brain)),
            "{} resumed into {}, not cross-restored: {r}",
            spec.slot,
            spec.brain
        );
        assert_provenance(daemon, spec, ids, &r).await;
    }

    /// The full post-relaunch assertion set for ONE relaunched
    /// shim (fresh child, init not yet exchanged): the probe ack
    /// reports `restored: live` with its own scope/agent/subs,
    /// stderr names its own resumed session, a bare learn lands
    /// in its own brain under its own provenance, think over the
    /// restored scope finds its own pre-restart record and never
    /// the neighbour's, and the daemon-side restored session
    /// carries its exact window triple-states (the `window_for`
    /// think resolves read sets through), cursor and subs.
    async fn assert_restored_one(
        c: &mut ChildProc,
        daemon: &Daemon,
        spec: &Spec,
        ids: &Ids,
        other: &Spec,
        cwd: &str,
        tag: &str,
    ) {
        let mut lines = init_lines();
        lines.push(call(
            2,
            "attach",
            json!({ "agent": agent_args(spec, cwd, false) }),
        ));
        let replies = c.exchange(&lines);
        let (ack, err) = tool_body(&replies[1]);
        assert!(!err, "{} probe attach: {ack}", spec.slot);
        assert_eq!(
            ack["agent"]["restored"], "live",
            "{} restored live: {ack}",
            spec.slot
        );
        assert!(ack["agent"].get("notice").is_none(), "{ack}");
        assert_eq!(ack["agent"]["agent_id"], ids.agent, "{ack}");
        assert_eq!(ack["agent"]["cwd"], cwd, "{ack}");
        assert_eq!(ack["agent"]["persona"], spec.persona, "{ack}");
        assert_eq!(
            ack["agent"]["subscriptions"],
            json!(spec.subs),
            "{} subs retained: {ack}",
            spec.slot
        );
        assert_eq!(
            ack["attached"],
            attached_json(spec),
            "{} attach set restored: {ack}",
            spec.slot
        );
        assert_eq!(
            ack["write"], spec.brain,
            "{} write target restored: {ack}",
            spec.slot
        );
        c.wait_stderr(&format!("resuming session {}", ids.session));

        bare_learn_lands(
            c,
            daemon,
            spec,
            ids,
            &format!("{} {tag} post fact", spec.slot),
        )
        .await;

        // Think over the restored scope (no explicit brains): its
        // own pre-restart record is the top hit; the neighbour's
        // record never surfaces — no cross-restore of the read set.
        let replies = c.exchange(&[
            call(30, "think", json!({ "query": spec.pre_query })),
            call(31, "think", json!({ "query": other.pre_query })),
        ]);
        let (own, err) = tool_body(&replies[0]);
        assert!(!err, "{} think own: {own}", spec.slot);
        assert_eq!(
            own["results"][0]["title"], spec.pre_title,
            "{} think own: {own}",
            spec.slot
        );
        let (cross, err) = tool_body(&replies[1]);
        assert!(!err, "{} think cross: {cross}", spec.slot);
        assert!(
            cross["results"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r["brain"] != other.brain && r["title"] != other.pre_title),
            "{} scope must not contain {}'s record: {cross}",
            spec.slot,
            other.slot
        );

        // Daemon-side restored session: exact window triple-states
        // (Some(None) unbounded vs Some(Some(days)) vs the extra
        // attachment's None = manifest default), acked cursor and
        // subscriptions retained verbatim.
        let s = daemon.state().session(&ids.session);
        assert_eq!(
            s.window_for(&BrainName::parse(spec.brain).unwrap()),
            expected_window(spec),
            "{} window_for restored",
            spec.slot
        );
        if let Some(extra) = spec.extra {
            let att = s
                .attachments
                .iter()
                .find(|a| a.spec.to_string() == extra)
                .unwrap_or_else(|| panic!("{} extra attachment restored", spec.slot));
            assert_eq!(
                att.window, None,
                "{} extra keeps the manifest default",
                spec.slot
            );
        }
        assert_eq!(
            s.cursor_blob.as_deref(),
            Some(ids.cursor.as_slice()),
            "{} cursor retained",
            spec.slot
        );
        assert_eq!(
            s.subscriptions, spec.subs,
            "{} subs retained in session",
            spec.slot
        );
        assert_eq!(
            s.write_target,
            Some(BrainName::parse(spec.brain).unwrap()),
            "{} target in session",
            spec.slot
        );
    }

    /// The shared fixture: one home, one daemon, one parent stub
    /// in ONE work dir (the pair's same cwd).
    struct Fixture {
        _home: tempfile::TempDir,
        home: std::path::PathBuf,
        daemon: Daemon,
        stub: ParentStub,
        cwd: String,
    }

    async fn fixture(session_ttl_secs: u64) -> Fixture {
        let home = tempfile::tempdir().unwrap();
        let work = home.path().join("work");
        std::fs::create_dir_all(&work).unwrap();
        let daemon = Daemon::start(home.path(), session_ttl_secs).await;
        let stub = ParentStub::start(home.path(), &work);
        Fixture {
            cwd: work.to_string_lossy().into_owned(),
            home: home.path().to_path_buf(),
            _home: home,
            daemon,
            stub,
        }
    }

    const LONG_TTL: u64 = 24 * 3600;

    // Cell (1): shim-only restart. Both shims are SIGKILLed, the
    // daemon never stops; relaunch under the same parent/slots
    // restores each session's exact scope, live.
    #[tokio::test(flavor = "multi_thread")]
    async fn cell1_shim_only_restart_restores_each_own_scope() {
        let mut f = fixture(LONG_TTL).await;
        let (mut a, mut b, ids_a, ids_b) = establish_pair(&mut f.stub, &f.daemon, &f.cwd.clone());
        a.kill(&mut f.stub);
        b.kill(&mut f.stub);

        let mut a2 = f.stub.shim(&A);
        assert_restored_one(&mut a2, &f.daemon, &A, &ids_a, &B, &f.cwd.clone(), "cell1").await;
        let mut b2 = f.stub.shim(&B);
        assert_restored_one(&mut b2, &f.daemon, &B, &ids_b, &A, &f.cwd.clone(), "cell1").await;
        a2.kill(&mut f.stub);
        b2.kill(&mut f.stub);
    }

    // Cell (2): daemon-only restart. Shims killed, AppState
    // dropped and reopened on the same home (rehydrate), then
    // relaunch restores the same scope from the durable rows.
    #[tokio::test(flavor = "multi_thread")]
    async fn cell2_daemon_only_restart_restores_each_own_scope() {
        let mut f = fixture(LONG_TTL).await;
        let home = f.home.clone();
        let cwd = f.cwd.clone();
        let (mut a, mut b, ids_a, ids_b) = establish_pair(&mut f.stub, &f.daemon, &cwd);
        a.kill(&mut f.stub);
        b.kill(&mut f.stub);

        f.daemon.restart(&home).await;
        assert_eq!(
            f.daemon.state().restore_status(&ids_a.session).unwrap(),
            RestoreStatus::Live
        );
        assert_eq!(
            f.daemon.state().restore_status(&ids_b.session).unwrap(),
            RestoreStatus::Live
        );

        let mut a2 = f.stub.shim(&A);
        assert_restored_one(&mut a2, &f.daemon, &A, &ids_a, &B, &cwd, "cell2").await;
        let mut b2 = f.stub.shim(&B);
        assert_restored_one(&mut b2, &f.daemon, &B, &ids_b, &A, &cwd, "cell2").await;
        a2.kill(&mut f.stub);
        b2.kill(&mut f.stub);
    }

    // Cell (3): both restart, daemon first. The daemon bounces
    // under the LIVE shims (their next bare learns still land in
    // their own rehydrated targets through the surviving shim
    // processes), then the shims are killed and relaunched into
    // the same restored scope.
    #[tokio::test(flavor = "multi_thread")]
    async fn cell3_both_restart_daemon_first_then_shims() {
        let mut f = fixture(LONG_TTL).await;
        let home = f.home.clone();
        let cwd = f.cwd.clone();
        let (mut a, mut b, ids_a, ids_b) = establish_pair(&mut f.stub, &f.daemon, &cwd);

        f.daemon.restart(&home).await;
        bare_learn_lands(&mut a, &f.daemon, &A, &ids_a, "alpha cell3 live-shim fact").await;
        bare_learn_lands(&mut b, &f.daemon, &B, &ids_b, "beta cell3 live-shim fact").await;
        a.kill(&mut f.stub);
        b.kill(&mut f.stub);

        let mut a2 = f.stub.shim(&A);
        assert_restored_one(&mut a2, &f.daemon, &A, &ids_a, &B, &cwd, "cell3").await;
        let mut b2 = f.stub.shim(&B);
        assert_restored_one(&mut b2, &f.daemon, &B, &ids_b, &A, &cwd, "cell3").await;
        a2.kill(&mut f.stub);
        b2.kill(&mut f.stub);
    }

    // Cell (4): B expired. TTL is one hour; B's durable activity
    // (agent heartbeat AND state write) is backdated two hours
    // while the daemon is down (direct SQL like tests/daemon.rs —
    // the public registry API deliberately never moves activity
    // backwards). On relaunch B reports `restored: expired`
    // LOUDLY (ack + stderr), its scope is cleared, its cursor and
    // subscriptions are retained, A is unaffected, and B's manual
    // re-attach completes the rebuild. B relaunches over
    // `connect` (the shared claim store resumes the same session;
    // connect's first explicit agent attach is where the expired
    // ACK is wire-visible — a shim consumes its own registration
    // ack internally and surfaces the same signal on stderr,
    // covered by item 31's tests).
    #[tokio::test(flavor = "multi_thread")]
    async fn cell4_expired_b_rebuilds_loudly_a_unaffected() {
        let mut f = fixture(3600).await;
        let home = f.home.clone();
        let cwd = f.cwd.clone();
        let (mut a, mut b, ids_a, ids_b) = establish_pair(&mut f.stub, &f.daemon, &cwd);
        a.kill(&mut f.stub);
        b.kill(&mut f.stub);

        f.daemon.stop().await;
        let old = (chrono::Utc::now() - chrono::Duration::hours(2)).to_rfc3339();
        {
            let conn = rusqlite::Connection::open(home.join("registry.sqlite")).unwrap();
            assert_eq!(
                conn.execute(
                    "UPDATE session_state SET updated_at = ?1 WHERE session_id = ?2",
                    rusqlite::params![old, ids_b.session],
                )
                .unwrap(),
                1,
                "backdate B's state write"
            );
            assert_eq!(
                conn.execute(
                    "UPDATE agents SET last_heartbeat_at = ?1 WHERE session_id = ?2",
                    rusqlite::params![old, ids_b.session],
                )
                .unwrap(),
                1,
                "backdate B's heartbeat"
            );
        }
        f.daemon.start_again(&home).await;
        assert_eq!(
            f.daemon.state().restore_status(&ids_b.session).unwrap(),
            RestoreStatus::Expired,
            "precondition: B expired past the small TTL"
        );
        assert_eq!(
            f.daemon.state().restore_status(&ids_a.session).unwrap(),
            RestoreStatus::Live,
            "precondition: A still live"
        );

        // A unaffected: full restored-scope assertions.
        let mut a2 = f.stub.shim(&A);
        assert_restored_one(&mut a2, &f.daemon, &A, &ids_a, &B, &cwd, "cell4").await;

        // B relaunches: expired ack + loud stderr, scope cleared.
        let mut b2 = f.stub.connect(&B);
        let mut lines = init_lines();
        lines.push(call(
            2,
            "attach",
            json!({ "agent": agent_args(&B, &cwd, false) }),
        ));
        let replies = b2.exchange(&lines);
        let (ack, err) = tool_body(&replies[1]);
        assert!(!err, "beta expired registration ack: {ack}");
        assert_eq!(ack["agent"]["restored"], "expired", "{ack}");
        assert_eq!(
            ack["agent"]["agent_id"], ids_b.agent,
            "same agent resumes: {ack}"
        );
        let notice = ack["agent"]["notice"].as_str().expect("loud notice in ack");
        assert!(
            notice.contains("expired") && notice.contains("re-attach"),
            "{notice}"
        );
        assert_eq!(
            ack["write"],
            Value::Null,
            "expired target NOT silently restored: {ack}"
        );
        assert_eq!(ack["attached"], json!([]), "expired scope cleared: {ack}");
        assert_eq!(
            ack["agent"]["subscriptions"],
            json!(B.subs),
            "subs retained in ack: {ack}"
        );
        b2.wait_stderr("expired");
        b2.wait_stderr("re-attach required");
        assert!(
            b2.stderr().contains(&ids_b.session),
            "stderr names B's own session: {:?}",
            b2.stderr()
        );

        // Cursor retained on the rebuilt session seed.
        let s = f.daemon.state().session(&ids_b.session);
        assert_eq!(
            s.cursor_blob.as_deref(),
            Some(ids_b.cursor.as_slice()),
            "cursor retained"
        );
        assert_eq!(s.subscriptions, B.subs, "subs retained in rebuilt seed");
        assert!(
            s.write_target.is_none() && s.attachments.is_empty(),
            "scope cleared in seed"
        );

        // A bare learn is refused — nothing lands in the old brain.
        let replies = b2.exchange(&[call(
            3,
            "learn",
            json!({ "title": "beta expired must not land", "kind": "fact", "body": "x" }),
        )]);
        let (body, err) = tool_body(&replies[0]);
        assert!(err, "expired bare learn must be refused: {body}");
        assert!(
            body["error"].as_str().unwrap().contains("no write target"),
            "{body}"
        );

        // Manual re-attach completes the loud rebuild.
        let replies = b2.exchange(&[call(
            4,
            "attach",
            json!({ "brains": [B.brain], "write": B.brain, "window": B.attach_window,
                    "agent": agent_args(&B, &cwd, true) }),
        )]);
        let (ack, err) = tool_body(&replies[0]);
        assert!(!err, "beta manual re-attach: {ack}");
        assert_eq!(ack["write"], B.brain, "{ack}");
        assert_eq!(ack["attached"], attached_json(&B), "{ack}");
        assert_eq!(ack["agent"]["agent_id"], ids_b.agent, "{ack}");
        bare_learn_lands(&mut b2, &f.daemon, &B, &ids_b, "beta cell4 rebuilt fact").await;
        let s = f.daemon.state().session(&ids_b.session);
        assert_eq!(
            s.window_for(&BrainName::parse(B.brain).unwrap()),
            expected_window(&B),
            "rebuilt window override"
        );
        assert_eq!(
            s.cursor_blob.as_deref(),
            Some(ids_b.cursor.as_slice()),
            "cursor still retained after rebuild"
        );

        // A still writes to its own brain, untouched by B's rebuild.
        bare_learn_lands(&mut a2, &f.daemon, &A, &ids_a, "alpha cell4 still-own fact").await;
        a2.kill(&mut f.stub);
        b2.kill(&mut f.stub);
    }

    /// Cell (5)'s per-relaunch assert: A's restored scope has the
    /// deleted write brain cleared (live ack, write null, bare
    /// learn refused) while the surviving refs-a attachment works.
    fn assert_a_cleared(c: &mut ChildProc, daemon: &Daemon, ids_a: &Ids, cwd: &str) {
        let mut lines = init_lines();
        lines.push(call(
            2,
            "attach",
            json!({ "agent": agent_args(&A, cwd, false) }),
        ));
        let replies = c.exchange(&lines);
        let (ack, err) = tool_body(&replies[1]);
        assert!(!err, "alpha probe ack: {ack}");
        assert_eq!(ack["agent"]["restored"], "live", "{ack}");
        assert_eq!(ack["agent"]["agent_id"], ids_a.agent, "{ack}");
        assert_eq!(
            ack["attached"],
            json!(["refs-a"]),
            "deleted brain swept from scope: {ack}"
        );
        assert_eq!(
            ack["write"],
            Value::Null,
            "deleted target cleared, not resurrected: {ack}"
        );
        let replies = c.exchange(&[
            call(
                3,
                "learn",
                json!({ "title": "alpha must not land", "kind": "fact", "body": "x" }),
            ),
            call(4, "think", json!({ "query": "marlin alpha refs" })),
        ]);
        let (body, err) = tool_body(&replies[0]);
        assert!(err, "bare learn must be refused after delete: {body}");
        assert!(
            body["error"].as_str().unwrap().contains("no write target"),
            "{body}"
        );
        let (found, err) = tool_body(&replies[1]);
        assert!(!err, "surviving attachment still searches: {found}");
        assert_eq!(found["results"][0]["title"], "alpha refs fact", "{found}");
        let s = daemon.state().session(&ids_a.session);
        assert!(s.write_target.is_none(), "durable target stays cleared");
        assert_eq!(
            s.cursor_blob.as_deref(),
            Some(ids_a.cursor.as_slice()),
            "cursor retained through the sweep"
        );
    }

    // Cell (5): A's write brain deleted while A/B are down (an
    // operator shim runs the `delete` tool — the R2 sweep clears
    // the name from every durable session row), then the daemon
    // restarts: A's restored scope has the brain cleared and it
    // never resurrects across a further restart; B is unaffected.
    #[tokio::test(flavor = "multi_thread")]
    async fn cell5_brain_deleted_while_down_stays_cleared() {
        let mut f = fixture(LONG_TTL).await;
        let home = f.home.clone();
        let cwd = f.cwd.clone();
        let (mut a, mut b, ids_a, ids_b) = establish_pair(&mut f.stub, &f.daemon, &cwd);
        a.kill(&mut f.stub);
        b.kill(&mut f.stub);

        let mut ops = f.stub.launch("shim", "ops", "agent-ops", "hs-ops");
        let mut lines = init_lines();
        lines.push(call(
            2,
            "delete",
            json!({ "brain": A.brain, "confirm": A.brain }),
        ));
        let replies = ops.exchange(&lines);
        let (body, err) = tool_body(&replies[1]);
        assert!(!err, "operator delete of {}: {body}", A.brain);
        ops.kill(&mut f.stub);
        assert!(
            !BraindHome::new(&home)
                .brain_dir(&BrainName::parse(A.brain).unwrap())
                .join(brain_store::partition::STATE_DB)
                .is_file(),
            "partition store removed by delete"
        );

        f.daemon.restart(&home).await;

        // B unaffected: full restored-scope assertions.
        let mut b2 = f.stub.shim(&B);
        assert_restored_one(&mut b2, &f.daemon, &B, &ids_b, &A, &cwd, "cell5").await;
        b2.kill(&mut f.stub);

        let mut a2 = f.stub.shim(&A);
        assert_a_cleared(&mut a2, &f.daemon, &ids_a, &cwd);
        a2.kill(&mut f.stub);

        // A further daemon restart must not resurrect it either.
        f.daemon.restart(&home).await;
        let mut a3 = f.stub.shim(&A);
        assert_a_cleared(&mut a3, &f.daemon, &ids_a, &cwd);
        a3.kill(&mut f.stub);
    }

    // ── plan/braind-next item 65 (transport review 472f) ─────────────

    /// B established, killed, and expired past the small TTL while
    /// the daemon is down (cell 4's backdating), daemon back up.
    async fn expired_b(f: &mut Fixture) -> Ids {
        let home = f.home.clone();
        let cwd = f.cwd.clone();
        let (mut b, agent) = establish_one(&mut f.stub, &B, &cwd);
        let ids = resolve_and_seed(&f.daemon, &B, agent);
        b.kill(&mut f.stub);
        f.daemon.stop().await;
        let old = (chrono::Utc::now() - chrono::Duration::hours(2)).to_rfc3339();
        {
            let conn = rusqlite::Connection::open(home.join("registry.sqlite")).unwrap();
            for sql in [
                "UPDATE session_state SET updated_at = ?1 WHERE session_id = ?2",
                "UPDATE agents SET last_heartbeat_at = ?1 WHERE session_id = ?2",
            ] {
                assert_eq!(
                    conn.execute(sql, rusqlite::params![old, ids.session])
                        .unwrap(),
                    1,
                    "{sql}"
                );
            }
        }
        f.daemon.start_again(&home).await;
        assert_eq!(
            f.daemon.state().restore_status(&ids.session).unwrap(),
            RestoreStatus::Expired,
            "precondition: B expired past the small TTL"
        );
        ids
    }

    fn assert_loud_expiry(c: &ChildProc, ids: &Ids, what: &str) {
        let err = c.stderr();
        assert!(
            err.contains("expired") && err.contains("re-attach required"),
            "{what}: a resumed expired session must be loud on stderr: {err:?}"
        );
        assert!(
            err.contains(&ids.session),
            "{what}: names the session: {err:?}"
        );
    }

    // F7: a resumed `connect` session whose scope expired says so
    // BEFORE a bare scope-dependent first call is served.
    #[tokio::test(flavor = "multi_thread")]
    async fn connect_resume_of_expired_session_is_loud_before_a_bare_think() {
        let mut f = fixture(3600).await;
        let ids = expired_b(&mut f).await;
        let mut b2 = f.stub.connect(&B);
        let mut lines = init_lines();
        lines.push(call(2, "think", json!({ "query": "anything at all" })));
        let replies = b2.exchange(&lines);
        assert_eq!(replies.len(), 2, "init + think: {replies:?}");
        assert_loud_expiry(&b2, &ids, "bare think");
        b2.kill(&mut f.stub);
    }

    // F7: the same for a first-call NO-AGENT attach, which would
    // otherwise rebuild fresh scope over the expired one; its reply
    // keeps the legacy `{attached, write}` shape.
    #[tokio::test(flavor = "multi_thread")]
    async fn connect_resume_of_expired_session_is_loud_before_a_no_agent_attach() {
        let mut f = fixture(3600).await;
        let ids = expired_b(&mut f).await;
        let mut b2 = f.stub.connect(&B);
        let mut lines = init_lines();
        lines.push(call(2, "attach", json!({ "brains": [B.brain] })));
        let replies = b2.exchange(&lines);
        let (ack, err) = tool_body(&replies[1]);
        assert!(!err, "no-agent attach: {ack}");
        let mut keys: Vec<&str> = ack
            .as_object()
            .unwrap()
            .keys()
            .map(|k| k.as_str())
            .collect();
        keys.sort_unstable();
        assert_eq!(keys, ["attached", "write"], "legacy shape preserved: {ack}");
        assert_loud_expiry(&b2, &ids, "no-agent attach");
        b2.kill(&mut f.stub);
    }

    // Item 72 (re-review 472f F2): a resumed `connect` whose FIRST
    // call is an agent attach that is REFUSED (it names a brain that
    // no longer exists) used to mark the restore status as sampled
    // before sending, so the refusal said nothing of the expiry and
    // every later bare call proceeded with silently lost scope. The
    // refusal must carry the expiry loudly, and a later bare think
    // must still be loud (the session is still expired: a refused
    // attach changes nothing).
    #[tokio::test(flavor = "multi_thread")]
    async fn connect_resume_of_expired_session_with_refused_first_attach_stays_loud() {
        let mut f = fixture(3600).await;
        let ids = expired_b(&mut f).await;
        let cwd = f.cwd.clone();
        let mut b2 = f.stub.connect(&B);
        let mut lines = init_lines();
        lines.push(call(
            2,
            "attach",
            json!({ "brains": ["deleted-while-offline"],
                    "agent": agent_args(&B, &cwd, true) }),
        ));
        let replies = b2.exchange(&lines);
        let (refusal, err) = tool_body(&replies[1]);
        assert!(err, "the attach of a missing brain is refused: {refusal}");
        assert_loud_expiry(&b2, &ids, "refused first agent attach");
        let notices = |c: &ChildProc| c.stderr().matches("re-attach required").count();
        assert_eq!(notices(&b2), 1, "one notice at the refusal");

        let replies = b2.exchange(&[call(3, "think", json!({ "query": "anything at all" }))]);
        assert_eq!(replies.len(), 1, "{replies:?}");
        assert_eq!(
            notices(&b2),
            2,
            "a later bare think is still loud: {}",
            b2.stderr()
        );
        b2.kill(&mut f.stub);
    }
}
