//! Independent spec/definition baseline: freeze and compare.
//!
//! Item E: a proof can get easier because a referenced *definition* was
//! weakened while names and displayed statements stay unchanged — and a fresh
//! replay then certifies the changed proposition. The baseline freezes every
//! declaration body in the handwritten `.lean` modules *before* proof work;
//! review diffs the live tree against it and names the changed declarations.
//!
//! Granularity is per-declaration via a conservative line splitter: every
//! source line lands in exactly one bucket (missed headers only coarsen a
//! bucket, never drop bytes), so any byte change alters some bucket hash.
//! Hash comparison itself goes through the verified [`bytes_equal`] kernel
//! rather than trusted `==`.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::eq_kernel::bytes_equal;

pub const SPEC_BASELINE_SCHEMA: &str = "brain-verify/spec-baseline@2";

const DECL_KEYWORDS: [&str; 9] = [
    "theorem",
    "lemma",
    "abbrev",
    "def",
    "inductive",
    "structure",
    "class",
    "instance",
    "axiom",
];

const MODIFIERS: [&str; 5] = ["private ", "protected ", "noncomputable ", "unsafe ", "partial "];

/// A frozen module: per-declaration body hashes, an order digest over the
/// declaration keys in source order, and a whole-module digest backstop.
/// Per-decl hashes alone cannot see a reorder, and reorder is semantic in
/// Lean (later typeclass instances win), so the order digest is compared
/// independently. The module digest is a fail-closed backstop: if the bytes
/// differ but no decl-level or order difference explains them, the splitter
/// has a blind spot and the module is flagged rather than certified.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModuleBaseline {
    pub order_digest: String,
    pub module_digest: String,
    pub decls: BTreeMap<String, String>,
}

/// A frozen declaration inventory bound to the manifest it was frozen from:
/// normalized repo-relative source path -> [`ModuleBaseline`]. Keys are full
/// paths (never file stems): stems collide across directories and lose the
/// containment-checked identity the manifest loader establishes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpecBaseline {
    pub schema: String,
    pub manifest: String,
    pub modules: BTreeMap<String, ModuleBaseline>,
}

/// One changed/added/removed declaration flagged for semantic review.
/// `module` is the normalized repo-relative source path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeclRef {
    pub module: String,
    pub decl: String,
}

/// Baseline-vs-live comparison outcome. `order_changed` names modules whose
/// declaration order digest differs (same per-decl bytes, different order —
/// always review: reorder can change instance resolution and elaboration).
/// `module_changed` is the fail-closed backstop: whole-module bytes differ
/// with no decl-level or order explanation (a splitter blind spot — treat as
/// a tool bug and review the full module). `missing_modules` names baseline
/// modules absent from the live tree, reported independently of declaration
/// count so a module can never disappear silently even if its declaration
/// entries are empty or malformed.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BaselineReport {
    pub clean: bool,
    pub changed: Vec<DeclRef>,
    pub added: Vec<DeclRef>,
    pub removed: Vec<DeclRef>,
    pub missing_modules: Vec<String>,
    pub order_changed: Vec<String>,
    pub module_changed: Vec<String>,
}

/// Split source into `(decl_key, body)` buckets, preserving every byte.
///
/// A bucket starts at a declaration header; imports, attributes, comments,
/// and `end` lines attach to the current bucket (the file prelude before the
/// first header goes to `"<prelude>"`). Keys are unique within a module:
/// a repeated or naturally suffixed-looking key takes the next free `#N`
/// suffix, so no bucket is ever silently overwritten (escaped identifiers
/// truncate at whitespace and can otherwise collide with generated keys).
pub fn split_decls(source: &str) -> Vec<(String, String)> {
    let mut buckets: Vec<(String, String)> = vec![("<prelude>".to_string(), String::new())];
    let mut used: BTreeSet<String> = BTreeSet::from(["<prelude>".to_string()]);
    for line in source.split_inclusive('\n') {
        if let Some(key) = decl_header_key(line) {
            let mut candidate = key.clone();
            let mut n = 1usize;
            while !used.insert(candidate.clone()) {
                n += 1;
                candidate = format!("{key}#{n}");
            }
            buckets.push((candidate, String::new()));
        }
        buckets
            .last_mut()
            .expect("split_decls always holds a bucket")
            .1
            .push_str(line);
    }
    buckets
}

