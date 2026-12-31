//! braind — one binary, subcommands (DESIGN-v1 §8, §12): `serve` (the
//! default) runs the daemon; the rest are tools around it. `corpus import`
//! (gRPC by default, with `--transport http` selectable through soak), `shim` (gRPC) and `connect` (legacy HTTP) are
//! ordinary clients of the running daemon; `migrate` and `reembed` run
//! standalone, holding the home's lock while the daemon is down, with the
//! host's encoders.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use brain_core::BrainName;
use brain_embed::{Embedder, LateInteractionEncoder};
use brain_store::BraindHome;
use braind::config::Config;
use braind::state::AppState;

const USAGE: &str = "\
braind — a host-wide knowledge daemon

USAGE:
  braind [serve]                      run the daemon (MCP over loopback HTTP)
  braind migrate --from <v0-home> [--only <v0-name>]... [--rename <v0>=<v1>]...
                 [--pin <v1-name>]... [--dry-run]
                                      import v0 brains (daemon stopped; --dry-run plans only)
  braind reembed (<brain>... | --all) [--dry-run] [--allow-missing-matrices]
                                      rebuild partitions under the host model (daemon stopped;
                                      --dry-run counts only). A rebuild with any missing vector is
                                      refused; the flag accepts missing ColBERT matrices
  braind index (<brain>... | --all) [--rebuild]  build/refresh the IVF vector index (daemon stopped; BRAIND_ANN=on uses it)
  braind maintain (<brain>... | --all) compact and prune a partition's vector tables, finishing
                                      interrupted writes and hard forgets first (daemon stopped)
  braind backup --repo <checkout> --store <rclone-path>
                                      archive every brain that changed into a git repository, as
                                      Git LFS files kept in the store (runs beside the daemon)
  braind corpus import <path>... --brain <name> [--create] [--description <text>] [--update]
                       [--transport auto|grpc|http] [--remote <url>]
                                      import seed markdown through the running daemon
                                      (auto uses gRPC, and always when a remote is configured;
                                      http targets the local daemon and refuses --remote)
  braind markdown export --brain <name> [--topic <prefix>] [--since <rfc3339>] --out <dir>
                                      export a brain (or topic/window subset) to Markdown
                                      files (standalone read; no daemon needed)
  braind markdown import <path>... --brain <name> [--create] [--description <text>] [--strict]
                       [--transport auto|grpc|http] [--remote <url>]
                                      import exported Markdown through the running daemon's
                                      learn/relearn path; changed-since-export and tombstone
                                      conflicts refuse loudly naming the ref
  braind markdown extract <path> [--enable] [--model <name>] [--revision <rev>]
                                      propose learn-shaped candidates from a document
                                      (off by default, local heuristic only; persists nothing)
  braind connect                      a stdio MCP server relayed to the running daemon, for
                                      clients without a headersHelper (codex, agy)
  braind shim [--remote <url>] [--harness <name>] [--model <name>] [--harness-session <id>]
              [--persona <label>] [--parent-agent-id <id>] [--subscribe <spec>[,<spec>...]]
              [--wake off|seam|on] [--supervise <agy|claude>] [--supervised-program <path>]
                                      a stdio MCP server relayed to the running daemon over
                                      gRPC ([grpc] listener or remote URL; needs the grpc feature);
                                      holds the Session stream for bus digest delivery
  braind hook <event> --harness <name> | braind hook policy
                                      harness hook entry point: always exits 0 (fail-open);
                                      `policy` prints the compiled owner-policy constants
  braind install codex [--hooks] [--stop-hook] [--dry-run] [--force]
                 | --uninstall [--stage 1|2|3] [--offline]
                 | --revert <op> | --abandon <op> | ops-init [--ops-brain <brain>]
                                      install/uninstall/revert codex skills + agent (stage 1),
                                      SessionStart (stage 2) and Stop (stage 3) hooks in $CODEX_HOME
  braind decide --request <file.json|-> [--profile <name> | --profiles <p1,p2,...>]
                                      run a closed-set decision request (stateless, JSON stdout)
  braind verify status                inspect pinned Lean 4 / Lake / Charon / Aeneas toolchain
  braind verify triage --bundle <file.json|-> [--profile <name> | --profiles <p1,p2>]
                                      evaluate a TriageBundleV2 via VERIFY_RUBRIC_V2
  braind verify check <manifest.toml> [--repo-root <dir>] [--jobs <n>] [--refresh | --no-memoize] [--no-partition] [--no-proof-reuse]
                                      check prior audited evidence or replay on a miss
  braind verify replay <manifest.toml> [--repo-root <dir>] [--no-negatives] [--timeout-secs <n>] [--timings]
                       [--jobs <n>] [--refresh | --no-memoize] [--no-partition] [--no-proof-reuse]
                                      use up to n host slots for independent proof modules and mutants (default all idle)
                                      --refresh invalidates and rebuilds matching local results
                                      --no-memoize bypasses persistent caches
                                      --no-partition compiles whole generated Lean modules
                                      --no-proof-reuse rebuilds visited handwritten proofs
                                      --timings reports phase and module costs and split suggestions on stderr
  braind verify freshness --receipt <file.json|-> [--repo-root <dir>] [--require-fresh] [--symbol <rust-symbol>]
                                      check a VerificationReceipt against live files on disk
  braind verify baseline freeze <manifest.toml> [--repo-root <dir>] [--out <file>]
                                      freeze declaration bodies into a spec baseline
  braind verify baseline check --baseline <file> [--repo-root <dir>]
                                      report declarations drifted since the baseline
  braind help | --version

ENVIRONMENT:
  BRAIND_HOME   the home (default ~/.braind): brains/, catalog, config.toml, token
  BRAIND_GRPC_URL
                remote gRPC endpoint override for `shim` and `corpus import` (--remote wins)
  BRAIND_CORPUS_TRANSPORT
                corpus import transport override: auto (default) | grpc | http (--transport wins)
  BRAIND_SHIM_HARNESS / BRAIND_SHIM_MODEL / BRAIND_SHIM_HARNESS_SESSION / BRAIND_SHIM_PERSONA /
  BRAIND_SHIM_CWD / BRAIND_SHIM_PARENT_AGENT_ID / BRAIND_SHIM_SUBSCRIPTIONS (comma-separated)
                shim agent-registration labels (flags win over the environment)
