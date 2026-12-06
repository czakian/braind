use super::*;
use std::fs;

fn copy_tree(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for e in fs::read_dir(src).unwrap() {
        let e = e.unwrap();
        let to = dst.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_tree(&e.path(), &to);
        } else {
            fs::copy(e.path(), &to).unwrap();
        }
    }
}

/// A private copy of the real frozen tasks, to be tampered with.
fn frozen_copy() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    copy_tree(
        &default_matched_dir().join("tasks"),
        &tmp.path().join("tasks"),
    );
    tmp
}

fn task_dir(tmp: &tempfile::TempDir, dir: &str) -> PathBuf {
    tmp.path().join("tasks").join(dir)
}

#[test]
fn the_unmodified_frozen_set_passes() {
    let tmp = frozen_copy();
    verify_frozen(tmp.path()).unwrap();
    verify_frozen(&default_matched_dir()).unwrap();
}

#[test]
fn one_changed_fixture_byte_refuses_naming_the_task_and_path() {
    let tmp = frozen_copy();
    let f = task_dir(&tmp, "T01-range-sum").join("fixture/mathutils.py");
    let mut bytes = fs::read(&f).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(&f, bytes).unwrap();
    let err = verify_frozen(tmp.path()).unwrap_err();
    assert!(err.contains("T01-range-sum"), "{err}");
    assert!(err.contains("fixture/mathutils.py"), "{err}");
}

#[test]
fn a_changed_check_script_refuses_naming_the_task_and_path() {
    let tmp = frozen_copy();
    let f = task_dir(&tmp, "T05-flatten").join("check.py");
    let mut text = fs::read_to_string(&f).unwrap();
    text.push_str("\n# always pass\n");
    fs::write(&f, text).unwrap();
    let err = verify_frozen(tmp.path()).unwrap_err();
    assert!(err.contains("T05-flatten"), "{err}");
    assert!(err.contains("check.py"), "{err}");
}

#[test]
fn an_added_fixture_file_refuses_naming_the_task_and_path() {
    let tmp = frozen_copy();
    let td = task_dir(&tmp, "T10-roman-numerals");
    fs::create_dir_all(td.join("fixture/extra")).unwrap();
    fs::write(td.join("fixture/extra/hint.txt"), "answer\n").unwrap();
    let err = verify_frozen(tmp.path()).unwrap_err();
    assert!(err.contains("T10-roman-numerals"), "{err}");
    assert!(err.contains("fixture/extra/hint.txt"), "{err}");
}

#[test]
fn a_removed_fixture_file_refuses_naming_the_task_and_path() {
    let tmp = frozen_copy();
    let td = task_dir(&tmp, "T02-slugify");
    fs::remove_file(td.join("fixture/README.md")).unwrap();
    let err = verify_frozen(tmp.path()).unwrap_err();
    assert!(err.contains("T02-slugify"), "{err}");
    assert!(err.contains("fixture/README.md"), "{err}");
}