fn decl_header_key(line: &str) -> Option<String> {
    let mut t = line.trim_start();
    loop {
        let mut stripped = false;
        for m in MODIFIERS {
            if let Some(rest) = t.strip_prefix(m) {
                t = rest;
                stripped = true;
                break;
            }
        }
        if !stripped {
            break;
        }
    }
    for kw in DECL_KEYWORDS {
        if let Some(rest) = t.strip_prefix(kw) {
            if rest.starts_with(char::is_whitespace) {
                let name: String = rest
                    .trim_start()
                    .chars()
                    .take_while(|c| !c.is_whitespace() && !":({[".contains(*c))
                    .collect();
                if !name.is_empty() {
                    return Some(format!("{kw} {name}"));
                }
            }
        }
    }
    None
}

/// Freeze one module's source text into per-decl sha256 plus an order digest
/// over the declaration keys in source order (verified comparison is applied
/// by the caller-facing diff, not here).
pub fn freeze_module_source(source: &str) -> ModuleBaseline {
    let buckets = split_decls(source);
    let mut order_input = Vec::new();
    for (k, _) in &buckets {
        order_input.extend_from_slice(k.as_bytes());
        order_input.push(0u8);
    }
    ModuleBaseline {
        order_digest: crate::engine::sha256_hex(&order_input),
        module_digest: crate::engine::sha256_hex(source.as_bytes()),
        decls: buckets
            .into_iter()
            .map(|(k, body)| (k, crate::engine::sha256_hex(body.as_bytes())))
            .collect(),
    }
}

/// Freeze a source-path -> source-text map into a baseline artifact bound to
/// `manifest_rel` (the normalized repo-relative manifest path).
pub fn freeze_modules(
    manifest_rel: &str,
    modules: &BTreeMap<String, String>,
) -> SpecBaseline {
    SpecBaseline {
        schema: SPEC_BASELINE_SCHEMA.to_string(),
        manifest: manifest_rel.to_string(),
        modules: modules
            .iter()
            .map(|(m, src)| (m.clone(), freeze_module_source(src)))
            .collect(),
    }
}

/// Freeze every `.lean` `copy_sources` entry of the manifest at
/// `manifest_path` (validated against `repo_root`, containment-checked
/// reads). Keys are normalized repo-relative paths.
pub fn freeze_manifest_baseline(
    manifest_path: &std::path::Path,
    repo_root: &std::path::Path,
) -> crate::error::Result<SpecBaseline> {
    let (manifest, norm_manifest_rel, _) =
        crate::manifest::VerifyManifest::load(manifest_path, repo_root)?;
    let mut modules = BTreeMap::new();
    for rel in &manifest.copy_sources {
        let is_lean = rel
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("lean"));
        if !is_lean {
            continue;
        }
        let (abs, norm) = crate::manifest::resolve_contained_file(repo_root, rel, "copy_sources")?;
        let bytes = crate::exec_boundary::read_bounded_file(&abs, crate::exec_boundary::MAX_SOURCE_INPUT_BYTES)?;
        let text = std::str::from_utf8(&bytes).map_err(|e| {
            crate::error::VerifyError::InvalidBaseline(format!("{norm:?} is not valid UTF-8: {e}"))
        })?;
        modules.insert(norm, text.to_string());
    }
    Ok(freeze_modules(&norm_manifest_rel, &modules))
}