";

/// In a build without the grpc feature `braind shim` refuses loudly,
/// exactly like an explicit `[grpc] enabled = true` in such a build —
/// it is never silently unavailable.
#[cfg(not(feature = "grpc"))]
const SHIM_NEEDS_GRPC: &str = "braind shim needs the grpc front-end but this braind was built \
     without the grpc feature; rebuild with --features grpc or use braind connect";

fn home_path() -> PathBuf {
    std::env::var_os("BRAIND_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("HOME")
                .map(|h| PathBuf::from(h).join(".braind"))
                .unwrap_or_else(|| PathBuf::from(".braind"))
        })
}

fn die(msg: impl std::fmt::Display) -> ! {
    eprintln!("braind: {msg}");
    std::process::exit(2);
}

fn load_config(home: &Path) -> Config {
    Config::load(home).unwrap_or_else(|e| die(format!("invalid config: {e}")))
}

/// The host's encoders: the built-in pinned models, honoring the
/// operator's pin assertions in config.toml (§11) — a mismatch refuses.
#[allow(unused_variables)] // home/config are unused without candle
async fn load_models(
    home: &Path,
    config: &Config,
) -> (Arc<dyn Embedder>, Arc<dyn LateInteractionEncoder>) {
    #[cfg(not(feature = "candle"))]
    {
        die("built without the candle feature — no encoder (§5.1); rebuild with --features candle")
    }
    #[cfg(feature = "candle")]
    {
        let cache_dir = home.join("models");
        // Device: config override, else cuda when compiled in, else cpu —
        // a candle,cuda build must actually use the GPU it was built for.
        let device = config.model.device.clone().or_else(|| {
            if cfg!(feature = "cuda") {
                Some("cuda:0".to_string())
            } else {
                None
            }
        });
        let models = brain_embed::candle_embed::load(&cache_dir, device.as_deref())
            .await
            .unwrap_or_else(|e| die(format!("encoder failed to load: {e}")));
        let id = models.embedder.id();
        let mismatch = [
            config
                .model
                .model
                .as_ref()
                .filter(|m| **m != id.model)
                .map(|m| format!("model {m:?} != {:?}", id.model)),
            config
                .model
                .revision
                .as_ref()
                .filter(|r| **r != id.revision)
                .map(|r| format!("revision {r:?} != {:?}", id.revision)),
            config
                .model
                .dim
                .filter(|d| *d != id.dim)
                .map(|d| format!("dim {d} != {}", id.dim)),
        ];
        if let Some(msg) = mismatch.into_iter().flatten().next() {
            die(format!(
                "config.model does not match the built-in pin ({msg}); fix or remove the assertion"
            ));
        }
        (models.embedder, models.encoder)
    }
}

/// Hold the home's lock: the daemon is the only writer, so a standalone
/// writer must find it stopped.
fn lock(home: &Path) -> std::fs::File {
    braind::acquire_daemon_lock(home).unwrap_or_else(|e| {
        die(format!(
            "{e}\n(is the daemon running? stop it first — this command writes the home directly)"
        ))
    })
}

fn print_json(v: &impl serde::Serialize) {
    println!(
        "{}",
        serde_json::to_string_pretty(v).unwrap_or_else(|e| die(e))
    );
}

/// `--flag value` and repeated flags, over the remaining args.
struct Args {
    rest: Vec<String>,
}

impl Args {
    fn flag(&mut self, name: &str) -> bool {
        let before = self.rest.len();
        self.rest.retain(|a| a != name);
        self.rest.len() != before
    }

    fn values(&mut self, name: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < self.rest.len() {
            if self.rest[i] == name {
                if i + 1 >= self.rest.len() {
                    die(format!("{name} needs a value"));
                }
                out.push(self.rest.remove(i + 1));
                self.rest.remove(i);
            } else {
                i += 1;
            }
        }
        out
    }

    fn value(&mut self, name: &str) -> Option<String> {
        let mut v = self.values(name);
        if v.len() > 1 {
            die(format!("{name} given more than once"));
        }
        v.pop()
    }

    /// Whatever is left must be positional.
    fn positional(self) -> Vec<String> {
        if let Some(f) = self.rest.iter().find(|a| a.starts_with("--")) {
            die(format!("unknown flag {f}\n\n{USAGE}"));
        }
        self.rest
    }
}

