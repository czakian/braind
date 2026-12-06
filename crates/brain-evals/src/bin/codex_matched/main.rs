//! `codex-matched`: the Rust runner for the matched Codex firing eval
//! (evals/firing-baseline/codex-matched; plan/braind-hooks item 50, part 1).
//!
//! ```text
//! codex-matched prepare --scratch DIR [--pin F] [--agents-file F] [--skills-dir D]
//!                       [--extra-config F]... [--arm LABEL]
//! codex-matched fingerprint DIR     # the pinned tree fingerprint, as JSON
//! codex-matched task-manifest       # regenerate tasks-manifest.json from the tasks tree
//! codex-matched execute --scratch DIR [--codex-bin P] [--braind-bin B] [--pin F]
//!                       [--task-timeout SECS] [--hook-stage] [--stop-hook] [--bypass-hook-trust]
//! codex-matched report --scratch DIR
//! codex-matched golden-ownership [--parked DIR]   # the ten parked BEFORE rollouts map 10/10
//! codex-matched observe --rollout R --producer <label>=<command> [--producer ...]
//! ```
//!
//! Only `execute` launches the codex binary it is given. Refusals and IO errors exit non-zero
//! with an actionable message.

mod execute;
mod fingerprint;
mod hookstage;
mod observe;
mod pin;
mod prepare;
mod probe;
mod report;
mod rollout;
mod tasks;

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    match run(std::env::args().skip(1).collect()) {
        Ok(true) => ExitCode::SUCCESS,
        // `execute` finished and wrote results.json, but the arm is not valid.
        Ok(false) => ExitCode::from(3),
        Err(e) => {
            eprintln!("codex-matched: {e}");
            ExitCode::from(2)
        }
    }
}

fn run(args: Vec<String>) -> Result<bool, String> {
    match args.first().map(String::as_str) {
        Some("prepare") => {
            let args = parse_prepare(&args[1..])?;
            let env = prepare::Env::from_process()?;
            let codex_home = prepare::run(&args, &env, &tasks::default_matched_dir())?;
            println!("prepared CODEX_HOME={}", codex_home.display());
            Ok(true)
        }
        Some("fingerprint") => match &args[1..] {
            [dir] => {
                let fp = fingerprint::fingerprint_tree(&PathBuf::from(dir))?;
                let out = serde_json::json!({
                    "file_count": fp.files.len(),
                    "aggregate_sha256": fp.aggregate,
                    "files": fp.files,
                });
                println!(
                    "{}",
                    serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?
                );
                Ok(true)
            }
            _ => Err("usage: codex-matched fingerprint DIR".into()),
        },
        Some("task-manifest") if args.len() == 1 => {
            let doc = tasks::generate_manifest(&tasks::default_matched_dir())?;
            println!(
                "{}",
                serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?
            );
            Ok(true)
        }
        Some("execute") => execute::run(&parse_execute(&args[1..])?),
        Some("report") => {
            let scratch = scratch_only(&args[1..], "report")?;
            println!("wrote {}", report::run(&scratch)?.display());
            Ok(true)
        }
        Some("golden-ownership") => {
            let parked = match &args[1..] {
                [] => PathBuf::from(std::env::var("HOME").map_err(|_| "HOME is not set")?)
                    .join(".local/share/braind-parked/codex-before-item21"),
                [flag, dir] if flag == "--parked" => PathBuf::from(dir),
                _ => return Err("usage: codex-matched golden-ownership [--parked DIR]".into()),
            };
            let n = rollout::golden(&parked, &tasks::default_matched_dir())?;
            println!("golden ownership: {n}/10");
            Ok(true)
        }
        Some("observe") => {
            println!("{}", observe::run(&parse_observe(&args[1..])?)?);
            Ok(true)
        }
        _ => Err(
            "usage: codex-matched prepare --scratch DIR [--pin F] [--agents-file F] \
                  [--skills-dir D] [--extra-config F]... [--arm LABEL] | fingerprint DIR | \
                  task-manifest | execute --scratch DIR [--codex-bin P] [--braind-bin B] [--pin F] \
                  [--task-timeout SECS] [--hook-stage] [--stop-hook] [--bypass-hook-trust] | report --scratch DIR | \
                  golden-ownership [--parked DIR] | observe --rollout R --producer LABEL=CMD..."
                .into(),
        ),
    }
}

fn parse_prepare(args: &[String]) -> Result<prepare::Args, String> {
    let mut out = prepare::Args::default();
    let mut scratch = None;
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let mut value = || {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{flag} needs a value"))
        };
        match flag.as_str() {
            "--scratch" => scratch = Some(PathBuf::from(value()?)),
            "--pin" => out.pin = Some(PathBuf::from(value()?)),
            "--agents-file" => out.agents_file = Some(PathBuf::from(value()?)),
            "--skills-dir" => out.skills_dir = Some(PathBuf::from(value()?)),
            "--extra-config" => out.extra_config.push(PathBuf::from(value()?)),
            "--arm" => out.arm = Some(value()?),
            other => return Err(format!("unknown prepare argument {other:?}")),
        }
    }
    out.scratch = scratch.ok_or("prepare requires --scratch DIR")?;
    Ok(out)
}

fn scratch_only(args: &[String], verb: &str) -> Result<PathBuf, String> {
    match args {
        [flag, dir] if flag == "--scratch" => Ok(PathBuf::from(dir)),
        _ => Err(format!("usage: codex-matched {verb} --scratch DIR")),
    }
}

fn parse_execute(args: &[String]) -> Result<execute::Args, String> {
    let mut out = execute::Args {
        scratch: PathBuf::new(),
        codex_bin: PathBuf::from("codex"),
        braind_bin: None,
        pin: None,
        task_timeout: 900,
        hook_stage: false,
        stop_hook: false,
        bypass_hook_trust: false,
    };
    let mut scratch = None;
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let mut value = || {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{flag} needs a value"))
        };
        match flag.as_str() {
            "--scratch" => scratch = Some(PathBuf::from(value()?)),
            "--codex-bin" => out.codex_bin = PathBuf::from(value()?),
            "--braind-bin" => out.braind_bin = Some(PathBuf::from(value()?)),
            "--pin" => out.pin = Some(PathBuf::from(value()?)),
            "--task-timeout" => {
                out.task_timeout = value()?
                    .parse()
                    .map_err(|_| "--task-timeout needs whole seconds".to_string())?
            }
            "--hook-stage" => out.hook_stage = true,
            "--stop-hook" => out.stop_hook = true,
            "--bypass-hook-trust" => out.bypass_hook_trust = true,
            other => return Err(format!("unknown execute argument {other:?}")),
        }
    }
    out.scratch = scratch.ok_or("execute requires --scratch DIR")?;
    Ok(out)
}

fn parse_observe(args: &[String]) -> Result<observe::Args, String> {
    let mut rollout = None;
    let mut producers = Vec::new();
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let mut value = || {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{flag} needs a value"))
        };
        match flag.as_str() {
            "--rollout" => rollout = Some(PathBuf::from(value()?)),
            "--producer" => {
                let spec = value()?;
                let (label, cmd) = spec
                    .split_once('=')
                    .filter(|(l, c)| !l.is_empty() && !c.trim().is_empty())
                    .ok_or_else(|| format!("--producer needs LABEL=COMMAND, got {spec:?}"))?;
                producers.push((label.to_string(), cmd.to_string()));
            }
            other => return Err(format!("unknown observe argument {other:?}")),
        }
    }
    Ok(observe::Args {
        rollout: rollout.ok_or("observe requires --rollout R")?,
        producers,
    })
}
