//! `braind install <harness>`: ordinary CLI installers for a harness's
//! config home. Failures are plain `Err(message)` strings the binary turns
//! into a non-zero exit with an actionable message.

pub mod codex;
mod hooks;

/// Dispatch `braind install <harness> ...`.
pub fn run(args: &[String]) -> Result<(), String> {
    match args.first().map(String::as_str) {
        Some("codex") => codex::run(&args[1..]),
        Some(other) => Err(format!("unknown install target {other:?} (known: codex)")),
        None => Err("install needs a target (known: codex)".into()),
    }
}