#[tokio::main]
async fn main() {
    // `hook` runs before tracing and before Args/die: those exit 2, which a
    // harness reads as "block". The hook always exits 0 and prints nothing
    // to stderr.
    let mut raw = std::env::args().skip(1);
    if raw.next().as_deref() == Some("hook") {
        std::process::exit(braind::hook::run(raw.collect()));
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_target(false)
        .with_writer(std::io::stderr)
        .init();

    let mut argv: Vec<String> = std::env::args().skip(1).collect();
    let command = if argv.is_empty() {
        "serve".to_string()
    } else {
        argv.remove(0)
    };
    let args = Args { rest: argv };
    let home = home_path();
    match command.as_str() {
        "serve" => {
            args.positional();
            serve(home).await
        }
        "migrate" => migrate(home, args).await,
        "reembed" => reembed(home, args).await,
        "index" => index(home, args).await,
        // `braind maintain (<brain>... | --all)`: compact and prune the
        // Lance tables of stopped brains, finishing interrupted writes and
        // hard forgets first.
        "maintain" => {
            let mut args = args;
            let all = args.flag("--all");
            let names = args.positional();
            if all != names.is_empty() {
                die(format!("maintain takes brain names or --all\n\n{USAGE}"));
            }
            let _lock = lock(&home);
            let bh = BraindHome::new(&home);
            let targets: Vec<brain_core::BrainName> = if all {
                brain_store::Catalog::open(&bh.catalog_path())
                    .and_then(|catalog| catalog.list())
                    .unwrap_or_else(|e| die(e))
                    .into_iter()
                    .map(|b| b.name)
                    .collect()
            } else {
                names
                    .iter()
                    .map(|n| brain_core::BrainName::parse(n).unwrap_or_else(|e| die(e)))
                    .collect()
            };
            let mut reports = std::collections::BTreeMap::new();
            for name in &targets {
                let dir = bh.brain_dir(name);
                match brain_store::maintain_at(&bh.brains_dir(), &dir).await {
                    Ok(report) => reports.insert(name.to_string(), report),
                    Err(e) => {
                        print_json(&reports);
                        die(format!("{name}: {e}"))
                    }
                };
            }
            print_json(&reports);
        }
        "backup" => {
            let mut args = args;
            let mut required = |flag: &str| {
                args.value(flag)
                    .unwrap_or_else(|| die(format!("backup needs {flag}\n\n{USAGE}")))
            };
            let options = braind::backup::BackupOptions {
                repo: required("--repo").into(),
                store: required("--store"),
            };
            if let Some(extra) = args.positional().first() {
                die(format!("backup takes no argument {extra:?}\n\n{USAGE}"));
            }
            let report = braind::backup::backup(&BraindHome::new(&home), &options)
                .unwrap_or_else(|e| die(e));
            print_json(&report);
            if !report.failed.is_empty() {
                die(format!("{} brains were not backed up", report.failed.len()));
            }
        }
        "corpus" => corpus(home, args).await,
        "markdown" => markdown(home, args).await,
        "connect" => {
            args.positional();
            connect(home).await
        }
        "shim" => shim(home, args).await,
        "decide" => decide_cli(home, args).await,
        "verify" => verify_cli(home, args).await,
        "install" => braind::install::run(&args.rest)
            .await
            .unwrap_or_else(|e| die(e)),
        "help" | "--help" | "-h" => print!("{USAGE}"),
        "--version" | "-V" => println!("braind {}", env!("CARGO_PKG_VERSION")),
        other => die(format!("unknown command {other:?}\n\n{USAGE}")),
    }
}

async fn serve(home_path: PathBuf) {
    // Lock BEFORE any state opens: open() heals, and a losing second
    // daemon must be rejected before it can touch live data.
    let _lock = braind::acquire_daemon_lock(&home_path).unwrap_or_else(|e| die(e));
    let config = load_config(&home_path);
    let token = braind::ensure_token(&home_path)
        .unwrap_or_else(|e| die(format!("cannot create token: {e}")));
    // One geometry per host (§5.1): the daemon serves the real encoders or
    // does not serve. Test harnesses inject a hash embedder at the library
    // seam; the binary never does.
    let (embedder, encoder) = load_models(&home_path, &config).await;
    let state = AppState::open(
        BraindHome::new(&home_path),
        config.clone(),
        embedder,
        encoder,
    )
    .unwrap_or_else(|e| die(format!("failed to open: {e}")));
    // V1 bind policy: BOTH listeners' resolved addresses are loopback,
    // validated before either accepts a call.
    let mcp_addrs = braind::config::validate_loopback(&config.daemon.bind, config.daemon.port)
        .unwrap_or_else(|e| die(e));
    // Dual-serve (item 5 T1): the gRPC front-end beside /mcp in this ONE
    // process, over the same AppState — never a second writer. Auto
    // (an old config) is on only in a `--features grpc` build; an
    // explicit enabled=true in a build without it dies here, loudly.
    let grpc_on = config
        .grpc_enabled(cfg!(feature = "grpc"))
        .unwrap_or_else(|e| die(e));
    if grpc_on {
        config.grpc.validate().unwrap_or_else(|e| die(e));
        config.grpc.listener_addrs().unwrap_or_else(|e| die(e));
    }
    // Bind the first validated address that binds (a hostname may
    // resolve to several loopback addresses); report the one that won.
    let listener = braind::config::bind_first(&mcp_addrs)
        .await
        .unwrap_or_else(|e| die(e));
    let addr = listener
        .local_addr()
        .unwrap_or_else(|e| die(format!("mcp listener address: {e}")));
    println!(
        "braind {} listening on http://{addr}/mcp (token: {})",
        env!("CARGO_PKG_VERSION"),
        state.home.token_path().display()
    );
    #[cfg(feature = "grpc")]
    let grpc_task = if grpc_on {
        let grpc_addrs = config.grpc.listener_addrs().unwrap_or_else(|e| die(e));
        let grpc_listener = braind::config::bind_first(&grpc_addrs)
            .await
            .unwrap_or_else(|e| die(e));
        let grpc_addr = grpc_listener
            .local_addr()
            .unwrap_or_else(|e| die(format!("grpc listener address: {e}")));
        println!(
            "braind {} listening on grpc://{grpc_addr} (braind.v1, bearer auth)",
            env!("CARGO_PKG_VERSION")
        );
        Some(tokio::spawn(braind::grpc::serve_with_auth(
            state.clone(),
            grpc_listener,
            config.grpc.frame_budget_bytes,
            token.clone(),
        )))
    } else {
        None
    };
    let http = axum::serve(listener, braind::mcp::router(state, token));
    #[cfg(feature = "grpc")]
    {
        match grpc_task {
            Some(mut task) => tokio::select! {
                r = http => r.unwrap_or_else(|e| die(e)),
                r = &mut task => match r {
                    Ok(Ok(())) => die("grpc front-end stopped"),
                    Ok(Err(e)) => die(format!("grpc front-end: {e}")),
                    Err(e) => die(format!("grpc front-end task: {e}")),
                },
            },
            None => http.await.unwrap_or_else(|e| die(e)),
        }
    }
    #[cfg(not(feature = "grpc"))]
    http.await.unwrap_or_else(|e| die(e));
}

async fn migrate(home: PathBuf, mut args: Args) {
    let from = args
        .value("--from")
        .map(PathBuf::from)
        .unwrap_or_else(|| die(format!("migrate needs --from <v0-home>\n\n{USAGE}")));
    let only = args.values("--only");
    let renames = args
        .values("--rename")
        .into_iter()
        .map(|r| match r.split_once('=') {
            Some((a, b)) => (a.to_string(), b.to_string()),
            None => die(format!("--rename takes <v0>=<v1>, got {r:?}")),
        })
        .collect();
    let pins = args.values("--pin");
    let dry_run = args.flag("--dry-run");
    let extra = args.positional();
    if !extra.is_empty() {
        die(format!("unexpected arguments {extra:?}"));
    }
    let same = |a: &Path, b: &Path| a.canonicalize().ok() == b.canonicalize().ok();
    if same(&from, &home) {
        die("the v0 home and the v1 home are the same directory: point BRAIND_HOME at a new v1 home");
    }
    let opts = braind::migrate::MigrateOptions {
        from,
        only,
        renames,
        pin: (!pins.is_empty()).then_some(pins),
        dry_run,
    };
    let config = load_config(&home);
    let reports = if dry_run {
        // A plan touches neither home: it runs against a throwaway one
        // under this host's origin, so it is safe while the daemon runs.
        let scratch = tempfile::tempdir().unwrap_or_else(|e| die(e));
        let placeholder = Arc::new(brain_embed::hash_embed::HashEmbedder::new(8));
        let state = AppState::open(
            BraindHome::new(scratch.path()),
            config,
            placeholder.clone(),
            placeholder,
        )
        .unwrap_or_else(|e| die(e));
        braind::migrate::migrate(&state, &opts).await
    } else {
        let _lock = lock(&home);
        let (embedder, encoder) = load_models(&home, &config).await;
        let state = AppState::open(BraindHome::new(&home), config, embedder, encoder)
            .unwrap_or_else(|e| die(format!("failed to open {}: {e}", home.display())));
        braind::migrate::migrate(&state, &opts).await
    };
    match reports {
        Ok(r) => print_json(&r),
        Err(e) => die(e),
    }
}

async fn reembed(home: PathBuf, mut args: Args) {
    let dry_run = args.flag("--dry-run");
    let all = args.flag("--all");
    let options = braind::reembed::ReembedOptions {
        allow_missing_matrices: args.flag("--allow-missing-matrices"),
    };
    let names = args.positional();
    // Exactly one of: brain names, or --all.
    if all != names.is_empty() {
        die(format!("reembed takes brain names or --all\n\n{USAGE}"));
    }
    // A dry run only reads: no daemon lock, no model load, no AppState.
    if dry_run {
        let bh = BraindHome::new(&home);
        let targets: Vec<BrainName> = if all {
            let catalog = brain_store::Catalog::open(&bh.catalog_path())
                .unwrap_or_else(|e| die(e.to_string()));
            catalog
                .list()
                .unwrap_or_else(|e| die(e.to_string()))
                .into_iter()
                .map(|b| b.name)
                .collect()
        } else {
            names
                .iter()
                .map(|n| BrainName::parse(n).unwrap_or_else(|e| die(e)))
                .collect()
        };
        let mut reports = Vec::new();
        for name in &targets {
            match braind::reembed::reembed_dry_run_at(&bh, name).await {
                Ok(r) => reports.push(r),
                Err(e) => {
                    print_json(&reports);
                    die(e)
                }
            }
        }
        print_json(&reports);
        return;
    }
    let _lock = lock(&home);
    let config = load_config(&home);
    let (embedder, encoder) = load_models(&home, &config).await;
    let state = AppState::open(BraindHome::new(&home), config, embedder, encoder)
        .unwrap_or_else(|e| die(format!("failed to open {}: {e}", home.display())));
    let targets: Vec<BrainName> = if all {
        state
            .catalog
            .list()
            .unwrap_or_else(|e| die(e))
            .into_iter()
            .map(|b| b.name)
            .collect()
    } else {
        names
            .iter()
            .map(|n| BrainName::parse(n).unwrap_or_else(|e| die(e)))
            .collect()
    };
    let mut reports = Vec::new();
    for name in &targets {
        let run = braind::reembed::reembed_with(&state, name, options).await;
        match run {
            Ok(r) => reports.push(r),
            Err(e) => {
                print_json(&reports);
                die(e)
            }
        }
    }
    print_json(&reports);
}

/// M8: build/refresh the IVF index over stored dense vectors
/// (daemon stopped; no models loaded — vectors already exist).
async fn index(home: PathBuf, mut args: Args) {
    let rebuild = args.flag("--rebuild");
    let all = args.flag("--all");
    let names = args.positional();
    if all != names.is_empty() {
        die(format!("index takes brain names or --all\n\n{USAGE}"));
    }
    let _lock = lock(&home);
    let bh = BraindHome::new(&home);
    let targets: Vec<brain_core::BrainName> = if all {
        let catalog =
            brain_store::Catalog::open(&bh.catalog_path()).unwrap_or_else(|e| die(e.to_string()));
        catalog
            .list()
            .unwrap_or_else(|e| die(e.to_string()))
            .into_iter()
            .map(|b| b.name)
            .collect()
    } else {
        names
            .iter()
            .map(|n| brain_core::BrainName::parse(n).unwrap_or_else(|e| die(e)))
            .collect()
    };
    let mut reports = Vec::new();
    for name in &targets {
        match braind::reembed::index_at(&bh, name, rebuild).await {
            Ok(r) => reports.push(r),
            Err(e) => {
                print_json(&reports);
                die(e)
            }
        }
    }
    print_json(&reports);
}

async fn connect(home: PathBuf) {
    let config = load_config(&home);
    // R4: claim the (parent, slot) relaunch key so a relaunched
    // bridge resumes its own session; corpus keeps the plain client.
    let mut client =
        braind::client::McpClient::for_connect(&home, &config).unwrap_or_else(|e| die(e));
    let stdin = tokio::io::BufReader::new(tokio::io::stdin());
    braind::bridge::bridge(&mut client, stdin, tokio::io::stdout())
        .await
        .unwrap_or_else(|e| die(e));
}

/// The gRPC sibling of `connect` (T2a): same stdio MCP role, but the
/// edge is owned by the shim and the calls ride the `[grpc]` listener.
/// Registration labels come from flags over the `BRAIND_SHIM_*` env.
#[cfg(feature = "grpc")]
async fn shim(home: PathBuf, mut args: Args) {
    #[cfg_attr(not(feature = "grpc"), allow(unused_variables))]
    let remote = args.value("--remote");
    let harness = args.value("--harness");
    let model = args.value("--model");
    let harness_session = args.value("--harness-session");
    let persona = args.value("--persona");
    let parent_agent_id = args.value("--parent-agent-id");
    let subscribe = args.value("--subscribe");
    let wake_arg = args.value("--wake");
    let supervise = args.value("--supervise");
    let supervised_program = args.value("--supervised-program");
    let extra = args.positional();
    if !extra.is_empty() {
        die(format!("unexpected arguments {extra:?}"));
    }
    let config = load_config(&home);
    let env_remote = std::env::var("BRAIND_GRPC_URL").ok();
    let (target, is_remote) = config
        .grpc
        .resolve_client_target(remote.as_deref(), env_remote.as_deref())
        .unwrap_or_else(|e| die(e));
    let token = braind::read_token(&home).unwrap_or_else(|e| die(e));
    if is_remote && token.is_none() {
        die(format!(
            "remote gRPC target {target} requires a bearer token at {} \
             (copy the server's ~/.braind/token with mode 0600)",
            home.join("token").display()
        ));
    }
    let mut labels = braind::shim::ShimLabels::from_env();
    if harness.is_some() {
        labels.harness = harness;
    }
    if model.is_some() {
        labels.model = model;
    }
    if harness_session.is_some() {
        labels.harness_session = harness_session;
    }
    if persona.is_some() {
        labels.persona = persona;
    }
    if parent_agent_id.is_some() {
        labels.parent_agent_id = parent_agent_id;
    }
    if let Some(specs) = subscribe {
        labels.subscriptions = specs
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
    }
    // T2c: claim the (parent, slot) relaunch key (item 20, shared
    // with `connect`) so a relaunched shim resumes its own session.
    // T3c: the local stream buffer mirrors the dialed daemon's
    // configured session buffer.
    let wake_mode = match wake_arg.as_deref() {
        Some(v) => braind::config::WakeMode::parse(v).unwrap_or_else(|e| die(e)),
        None => config.bus.wake,
    };
    if let Some(sup) = &supervise {
        if labels.harness.is_none() {
            labels.harness = Some(sup.clone());
        }
    }
    let eager_kind = braind::wake::select_adapter(
        wake_mode,
        labels.harness.as_deref(),
        labels.harness_session.as_deref(),
        supervise.is_some(),
    );
    let mut client = braind::shim::ShimClient::for_shim(&home, target, labels)
        .unwrap_or_else(|e| die(e))
        .with_token(token)
        .unwrap_or_else(|e| die(e))
        .with_stream_buffer_cap(config.grpc.session_buffer_events)
        .with_wake_mode(wake_mode);
    if let Some(sup) = &supervise {
        let program = supervised_program.clone().unwrap_or_else(|| sup.clone());
        client = client.with_supervised_program(program);
    }
    // Eager opt-in (A5): only wake-capable (non-seam) launches register
    // before any tool call, and a down daemon must not kill the MCP
    // server — local methods still answer, registration retries lazily.
    if eager_kind != braind::wake::AdapterKind::Seam {
        if let Err(e) = client.start_eager_wake().await {
            eprintln!("braind shim: eager wake registration failed ({e}); continuing seam-only");
        }
    }
    let stdin = tokio::io::BufReader::new(tokio::io::stdin());
    braind::shim::shim(&mut client, stdin, tokio::io::stdout())
        .await
        .unwrap_or_else(|e| die(e));
}

#[cfg(not(feature = "grpc"))]
#[allow(unused_variables)] // home/args go unused without the feature
async fn shim(home: PathBuf, args: Args) {
    die(SHIM_NEEDS_GRPC)
}

#[cfg(all(test, not(feature = "grpc")))]
mod tests {
    #[test]
    fn non_grpc_shim_refusal_names_the_feature() {
        assert!(
            super::SHIM_NEEDS_GRPC.contains("--features grpc"),
            "{}",
            super::SHIM_NEEDS_GRPC
        );
    }
}

async fn corpus(home: PathBuf, mut args: Args) {
    if args.rest.first().map(String::as_str) != Some("import") {
        die(format!("corpus takes the import subcommand\n\n{USAGE}"));
    }
    args.rest.remove(0);
    let brain = args
        .value("--brain")
        .unwrap_or_else(|| die("corpus import needs --brain <name>"));
    let create = args.flag("--create");
    let update = args.flag("--update");
    let description = args.value("--description");
    #[cfg_attr(not(feature = "grpc"), allow(unused_variables))]
    let remote = args.value("--remote");
    let transport_arg = args
        .value("--transport")
        .or_else(|| std::env::var("BRAIND_CORPUS_TRANSPORT").ok());
    let requested_transport = match transport_arg.as_deref() {
        Some(raw) => braind::corpus::CorpusTransport::parse(raw).unwrap_or_else(|e| die(e)),
        None => braind::corpus::CorpusTransport::Auto,
    };
    let paths: Vec<PathBuf> = args.positional().into_iter().map(PathBuf::from).collect();
    if paths.is_empty() {
        die("corpus import needs at least one file or directory");
    }
    // Evidence names files relative to where the command runs (the repo
    // root, typically), so the hash pins a path a reader can find.
    let root = std::env::current_dir().unwrap_or_else(|e| die(e));
    let files = braind::corpus::collect(&paths).unwrap_or_else(|e| die(e));
    let seeds: Vec<_> = files
        .iter()
        .map(|f| braind::corpus::parse_seed(f, &root).unwrap_or_else(|e| die(e)))
        .collect();
    let config = load_config(&home);
    let env_remote = std::env::var("BRAIND_GRPC_URL").ok();
    let resolved = requested_transport
        .resolve(
            &config,
            cfg!(feature = "grpc"),
            remote.as_deref(),
            env_remote.as_deref(),
        )
        .unwrap_or_else(|e| die(e));
    let opts = braind::corpus::ImportOptions {
        brain,
        create,
        description,
        update,
    };
    let result = match resolved {
        braind::corpus::ResolvedTransport::Grpc => {
            #[cfg(feature = "grpc")]
            {
                let mut client =
                    braind::corpus::GrpcCaller::for_home(&home, &config, remote.as_deref())
                        .unwrap_or_else(|e| die(e));
                braind::corpus::import(&mut client, &seeds, &opts).await
            }
            #[cfg(not(feature = "grpc"))]
            {
                unreachable!("resolve() rejects gRPC without the grpc feature")
            }
        }
        braind::corpus::ResolvedTransport::Http => {
            let mut client =
                braind::client::McpClient::for_home(&home, &config).unwrap_or_else(|e| die(e));
            client.initialize().await.unwrap_or_else(|e| die(e));
            braind::corpus::import(&mut client, &seeds, &opts).await
        }
    };
    match result {
        Ok(r) => print_json(&r),
        Err(e) => die(e),
    }
}

async fn markdown(home: PathBuf, mut args: Args) {
    let sub = args.rest.first().cloned();
    match sub.as_deref() {
        Some("export" | "import" | "extract") => args.rest.remove(0),
        _ => die(format!(
            "markdown takes the export, import, or extract subcommand\n\n{USAGE}"
        )),
    };
    match sub.as_deref().unwrap() {
        "export" => {
            let brain = args
                .value("--brain")
                .unwrap_or_else(|| die("markdown export needs --brain <name>"));
            let topic = args.value("--topic");
            let since = args.value("--since");
            let out = args
                .value("--out")
                .map(PathBuf::from)
                .unwrap_or_else(|| die("markdown export needs --out <dir>"));
            let extra = args.positional();
            if !extra.is_empty() {
                die(format!("unexpected arguments {extra:?}"));
            }
            let name = BrainName::parse(&brain).unwrap_or_else(|e| die(e));
            let records = braind::markdown::export_at(
                &BraindHome::new(&home),
                &name,
                topic.as_deref(),
                since.as_deref(),
            )
            .await
            .unwrap_or_else(|e| die(e));
            std::fs::create_dir_all(&out)
                .unwrap_or_else(|e| die(format!("{}: {e}", out.display())));
            let files = braind::markdown::export_files(&records);
            let mut written = Vec::new();
            for (file, text) in &files {
                std::fs::write(out.join(file), text)
                    .unwrap_or_else(|e| die(format!("{file}: {e}")));
                written.push(file.clone());
            }
            print_json(&serde_json::json!({
                "brain": brain, "exported": written.len(), "files": written,
            }));
        }
        "import" => {
            let brain = args
                .value("--brain")
                .unwrap_or_else(|| die("markdown import needs --brain <name>"));
            let create = args.flag("--create");
            let strict = args.flag("--strict");
            let description = args.value("--description");
            let remote = args.value("--remote");
            let transport_arg = args
                .value("--transport")
                .or_else(|| std::env::var("BRAIND_CORPUS_TRANSPORT").ok());
            let requested = match transport_arg.as_deref() {
                Some(raw) => braind::corpus::CorpusTransport::parse(raw).unwrap_or_else(|e| die(e)),
                None => braind::corpus::CorpusTransport::Auto,
            };
            let paths: Vec<PathBuf> = args.positional().into_iter().map(PathBuf::from).collect();
            if paths.is_empty() {
                die("markdown import needs at least one file or directory");
            }
            let files = braind::markdown::collect_markdown(&paths).unwrap_or_else(|e| die(e));
            let texts: Vec<(String, String)> = files
                .iter()
                .map(|f| {
                    (
                        f.to_string_lossy().to_string(),
                        std::fs::read_to_string(f)
                            .unwrap_or_else(|e| die(format!("{}: {e}", f.display()))),
                    )
                })
                .collect();
            let config = load_config(&home);
            let env_remote = std::env::var("BRAIND_GRPC_URL").ok();
            let resolved = requested
                .resolve(
                    &config,
                    cfg!(feature = "grpc"),
                    remote.as_deref(),
                    env_remote.as_deref(),
                )
                .unwrap_or_else(|e| die(e));
            let opts = braind::markdown::MarkdownImportOptions {
                brain,
                create,
                description,
                strict,
            };
            let result = match resolved {
                braind::corpus::ResolvedTransport::Grpc => {
                    #[cfg(feature = "grpc")]
                    {
                        let mut client =
                            braind::corpus::GrpcCaller::for_home(&home, &config, remote.as_deref())
                                .unwrap_or_else(|e| die(e));
                        braind::markdown::import_markdown(&mut client, &texts, &opts).await
                    }
                    #[cfg(not(feature = "grpc"))]
                    {
                        unreachable!("resolve() rejects gRPC without the grpc feature")
                    }
                }
                braind::corpus::ResolvedTransport::Http => {
                    let mut client = braind::client::McpClient::for_home(&home, &config)
                        .unwrap_or_else(|e| die(e));
                    client.initialize().await.unwrap_or_else(|e| die(e));
                    braind::markdown::import_markdown(&mut client, &texts, &opts).await
                }
            };
            match result {
                Ok(r) => print_json(&r),
                Err(e) => die(e),
            }
        }
        _ => {
            // extract: purely local; persists nothing.
            let enable = args.flag("--enable");
            let model = args
                .value("--model")
                .unwrap_or_else(|| "local-heuristic".to_string());
            let revision = args.value("--revision").unwrap_or_else(|| "v1".to_string());
            let paths = args.positional();
            if paths.len() != 1 {
                die("markdown extract needs exactly one document file");
            }
            let doc =
                braind::markdown::read_document(Path::new(&paths[0])).unwrap_or_else(|e| die(e));
            let cfg = braind::markdown::extraction_config(enable, &model, &revision);
            match brain_core::extract_candidates(&doc, &cfg) {
                Ok(cands) => print_json(&serde_json::json!({
                    "candidates": cands,
                    "persisted": 0,
                    "note": "proposals only — persist with an explicit learn per candidate",
                })),
                Err(e) => die(e.to_string()),
            }
        }
    }
}

fn read_json_input(path: &str, label: &str) -> String {
    if path == "-" {
        use std::io::Read as _;
        let mut buf = String::new();
        std::io::stdin()
            .read_to_string(&mut buf)
            .unwrap_or_else(|e| die(format!("{label}: failed reading stdin: {e}")));
        buf
    } else {
        std::fs::read_to_string(path).unwrap_or_else(|e| die(format!("{label}: {path}: {e}")))
    }
}

async fn decide_cli(home: PathBuf, mut args: Args) {
    let request_path = args
        .value("--request")
        .unwrap_or_else(|| die(format!("decide needs --request <file.json|->\n\n{USAGE}")));
    let profile = args.value("--profile");
    let profiles_csv = args.value("--profiles");
    if profile.is_some() && profiles_csv.is_some() {
        die("decide accepts either --profile or --profiles, not both");
    }
    let extra = args.positional();
    if !extra.is_empty() {
        die(format!("unexpected arguments {extra:?}"));
    }
    let raw = read_json_input(&request_path, "decide --request");
    let req: brain_decide::DecisionRequest =
        serde_json::from_str(&raw).unwrap_or_else(|e| die(format!("invalid DecisionRequest: {e}")));
    let config = load_config(&home);
    let registry = brain_decide::DecisionRegistry::from_config(&config.decide, Some(&home))
        .unwrap_or_else(|e| die(format!("[decide] {e}")));
    if let Some(csv) = profiles_csv {
        let profiles: Vec<String> = csv.split(',').map(|s| s.trim().to_string()).collect();
        let multi = registry
            .decide_many(&profiles, &req)
            .await
            .unwrap_or_else(|e| die(e.to_string()));
        print_json(&multi);
        return;
    }
    let provider = registry
        .get(profile.as_deref())
        .unwrap_or_else(|e| die(e.to_string()));
    let resp = provider
        .decide(&req)
        .await
        .unwrap_or_else(|e| die(e.to_string()));
    print_json(&resp);
}

fn validate_manifest_arg(manifest: &str, repo_root: &Path) -> Result<(), String> {
    let mp = Path::new(manifest);
    let file_name = mp
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("manifest {manifest:?} must be a valid UTF-8 .toml filename"))?;
    if file_name.len() <= ".toml".len() || !file_name.ends_with(".toml") {
        return Err(format!(
            "manifest {manifest:?} must end in .toml with a non-empty stem"
        ));
    }
    let check_rel = |rel: &str| {
        brain_core::standards::format_proof_ref(rel, "Probe", "000000")
            .map(|_| ())
            .map_err(|e| {
                format!(
                    "manifest relative path {rel:?} violates reserved proof-reference grammar: {e}"
                )
            })
    };
    if !mp.is_absolute() {
        return check_rel(manifest);
    }
    let rel_opt = match (std::fs::canonicalize(repo_root), std::fs::canonicalize(mp)) {
        (Ok(root), Ok(abs_m)) => abs_m.strip_prefix(&root).ok().map(Path::to_path_buf),
        (Ok(root), Err(_)) => mp
            .strip_prefix(repo_root)
            .or_else(|_| mp.strip_prefix(&root))
            .ok()
            .map(Path::to_path_buf),
        (Err(_), _) => mp.strip_prefix(repo_root).ok().map(Path::to_path_buf),
    };
    if let Some(rel) = rel_opt {
        let rel_str = rel
            .to_str()
            .ok_or_else(|| format!("manifest {manifest:?} must be valid UTF-8"))?;
        return check_rel(rel_str);
    }
    Ok(())
}

