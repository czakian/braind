//! `codex-matched`: the Rust runner for the matched Codex firing eval
//! (evals/firing-baseline/codex-matched; plan/braind-hooks item 50, part 1).
//!
//! ```text
//! codex-matched prepare --scratch DIR [--pin F] [--agents-file F] [--skills-dir D]
//!                       [--extra-config F]... [--arm LABEL]
//! codex-matched fingerprint DIR     # the pinned tree fingerprint, as JSON
//! codex-matched task-manifest       # regenerate tasks-manifest.json from the tasks tree
//! ```
//!
//! No model is launched by anything here. Refusals and IO errors exit non-zero
//! with an actionable message.

mod fingerprint;
mod pin;
mod prepare;
mod tasks;

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    match run(std::env::args().skip(1).collect()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("codex-matched: {e}");
            ExitCode::from(2)
        }
    }
}

fn run(args: Vec<String>) -> Result<(), String> {
    match args.first().map(String::as_str) {
        Some("prepare") => {
            let args = parse_prepare(&args[1..])?;
            let env = prepare::Env::from_process()?;
            let codex_home = prepare::run(&args, &env, &tasks::default_matched_dir())?;
            println!("prepared CODEX_HOME={}", codex_home.display());
            Ok(())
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
                Ok(())
            }
            _ => Err("usage: codex-matched fingerprint DIR".into()),
        },
        Some("task-manifest") if args.len() == 1 => {
            let doc = tasks::generate_manifest(&tasks::default_matched_dir())?;
            println!(
                "{}",
                serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?
            );
            Ok(())
        }
        _ => Err(
            "usage: codex-matched prepare --scratch DIR [--pin F] [--agents-file F] \
                  [--skills-dir D] [--extra-config F]... [--arm LABEL] | fingerprint DIR | task-manifest"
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
