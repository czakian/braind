//! `knowledge-sync export|add` — see `braind::knowledge_sync`.
use brain_core::BrainName;
use brain_store::BraindHome;
use braind::knowledge_sync;
use std::path::PathBuf;

const USAGE: &str = "\
knowledge-sync — write daemon brains to a braind-knowledge checkout

USAGE:
  knowledge-sync export [--brain <name>] [--out <knowledge-root>] [--home <braind-home>]
                        export one tracked brain (or all tracked brains), audience=repo
  knowledge-sync add <name> [--out <knowledge-root>] [--home <braind-home>]
                        start tracking brains/<name>/ from the daemon brain of that name

ENV: BRAIND_HOME (default ~/.braind); --out defaults to ./braind-knowledge
";

fn die(m: impl std::fmt::Display) -> ! {
    eprintln!("knowledge-sync: {m}");
    std::process::exit(2);
}
fn val(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}
fn validate(args: &[String]) {
    const FLAGS: [&str; 3] = ["--brain", "--out", "--home"];
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "--help" || a == "-h" {
            println!("{USAGE}");
            std::process::exit(0);
        } else if FLAGS.contains(&a.as_str()) {
            match args.get(i + 1) {
                Some(v) if !v.starts_with("--") => i += 2,
                _ => die(format!("{a} needs a value\n{USAGE}")),
            }
        } else if a.starts_with("--") {
            die(format!("unknown flag {a}\n{USAGE}"));
        } else {
            i += 1;
        }
    }
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    validate(&args);
    let home = val(&args, "--home")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("BRAIND_HOME").map(PathBuf::from))
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".braind")
        });
    let out = val(&args, "--out")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("braind-knowledge"));
    let home_ref = BraindHome::new(&home);
    let result = match args.first().map(String::as_str) {
        Some("export") => {
            if let Some(b) = val(&args, "--brain") {
                let n = BrainName::parse(&b).unwrap_or_else(|e| die(e));
                knowledge_sync::export_brain_at(&home_ref, &n, &out)
                    .await
                    .map(|r| vec![r])
            } else {
                knowledge_sync::export_all_at(&home_ref, &out).await
            }
        }
        Some("add") => {
            let name = args
                .get(1)
                .filter(|s| !s.starts_with("--"))
                .unwrap_or_else(|| die(format!("add needs <name>\n{USAGE}")));
            let n = BrainName::parse(name).unwrap_or_else(|e| die(e));
            knowledge_sync::export_brain_at(&home_ref, &n, &out)
                .await
                .map(|r| vec![r])
        }
        _ => die(USAGE),
    };
    match result {
        Ok(reports) => println!("{}", serde_json::to_string_pretty(&reports).unwrap()),
        Err(e) => die(e),
    }
}
