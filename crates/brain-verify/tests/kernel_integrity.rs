use std::collections::{BTreeMap, BTreeSet};

use brain_verify::{check_kernel_integrity, contains_token, VerifyError};

fn files(pairs: &[(&str, &[u8])]) -> BTreeMap<String, Vec<u8>> {
    pairs
        .iter()
        .map(|(n, b)| ((*n).to_string(), (*b).to_vec()))
        .collect()
}

fn sources(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|n| (*n).to_string()).collect()
}

#[test]
fn contains_token_vectors() {
    // Empty needle matches vacuously (occurrence at index 0).
    assert!(contains_token(b"", b""));
    assert!(contains_token(b"abc", b""));
    // Basic presence / absence.
    assert!(!contains_token(b"", b"a"));
    assert!(contains_token(b"abc", b"b"));
    assert!(contains_token(b"abc", b"abc"));
    assert!(!contains_token(b"abc", b"abcd"));
    assert!(!contains_token(b"abc", b"d"));
    // The token that motivated this kernel.
    assert!(contains_token(b"xxskipKernelTCyy", b"skipKernelTC"));
    // Overlapping occurrences.
    assert!(contains_token(b"ababa", b"aba"));
    assert!(contains_token(b"aaa", b"aa"));
    // Exact bytes: no case folding, no normalization.
    assert!(!contains_token(b"SKIPKERNELTC", b"skipKernelTC"));
    assert!(!contains_token(b"skipkerneltc", b"skipKernelTC"));
}

#[test]
fn integrity_accepts_clean_sources() {
    let map = files(&[
        ("M.lean", b"theorem t : True := trivial\n"),
        ("lakefile.toml", b"name = \"m\"\n"),
    ]);
    let src = sources(&["M.lean", "lakefile.toml"]);
    assert!(check_kernel_integrity(&map, &src).is_ok());
}

#[test]
fn integrity_rejects_option_in_lean_source() {
    let map = files(&[(
        "M.lean",
        b"set_option debug.skipKernelTC true in\ntheorem t : True := trivial\n",
    )]);
    let src = sources(&["M.lean"]);
    let err = check_kernel_integrity(&map, &src).unwrap_err();
    match err {
        VerifyError::KernelIntegrityViolation { path, token } => {
            assert_eq!(path, "M.lean");
            assert_eq!(token, "skipKernelTC");
        }
        other => panic!("wrong error: {other:?}"),
    }
}

#[test]
fn integrity_rejects_option_in_lakefile() {
    let map = files(&[("lakefile.toml", b"leanOptions = [\"skipKernelTC\"]\n")]);
    let src = sources(&["lakefile.toml"]);
    assert!(matches!(
        check_kernel_integrity(&map, &src),
        Err(VerifyError::KernelIntegrityViolation { .. })
    ));
}

#[test]
fn integrity_rejects_unchecked_decl_api() {
    let map = files(&[("M.lean", b"open Lean in\n#eval addDeclWithoutChecking ()\n")]);
    let src = sources(&["M.lean"]);
    assert!(matches!(
        check_kernel_integrity(&map, &src),
        Err(VerifyError::KernelIntegrityViolation { .. })
    ));
}

#[test]
fn integrity_ignores_non_code_inputs() {
    // Notes and data files are never elaborated: out of scan scope by design.
    // (`.toml` IS scanned — lakefiles share the extension — so manifests that
    // mention a token must not list themselves in `copy_sources`.)
    let map = files(&[
        ("notes.md", b"skipKernelTC is banned\n"),
        ("data.json", b"{\"note\": \"skipKernelTC\"}\n"),
    ]);
    let src = sources(&["notes.md", "data.json"]);
    assert!(check_kernel_integrity(&map, &src).is_ok());
}

