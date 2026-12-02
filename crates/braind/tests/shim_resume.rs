//! `braind shim` parent-key session resume (T2c, plan/braind-next
//! item 29): the shim resolves item 20's relaunch key — (parent pid,
//! parent start time, `BRAIND_CONNECT_SLOT` default `main`) — through
//! the SAME client claim store as `braind connect`, so a relaunched
//! shim under one parent stub presents its own stored session again
//! and its daemon-side attach scope/write target (R2-durable) carries
//! a bare learn with no injected session ids. One LIVE bridge per
//! key: a second live shim on the same slot starts fresh loudly and
//! never overwrites the owner's stored session. The daemon here is
//! the library seam (hash embedder, dual HTTP + gRPC over one
//! AppState) because the real binary's `serve` needs the pinned
//! models; every shim/connect under test is the REAL binary spawned
//! by a parent stub, exactly like item 20's bridge tests.

#[cfg(feature = "grpc")]
mod grpc_tests {
    use std::path::Path;
    use std::sync::Arc;

    use brain_embed::hash_embed::HashEmbedder;
    use brain_store::BraindHome;
    use braind::config::Config;
    use braind::grpc::serve_with;
    use braind::state::AppState;
    use serde_json::{json, Value};

    const TOKEN: &str = "test-token";
    const BUDGET: usize = 64 * 1024;

    /// A dual-transport daemon over one AppState: the HTTP `/mcp`
    /// endpoint `braind connect` children dial and the gRPC
    /// front-end `braind shim` children dial, on fixed ephemeral
    /// ports a children-visible config file names. `restart` drops
    /// the state and reopens the same home (R2 rehydrate) on the
    /// same ports.
    struct Daemon {
        config: Config,
        state: Option<Arc<AppState>>,
        tasks: Vec<tokio::task::JoinHandle<()>>,
    }

