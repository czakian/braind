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
    for dir in ["crates/brain-verify/src", "crates/brain-decide/src"] {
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
