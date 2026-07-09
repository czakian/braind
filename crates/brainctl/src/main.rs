//! brainctl (PLAN 1.6): brain CRUD, learn/show round-trip, export/import,
//! journal verification. v0 operates directly on the brains root
//! (`$BRAIND_HOME/brains`, default `~/.braind/brains`); once the daemon
//! serves MCP (Phase 3) this becomes a client of it (§6).

use std::net::ToSocketAddrs;
use std::path::PathBuf;
use std::process::ExitCode;

use brain_core::brain::BrainRegistry;
use brain_core::config::{BrainScope, Config};
use brain_core::export::{
    default_export_dir, export_brain, import_brain, verify_journal, Audience, ExportOptions,
    ImportMode, Layout, TierFilter,
};
use brain_core::journal::{Actor, Op};
use brain_core::record::{Kind, Origin, Record};
use brain_core::store::Snapshot;
use chrono::Utc;

fn usage() -> &'static str {
    "brainctl <command>\n\
     \n\
     commands:\n\
       create <name> [--scope global|project|plan] [--parent <brain>]\n\
       list\n\
       status <brain>\n\
       learn <brain> <title> <body> [--kind <kind>]\n\
       show <brain> <record-id>\n\
       forget <brain> <record-id>\n\
       export <brain> [--out <dir>] [--audience host|repo] [--tier seed] [--layout jsonl|split]\n\
       import <brain> <export-dir> [--mode merge|replace|reconcile]\n\
       journal-verify <brain>\n\
       version"
}

fn braind_home() -> PathBuf {
    std::env::var_os("BRAIND_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("HOME")
                .map(|h| PathBuf::from(h).join(".braind"))
                .unwrap_or_else(|| PathBuf::from(".braind"))
        })
}

fn brains_root() -> PathBuf {
    braind_home().join("brains")
}

fn actor() -> Actor {
    Actor {
        host: hostname(),
        session: None,
        agent: "brainctl".into(),
        job: None,
    }
}

fn origin() -> Origin {
    Origin {
        host: hostname(),
        agent: "brainctl".into(),
        session: None,
        job: None,
    }
}

fn hostname() -> String {
    if let Ok(h) = std::env::var("HOSTNAME") {
        return h;
    }
    // systemd/cron don't export $HOSTNAME; on Linux the kernel publishes it
    // here, so daemon-adjacent writes still carry a real host.
    if let Ok(h) = std::fs::read_to_string("/proc/sys/kernel/hostname") {
        let h = h.trim();
        if !h.is_empty() {
            return h.to_string();
        }
    }
    "localhost".into()
}

/// Usage errors (missing args, bad flag values) exit 2, matching the
/// unknown-command path; runtime errors exit 1.
fn usage_error(msg: &str) -> ! {
    eprintln!("brainctl: {msg}");
    std::process::exit(2);
}

/// Fetch a required positional arg or die with a usage hint.
fn need<'a>(args: &'a [String], i: usize, hint: &str) -> &'a str {
    args.get(i)
        .map(String::as_str)
        .unwrap_or_else(|| usage_error(&format!("missing argument\nusage: brainctl {hint}")))
}

/// Reject an unrecognised value for an enum-valued flag.
fn bad_value(flag: &str, got: &str, valid: &str) -> ! {
    usage_error(&format!(
        "unknown value {got:?} for {flag} (valid: {valid})"
    ))
}

fn flag(args: &[String], name: &str) -> Option<String> {
    let i = args.iter().position(|a| a == name)?;
    match args.get(i + 1) {
        Some(v) => Some(v.clone()),
        // A trailing valueless flag would otherwise silently fall back to the
        // default as if the flag were absent.
        None => usage_error(&format!("{name} requires a value")),
    }
}