/// Catch additions that a replay of an unchanged manifest would silently miss.
/// This checks the repository's *_kernel.rs convention. The Lean audit separately
/// checks the origin and use of each target in the actual generated module.
#[test]
fn verification_kernels_are_registered_for_extraction_and_audit() {
    use brain_verify::{ObligationKind, VerifyManifest};
    use std::path::Path;

    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let (manifest, _, _) =
        VerifyManifest::load(&root.join("verification/verify.toml"), &root).unwrap();
    let entry = std::fs::read_to_string(root.join("verification/kernels.rs")).unwrap();
    for dir in [
        "crates/brain-verify/src",
        "crates/brain-decide/src",
        "crates/brain-store/src",
    ] {
        for file in std::fs::read_dir(root.join(dir)).unwrap() {
            let name = file.unwrap().file_name().into_string().unwrap();
            let Some(module) = name.strip_suffix("_kernel.rs") else {
                continue;
            };
            let source = format!("{dir}/{name}");
            assert!(
                manifest
                    .copy_sources
                    .iter()
                    .any(|p| p == Path::new(&source)),
                "missing copy_sources entry for {source}"
            );
            let path = format!("#[path = \"../{source}\"]");
            let declaration = format!("mod {module};");
            let mut lines = entry.lines().map(str::trim);
            assert!(
                lines.any(|line| line == path) && lines.next() == Some(&declaration),
                "register {source} as {module} in verification/kernels.rs"
            );
            let prefix = format!("kernels.{module}.");
            assert!(
                manifest.obligations.iter().any(|ob| ob.obligation_kind
                    == ObligationKind::RustImpl
                    && ob
                        .target_symbol
                        .as_ref()
                        .is_some_and(|sym| sym.starts_with(&prefix))),
                "no extracted proof target for {source}"
            );
        }
    }
}

/// Cross-check the receipt's declared Rust inputs against rustc's actual
/// module and include graph. The filename convention above cannot find
/// indirect dependencies or an input that was removed from the crate.
#[test]
fn rustc_dependencies_match_the_proof_snapshot() {
    use brain_verify::VerifyManifest;
    use std::path::Path;
    use std::process::Command;

    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let (manifest, _, _) =
        VerifyManifest::load(&root.join("verification/verify.toml"), &root).unwrap();
    let extract = manifest.rust_extract.unwrap();
    let work = root.join(manifest.work_subdir.unwrap());
    let out = tempfile::tempdir().unwrap();
    let mut rustc = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()));
    rustc
        .current_dir(&work)
        .args([
            "--crate-name=kernels",
            "--crate-type=lib",
            "--emit=dep-info",
        ])
        .arg(format!("--edition={}", extract.edition))
        .arg("--out-dir")
        .arg(out.path());
    for feature in extract.features {
        rustc.args(["--cfg", &format!("feature=\"{feature}\"")]);
    }
    let status = rustc.arg(extract.entry).status().unwrap();
    assert!(status.success(), "rustc could not enumerate proof inputs");
    let deps = std::fs::read_to_string(out.path().join("kernels.d")).unwrap();
    // Read rustc's individual empty rules, avoiding the multi-path target
    // line. This repository's kernels must not depend on environment values.
    let mut actual = BTreeSet::new();
    for line in deps.lines().skip(1).filter(|s| !s.is_empty()) {
        let dep = line
            .strip_suffix(':')
            .unwrap_or_else(|| panic!("unexpected proof dependency: {line}"));
        let full = work.join(dep.replace("\\ ", " ")).canonicalize().unwrap();
        actual.insert(
            full.strip_prefix(&root)
                .expect("external kernel input")
                .to_owned(),
        );
    }
    let declared: BTreeSet<_> = manifest
        .copy_sources
        .into_iter()
        .filter(|p| p.extension().is_some_and(|e| e == "rs"))
        .collect();
    assert_eq!(
        declared, actual,
        "align copy_sources with the actual Rust extraction inputs"
    );
}

/// A kernel without a negative control has no evidence that its proofs can
/// fail. Every Rust input apart from the extraction entry point is a kernel.
#[test]
fn every_verification_kernel_has_a_negative_control() {
    use brain_verify::VerifyManifest;
    use std::path::Path;

    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let (manifest, _, _) =
        VerifyManifest::load(&root.join("verification/verify.toml"), &root).unwrap();
    let entry = manifest
        .work_subdir
        .unwrap()
        .join(manifest.rust_extract.unwrap().entry);
    let uncontrolled: Vec<_> = manifest
        .copy_sources
        .iter()
        .filter(|p| p.extension().is_some_and(|e| e == "rs") && **p != entry)
        .filter(|p| !manifest.negatives.iter().any(|neg| neg.file == **p))
        .collect();
    assert!(
        uncontrolled.is_empty(),
        "kernels without a negative control: {uncontrolled:?}"
    );
}
