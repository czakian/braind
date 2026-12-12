//! `knowledge-sync export|add` — see `braind::knowledge_sync`.
use brain_core::BrainName;
use brain_store::BraindHome;
use braind::knowledge_sync;
use std::path::PathBuf;

const USAGE: &str = "\
knowledge-sync — write daemon brains to a braind-knowledge checkout

USAGE:
  knowledge-sync export [--brain <name>] [--out <knowledge-root>] [--home <braind-home>]
                        export one brain (or all brains) with audience=repo
  knowledge-sync add <name> [--out <knowledge-root>] [--home <braind-home>]
                        create brains/<name>/ from the daemon brain of that name

ENV: BRAIND_HOME (default ~/.braind); --out defaults to ./braind-knowledge
";

fn die(m: impl std::fmt::Display) -> ! {
    eprintln!("knowledge-sync: {m}");
    std::process::exit(2);
}
fn val(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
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
