//! brainctl. Phase 0 stub; subcommands (create/list/status/export/import/
//! journal-verify) are PLAN ticket 1.6 — delegable once brain-core's store
//! lands. brainctl talks to the daemon, never to brain data directly (§6).

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("version") | None => {
            println!("brainctl {} (phase 0 stub)", env!("CARGO_PKG_VERSION"));
        }
        Some(cmd) => {
            eprintln!("brainctl: unknown command {cmd:?} (subcommands land in phase 1)");
            std::process::exit(2);
        }
    }
}