/// v0 brainctl writes directly to the file store, but the daemon is the single
/// writer (§6 MRSW): a direct mutation while the daemon is up races it —
/// `FileStore::persist` renames a whole-snapshot over the live file, so the
/// last writer silently discards the other's records. Refuse the write rather
/// than corrupt. Reads (list/show/status/export/journal-verify) are of
/// atomically-committed snapshots and stay allowed.
///
/// The daemon's listen address is whatever its own config says, so read the
/// same `config.toml` rather than assume the default — a daemon on a custom
/// port or bind must still be detected.
fn refuse_if_daemon_running() -> brain_core::Result<()> {
    let config = std::fs::read_to_string(braind_home().join("config.toml"))
        .ok()
        .and_then(|s| Config::from_toml(&s).ok())
        .unwrap_or_default();
    let port = config.daemon.port;
    // A wildcard bind is reachable on loopback; probe both families for an IPv6
    // wildcard, since the listener may be v6-only ([::1]) or dual-stack.
    let hosts: Vec<&str> = match config.daemon.bind.as_str() {
        "0.0.0.0" => vec!["127.0.0.1"],
        "::" | "[::]" | "::0" => vec!["::1", "127.0.0.1"],
        b => vec![b],
    };
    let reachable = hosts.iter().any(|h| {
        // Strip any brackets a bracketed IPv6 literal ([::1]) already carries,
        // then re-add exactly one pair for IPv6 so we never emit [[::1]].
        let h = h.trim_start_matches('[').trim_end_matches(']');
        let target = if h.contains(':') {
            format!("[{h}]:{port}")
        } else {
            format!("{h}:{port}")
        };
        target.to_socket_addrs().into_iter().flatten().any(|sa| {
            std::net::TcpStream::connect_timeout(&sa, std::time::Duration::from_millis(200)).is_ok()
        })
    });
    if reachable {
        return Err(brain_core::BrainError::InvalidConfig(format!(
            "the braind daemon is listening on {}:{port} — brainctl writes directly to the store and would race it (§6 MRSW). Use the MCP/HTTP API (e.g. knowledge-sync) or stop the daemon first.",
            config.daemon.bind
        )));
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    match rt.block_on(run(args)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("brainctl: {e}");
            ExitCode::from(1)
        }
    }
}