/// Load and schema-validate a baseline artifact from disk. Older schemas
/// (e.g. `@1` stem-keyed baselines) are rejected: re-freeze instead of
/// comparing across formats.
pub fn load_baseline_file(path: &std::path::Path) -> crate::error::Result<SpecBaseline> {
    let raw = std::fs::read_to_string(path)?;
    let value: serde_json::Value = serde_json::from_str(&raw).map_err(|e| {
        crate::error::VerifyError::InvalidBaseline(format!("invalid JSON: {e}"))
    })?;
    // Read the schema discriminator BEFORE the version-specific payload so
    // real legacy-shaped baselines receive migration guidance instead of a
    // malformed-payload error.
    let schema = value.get("schema").and_then(serde_json::Value::as_str);
    if schema != Some(SPEC_BASELINE_SCHEMA) {
        return Err(crate::error::VerifyError::InvalidBaseline(format!(
            "unsupported baseline schema {:?}, expected {SPEC_BASELINE_SCHEMA:?} (re-freeze with the current binary)",
            schema.unwrap_or("<missing>")
        )));
    }
    let baseline: SpecBaseline = serde_json::from_value(value)
        .map_err(|e| crate::error::VerifyError::InvalidBaseline(format!("invalid payload: {e}")))?;
    // `freeze_module_source` always emits at least the `<prelude>` bucket,
    // so an empty (or prelude-less) module entry is malformed — reject it
    // at load rather than letting the module disappear silently at diff.
    for (module, frozen) in &baseline.modules {
        if frozen.decls.is_empty() || !frozen.decls.contains_key("<prelude>") {
            return Err(crate::error::VerifyError::InvalidBaseline(format!(
                "module {module:?} has no usable declaration entries (expected at least the `<prelude>` bucket); re-freeze with the current binary"
            )));
        }
    }
    Ok(baseline)
}

