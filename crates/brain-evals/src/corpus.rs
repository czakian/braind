//! Corpus loader: parse skills/*.md and personas/**/*.md into Records (§2.10).

use std::collections::HashMap;
use std::path::Path;

use brain_core::record::{Kind, Origin, Record};
use chrono::Utc;

pub struct CorpusEntry {
    pub stem: String,
    pub record: Record,
}

/// stem → title, built from parsed frontmatter.
pub type StemTitleMap = HashMap<String, String>;

/// Parse YAML frontmatter between the first two `---` lines.
/// Returns (title, kind_str, body).
fn parse_frontmatter(src: &str) -> (String, String, String) {
    let mut lines = src.lines();
    if lines.next() != Some("---") {
        return (String::new(), String::new(), src.to_string());
    }
    let mut fm_lines = Vec::new();
    let mut rest_start = None;
    for (i, line) in src.lines().enumerate().skip(1) {
        if line == "---" {
            rest_start = Some(i + 1);
            break;
        }
        fm_lines.push(line);
    }

    let mut title = String::new();
    let mut kind = String::new();
    for line in &fm_lines {
        if let Some(v) = line.strip_prefix("title:") {
            title = v.trim().trim_matches('"').to_string();
        } else if let Some(v) = line.strip_prefix("kind:") {
            kind = v.trim().trim_matches('"').to_string();
        }
    }

    let body = if let Some(start) = rest_start {
        src.lines().skip(start).collect::<Vec<_>>().join("\n")
    } else {
        String::new()
    };

    (title, kind, body)
}

fn kind_from_str(s: &str) -> Kind {
    match s {
        "skill" => Kind::Skill,
        "persona" => Kind::Persona,
        _ => Kind::Source,
    }
}

fn origin() -> Origin {
    Origin {
        host: "eval".into(),
        agent: "brain-evals".into(),
        session: None,
        job: None,
    }
}

fn load_file(path: &Path) -> Option<CorpusEntry> {
    let stem = path.file_stem()?.to_string_lossy().to_string();
    if stem == "README" {
        return None;
    }
    let src = std::fs::read_to_string(path).ok()?;
    let (title, kind_str, body) = parse_frontmatter(&src);
    if title.is_empty() {
        return None;
    }
    let kind = kind_from_str(&kind_str);
    let record = Record::new(
        "eval",
        kind,
        &title,
        body,
        vec![],
        0.8,
        origin(),
        Utc::now(),
    );
    Some(CorpusEntry { stem, record })
}

/// Load all corpus files; return entries and stem→title map.
pub fn load_corpus(root: &Path) -> (Vec<CorpusEntry>, StemTitleMap) {
    let mut entries = Vec::new();

    // skills/*.md (non-recursive)
    let skills_dir = root.join("skills");
    if let Ok(rd) = std::fs::read_dir(&skills_dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().map(|x| x == "md").unwrap_or(false) {
                if let Some(entry) = load_file(&p) {
                    entries.push(entry);
                }
            }
        }
    }

    // skills/jobs/*.md
    let jobs_dir = skills_dir.join("jobs");
    if let Ok(rd) = std::fs::read_dir(&jobs_dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().map(|x| x == "md").unwrap_or(false) {
                if let Some(entry) = load_file(&p) {
                    entries.push(entry);
                }
            }
        }
    }

    // personas/**/*.md (one level of subdirs)
    let personas_dir = root.join("personas");
    if let Ok(rd) = std::fs::read_dir(&personas_dir) {
        for e in rd.flatten() {
            let sub = e.path();
            if sub.is_dir() {
                if let Ok(rd2) = std::fs::read_dir(&sub) {
                    for e2 in rd2.flatten() {
                        let p = e2.path();
                        if p.extension().map(|x| x == "md").unwrap_or(false) {
                            if let Some(entry) = load_file(&p) {
                                entries.push(entry);
                            }
                        }
                    }
                }
            }
        }
    }

    // Stems and titles are the join keys between graded queries and retrieved
    // envelopes; a duplicate on either side silently misattributes grades
    // (last-wins), so refuse the corpus instead.
    let mut title_map = StemTitleMap::new();
    let mut title_owners: HashMap<String, String> = HashMap::new();
    for e in &entries {
        if let Some(prev) = title_map.insert(e.stem.clone(), e.record.title.clone()) {
            eprintln!(
                "brain-evals: duplicate corpus stem {:?} (titles {prev:?} and {:?}) — file stems must be unique across skills/ and personas/",
                e.stem, e.record.title
            );
            std::process::exit(1);
        }
        if let Some(prev) = title_owners.insert(e.record.title.clone(), e.stem.clone()) {
            eprintln!(
                "brain-evals: duplicate corpus title {:?} (stems {prev:?} and {:?}) — titles must be unique for envelope matching",
                e.record.title, e.stem
            );
            std::process::exit(1);
        }
    }

    (entries, title_map)
}
