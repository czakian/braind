//! `.braind/brain.toml` marker: maps a repo to its project brain (§2).
//! Shared by `attach` (daemon side) and the hook runtime (client side), so
//! both read a repo's marker the same way.

use std::path::Path;

/// The project brain `dir` maps to: the nearest `.braind/brain.toml` at or
/// above it. The brain is `brain = "<name>"`; a v0 marker's
/// `name = "<name>"` is read too, through the migration's name mapping
/// (`plan--x` → `plan/x`), so repos marked before v1 keep resolving.
/// The first marker found decides: an unreadable-as-TOML one is `None`,
/// never a fall-through to a parent's.
pub fn project_brain(dir: &Path) -> Option<String> {
    let mut dir = dir.to_path_buf();
    loop {
        let marker = dir.join(".braind/brain.toml");
        if let Ok(text) = std::fs::read_to_string(&marker) {
            let parsed: toml::Value = toml::from_str(&text).ok()?;
            let field = |k: &str| parsed.get(k).and_then(|v| v.as_str()).map(str::to_string);
            return field("brain")
                .or_else(|| field("name").map(|n| crate::migrate::default_name(&n)));
        }
        if !dir.pop() {
            return None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marked(root: &Path, body: &str) {
        std::fs::create_dir_all(root.join(".braind")).unwrap();
        std::fs::write(root.join(".braind/brain.toml"), body).unwrap();
    }

    #[test]
    fn walks_up_to_the_nearest_marker() {
        let t = tempfile::tempdir().unwrap();
        marked(t.path(), "brain = \"outer\"\n");
        let inner = t.path().join("a/b");
        std::fs::create_dir_all(&inner).unwrap();
        assert_eq!(project_brain(&inner).as_deref(), Some("outer"));
        marked(&t.path().join("a"), "brain = \"mid\"\n");
        assert_eq!(project_brain(&inner).as_deref(), Some("mid"));
    }

    #[test]
    fn legacy_name_key_maps_through_the_migration_name() {
        let t = tempfile::tempdir().unwrap();
        marked(t.path(), "name = \"plan--x\"\n");
        assert_eq!(project_brain(t.path()).as_deref(), Some("plan/x"));
    }

    #[test]
    fn brain_key_wins_over_name_and_garbage_is_none() {
        let t = tempfile::tempdir().unwrap();
        marked(t.path(), "brain = \"b\"\nname = \"n\"\n");
        assert_eq!(project_brain(t.path()).as_deref(), Some("b"));
        marked(t.path(), "this is = not [ toml");
        assert_eq!(project_brain(t.path()), None);
        marked(t.path(), "other = 1\n");
        assert_eq!(project_brain(t.path()), None);
    }
}