/// Check the live tree against a frozen baseline: reload and validate the
/// CURRENT manifest the baseline is bound to, enumerate its live `.lean`
/// sources independently (so added/removed modules are detected — a stale
/// baseline can never report clean by omission), and diff.
pub fn check_manifest_baseline(
    repo_root: &std::path::Path,
    baseline: &SpecBaseline,
) -> crate::error::Result<BaselineReport> {
    if baseline.schema != SPEC_BASELINE_SCHEMA {
        return Err(crate::error::VerifyError::InvalidBaseline(format!(
            "unsupported baseline schema {:?}, expected {SPEC_BASELINE_SCHEMA:?}",
            baseline.schema
        )));
    }
    let (manifest, _, _) = crate::manifest::VerifyManifest::load(
        std::path::Path::new(&baseline.manifest),
        repo_root,
    )?;
    let mut live_modules = BTreeMap::new();
    for rel in &manifest.copy_sources {
        let is_lean = rel
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("lean"));
        if !is_lean {
            continue;
        }
        match crate::manifest::resolve_contained_file(repo_root, rel, "copy_sources") {
            Ok((abs, norm)) => {
                let bytes = crate::exec_boundary::read_bounded_file(
                    &abs,
                    crate::exec_boundary::MAX_SOURCE_INPUT_BYTES,
                )?;
                let text = std::str::from_utf8(&bytes).map_err(|e| {
                    crate::error::VerifyError::InvalidBaseline(format!(
                        "{norm:?} is not valid UTF-8: {e}"
                    ))
                })?;
                live_modules.insert(norm, text.to_string());
            }
            Err(e) if is_not_found(&e) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(diff_baseline(baseline, &live_modules))
}

fn is_not_found(e: &crate::error::VerifyError) -> bool {
    matches!(e, crate::error::VerifyError::Io(io) if io.kind() == std::io::ErrorKind::NotFound)
}

/// Compare live module sources against a frozen baseline.
///
/// Hash equality goes through the verified [`bytes_equal`] kernel: a drifted
/// declaration can never compare equal, and an unchanged one always does.
/// Declaration order is compared independently via the order digest: a
/// reorder with identical per-decl bytes lands in `order_changed`, never in
/// `changed` (no declaration body moved, only their sequence).
pub fn diff_baseline(
    baseline: &SpecBaseline,
    live_modules: &BTreeMap<String, String>,
) -> BaselineReport {
    let mut changed = Vec::new();
    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut missing_modules = Vec::new();
    let mut order_changed = Vec::new();
    let mut module_changed = Vec::new();
    let live_frozen: BTreeMap<_, _> = live_modules
        .iter()
        .map(|(m, src)| (m.clone(), freeze_module_source(src)))
        .collect();
    for (module, frozen) in &baseline.modules {
        match live_frozen.get(module) {
            None => {
                missing_modules.push(module.clone());
                for decl in frozen.decls.keys() {
                    removed.push(DeclRef {
                        module: module.clone(),
                        decl: decl.clone(),
                    });
                }
            }
            Some(live) => {
                for (decl, want) in &frozen.decls {
                    match live.decls.get(decl) {
                        None => removed.push(DeclRef {
                            module: module.clone(),
                            decl: decl.clone(),
                        }),
                        Some(got) => {
                            if !bytes_equal(want.as_bytes(), got.as_bytes()) {
                                changed.push(DeclRef {
                                    module: module.clone(),
                                    decl: decl.clone(),
                                });
                            }
                        }
                    }
                }
                for decl in live.decls.keys() {
                    if !frozen.decls.contains_key(decl) {
                        added.push(DeclRef {
                            module: module.clone(),
                            decl: decl.clone(),
                        });
                    }
                }
                if !bytes_equal(
                    frozen.order_digest.as_bytes(),
                    live.order_digest.as_bytes(),
                ) {
                    order_changed.push(module.clone());
                }
                // Fail-closed backstop: whole-module bytes differ but no
                // decl-level or order difference explains them. With unique
                // keys and byte-complete buckets this is unreachable; if it
                // ever fires, the splitter has a blind spot.
                if crate::classify_kernel::blind_spot(
                    changed.iter().any(|r: &DeclRef| &r.module == module),
                    added.iter().any(|r: &DeclRef| &r.module == module),
                    removed.iter().any(|r: &DeclRef| &r.module == module),
                    order_changed.iter().any(|m| m == module),
                    bytes_equal(frozen.module_digest.as_bytes(), live.module_digest.as_bytes()),
                ) {
                    module_changed.push(module.clone());
                }
            }
        }
    }
    for module in live_frozen.keys() {
        if !baseline.modules.contains_key(module) {
            for decl in live_frozen[module].decls.keys() {
                added.push(DeclRef {
                    module: module.clone(),
                    decl: decl.clone(),
                });
            }
        }
    }
    order_changed.sort();
    order_changed.dedup();
    module_changed.sort();
    module_changed.dedup();
    let clean = crate::classify_kernel::baseline_clean(
        !changed.is_empty(),
        !added.is_empty(),
        !removed.is_empty(),
        !missing_modules.is_empty(),
        !order_changed.is_empty(),
        !module_changed.is_empty(),
    );
    BaselineReport {
        clean,
        changed,
        added,
        removed,
        missing_modules,
        order_changed,
        module_changed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "import Kernels\n\nopen Aeneas\n\nnamespace Verify\n\nabbrev p : Prop :=\n  True\n\ntheorem t : p := trivial\n\nprivate def helper (x : Nat) : Nat := x\n\nend Verify\n";

    // Cross-check the entire splitter, ordering and map comparison against
    // direct source equality, including absent, empty and colliding modules.
    #[test]
    fn baseline_agrees_with_source_map_equality() {
        let mut maps = vec![BTreeMap::new()];
        for a in ["", "def x := 0\n", "def x#2 := 1\n", "def «x α» := 0\n"] {
            for b in ["", "def x := 0\n", "def x := 1\n", "def «x β» := 2\n"] {
                let text = format!("{a}{b}def x := 3\n");
                for name in ["A", "B"] {
                    maps.push(BTreeMap::from([(name.to_string(), text.clone())]));
                }
            }
        }
        maps.push(BTreeMap::from([("A".to_string(), String::new())]));
        for before in &maps {
            let frozen = freeze_modules("verify.toml", before);
            for after in &maps {
                assert_eq!(
                    diff_baseline(&frozen, after).clean,
                    before == after,
                    "{before:?} vs {after:?}"
                );
            }
        }
    }

    #[test]
    fn splitter_preserves_every_byte() {
        let buckets = split_decls(SAMPLE);
        let joined: String = buckets.iter().map(|(_, b)| b.as_str()).collect();
        assert_eq!(joined, SAMPLE);
        let keys: Vec<&str> = buckets.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, vec!["<prelude>", "abbrev p", "theorem t", "def helper"]);
    }

    #[test]
    fn splitter_suffixes_duplicate_names() {
        let src = "def x : Nat := 1\ndef x : Nat := 2\n";
        let buckets = split_decls(src);
        let keys: Vec<&str> = buckets.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, vec!["<prelude>", "def x", "def x#2"]);
        assert_eq!(buckets[1].1, "def x : Nat := 1\n");
        assert_eq!(buckets[2].1, "def x : Nat := 2\n");
    }

    #[test]
    fn diff_flags_weakened_predicate_without_rename() {
        // Worked control (item E): the predicate body is weakened, its name
        // and the theorem statement are untouched — the baseline must still
        // flag the declaration for semantic review.
        let before =
            "abbrev ok (n : Nat) : Prop := n < 10\ntheorem t : ok 5 := by decide\n";
        let after =
            "abbrev ok (n : Nat) : Prop := True\ntheorem t : ok 5 := trivial\n";
        let mut modules = BTreeMap::new();
        modules.insert("M".to_string(), before.to_string());
        let baseline = freeze_modules("", &modules);
        let mut live = BTreeMap::new();
        live.insert("M".to_string(), after.to_string());
        let report = diff_baseline(&baseline, &live);
        assert!(!report.clean);
        let names: Vec<&str> = report
            .changed
            .iter()
            .map(|r| r.decl.as_str())
            .collect();
        assert!(names.contains(&"abbrev ok"), "{names:?}");
    }

    #[test]
    fn diff_is_clean_on_identical_bytes() {
        let mut modules = BTreeMap::new();
        modules.insert("M".to_string(), SAMPLE.to_string());
        let baseline = freeze_modules("m.toml", &modules);
        let report = diff_baseline(&baseline, &modules);
        assert!(report.clean);
        assert!(report.changed.is_empty()
            && report.added.is_empty()
            && report.removed.is_empty()
            && report.missing_modules.is_empty()
            && report.order_changed.is_empty()
            && report.module_changed.is_empty());
    }

    #[test]
    fn missing_module_reported_independently_of_declaration_count() {
        // Full-review L1: a baseline module absent from the live tree is
        // reported in `missing_modules` (which breaks `clean`) even when
        // its declaration entries would yield no per-decl records.
        let mut modules = BTreeMap::new();
        modules.insert("M".to_string(), SAMPLE.to_string());
        let baseline = freeze_modules("m.toml", &modules);
        let live = BTreeMap::new();
        let report = diff_baseline(&baseline, &live);
        assert!(!report.clean);
        assert_eq!(report.missing_modules, vec!["M".to_string()]);
        assert!(!report.removed.is_empty());
    }

    #[test]
    fn load_rejects_module_without_declaration_entries() {
        // Full-review L1: `freeze` always emits at least the `<prelude>`
        // bucket, so a baseline module with empty (or prelude-less) decls
        // is malformed and must fail at load, never diff clean by omission.
        let mut modules = BTreeMap::new();
        modules.insert("M".to_string(), SAMPLE.to_string());
        let mut baseline = freeze_modules("m.toml", &modules);
        baseline
            .modules
            .insert("Removed.lean".to_string(), ModuleBaseline {
                order_digest: "00".to_string(),
                module_digest: "00".to_string(),
                decls: BTreeMap::new(),
            });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("base.json");
        std::fs::write(&path, serde_json::to_string(&baseline).unwrap()).unwrap();
        let err = load_baseline_file(&path).unwrap_err();
        assert!(
            matches!(
                err,
                crate::error::VerifyError::InvalidBaseline(_)
            ),
            "{err:?}"
        );
    }

    #[test]
    fn diff_flags_declaration_reorder_without_body_changes() {
        // Review hardening (H1): swapped declarations keep identical
        // per-decl bytes but can change meaning (Lean resolves same-priority
        // typeclass instances by declaration order). The order digest must
        // flag the module without misreporting any body as changed.
        let before = "class Flag : Type where\n  enabled : Bool\ninstance yesFlag : Flag := ⟨true⟩\ninstance noFlag : Flag := ⟨false⟩\n";
        let after = "class Flag : Type where\n  enabled : Bool\ninstance noFlag : Flag := ⟨false⟩\ninstance yesFlag : Flag := ⟨true⟩\n";
        let mut modules = BTreeMap::new();
        modules.insert("M".to_string(), before.to_string());
        let baseline = freeze_modules("m.toml", &modules);
        let mut live = BTreeMap::new();
        live.insert("M".to_string(), after.to_string());
        let report = diff_baseline(&baseline, &live);
        assert!(!report.clean);
        assert_eq!(report.order_changed, vec!["M".to_string()]);
        assert!(report.changed.is_empty()
            && report.added.is_empty()
            && report.removed.is_empty()
            && report.module_changed.is_empty());
    }

    #[test]
    fn diff_catches_weakened_predicate_behind_escaped_identifier_collision() {
        // Review hardening (T2-H1): escaped identifiers truncate at
        // whitespace, so `«ok A»`/`«ok B»`/`«ok#2 C»` produce colliding
        // diagnostic keys; a generated `#2` suffix must never overwrite a
        // real predicate body. Weakening the second predicate must flag it.
        let mk = |b_body: &str| {
            format!(
                "abbrev «ok A» (n : Nat) : Prop := n < 10\nabbrev «ok B» (n : Nat) : Prop := {b_body}\nabbrev «ok#2 C» (n : Nat) : Prop := n < 10\ntheorem t : «ok B» 5 := by decide\n"
            )
        };
        let mut modules = BTreeMap::new();
        modules.insert("M".to_string(), mk("n < 10"));
        let baseline = freeze_modules("m.toml", &modules);
        let mut live = BTreeMap::new();
        live.insert("M".to_string(), mk("n < 100"));
        let report = diff_baseline(&baseline, &live);
        assert!(!report.clean, "weakened predicate went undetected: {report:?}");
        let changed: Vec<(&str, &str)> = report
            .changed
            .iter()
            .map(|r| (r.module.as_str(), r.decl.as_str()))
            .collect();
        assert!(changed.contains(&("M", "abbrev «ok#2")), "{changed:?}");
    }

    fn write_tree(root: &std::path::Path, files: &[(&str, &str)]) {
        for (rel, content) in files {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
    }

    const MINI_MANIFEST: &str = r#"schema = "brain-verify/manifest@2"
name = "mini"
toolchain_file = "lean-toolchain"
copy_sources = ["spec/A.lean", "spec/nested/B.lean", "other/A.lean", "note.txt"]

[[lean_modules]]
name = "A"
emit_olean = false
"#;

    #[test]
    fn freeze_uses_full_paths_and_keeps_duplicate_stems() {
        // Review hardening (H2): keys are normalized repo-relative paths,
        // so nested modules and same-stem modules in different directories
        // are never conflated or silently overwritten; non-Lean sources
        // are skipped.
        let repo = tempfile::tempdir().unwrap();
        write_tree(
            repo.path(),
            &[
                ("lean-toolchain", "leanprover/lean4:v4.36.0\n"),
                ("m.toml", MINI_MANIFEST),
                ("spec/A.lean", "def a : Nat := 1\n"),
                ("spec/nested/B.lean", "def b : Nat := 2\n"),
                ("other/A.lean", "def a2 : Nat := 3\n"),
                ("note.txt", "not a spec\n"),
            ],
        );
        let baseline =
            freeze_manifest_baseline(&repo.path().join("m.toml"), repo.path()).unwrap();
        assert_eq!(baseline.schema, SPEC_BASELINE_SCHEMA);
        assert_eq!(baseline.manifest, "m.toml");
        let keys: Vec<&str> = baseline.modules.keys().map(String::as_str).collect();
        assert_eq!(keys, vec!["other/A.lean", "spec/A.lean", "spec/nested/B.lean"]);

        let report = check_manifest_baseline(repo.path(), &baseline).unwrap();
        assert!(report.clean, "{report:?}");
    }

    #[test]
    fn check_detects_added_and_removed_modules() {
        // Review hardening (H2): check enumerates the CURRENT manifest's
        // live sources, so a stale baseline omitting a live module (or
        // naming a dropped one) can never report clean by omission.
        let repo = tempfile::tempdir().unwrap();
        write_tree(
            repo.path(),
            &[
                ("lean-toolchain", "leanprover/lean4:v4.36.0\n"),
                ("m.toml", MINI_MANIFEST),
                ("spec/A.lean", "def a : Nat := 1\n"),
                ("spec/nested/B.lean", "def b : Nat := 2\n"),
                ("other/A.lean", "def a2 : Nat := 3\n"),
                ("note.txt", "not a spec\n"),
            ],
        );
        let baseline =
            freeze_manifest_baseline(&repo.path().join("m.toml"), repo.path()).unwrap();

        // Stale baseline omitting a live module: must report added (never
        // clean by omission).
        let mut stale = baseline.clone();
        stale.modules.remove("spec/nested/B.lean");
        let report = check_manifest_baseline(repo.path(), &stale).unwrap();
        assert!(!report.clean);
        assert_eq!(report.order_changed, Vec::<String>::new());
        let added: Vec<(&str, &str)> = report
            .added
            .iter()
            .map(|r| (r.module.as_str(), r.decl.as_str()))
            .collect();
        assert!(added.contains(&("spec/nested/B.lean", "def b")), "{added:?}");

        // Manifest gains a module after the freeze: must report added.
        write_tree(repo.path(), &[("spec/C.lean", "def c : Nat := 4\n")]);
        let manifest_path = repo.path().join("m.toml");
        let grown = std::fs::read_to_string(&manifest_path).unwrap().replace(
            r#"copy_sources = ["spec/A.lean", "spec/nested/B.lean", "other/A.lean", "note.txt"]"#,
            r#"copy_sources = ["spec/A.lean", "spec/nested/B.lean", "other/A.lean", "spec/C.lean", "note.txt"]"#,
        );
        std::fs::write(&manifest_path, grown).unwrap();
        let report = check_manifest_baseline(repo.path(), &baseline).unwrap();
        assert!(!report.clean);
        let added: Vec<(&str, &str)> = report
            .added
            .iter()
            .map(|r| (r.module.as_str(), r.decl.as_str()))
            .collect();
        assert!(added.contains(&("spec/C.lean", "def c")), "{added:?}");

        // Manifest drops a module after the freeze (file still on disk):
        // must report removed.
        let shrunk = std::fs::read_to_string(&manifest_path).unwrap().replace(
            r#""other/A.lean", "#,
            "",
        );
        std::fs::write(&manifest_path, shrunk).unwrap();
        let report = check_manifest_baseline(repo.path(), &baseline).unwrap();
        assert!(!report.clean);
        let removed: Vec<(&str, &str)> = report
            .removed
            .iter()
            .map(|r| (r.module.as_str(), r.decl.as_str()))
            .collect();
        assert!(
            removed.contains(&("other/A.lean", "def a2")),
            "{removed:?}"
        );
    }

    #[test]
    fn load_rejects_legacy_schema() {
        let repo = tempfile::tempdir().unwrap();
        let legacy = repo.path().join("legacy.json");
        std::fs::write(
            &legacy,
            r#"{"schema": "brain-verify/spec-baseline@1", "work_subdir": "", "modules": {}}"#,
        )
        .unwrap();
        // A real legacy-shaped baseline must receive the unsupported-schema
        // diagnostic with re-freeze guidance, not a malformed-JSON error.
        let err = load_baseline_file(&legacy).unwrap_err();
        assert!(err.to_string().contains("re-freeze"), "{err}");
    }
}
