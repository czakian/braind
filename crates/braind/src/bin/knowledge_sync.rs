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

struct Parsed {
    sub: String,
    brain: Option<String>,
    out: Option<String>,
    home: Option<String>,
    positional: Vec<String>,
}

/// Sequential strict parse: unknown `-` flags, duplicate flags,
/// `--brain` on `add`, and wrong positional counts all exit 2 —
/// never silently fall through to `export_all_at`.
fn parse(args: &[String]) -> Parsed {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{USAGE}");
        std::process::exit(0);
    }
    let Some(sub) = args.first().cloned() else {
        die(USAGE);
    };
    if sub != "export" && sub != "add" {
        die(USAGE);
    }
    let mut p = Parsed {
        sub,
        brain: None,
        out: None,
        home: None,
        positional: Vec::new(),
    };
    let mut i = 1;
    while i < args.len() {
        let a = &args[i];
        if a == "--brain" || a == "--out" || a == "--home" {
            let slot = match a.as_str() {
                "--brain" => &mut p.brain,
                "--out" => &mut p.out,
                _ => &mut p.home,
            };
            if slot.is_some() {
                die(format!("duplicate flag {a}\n{USAGE}"));
            }
            match args.get(i + 1) {
                Some(v) if !v.starts_with('-') => {
                    *slot = Some(v.clone());
                    i += 2;
                }
                _ => die(format!("{a} needs a value\n{USAGE}")),
            }
        } else if a.starts_with('-') {
            die(format!("unknown flag {a}\n{USAGE}"));
        } else {
            p.positional.push(a.clone());
            i += 1;
        }
    }
    if p.sub == "add" && p.brain.is_some() {
        die(format!(
            "--brain is not valid for add; use add <name>\n{USAGE}"
        ));
    }
    let want = if p.sub == "export" { 0 } else { 1 };
    if p.positional.len() != want {
        die(format!(
            "{} expects {want} positional argument(s), got {:?}\n{USAGE}",
            p.sub, p.positional
        ));
    }
    p
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let parsed = parse(&args);
    let home = parsed
        .home
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("BRAIND_HOME").map(PathBuf::from))
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".braind")
        });
    let out = parsed
        .out
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("braind-knowledge"));
    let home_ref = BraindHome::new(&home);
    let result = match parsed.sub.as_str() {
        "export" => {
            if let Some(b) = &parsed.brain {
                let n = BrainName::parse(b).unwrap_or_else(|e| die(e));
                knowledge_sync::export_brain_at(&home_ref, &n, &out)
                    .await
                    .map(|r| vec![r])
            } else {
                knowledge_sync::export_all_at(&home_ref, &out)
                    .await
                    .map(|all| {
                        for w in &all.warnings {
                            eprintln!("knowledge-sync: warning: {w}");
                        }
                        all.reports
                    })
            }
        }
        "add" => {
            let name = &parsed.positional[0];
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