async fn verify_cli(home: PathBuf, mut args: Args) {
    let sub = args.rest.first().cloned();
    match sub.as_deref() {
        Some("status" | "triage" | "replay" | "check" | "freshness" | "baseline") => {
            args.rest.remove(0);
        }
        _ => die(format!(
            "verify takes status | triage | replay | check | freshness | baseline\n\n{USAGE}"
        )),
    }
    let config = load_config(&home);
    let (prove_cfg, prove_cfg_path) =
        brain_verify::ProveRsConfig::load(&home).unwrap_or_else(|e| die(e.to_string()));
    let coord_dir = brain_decide::resolve_coord_dir(prove_cfg.coord_dir.as_deref())
        .unwrap_or_else(|e| die(format!("[coord] {e}")));
    match sub.as_deref().unwrap() {
        "status" => {
            let extra = args.positional();
            if !extra.is_empty() {
                die(format!("unexpected arguments {extra:?}"));
            }
            let status = brain_verify::toolchain_status(
                prove_cfg
                    .data_dir
                    .as_deref()
                    .or(config.verify.data_dir.as_deref()),
            );
            print_json(&status);
        }
        "triage" => {
            let bundle_path = args
                .value("--bundle")
                .unwrap_or_else(|| die("verify triage needs --bundle <file.json|->"));
            let profile = args.value("--profile");
            let profiles_csv = args.value("--profiles");
            if profile.is_some() && profiles_csv.is_some() {
                die("verify triage accepts either --profile or --profiles, not both");
            }
            let extra = args.positional();
            if !extra.is_empty() {
                die(format!("unexpected arguments {extra:?}"));
            }
            let raw = read_json_input(&bundle_path, "verify triage --bundle");
            let input: brain_verify::TriageInputV2 = serde_json::from_str(&raw)
                .unwrap_or_else(|e| die(format!("invalid TriageInputV2: {e}")));
            let bundle = input
                .into_bundle(&prove_cfg)
                .unwrap_or_else(|e| die(e.to_string()));
            let registry = brain_decide::DecisionRegistry::from_config(&config.decide, Some(&home))
                .unwrap_or_else(|e| die(format!("[decide] {e}")));
            let selected = if let Some(csv) = profiles_csv {
                let profiles: Vec<String> = csv.split(',').map(|s| s.trim().to_string()).collect();
                brain_decide::validate_profile_list(&profiles)
                    .unwrap_or_else(|e| die(e.to_string()));
                let mut out = Vec::with_capacity(profiles.len());
                for p in &profiles {
                    out.push(
                        registry
                            .get(Some(p.as_str()))
                            .unwrap_or_else(|e| die(e.to_string())),
                    );
                }
                out
            } else {
                vec![registry
                    .get(profile.as_deref())
                    .unwrap_or_else(|e| die(e.to_string()))]
            };
            let receipt = brain_verify::triage_v2(selected, &bundle)
                .await
                .unwrap_or_else(|e| die(e.to_string()));
            print_json(&receipt);
        }
        command @ ("replay" | "check") => {
            let check = command == "check";
            let timings = args.flag("--timings");
            let repo_root = args
                .value("--repo-root")
                .map(PathBuf::from)
                .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|e| die(e)));
            let canon_root = brain_verify::validate_trusted_repo_root(&repo_root, &prove_cfg)
                .unwrap_or_else(|e| die(e.to_string()));
            let no_negatives = args.flag("--no-negatives");
            let partition_generated = !args.flag("--no-partition");
            let reuse_proofs = !args.flag("--no-proof-reuse");
            let jobs = args.value("--jobs").map(|raw| {
                raw.parse::<std::num::NonZeroUsize>().unwrap_or_else(|_| {
                    die(format!("--jobs needs a positive integer, got {raw:?}"))
                })
            });
            let memoize = !args.flag("--no-memoize");
            let refresh = args.flag("--refresh");
            if !memoize && refresh {
                die("--refresh conflicts with --no-memoize");
            }
            let timeout_secs = prove_cfg
                .resolve_replay_timeout_secs(args.value("--timeout-secs").map(|raw| {
                    raw.parse::<u64>()
                        .unwrap_or_else(|_| die(format!("invalid --timeout-secs {raw:?}")))
                }))
                .unwrap_or_else(|e| die(e.to_string()));
            let pos = args.positional();
            if pos.len() != 1 {
                die(format!(
                    "verify {command} needs exactly one <manifest.toml>"
                ));
            }
            let manifest_path = PathBuf::from(&pos[0]);
            validate_manifest_arg(&pos[0], &canon_root).unwrap_or_else(|e| die(e));
            let opts = brain_verify::ReplayOptions {
                run_negatives: !no_negatives,
                partition_generated,
                reuse_proofs,
                timeout_secs,
                memory_mib: prove_cfg.memory_mib,
                data_dir: prove_cfg
                    .data_dir
                    .clone()
                    .or_else(|| config.verify.data_dir.clone()),
            };
            let (receipt, profile) = brain_verify::LocalReplay {
                config: &prove_cfg,
                config_path: &prove_cfg_path,
                coord: &coord_dir,
                jobs,
                memoize,
                refresh,
            }
            .run(&manifest_path, &canon_root, &opts, check)
            .unwrap_or_else(|e| die(e.to_string()));
            if timings {
                eprintln!("{}", serde_json::json!(profile));
            } else if !check {
                if let Some(hint) = &profile.refactor_hint {
                    eprintln!("{hint}");
                }
            }
            let mut out = brain_verify::receipt_with_proof_evidence(
                &receipt,
                brain_core::standards::format_proof_ref,
            )
            .unwrap_or_else(|e| die(e));
            if check {
                out = serde_json::json!({"profile": profile, "receipt": out});
            }
            print_json(&out);
        }
        "freshness" => {
            let require_fresh = args.flag("--require-fresh");
            let symbol = args.value("--symbol");
            let receipt_path = args
                .value("--receipt")
                .unwrap_or_else(|| die("verify freshness needs --receipt <file.json|->"));
            let repo_root = args
                .value("--repo-root")
                .map(PathBuf::from)
                .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|e| die(e)));
            let canon_root = brain_verify::validate_trusted_repo_root(&repo_root, &prove_cfg)
                .unwrap_or_else(|e| die(e.to_string()));
            let extra = args.positional();
            if !extra.is_empty() {
                die(format!("unexpected arguments {extra:?}"));
            }
            let raw = read_json_input(&receipt_path, "verify freshness --receipt");
            // Both replay and check output can flow directly into freshness.
            let mut input: serde_json::Value = serde_json::from_str(&raw)
                .unwrap_or_else(|e| die(format!("invalid receipt JSON: {e}")));
            if input.get("schema").is_none() && input.get("profile").is_some() {
                input = input["receipt"].take();
            }
            let receipt: brain_verify::VerificationReceipt = serde_json::from_value(input)
                .unwrap_or_else(|e| die(format!("invalid VerificationReceipt: {e}")));
            let report = brain_verify::check_receipt_freshness_on_disk(&receipt, &canon_root)
                .unwrap_or_else(|e| die(e.to_string()));
            let output = report
                .with_impact(&receipt, &canon_root, symbol.as_deref())
                .unwrap_or_else(|e| die(e.to_string()));
            print_json(&output);
            if require_fresh && !report.fresh {
                std::process::exit(1);
            }
        }
        "baseline" => {
            let verb = args.rest.first().cloned().unwrap_or_default();
            if verb != "freeze" && verb != "check" {
                die("verify baseline takes freeze <manifest.toml> [--out <file>] | check --baseline <file> [--repo-root <dir>]");
            }
            args.rest.remove(0);
            let repo_root = args
                .value("--repo-root")
                .map(PathBuf::from)
                .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|e| die(e)));
            let canon_root = brain_verify::validate_trusted_repo_root(&repo_root, &prove_cfg)
                .unwrap_or_else(|e| die(e.to_string()));
            match verb.as_str() {
                "freeze" => {
                    let out_path = args.value("--out");
                    let pos = args.positional();
                    if pos.len() != 1 {
                        die("verify baseline freeze needs exactly one <manifest.toml>");
                    }
                    validate_manifest_arg(&pos[0], &canon_root).unwrap_or_else(|e| die(e));
                    let baseline =
                        brain_verify::freeze_manifest_baseline(Path::new(&pos[0]), &canon_root)
                            .unwrap_or_else(|e| die(e.to_string()));
                    let out = serde_json::to_string_pretty(&baseline).unwrap_or_else(|e| die(e));
                    if let Some(path) = out_path {
                        std::fs::write(&path, format!("{out}\n")).unwrap_or_else(|e| die(e));
                    } else {
                        println!("{out}");
                    }
                }
                "check" => {
                    let baseline_path = args
                        .value("--baseline")
                        .unwrap_or_else(|| die("verify baseline check needs --baseline <file>"));
                    let extra = args.positional();
                    if !extra.is_empty() {
                        die(format!("unexpected arguments {extra:?}"));
                    }
                    let baseline = brain_verify::load_baseline_file(Path::new(&baseline_path))
                        .unwrap_or_else(|e| die(e.to_string()));
                    let report = brain_verify::check_manifest_baseline(&canon_root, &baseline)
                        .unwrap_or_else(|e| die(e.to_string()));
                    print_json(&report);
                    if !report.clean {
                        die(format!(
                            "spec baseline drift: {} changed, {} added, {} removed, {} modules-missing, {} reordered, {} module-blind (review required)",
                            report.changed.len(),
                            report.added.len(),
                            report.removed.len(),
                            report.missing_modules.len(),
                            report.order_changed.len(),
                            report.module_changed.len()
                        ));
                    }
                }
                _ => unreachable!(),
            }
        }
        _ => unreachable!(),
    }
}
