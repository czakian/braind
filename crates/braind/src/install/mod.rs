//! `braind install <harness>`: ordinary CLI installers for a harness's
//! config home. Failures are plain `Err(message)` strings the binary turns
//! into a non-zero exit with an actionable message.

pub mod codex;
mod hooks;
pub mod ops;

/// Dispatch `braind install <harness> ...`.
pub async fn run(args: &[String]) -> Result<(), String> {
    match args.first().map(String::as_str) {
        Some("codex") => codex::run(&args[1..]).await,
        Some("ops-init") => ops::ops_init(&args[1..]).await,
        Some(other) => Err(format!(
            "unknown install target {other:?} (known: codex, ops-init)"
        )),
        None => Err("install needs a target (known: codex, ops-init)".into()),
    }
}