async fn run(args: Vec<String>) -> brain_core::Result<()> {
    let cmd = args.first().map(String::as_str).unwrap_or("help");
    match cmd {
        "version" => {
            println!("brainctl {}", env!("CARGO_PKG_VERSION"));
        }
        "help" | "--help" | "-h" => println!("{}", usage()),
        "create" => {
            refuse_if_daemon_running()?;
            let name = need(&args, 1, "create <name>");
            let scope = match flag(&args, "--scope").as_deref() {
                None | Some("global") => BrainScope::Global,
                Some("project") => BrainScope::Project,
                Some("plan") => BrainScope::Plan,
                Some(s) => bad_value("--scope", s, "global|project|plan"),
            };
            let reg = BrainRegistry::open(brains_root()).await?;
            reg.create(name, scope, flag(&args, "--parent")).await?;
            println!("created brain {name}");
        }
        "list" => {
            let reg = BrainRegistry::open(brains_root()).await?;
            for name in reg.list().await {
                let brain = reg.get(&name).await?;
                let snap = brain.snapshot().await?;
                let all = snap.scan().await?;
                let live = all.iter().filter(|r| !r.tombstone).count();
                println!(
                    "{name}\t{:?}\t{live} live / {} total\tv{}",
                    brain.config.scope,
                    all.len(),
                    brain.version().await
                );
            }
        }
        "status" => {
            let name = need(&args, 1, "status <brain>");
            let reg = BrainRegistry::open(brains_root()).await?;
            let brain = reg.get(name).await?;
            let snap = brain.snapshot().await?;
            let all = snap.scan().await?;
            let (seq, hash) = brain.journal_head().await;
            println!("brain: {name} ({:?})", brain.config.scope);
            println!(
                "records: {} ({} tombstoned)",
                all.len(),
                all.iter().filter(|r| r.tombstone).count()
            );
            println!(
                "needs_evidence: {}",
                all.iter().filter(|r| r.needs_evidence).count()
            );
            println!("store version: {}", brain.version().await);
            println!("journal head: seq {} {}", seq - 1, hash);
            let mut by_kind = std::collections::BTreeMap::new();
            for r in &all {
                *by_kind.entry(format!("{:?}", r.kind)).or_insert(0usize) += 1;
            }
            for (k, n) in by_kind {
                println!("  {k}: {n}");
            }
        }
        "learn" => {
            refuse_if_daemon_running()?;
            let name = need(&args, 1, "learn <brain> <title> <body>");
            let title = need(&args, 2, "learn <brain> <title> <body>");
            let body = need(&args, 3, "learn <brain> <title> <body>");
            let kind = match flag(&args, "--kind").as_deref() {
                None | Some("fact") => Kind::Fact,
                Some("procedure") => Kind::Procedure,
                Some("insight") => Kind::Insight,
                Some("decision") => Kind::Decision,
                Some("metric") => Kind::Metric,
                Some("episode") => Kind::Episode,
                Some(k) => bad_value(
                    "--kind",
                    k,
                    "fact|procedure|insight|decision|metric|episode",
                ),
            };
            let reg = BrainRegistry::open(brains_root()).await?;
            let brain = reg.get(name).await?;
            let record = Record::new(name, kind, title, body, vec![], 0.7, origin(), Utc::now());
            let id = record.id;
            brain
                .apply(Op::Learn, actor(), None, record, Utc::now())
                .await?;
            println!("{id}");
        }
        "show" => {
            let name = need(&args, 1, "show <brain> <record-id>");
            let id_arg = need(&args, 2, "show <brain> <record-id>");
            let id: brain_core::record::RecordId = id_arg
                .parse()
                .map_err(|_| brain_core::BrainError::InvalidRecordRef(id_arg.to_string()))?;
            let reg = BrainRegistry::open(brains_root()).await?;
            let brain = reg.get(name).await?;
            match brain.get(id).await? {
                Some(r) => println!("{}", serde_json::to_string_pretty(&r)?),
                None => return Err(brain_core::BrainError::RecordNotFound(id)),
            }
        }
        "forget" => {
            refuse_if_daemon_running()?;
            let name = need(&args, 1, "forget <brain> <record-id>");
            let id_arg = need(&args, 2, "forget <brain> <record-id>");
            let id: brain_core::record::RecordId = id_arg
                .parse()
                .map_err(|_| brain_core::BrainError::InvalidRecordRef(id_arg.to_string()))?;
            let reg = BrainRegistry::open(brains_root()).await?;
            let brain = reg.get(name).await?;
            let mut r = brain
                .get(id)
                .await?
                .ok_or(brain_core::BrainError::RecordNotFound(id))?;
            r.tombstone = true;
            r.updated_at = Utc::now();
            brain
                .apply(Op::Forget, actor(), None, r, Utc::now())
                .await?;
            println!("tombstoned {id}");
        }
        "export" => {
            let name = need(&args, 1, "export <brain>");
            let reg = BrainRegistry::open(brains_root()).await?;
            let brain = reg.get(name).await?;
            let out = flag(&args, "--out")
                .map(PathBuf::from)
                .unwrap_or_else(|| default_export_dir(&brain));
            let opts = ExportOptions {
                audience: match flag(&args, "--audience").as_deref() {
                    None | Some("host") => Audience::Host,
                    Some("repo") => Audience::Repo,
                    Some(a) => bad_value("--audience", a, "host|repo"),
                },
                tier: match flag(&args, "--tier").as_deref() {
                    None => TierFilter::All,
                    Some("seed") => TierFilter::SeedOnly,
                    Some(t) => bad_value("--tier", t, "seed"),
                },
                host: hostname(),
                layout: match flag(&args, "--layout").as_deref() {
                    None | Some("jsonl") => Layout::Jsonl,
                    Some("split") => Layout::Split,
                    Some(l) => bad_value("--layout", l, "jsonl|split"),
                },
            };
            let manifest = export_brain(&brain, &out, &opts).await?;
            println!(
                "exported {} records ({} tombstones) to {}",
                manifest.record_count,
                manifest.tombstone_count,
                out.display()
            );
        }
        "import" => {
            refuse_if_daemon_running()?;
            let name = need(&args, 1, "import <brain> <export-dir>");
            let dir = PathBuf::from(need(&args, 2, "import <brain> <export-dir>"));
            let mode = match flag(&args, "--mode").as_deref() {
                None | Some("merge") => ImportMode::Merge,
                Some("replace") => ImportMode::Replace,
                Some("reconcile") => ImportMode::Reconcile,
                Some(m) => bad_value("--mode", m, "merge|replace|reconcile"),
            };
            let reg = BrainRegistry::open(brains_root()).await?;
            let brain = reg.get(name).await?;
            let rep = import_brain(&brain, &dir, mode, actor()).await?;
            println!(
                "imported: {} added, {} updated, {} tombstoned, {} skipped",
                rep.added, rep.updated, rep.tombstoned, rep.skipped
            );
        }
        "journal-verify" => {
            let name = need(&args, 1, "journal-verify <brain>");
            let n = verify_journal(&brains_root().join(name))?;
            println!("journal ok: {n} entries, hash chain verified");
        }
        other => {
            eprintln!("brainctl: unknown command {other:?}\n\n{}", usage());
            std::process::exit(2);
        }
    }
    Ok(())
}