    impl Daemon {
        async fn start(home: &Path) -> Daemon {
            let http = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let grpc = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let mut config = Config::default();
            config.origin.user = Some("tester".into());
            config.origin.host = Some("testhost".into());
            config.daemon.bind = "127.0.0.1".into();
            config.daemon.port = http.local_addr().unwrap().port();
            config.grpc.bind = "127.0.0.1".into();
            config.grpc.port = grpc.local_addr().unwrap().port();
            // The config FILE the real children read (main loads
            // `config.toml` from BRAIND_HOME), plus the connect token.
            std::fs::write(
                home.join("config.toml"),
                format!(
                    "[daemon]\nbind = \"127.0.0.1\"\nport = {}\n\n\
                     [grpc]\nbind = \"127.0.0.1\"\nport = {}\n\n\
                     [origin]\nuser = \"tester\"\nhost = \"testhost\"\n",
                    config.daemon.port, config.grpc.port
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

        /// Stop both front-ends, drop all in-memory state, and
        /// reopen the same home on the same ports — a daemon
        /// restart, so only R2-durable session state survives.
        async fn restart(&mut self, home: &Path) {
            for t in self.tasks.drain(..) {
                t.abort();
                let _ = t.await;
            }
            self.state = None;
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
    }

    impl Drop for Daemon {
        fn drop(&mut self) {
            for t in self.tasks.drain(..) {
                t.abort();
            }
        }
    }

    /// One parent stub process: every child it launches shares THIS
    /// parent (pid + start time) — the relaunch key's left half —
    /// while the command (`shim`/`connect`) and slot vary per
    /// launch. Launch lines ride the stub's stdin:
    /// `cmd slot fifo out err pidfile`; slot `__unset__` launches
    /// with `BRAIND_CONNECT_SLOT` removed (the `main` default).
    struct ParentStub {
        child: std::process::Child,
        stdin: std::process::ChildStdin,
        dir: std::path::PathBuf,
        n: usize,
    }

    /// One live (or killed) bridge/shim process under the stub.
    struct ChildProc {
        pid: u32,
        writer: Option<std::fs::File>,
        out: std::path::PathBuf,
        err: std::path::PathBuf,
        read: usize,
    }

    impl ParentStub {
        fn start(home: &Path) -> ParentStub {
            use std::process::{Command, Stdio};
            let dir = home.join("stub");
            std::fs::create_dir_all(&dir).unwrap();
            let script = dir.join("stub.sh");
            std::fs::write(
                &script,
                "#!/bin/sh\n\
                 while IFS=' ' read -r cmd slot fifo out err pidfile; do\n\
                 if [ \"$cmd\" = reap ]; then wait \"$slot\" 2>/dev/null; continue; fi\n\
                 [ -z \"$cmd\" ] && continue\n\
                 if [ \"$slot\" = __unset__ ]; then\n\
                 env -u BRAIND_CONNECT_SLOT BRAIND_HOME=\"$2\" BRAIND_SHIM_HARNESS=muse-test \"$1\" \"$cmd\" <\"$fifo\" >\"$out\" 2>\"$err\" &\n\
                 else\n\
                 BRAIND_HOME=\"$2\" BRAIND_CONNECT_SLOT=\"$slot\" BRAIND_SHIM_HARNESS=muse-test \"$1\" \"$cmd\" <\"$fifo\" >\"$out\" 2>\"$err\" &\n\
                 fi\n\
                 echo $! > \"$pidfile\"\n\
                 done\n",
            )
            .unwrap();
            let mut child = Command::new("/bin/sh")
                .arg(&script)
                .arg(env!("CARGO_BIN_EXE_braind"))
                .arg(home)
                // Children inherit the stub's env: never let an outer
                // BRAIND_CONNECT_SLOT leak into the `__unset__` case
                // (env -u handles it too — belt and braces).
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

        fn launch(&mut self, cmd: &str, slot: &str) -> ChildProc {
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
                "{cmd} {slot} {} {} {} {}",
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

        fn shim(&mut self, slot: &str) -> ChildProc {
            self.launch("shim", slot)
        }

        fn connect(&mut self, slot: &str) -> ChildProc {
            self.launch("connect", slot)
        }

        /// Have the stub (the child's actual parent) reap it: after
        /// this, `/proc/<pid>` must be gone, not merely a zombie.
        fn reap(&mut self, pid: u32) {
            use std::io::Write as _;
            writeln!(self.stdin, "reap {pid} - - - -").unwrap();
            self.stdin.flush().unwrap();
        }
    }

    impl Drop for ParentStub {
        fn drop(&mut self) {
            let _ = self.child.kill();
        }
    }

    /// Wait until `pid` is dead: gone from `/proc`, or (with
    /// `zombie_is_dead`) a zombie — state Z has released its fds,
    /// the claim flock included. Any other observation error is
    /// surfaced, never read as proof of death.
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

        /// SIGKILL the child and PROVE that is what killed it: the
        /// fifo writer (its stdin) stays open until death is
        /// confirmed, so the graceful EOF exit cannot be what
        /// released the claim flock.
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

    fn attach_and_learn(c: &mut ChildProc, brain: &str, title: &str) {
        let mut lines = init_lines();
        lines.push(call(
            2,
            "attach",
            json!({ "brains": [brain], "create": true, "write": brain,
                    "description": format!("{brain} test brain") }),
        ));
        lines.push(call(
            3,
            "learn",
            json!({ "title": title, "kind": "fact", "body": "pre-kill write" }),
        ));
        let replies = c.exchange(&lines);
        assert_eq!(replies[0]["result"]["serverInfo"]["name"], "braind");
        assert!(!tool_body(&replies[1]).1, "attach: {}", replies[1]);
        let (body, err) = tool_body(&replies[2]);
        assert!(!err, "learn: {body}");
        assert!(
            body.to_string().contains(brain),
            "ack names {brain}: {body}"
        );
    }

    fn bare_learn(c: &mut ChildProc, title: &str) -> (Value, bool) {
        let mut lines = init_lines();
        lines.push(call(
            2,
            "learn",
            json!({ "title": title, "kind": "fact", "body": "post-relaunch write" }),
        ));
        let replies = c.exchange(&lines);
        tool_body(&replies[1])
    }

    // (a) Two REAL `braind shim` processes under ONE parent with
    // DISTINCT slots restore their OWN write targets across
    // kill+relaunch — relaunch key from item 20, no daemon session
    // ids injected anywhere by the test.
    #[tokio::test(flavor = "multi_thread")]
    async fn distinct_slots_under_one_parent_restore_their_own_targets() {
        let home = tempfile::tempdir().unwrap();
        let _daemon = Daemon::start(home.path()).await;
        let mut stub = ParentStub::start(home.path());

        let mut a = stub.shim("alpha");
        attach_and_learn(&mut a, "notes-a", "alpha before kill");
        let mut b = stub.shim("beta");
        attach_and_learn(&mut b, "notes-b", "beta before kill");
        a.kill(&mut stub);
        b.kill(&mut stub);

        // Relaunch under the SAME parent stub, same slots: a bare
        // learn (no `brain`) lands only if that slot's own session
        // resumed — the shim re-registers agent-only and must not
        // re-send the attach brains or reset scope.
        let mut a2 = stub.shim("alpha");
        let (body, err) = bare_learn(&mut a2, "alpha after relaunch");
        assert!(!err, "alpha relaunch must restore its target: {body}");
        assert!(
            body.to_string().contains("notes-a"),
            "alpha resumed into notes-a, not cross-restored: {body}"
        );
        assert!(
            a2.stderr().contains("resuming session"),
            "relaunch resumes loudly on stderr: {:?}",
            a2.stderr()
        );
        let mut b2 = stub.shim("beta");
        let (body, err) = bare_learn(&mut b2, "beta after relaunch");
        assert!(!err, "beta relaunch must restore its target: {body}");
        assert!(
            body.to_string().contains("notes-b"),
            "beta resumed into notes-b, not cross-restored: {body}"
        );
        a2.kill(&mut stub);
        b2.kill(&mut stub);
    }

    // (b) ONE live bridge per key: a second LIVE shim on the same
    // (parent, slot) starts fresh LOUDLY (stderr names the collision
    // before/independently of any call), its bare learn is refused
    // (no cross-restore), and it never overwrites the owner's
    // stored session — after both die, relaunch resumes the OWNER.
    #[tokio::test(flavor = "multi_thread")]
    async fn same_slot_second_live_shim_starts_fresh_loudly() {
        let home = tempfile::tempdir().unwrap();
        let _daemon = Daemon::start(home.path()).await;
        let mut stub = ParentStub::start(home.path());

        let mut a = stub.shim("dup");
        let mut lines = init_lines();
        lines.push(call(
            2,
            "attach",
            json!({ "brains": ["notes-dup"], "create": true, "write": "notes-dup",
                    "description": "dup test brain" }),
        ));
        let replies = a.exchange(&lines);
        assert!(!tool_body(&replies[1]).1, "attach: {}", replies[1]);

        // Second live shim, same slot: fresh loudly, no write target.
        let mut b = stub.shim("dup");
        let (body, err) = bare_learn(&mut b, "collision write");
        assert!(err, "collision shim must NOT inherit the target: {body}");
        assert!(
            body["error"].as_str().unwrap().contains("no write target"),
            "{body}"
        );
        let stderr = b.stderr();
        assert!(
            stderr.contains("fresh")
                && stderr.contains("dup")
                && (stderr.contains("claimed") || stderr.contains("collision")),
            "collision must be LOUD on stderr naming the slot/key: {stderr:?}"
        );

        // The first shim is untouched and still owns its target.
        let replies = a.exchange(&[call(
            9,
            "learn",
            json!({ "title": "owner still writes", "kind": "fact", "body": "x" }),
        )]);
        let (body, err) = tool_body(&replies[0]);
        assert!(!err, "original shim keeps its session: {body}");
        b.kill(&mut stub);
        a.kill(&mut stub);

        // After both die, relaunch resumes the ORIGINAL session (the
        // collision shim never overwrote the stored claim).
        let mut c = stub.shim("dup");
        let (body, err) = bare_learn(&mut c, "resumed owner writes");
        assert!(!err, "relaunch resumes the original session: {body}");
        assert!(body.to_string().contains("notes-dup"), "{body}");
        c.kill(&mut stub);
    }

    // (c) A daemon restart between kill and relaunch still restores:
    // the stored key (client claim) composes with R2 rehydrate
    // (daemon state dropped and reopened from the same home).
    #[tokio::test(flavor = "multi_thread")]
    async fn daemon_restart_between_kill_and_relaunch_still_restores() {
        let home = tempfile::tempdir().unwrap();
        let mut daemon = Daemon::start(home.path()).await;
        let mut stub = ParentStub::start(home.path());

        let mut a = stub.shim("survivor");
        attach_and_learn(&mut a, "notes-keep", "before daemon restart");
        a.kill(&mut stub);

        daemon.restart(home.path()).await;

        let mut a2 = stub.shim("survivor");
        let (body, err) = bare_learn(&mut a2, "after daemon restart");
        assert!(
            !err,
            "relaunch after daemon restart must restore its target: {body}"
        );
        assert!(body.to_string().contains("notes-keep"), "{body}");
        a2.kill(&mut stub);
    }

    // (d) Slot env unset defaults `main`, and transports interop on
    // the one key: a connect process (slot unset) attaches a write
    // target, dies, a shim (slot unset) resumes the SAME session and
    // writes bare into it, dies, and a connect resumes it again —
    // one stored session under the shared claim store throughout,
    // proving shim and connect resolve the same key the same way.
    #[tokio::test(flavor = "multi_thread")]
    async fn unset_slot_defaults_main_and_interoperates_with_connect() {
        let home = tempfile::tempdir().unwrap();
        let _daemon = Daemon::start(home.path()).await;
        let mut stub = ParentStub::start(home.path());

        let mut c1 = stub.connect("__unset__");
        attach_and_learn(&mut c1, "notes-main", "connect before kill");
        c1.kill(&mut stub);

        let mut s = stub.shim("__unset__");
        let (body, err) = bare_learn(&mut s, "shim resumes connect session");
        assert!(
            !err,
            "shim must resume the connect session under the default slot: {body}"
        );
        assert!(body.to_string().contains("notes-main"), "{body}");
        s.kill(&mut stub);

        let mut c2 = stub.connect("__unset__");
        let (body, err) = bare_learn(&mut c2, "connect resumes shim session");
        assert!(
            !err,
            "connect must resume the session the shim held: {body}"
        );
        assert!(body.to_string().contains("notes-main"), "{body}");
        c2.kill(&mut stub);

        // One key, one store: shim and connect shared the claim
        // store under the defaulted `main` slot rather than each
        // minting its own mapping.
        let connect_dir = home.path().join("connect");
        let stores: Vec<_> = std::fs::read_dir(&connect_dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|x| x == "session"))
            .collect();
        assert_eq!(stores.len(), 1, "one stored session in {connect_dir:?}");
    }
}
