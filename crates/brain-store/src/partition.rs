//! One brain partition: a self-contained directory of `state.sqlite`
//! (exact plane) + `knowledge.lance/` (semantic plane) — DESIGN-v1 §2.
//!
//! This module owns the SQLite side: the manifest, the ledger schema, and
//! the derived shadow/link indexes. The Lance side feeds it through
//! [`VersionMeta`] scans so the index-maintenance logic is testable without
//! a Lance dataset (and the daemon wires the real scan in).

use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};

use brain_core::{BrainName, HostOrigin};

use crate::bus::{insert_outbox_tx, source_event_id_for_version, EventClass, OutboxEmit};
use crate::error::{Result, StoreError};
use crate::schema;

pub const STATE_DB: &str = "state.sqlite";
pub const LANCE_DIR: &str = "knowledge.lance";
/// Tables `braind reembed` builds beside the live ones: a disposable copy of
/// every record until they are swapped in.
pub(crate) const LANCE_STAGING_DIR: &str = "knowledge.lance.reembed-new";

/// The directory name every catalog identity is measured from: a
/// partition at `<home>/brains/<name>` IS the brain `<name>`
/// (DESIGN-v1 §2, §7; the layout [`crate::BraindHome`] spells).
pub const BRAINS_DIR_NAME: &str = "brains";

/// Lexically resolve `.` / `..` without touching the filesystem:
/// a `..` pops the preceding normal segment (never the root, and a
/// leading relative `..` that nothing can pop is kept). Discarding
/// `..` instead — taking only the normal segments — invents a
/// different directory (`brains/team/../space` is `brains/space`,
/// not `brains/team/space`).
fn normalize_lexical(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::RootDir) | Some(Component::Prefix(_)) => {}
                _ => out.push(".."),
            },
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// The cwd captured ONCE per open/create operation: every path an
/// operation derives, checks, opens, and retains must come from
/// this one snapshot, so a process cwd change mid-operation can
/// never split the checked directory from the opened one (or the
/// retained `lance_dir()` from the SQLite side). The snapshot is
/// taken through [`cwd_snapshot_for`] at the very top of each
/// entry point, before any filesystem access.
fn cwd_snapshot() -> Result<PathBuf> {
    Ok(std::env::current_dir()?)
}

/// The operation's one cwd snapshot. When an input requires
/// anchoring (a relative partition or root path), an unreadable
/// cwd — e.g. the process's cwd directory was deleted — is an io
/// error, never an empty anchor: an empty anchor would leave the
/// checked, opened, and retained directories relative, free to
/// diverge on the next cwd change. When every input is absolute
/// the snapshot cannot influence any derivation, so the operation
/// proceeds independently of the cwd and an unreadable one
/// degrades to the (unused) empty path.
fn cwd_snapshot_for(anchoring_required: bool) -> Result<PathBuf> {
    if anchoring_required {
        cwd_snapshot()
    } else {
        Ok(std::env::current_dir().unwrap_or_default())
    }
}

/// The caller's own path anchored to a captured cwd (relative
/// paths only), with `.` / `..` LEFT IN PLACE. This is the ONLY
/// spelling partition I/O may use: the OS traverses it component
/// by component, so a symlink followed by `..` designates the
/// directory the caller actually named and a missing intermediate
/// fails. Lexically popping `..` for I/O instead can open (and
/// migrate, and write events into) a different partition entirely.
fn anchored_with(cwd: &Path, dir: &Path) -> PathBuf {
    if dir.is_absolute() {
        dir.to_path_buf()
    } else {
        cwd.join(dir)
    }
}

/// The LEXICAL spelling of a caller-supplied path: anchored as
/// above, then `.` / `..` resolved on paper. This is what catalog
/// names are derived from — never what I/O uses. Symlinks are
/// deliberately NOT resolved: catalog identity is the lexical
/// directory path under the brains root as walked/spelled, so a
/// brains root reached through a symlink must keep its `brains`
/// segment (canonicalizing to a target not named `brains` would
/// lose the catalog name entirely). A name derived here may be
/// used ONLY when this spelling is provably the same directory as
/// the one [`anchored_with`] traverses to ([`same_directory`]);
/// through a symlink crossed by `..` the two diverge and the
/// lexical name belongs to a different directory.
fn lexical_with(cwd: &Path, dir: &Path) -> PathBuf {
    normalize_lexical(&anchored_with(cwd, dir))
}

/// Whether two path spellings designate ONE directory on disk:
/// identical spellings trivially do; otherwise both must
/// canonicalize (full OS resolution of `.` / `..` / symlinks) to
/// the same path. A spelling that does not exist ties to nothing.
fn same_directory(a: &Path, b: &Path) -> bool {
    a == b
        || match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
            (Ok(x), Ok(y)) => x == y,
            _ => false,
        }
}

/// The brain name a RELATIVE caller path spells on its own (`./`
/// dropped, in-path `..` popped): `open("team/space")` from a
/// brains root entered through a symlink alias, where the
/// physical cwd shows no `brains` segment. `None` for an absolute
/// path, an escaping leading `..`, or a non-name spelling.
fn relative_candidate(dir: &Path) -> Option<BrainName> {
    if dir.is_absolute() {
        return None;
    }
    let normalized = normalize_lexical(dir);
    let mut segs: Vec<String> = Vec::new();
    for c in normalized.components() {
        match c {
            std::path::Component::Normal(seg) => segs.push(seg.to_string_lossy().into_owned()),
            _ => return None,
        }
    }
    if segs.is_empty() {
        return None;
    }
    BrainName::parse(&segs.join("/")).ok()
}

/// Known catalog-root evidence, in store terms: a `brains`
/// directory is a catalog root when its parent is a braind home —
/// the home carries its `catalog.sqlite` beside `brains/`
/// ([`crate::BraindHome::catalog_path`], opened by the daemon at
/// startup) AND that file is a catalog this build owns: its
/// `application_id` ownership marker ([`schema::CATALOG_APP_ID`])
/// is verified through a READ-ONLY connection, so an empty or
/// foreign leftover at the catalog path proves nothing. A literal
/// `brains` segment whose parent is no such home proves nothing
/// either: inside a symlinked alias root (`brains -> store`) a
/// brain NAME can itself contain a `brains` segment
/// (`team/brains/sub/space`), and the physical cwd under that
/// inner segment looks exactly like a cwd under a genuine root —
/// the segment alone must never grant the cwd-tied exception
/// below.
fn is_catalog_root(root: &Path) -> bool {
    root.parent().is_some_and(|home| {
        let path = crate::BraindHome::new(home).catalog_path();
        Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .and_then(|conn| {
                conn.busy_timeout(std::time::Duration::from_secs(5))?;
                conn.query_row("PRAGMA application_id", [], |r| r.get::<_, i32>(0))
            })
            .is_ok_and(|id| id == schema::CATALOG_APP_ID)
    })
}

/// The root/name pair the caller spelled EXPLICITLY, when the
/// caller spelled a brains root as the first component AND that
/// spelling proves a catalog address: the suffix after `brains`
/// is nonempty, every suffix segment is Normal, the suffix
/// parses as a brain name, and `<cwd>/brains/<name>` IS the
/// opened (lexical) directory. A lone `brains` component names
/// a terminal partition that happens to be called `brains` —
/// it has an empty suffix and spells no root/name pair, so it
/// supplies no such evidence, exactly as a lone `space`
/// supplies none. Addressing the opened directory proves WHICH
/// partition was opened, never which routing name is implicit:
/// two different root/name pairs can address one directory (a
/// verified inner root's `sub/space` and an unverified outer
/// root's `team/brains/sub/space`), so the returned pair ties
/// a spelling only when it IS the pair that produced the
/// selected identity
/// ([`SourceSelection::ties_explicit_pair`]).
fn spelled_explicit_root_pair(
    comps: &[std::path::Component<'_>],
    cwd: &Path,
    dest: &Path,
) -> Option<(PathBuf, BrainName)> {
    use std::path::Component;
    let (first, suffix) = comps.split_first()?;
    if !matches!(first, Component::Normal(seg) if *seg == BRAINS_DIR_NAME) || suffix.is_empty() {
        return None;
    }
    let mut segs: Vec<String> = Vec::new();
    for c in suffix {
        match c {
            Component::Normal(seg) => segs.push(seg.to_string_lossy().into_owned()),
            _ => return None,
        }
    }
    let name = BrainName::parse(&segs.join("/")).ok()?;
    let root = normalize_lexical(cwd).join(BRAINS_DIR_NAME);
    (root.join(name.rel_path()) == normalize_lexical(dest)).then_some((root, name))
}

/// The plain-relative-open contract: a RELATIVE spelling that is
/// not exactly one Normal component cannot by itself prove a
/// catalog identity, because anchoring uses the PHYSICAL cwd — a
/// brains root entered through a symlink alias
/// (`brains -> store`) shows no `brains` segment there, so the
/// true catalog name may carry a prefix (even a literal inner
/// `brains` segment) that the physical path cannot reveal,
/// whatever equivalent spelling reaches the directory
/// (`team/space`, `../store/team/space`, `team/brains/space`,
/// `../space`, `.`, `child/..`). Such a spelling is tied down
/// ONLY with known catalog-root evidence, taken from the ONE
/// candidate selection that produced the name ([`SourceSelection`]:
/// root, addressed name, and the ownership observation travel
/// together — this function probes nothing itself): when the
/// caller spelled a root explicitly, that spelled root/name
/// pair ([`spelled_explicit_root_pair`]) is DECISIVE — it ties
/// only when it IS the pair that produced the selected name,
/// and a spelled pair from a DIFFERENT root that merely
/// addresses the same directory proves which partition was
/// opened, not which of its names is implicit, so it ties
/// nothing and never falls through to the cwd check (the cwd
/// can sit under the verified producing root while the
/// spelling names another root's pair). Only when no explicit
/// pair was spelled does the cwd check apply: the candidate
/// that produced the selected name was OBSERVED to be a
/// verified catalog root and the cwd sits under THAT root
/// (which by construction still contains the destination).
/// Evidence for any
/// other root — an unrelated outer `brains` ancestor, or the
/// same root re-probed at a different moment — can neither
/// validate nor veto the selected candidate. Without that
/// evidence the spelling stays untied and tagged bus appends
/// fail closed until [`Partition::open_in`] / `set_source_name`
/// supplies the root — the plain-relative contract. The
/// single-segment exception is narrower still: ONLY a
/// normalized path of exactly one Normal component (`space` —
/// not `../space`, whose leading `..` is a second component,
/// and not a zero-component `.` or `child/..`, which spell no
/// segment at all) whose anchored destination infers NO catalog
/// candidate keeps the outside-tree fallback. A candidate
/// inferred from the cwd ancestors (`space` opened from inside
/// `.../brains/sub/` spells the candidate `sub/space` against
/// that root) is a catalog identity claim, not a fallback: it
/// needs the same verified-root evidence as any multi-segment
/// spelling, paired with the root that produced it. Every
/// absolute spelling is exempt here — its full lexical path is
/// the evidence the paired derivation measures. `cwd` is the
/// operation's one snapshot; `dest` is the lexical destination
/// anchored to it.
fn relative_spelling_is_untied(
    dir: &Path,
    cwd: &Path,
    dest: &Path,
    selection: &SourceSelection,
) -> bool {
    use std::path::Component;
    if dir.is_absolute() {
        return false;
    }
    let normalized = normalize_lexical(dir);
    let comps: Vec<Component<'_>> = normalized.components().collect();
    if let Some((root, name)) = spelled_explicit_root_pair(&comps, cwd, dest) {
        return !selection.ties_explicit_pair(&root, &name, dest);
    }
    if selection.ties_cwd(cwd, dest) {
        return false;
    }
    // No tying evidence from the selected candidate: the
    // one-component fallback stands only when the anchored
    // destination itself infers no catalog candidate. A
    // candidate inferred from an unverified root — by ANY
    // spelling, one component included — stays untied.
    if matches!(comps.as_slice(), [Component::Normal(_)]) {
        return !selection.candidates.is_empty();
    }
    true
}

/// The brain name of a partition directory relative to a known
/// brains root — the catalog's directory-derived identity, at its
/// FULL depth. Both paths are spelled lexically first
/// ([`lexical_with`] on the operation's one cwd snapshot), so a
/// relative or `..` spelling of either still measures against
/// the same root. This is a purely lexical derivation: whether
/// it names the directory I/O would reach is the caller's to tie
/// down ([`same_directory`]). `None` when `dir` is not under
/// `brains_dir` or the relative path is not an addressable brain
/// name.
fn brain_name_relative(cwd: &Path, brains_dir: &Path, dir: &Path) -> Option<BrainName> {
    let brains_dir = lexical_with(cwd, brains_dir);
    let dir = lexical_with(cwd, dir);
    let rel = dir.strip_prefix(&brains_dir).ok()?;
    let mut segs: Vec<String> = Vec::new();
    for c in rel.components() {
        match c {
            std::path::Component::Normal(seg) => segs.push(seg.to_string_lossy().into_owned()),
            _ => return None,
        }
    }
    if segs.is_empty() {
        return None;
    }
    BrainName::parse(&segs.join("/")).ok()
}

/// One inferred catalog identity, PAIRED with the `brains/` root
/// that produced it: evidence for one root can never validate a
/// name derived from another. `name` is `None` when the suffix
/// under THIS root is not an addressable brain name (a dot
/// segment like `staging.v1` — the catalog walk skips such a
/// directory entirely): that root then addresses no partition
/// here, whatever an inner root's suffix spells.
struct CatalogCandidate {
    root: PathBuf,
    name: Option<BrainName>,
}

/// Every catalog candidate a caller holding only the partition
/// directory could derive: one per `brains/` ancestor, outermost
/// root first, each paired with its root. An ordinary layout has
/// exactly ONE — including an imported partition at
/// `brains/<user>/<host>/<name>`, whose catalog name IS that
/// origin-qualified path (§2) — and a directory outside any
/// `brains/` tree has none. More than one VALID candidate is
/// genuinely ambiguous from the path alone (a brain name with a
/// literal `brains` segment, e.g. `team/brains/space` at
/// `brains/team/brains/space`): no root may be chosen silently,
/// so the caller must name the source through
/// [`Partition::open_in`] / `set_source_name`.
fn catalog_candidates(dir: &Path) -> Vec<CatalogCandidate> {
    use std::path::Component;
    // `open` passes a resolved directory (no `.` / `..` left); the
    // lexical normalization keeps that contract for any other
    // caller — a `..` must pop a segment, never be discarded.
    let dir = normalize_lexical(dir);
    let comps: Vec<Component<'_>> = dir.components().collect();
    let mut candidates = Vec::new();
    let mut root = PathBuf::new();
    for (i, c) in comps.iter().enumerate() {
        root.push(c.as_os_str());
        // An empty relative path (a brain literally named
        // `brains`, or a trailing `brains` segment) names no
        // partition and is skipped.
        if !matches!(c, Component::Normal(seg) if *seg == BRAINS_DIR_NAME) || i + 1 >= comps.len() {
            continue;
        }
        let mut segs: Vec<String> = Vec::new();
        let mut addressable = true;
        for suffix in &comps[i + 1..] {
            match suffix {
                Component::Normal(seg) => segs.push(seg.to_string_lossy().into_owned()),
                _ => addressable = false,
            }
        }
        let name = addressable
            .then(|| BrainName::parse(&segs.join("/")).ok())
            .flatten();
        candidates.push(CatalogCandidate {
            root: root.clone(),
            name,
        });
    }
    candidates
}

/// A catalog candidate with its catalog-ownership observation
/// attached: the observation is taken ONCE, when the candidate
/// list is built for an operation ([`observed_candidates`]),
/// and every later decision about this candidate — which names
/// may bind, and whether a relative spelling is tied to the cwd
/// — reads it from here. Nothing re-probes a root, so catalog
/// availability changing between two observations can never
/// pair a name selected under one observation with ownership
/// evidence from another.
struct ObservedCandidate {
    root: PathBuf,
    name: Option<BrainName>,
    verified: bool,
}

impl ObservedCandidate {
    /// The candidate's name, kept only when its address under
    /// ITS OWN root (`<root>/<name>`) is exactly the directory
    /// the name was derived from.
    fn addressed_name(&self, dir: &Path) -> Option<&BrainName> {
        self.name
            .as_ref()
            .filter(|name| self.root.join(name.rel_path()) == dir)
    }
}

/// Every catalog candidate of `dir`, each paired with the ONE
/// ownership observation of its root for this operation.
fn observed_candidates(dir: &Path) -> Vec<ObservedCandidate> {
    catalog_candidates(dir)
        .into_iter()
        .map(|candidate| {
            let verified = is_catalog_root(&candidate.root);
            ObservedCandidate {
                root: candidate.root,
                name: candidate.name,
                verified,
            }
        })
        .collect()
}

/// The names of the candidates addressing `dir`, outermost root
/// first, duplicates removed.
fn addressed_names<'a>(
    candidates: impl IntoIterator<Item = &'a ObservedCandidate>,
    dir: &Path,
) -> Vec<BrainName> {
    let mut names: Vec<BrainName> = Vec::new();
    for candidate in candidates {
        if let Some(name) = candidate.addressed_name(dir) {
            if !names.contains(name) {
                names.push(name.clone());
            }
        }
    }
    names
}

/// What a partition handle knows about its own source name.
#[derive(Debug, Clone, PartialEq)]
enum SourceIdentity {
    /// Recorded at create/open under a known or unambiguous root, or
    /// supplied explicitly by a caller that knows it.
    Known(BrainName),
    /// Plain `open` found several plausible brains roots; an
    /// explicit source is required before the name may be used.
    Ambiguous(Vec<BrainName>),
    /// Outside any `brains/` tree: `source_name()` falls back to the
    /// directory tail / manifest, as before.
    Unknown,
    /// No derived name can be tied to the opened directory: the
    /// lexical catalog spelling designates a DIFFERENT directory
    /// than the caller's path traverses to (a symlink crossed by
    /// `..`), or a multi-segment relative spelling leaves a
    /// single unprovable candidate. No derived name may be used
    /// until an explicit source is supplied.
    Untied,
}

/// The outside-a-`brains/`-tree source fallback: the directory
/// wins over the manifest — the catalog's rename-by-mv rule —
/// taking the (lexical) directory's trailing segments, as many as
/// the manifest name has, so a same-depth rename is seen; the
/// manifest name when no directory tail parses. Sound only for a
/// directory spelling already tied to the opened directory.
fn fallback_name(manifest_brain: &BrainName, dir: &Path) -> BrainName {
    let depth = manifest_brain.as_str().split('/').count();
    let tail: Vec<String> = normalize_lexical(dir)
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(seg) => Some(seg.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    if tail.len() >= depth {
        if let Ok(name) = BrainName::parse(&tail[tail.len() - depth..].join("/")) {
            return name;
        }
    }
    manifest_brain.clone()
}

/// The source identity selected from one OBSERVED candidate
/// list — a pure function of that snapshot: it probes nothing,
/// so the identity it returns is always the identity those
/// exact ownership observations justify.
fn select_identity(candidates: &[ObservedCandidate], dir: &Path) -> SourceIdentity {
    let dir = normalize_lexical(dir);
    // A VERIFIED catalog root among the ancestors owns the
    // evidence: only names derived relative to a verified root —
    // each checked against ITS root's address — may bind. When
    // no verified root addresses this directory (its relative
    // name is invalid, e.g. a dot segment under it), an explicit
    // source is required: never fall through to a candidate an
    // unverified inner root produced.
    let verified: Vec<&ObservedCandidate> = candidates
        .iter()
        .filter(|candidate| candidate.verified)
        .collect();
    if !verified.is_empty() {
        return match addressed_names(verified, &dir).as_slice() {
            [] => SourceIdentity::Untied,
            [only] => SourceIdentity::Known(only.clone()),
            several => SourceIdentity::Ambiguous(several.to_vec()),
        };
    }
    match addressed_names(candidates, &dir).as_slice() {
        [] => SourceIdentity::Unknown,
        [only] => SourceIdentity::Known(only.clone()),
        several => SourceIdentity::Ambiguous(several.to_vec()),
    }
}

/// One operation's complete source evidence: the observed
/// candidates (producing root + addressed name + the ownership
/// observation, together) and the identity selected from them.
/// The final plain-open decision — including cwd eligibility of
/// a relative spelling — is derived from THIS selection alone,
/// never from a second probe.
struct SourceSelection {
    identity: SourceIdentity,
    candidates: Vec<ObservedCandidate>,
}

impl SourceSelection {
    fn for_dir(dir: &Path) -> Self {
        let dir = normalize_lexical(dir);
        let candidates = observed_candidates(&dir);
        let identity = select_identity(&candidates, &dir);
        SourceSelection {
            identity,
            candidates,
        }
    }

    /// Whether this selection ties a relative spelling opened
    /// from `cwd` to `dest`: the SAME candidate that produced
    /// the selected name was observed verified, and the cwd
    /// sits under THAT candidate's root (which by construction
    /// contains the destination it addresses). Any other root's
    /// state — an unrelated outer `brains` ancestor of the cwd
    /// included — is not consulted.
    fn ties_cwd(&self, cwd: &Path, dest: &Path) -> bool {
        let SourceIdentity::Known(selected) = &self.identity else {
            return false;
        };
        let cwd = normalize_lexical(cwd);
        let dest = normalize_lexical(dest);
        self.candidates.iter().any(|candidate| {
            candidate.verified
                && candidate.addressed_name(&dest) == Some(selected)
                && cwd.starts_with(&candidate.root)
        })
    }

    /// Whether an explicitly spelled root/name pair ties a
    /// relative spelling to `dest`: the pair must BE the
    /// candidate that produced the selected name — the same
    /// root, addressing the destination under the same name the
    /// selection holds. A pair from a different root can
    /// address the same directory under a different name (an
    /// outer root's `team/brains/sub/space` for a verified
    /// inner root's selected `sub/space`): it disagrees with
    /// the producing candidate and ties nothing, whatever
    /// directory it reaches. Reads only this selection's
    /// snapshot — nothing is re-probed.
    fn ties_explicit_pair(&self, root: &Path, name: &BrainName, dest: &Path) -> bool {
        let SourceIdentity::Known(selected) = &self.identity else {
            return false;
        };
        if selected != name {
            return false;
        }
        let root = normalize_lexical(root);
        let dest = normalize_lexical(dest);
        self.candidates.iter().any(|candidate| {
            normalize_lexical(&candidate.root) == root
                && candidate.addressed_name(&dest) == Some(selected)
        })
    }
}

/// The source identity a PLAIN open/create establishes from the
/// designated directory alone — one derivation shared by both, so
/// a partition's creation handle and a later reopened handle can
/// never disagree about its source name. Catalog identity is
/// derived from the lexical spelling and recorded only when that
/// spelling provably designates the directory I/O reached
/// (canonical equality): under a `brains/` root the lexical path
/// at FULL depth is then authoritative; several plausible
/// `brains/` ancestors stay Ambiguous; outside a `brains/` tree
/// the identity is Unknown and `source_name()` falls back. When
/// the spellings diverge — a symlink crossed by `..` — the
/// identity stays Untied. A relative spelling the physical cwd
/// cannot tie to a containing VERIFIED brains root (see
/// [`relative_spelling_is_untied`]) must never silently bind the
/// suggested identity either: the plausible names become the
/// Ambiguous candidates when they disagree, Untied when only one
/// unprovable name remains. `dir` is the caller's own spelling,
/// `cwd` the operation's one snapshot, `io_dir` its anchoring.
fn plain_source_identity(
    dir: &Path,
    cwd: &Path,
    io_dir: &Path,
    manifest_brain: &BrainName,
) -> SourceIdentity {
    let lexical = normalize_lexical(io_dir);
    // ONE selection for the whole decision: the identity and
    // the relative-spelling verdict below both derive from this
    // single observed candidate list.
    let mut selection = None;
    let mut identity = if same_directory(io_dir, &lexical) {
        let selected = SourceSelection::for_dir(&lexical);
        let identity = selected.identity.clone();
        selection = Some(selected);
        identity
    } else {
        SourceIdentity::Untied
    };
    let untied = selection
        .as_ref()
        .is_some_and(|selected| relative_spelling_is_untied(dir, cwd, &lexical, selected));
    if untied && matches!(identity, SourceIdentity::Known(_) | SourceIdentity::Unknown) {
        let mut candidates: Vec<BrainName> = Vec::new();
        let plausible = relative_candidate(dir)
            .into_iter()
            .chain(match &identity {
                SourceIdentity::Known(name) => Some(name.clone()),
                _ => None,
            })
            .chain([fallback_name(manifest_brain, &lexical)]);
        for name in plausible {
            if !candidates.contains(&name) {
                candidates.push(name);
            }
        }
        identity = if candidates.len() > 1 {
            SourceIdentity::Ambiguous(candidates)
        } else {
            SourceIdentity::Untied
        };
    }
    identity
}

/// Feedback outcomes — closed vocabulary (DESIGN-v1 §6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Used,
    Misleading,
    Stale,
}

impl Outcome {
    /// Blend contribution before the tanh squash (DESIGN-v1 §11).
    pub fn weight(self) -> f32 {
        match self {
            Outcome::Used => 1.0,
            Outcome::Misleading => -2.0,
            Outcome::Stale => -1.0,
        }
    }
}

impl fmt::Display for Outcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Outcome::Used => "used",
            Outcome::Misleading => "misleading",
            Outcome::Stale => "stale",
        })
    }
}

impl FromStr for Outcome {
    type Err = StoreError;
    fn from_str(s: &str) -> Result<Self> {
        match s {
            "used" => Ok(Outcome::Used),
            "misleading" => Ok(Outcome::Misleading),
            "stale" => Ok(Outcome::Stale),
            other => Err(StoreError::UnknownVocab {
                what: "outcome",
                value: other.to_string(),
                expected: "used | misleading | stale",
            }),
        }
    }
}

/// Space/bundle kind (D1): what role a partition plays on the bus.
/// Stored as OPTIONAL manifest keys (`space_kind`, `bundle_space`)
/// read via `manifest_get`, never required — a partition predating
/// D1 has neither key and is a plain brain forever. Set ONLY at
/// creation (the set-once [`Partition::set_space_kind`] enforces
/// it); a bundle executes BY REFERENCE into its space partition
/// via `item_refs` record refs (`space:items:n` / `space:events:id`
/// — no new ref_type).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum PartitionKind {
    #[default]
    Plain,
    Space,
    Bundle {
        space: BrainName,
    },
}

impl PartitionKind {
    /// The `space_kind` manifest spelling (`None` = key absent).
    fn as_str(&self) -> Option<&'static str> {
        match self {
            PartitionKind::Plain => None,
            PartitionKind::Space => Some("space"),
            PartitionKind::Bundle { .. } => Some("bundle"),
        }
    }

    /// Short label for refusal messages.
    fn label(&self) -> String {
        match self {
            PartitionKind::Plain => "plain".into(),
            PartitionKind::Space => "space".into(),
            PartitionKind::Bundle { space } => format!("bundle({space})"),
        }
    }
}

/// The partition's self-description, stored as manifest key/value rows.
/// The catalog is rebuilt by scanning these — the partition is the truth.
#[derive(Debug, Clone, PartialEq)]
pub struct Manifest {
    /// The LOCAL hierarchical name (`plan/foo`); the canonical name is
    /// `origin.user/origin.host/brain` (DESIGN-v1 §2).
    pub brain: BrainName,
    pub description: String,
    pub origin: HostOrigin,
    pub model: String,
    pub model_revision: String,
    pub model_dim: usize,
    pub pinned: bool,
    pub default_window_days: Option<u32>,
    pub created_at: DateTime<Utc>,
}

/// What the semantic plane tells the exact plane about one record version:
/// exactly the fields the derived indexes need (DESIGN-v1 §3).
#[derive(Debug, Clone, PartialEq)]
pub struct VersionMeta {
    pub entity_id: String,
    pub version_id: String,
    /// Per-entity revision counter — THE order key; newest-wins = max(rev).
    pub rev: i64,
    pub tombstone: bool,
    /// The edges of this version; every `to_ref` is brain-qualified.
    pub links: Vec<Edge>,
    /// Topics of this version — feeds the derived topic_index.
    pub topics: Vec<String>,
}

/// One link-index edge (§8.5): `rel` to `to_ref`, and for a chunk-range
/// citation the cited span of the target record — so the snippet a
/// summary covers can find that summary FIRST among its backlinks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edge {
    pub rel: String,
    pub to_ref: String,
    /// Inclusive chunk span of the cited record (`#a-b`; a focus `#a` is
    /// `a-a`). `None` for whole-record, row, and explicit-link edges.
    pub span: Option<(u32, u32)>,
}

impl Edge {
    pub fn new(rel: impl Into<String>, to_ref: impl Into<String>) -> Self {
        Edge {
            rel: rel.into(),
            to_ref: to_ref.into(),
            span: None,
        }
    }
}

/// One backlink: the citing entity, the edge's rel, and — when the
/// lookup named a chunk — the tightest span of its citation covering it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Backlink {
    pub from_entity: String,
    pub rel: String,
    pub covers: Option<(u32, u32)>,
}

/// A shadow-index row: the current version of one entity.
#[derive(Debug, Clone, PartialEq)]
pub struct ShadowEntry {
    pub entity_id: String,
    pub current_version_id: String,
    pub current_rev: i64,
    pub tombstoned: bool,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct RebuildStats {
    pub entities: usize,
    pub tombstoned: usize,
    pub links: usize,
}

/// An open partition. The daemon holds exactly one `Partition` per brain
/// and shares it across sessions; the connection mutex serializes SQLite
/// access (writers are additionally serialized by the daemon's per-brain
/// write mutex, one level up).
pub struct Partition {
    dir: PathBuf,
    conn: Arc<Mutex<Connection>>,
    /// The read-only query surface (§6): a second connection opened
    /// read-only with `query_only` and an authorizer allowing only
    /// SELECT/READ/FUNCTION — safe by construction, not by gating.
    ro: Arc<Mutex<Connection>>,
    /// Set when a post-publication failure could not be healed inline
    /// (DESIGN-v1 §8): further writes refuse until the partition is
    /// reopened, so a duplicate `rev` can never be minted on top of an
    /// unknown state. Reads stay available.
    poisoned: Arc<std::sync::atomic::AtomicBool>,
    /// The authoritative source name recorded at open/create (the
    /// full catalog-relative directory path under a `brains/` root)
    /// or supplied later by a caller that knows it — see
    /// [`Partition::source_name`].
    source_name: Arc<Mutex<SourceIdentity>>,
}

/// The read-only connection: refuses every statement but SELECT at the
/// authorizer, and `query_only` refuses writes below it. Pragmas are set
/// BEFORE the authorizer is installed (it would deny them).
fn open_readonly(state_path: &Path) -> Result<Connection> {
    use rusqlite::hooks::{AuthAction, Authorization};
    let ro = Connection::open_with_flags(state_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    ro.pragma_update(None, "query_only", true)?;
    ro.busy_timeout(std::time::Duration::from_secs(5))?;
    // The progress handler only fires between VM instructions, so one
    // expensive function call runs past the deadline uninterrupted. Bound
    // the work a single instruction can do: cap the size of any string or
    // blob a query can build, cap LIKE/GLOB patterns (matching costs input
    // × pattern), and refuse the built-ins whose cost multiplies their
    // argument sizes outright.
    ro.set_limit(
        rusqlite::limits::Limit::SQLITE_LIMIT_LENGTH,
        QUERY_MAX_VALUE_BYTES,
    )?;
    ro.set_limit(
        rusqlite::limits::Limit::SQLITE_LIMIT_LIKE_PATTERN_LENGTH,
        QUERY_MAX_PATTERN_BYTES,
    )?;
    ro.authorizer(Some(|ctx: rusqlite::hooks::AuthContext<'_>| {
        match ctx.action {
            AuthAction::Function { function_name }
                if QUERY_DENIED_FUNCTIONS
                    .iter()
                    .any(|f| f.eq_ignore_ascii_case(function_name)) =>
            {
                Authorization::Deny
            }
            AuthAction::Select
            | AuthAction::Read { .. }
            | AuthAction::Function { .. }
            | AuthAction::Recursive => Authorization::Allow,
            _ => Authorization::Deny,
        }
    }))?;
    Ok(ro)
}

/// Largest string or blob a read-only query may construct or return.
pub const QUERY_MAX_VALUE_BYTES: i32 = 1024 * 1024;

/// Longest LIKE / GLOB pattern. At the value cap a worst-case match
/// (`%aaa…b` over a run of `a`) costs ~0.1 s — inside one instruction.
pub const QUERY_MAX_PATTERN_BYTES: i32 = 128;

/// Total cell bytes one query may return, whatever the row count.
pub const QUERY_MAX_RESULT_BYTES: usize = 4 * 1024 * 1024;

/// Most result columns: SQLite materializes a whole row before returning
/// it, so the column count bounds what one step can build.
pub const QUERY_MAX_COLUMNS: usize = 64;

/// Built-ins whose cost grows with the PRODUCT of their argument sizes,
/// all within one VM instruction, where neither the progress handler nor
/// the between-row deadline can stop them. Measured on SQLite 3.46:
/// `instr` / `replace` ~5 s at the value cap, `trim(x, set)` ~4 s at
/// 64 KiB per side, two-argument `unhex` ~13 s at 256 KiB, `json_patch`
/// ~3 s at 250 KB. Refused at prepare by the authorizer.
pub const QUERY_DENIED_FUNCTIONS: &[&str] = &[
    "instr",
    "replace",
    "trim",
    "ltrim",
    "rtrim",
    "unhex",
    "json_patch",
    "jsonb_patch",
];

/// What a query result costs against [`QUERY_MAX_RESULT_BYTES`], measured
/// before the cell is copied out.
fn cell_bytes(v: &rusqlite::types::ValueRef<'_>) -> usize {
    use rusqlite::types::ValueRef as R;
    match v {
        R::Null => 4,
        R::Integer(_) | R::Real(_) => 8,
        R::Text(t) => t.len(),
        // Blobs come back as their length only.
        R::Blob(_) => 24,
    }
}

/// The rows of one read-only query, JSON-shaped.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct QueryResult {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<serde_json::Value>>,
    /// More rows existed than `limit` allowed.
    pub truncated: bool,
}

fn sql_param(v: &serde_json::Value) -> Result<rusqlite::types::Value> {
    use rusqlite::types::Value as V;
    Ok(match v {
        serde_json::Value::Null => V::Null,
        serde_json::Value::Bool(b) => V::Integer(*b as i64),
        serde_json::Value::Number(n) => match n.as_i64() {
            Some(i) => V::Integer(i),
            None if n.is_u64() => {
                return Err(StoreError::InvalidQuery(format!(
                    "integer {n} exceeds SQLite i64::MAX"
                )))
            }
            None => match n.as_f64() {
                Some(f) if f.is_finite() => V::Real(f),
                _ => {
                    return Err(StoreError::InvalidQuery(format!(
                        "unrepresentable number {n}"
                    )))
                }
            },
        },
        serde_json::Value::String(s) => V::Text(s.clone()),
        other => {
            return Err(StoreError::InvalidQuery(format!(
                "params must be scalars, got {other}"
            )))
        }
    })
}

fn json_cell(v: rusqlite::types::ValueRef<'_>) -> serde_json::Value {
    use rusqlite::types::ValueRef as R;
    match v {
        R::Null => serde_json::Value::Null,
        R::Integer(i) => serde_json::json!(i),
        R::Real(f) => serde_json::json!(f),
        R::Text(t) => serde_json::Value::String(String::from_utf8_lossy(t).into_owned()),
        R::Blob(b) => serde_json::json!({ "blob_bytes": b.len() }),
    }
}

impl fmt::Debug for Partition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Partition").field("dir", &self.dir).finish()
    }
}

impl Partition {
    /// Create a new partition directory with a fresh state.sqlite carrying
    /// the manifest. Refuses a directory that already holds a partition.
    /// The source identity is established from the designated
    /// directory under the SAME rules as plain [`Partition::open`]
    /// ([`plain_source_identity`]) — never from the manifest name
    /// alone, which a deeper directory (`brains/team/space` for
    /// brain `space`) would contradict on reopen. The anchored
    /// directory is retained, so a later cwd change cannot split
    /// `lance_dir()` from the opened SQLite side.
    pub fn create(dir: &Path, manifest: &Manifest) -> Result<Self> {
        Self::create_with_kind(dir, manifest, &PartitionKind::Plain)
    }

    /// Create a partition with a space/bundle kind (D1): the kind is
    /// written into the manifest at creation and can never change
    /// afterward. A bundle must name a DIFFERENT brain as its space.
    pub fn create_with_kind(dir: &Path, manifest: &Manifest, kind: &PartitionKind) -> Result<Self> {
        if let PartitionKind::Bundle { space } = kind {
            if *space == manifest.brain {
                return Err(StoreError::PartitionKindConflict {
                    existing: "plain".into(),
                    requested: format!("bundle({space}) is the bundle's own brain"),
                });
            }
        }
        let cwd = cwd_snapshot_for(dir.is_relative())?;
        Self::create_at(&anchored_with(&cwd, dir), &cwd, dir, manifest, kind)
    }

    fn create_at(
        io_dir: &Path,
        cwd: &Path,
        spelling: &Path,
        manifest: &Manifest,
        kind: &PartitionKind,
    ) -> Result<Self> {
        // The retained directory is the checked one — never relative.
        if io_dir.is_relative() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!(
                    "partition directory {} was not anchored to a cwd snapshot",
                    spelling.display()
                ),
            )
            .into());
        }
        let state_path = io_dir.join(STATE_DB);
        if state_path.exists() {
            return Err(StoreError::AlreadyExists(spelling.display().to_string()));
        }
        std::fs::create_dir_all(io_dir)?;
        let conn = Connection::open(&state_path)?;
        schema::init_state(&conn, &state_path.display().to_string())?;
        let p = Partition {
            dir: io_dir.to_path_buf(),
            conn: Arc::new(Mutex::new(conn)),
            ro: Arc::new(Mutex::new(open_readonly(&state_path)?)),
            poisoned: Arc::default(),
            source_name: Arc::new(Mutex::new(plain_source_identity(
                spelling,
                cwd,
                io_dir,
                &manifest.brain,
            ))),
        };
        p.write_manifest(manifest)?;
        // The bus source incarnation (see `bus_source_id`): a fresh
        // partition file is a fresh log, whatever name it carries.
        p.manifest_set("bus_source_id", &ulid::Ulid::new().to_string())?;
        // Kind keys are OPTIONAL and written only for space/bundle:
        // a plain partition's manifest stays byte-identical to pre-D1.
        if let Some(k) = kind.as_str() {
            p.manifest_set("space_kind", k)?;
        }
        if let PartitionKind::Bundle { space } = kind {
            p.manifest_set("bundle_space", &space.to_string())?;
        }
        // A freshly created partition is, definitionally, on the current
        // chunk denorm format.
        p.set_knowledge_format(crate::knowledge::KNOWLEDGE_FORMAT)?;
        p.manifest_set("index_format", &crate::knowledge::INDEX_FORMAT.to_string())?;
        Ok(p)
    }

    /// Create a partition at its catalog address under a known brains
    /// root (`<brains_dir>/<manifest.brain>`): the source name the bus
    /// stamps is the explicit root-relative name this call
    /// constructs. The cwd is captured once: the root is anchored
    /// to that snapshot and the anchored target directory is what
    /// creation opens and retains.
    pub fn create_in(brains_dir: &Path, manifest: &Manifest) -> Result<Self> {
        Self::create_in_with_kind(brains_dir, manifest, &PartitionKind::Plain)
    }

    /// [`Partition::create_in`] with a space/bundle kind (D1).
    pub fn create_in_with_kind(
        brains_dir: &Path,
        manifest: &Manifest,
        kind: &PartitionKind,
    ) -> Result<Self> {
        if let PartitionKind::Bundle { space } = kind {
            if *space == manifest.brain {
                return Err(StoreError::PartitionKindConflict {
                    existing: "plain".into(),
                    requested: format!("bundle({space}) is the bundle's own brain"),
                });
            }
        }
        let cwd = cwd_snapshot_for(brains_dir.is_relative())?;
        let target = anchored_with(&cwd, brains_dir).join(manifest.brain.rel_path());
        let p = Self::create_at(&target, &cwd, &target, manifest, kind)?;
        p.set_source_name(manifest.brain.clone());
        Ok(p)
    }

    /// Read the manifest through a READ-ONLY connection: validates
    /// `application_id`/`user_version` and refuses foreign, empty,
    /// behind-version (never migrated here), or too-new databases
    /// without applying WAL or any DDL. Standalone readers that only
    /// need the manifest (exporters) must use this, never [`Self::open`].
    pub fn manifest_readonly(dir: &Path) -> Result<Manifest> {
        Self::open_readonly(dir)?.manifest()
    }

    /// Open a partition READ-ONLY: validates `application_id`/
    /// `user_version` (foreign, empty, behind-version, and too-new
    /// databases refuse, never migrate) and the manifest on the SAME
    /// handle it returns, for standalone readers that need more than
    /// the manifest (ledger/collection projections, Lance scans).
    /// Never [`Self::open`], which migrates in place. `conn` is a
    /// plain read-only connection (no untrusted-SQL authorizer or
    /// 1 MiB value cap — the exact plane reads large values); `ro`
    /// keeps the restricted query surface. Source identity stays
    /// `Unknown`: standalone readers never stamp bus provenance.
    pub fn open_readonly(dir: &Path) -> Result<Self> {
        let state_path = dir.join(STATE_DB);
        if !state_path.is_file() {
            return Err(StoreError::NotAPartition(dir.display().to_string()));
        }
        let path = state_path.display().to_string();
        let conn =
            Connection::open_with_flags(&state_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let found: i32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if found == 0 {
            return Err(StoreError::NotAPartition(path));
        }
        if found > schema::STATE_SCHEMA_VERSION {
            return Err(StoreError::SchemaTooNew {
                path,
                found,
                supported: schema::STATE_SCHEMA_VERSION,
            });
        }
        let app_id: i32 = conn.query_row("PRAGMA application_id", [], |r| r.get(0))?;
        if app_id != schema::STATE_APP_ID {
            return Err(StoreError::NotAPartition(path));
        }
        if found < schema::STATE_SCHEMA_VERSION {
            return Err(StoreError::SchemaBehind {
                path,
                found,
                supported: schema::STATE_SCHEMA_VERSION,
            });
        }
        let probe = Partition {
            source_name: Arc::new(Mutex::new(SourceIdentity::Unknown)),
            dir: dir.to_path_buf(),
            conn: Arc::new(Mutex::new(conn)),
            ro: Arc::new(Mutex::new(open_readonly(&state_path)?)),
            poisoned: Arc::default(),
        };
        probe.manifest()?;
        Ok(probe)
    }

    /// Open an existing partition. An uninitialized or foreign SQLite
    /// file is refused untouched (`check_state` reads the version
    /// before applying any pragma), but an OWNED partition behind the
    /// current version IS migrated forward in place (WAL + DDL in
    /// `schema::check_state`) — so this mutates and must only be used
    /// by the daemon/owner, never by standalone readers.
    pub fn open(dir: &Path) -> Result<Self> {
        // The cwd is captured ONCE, before any filesystem access —
        // a relative spelling under an unreadable cwd refuses with
        // the cwd io error rather than anchoring to nothing. I/O
        // uses ONLY the caller's own path anchored to that
        // snapshot, traversed by the OS exactly as spelled (`..`,
        // symlinks, and missing intermediates included), and that
        // anchored path stays the handle's own directory, so later
        // `lance_dir()` joins name the same designated directory
        // even if the cwd moves. The refusal still names the
        // caller's own spelling.
        let cwd = cwd_snapshot_for(dir.is_relative())?;
        Self::open_at(&anchored_with(&cwd, dir), &cwd, dir)
    }

    /// Open the ALREADY-ANCHORED `io_dir` an entry point derived
    /// from its one cwd snapshot: the directory checked, opened,
    /// and retained is exactly this path — never re-anchored and
    /// never relative. `spelling` is the caller's own path, kept
    /// for refusals and for the plain-relative source derivation.
    fn open_at(io_dir: &Path, cwd: &Path, spelling: &Path) -> Result<Self> {
        if io_dir.is_relative() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!(
                    "partition directory {} was not anchored to a cwd snapshot",
                    spelling.display()
                ),
            )
            .into());
        }
        let state_path = io_dir.join(STATE_DB);
        if !state_path.is_file() {
            return Err(StoreError::NotAPartition(spelling.display().to_string()));
        }
        let conn = Connection::open(&state_path)?;
        schema::check_state(&conn, &state_path.display().to_string())?;
        let p = Partition {
            // Placeholder until the manifest validates below; the
            // real identity derives from it in the same step.
            source_name: Arc::new(Mutex::new(SourceIdentity::Unknown)),
            dir: io_dir.to_path_buf(),
            conn: Arc::new(Mutex::new(conn)),
            ro: Arc::new(Mutex::new(open_readonly(&state_path)?)),
            poisoned: Arc::default(),
        };
        let manifest = p.manifest()?; // validate completeness on open — refuse a hollow partition loudly
        *p.source_name.lock().unwrap() =
            plain_source_identity(spelling, cwd, io_dir, &manifest.brain);
        Ok(p)
    }

    /// Open a partition under a KNOWN brains root, recording the full
    /// catalog-relative name (`dir` under `brains_dir`, every segment)
    /// as its authoritative source name. Refuses a directory that is
    /// not an addressable partition path under that root. This is the
    /// authoritative form of the brains-relative identity: it stays
    /// exact even when the name itself contains a literal `brains`
    /// segment, where plain [`Partition::open`] cannot tell which
    /// `brains/` ancestor is the root and refuses to guess. The
    /// derived name is recorded only when its address under the
    /// caller's root AS TRAVERSED BY THE OS provably designates the
    /// directory the caller's path traverses to (canonical
    /// equality); a symlink crossed by `..` in either spelling
    /// refuses with [`StoreError::UntiedSourceName`] instead of
    /// stamping the other directory's name on this partition. The
    /// cwd is captured ONCE: the name, the checked caller
    /// directory, and the addressed root all anchor to that one
    /// snapshot, the address check runs BEFORE the database is
    /// opened (a mismatched pair is refused untouched — never
    /// migrated), and the exact anchored `caller_dir` that passed
    /// the check is what gets opened — the caller's relative
    /// spelling is never resolved a second time.
    pub fn open_in(brains_dir: &Path, dir: &Path) -> Result<Self> {
        let cwd = cwd_snapshot_for(brains_dir.is_relative() || dir.is_relative())?;
        let name = brain_name_relative(&cwd, brains_dir, dir).ok_or_else(|| {
            StoreError::NotAPartition(format!(
                "{} is not a partition directory under brains root {}",
                dir.display(),
                brains_dir.display()
            ))
        })?;
        let caller_dir = anchored_with(&cwd, dir);
        if !caller_dir.join(STATE_DB).is_file() {
            return Err(StoreError::NotAPartition(dir.display().to_string()));
        }
        let addressed = anchored_with(&cwd, brains_dir).join(name.rel_path());
        if !same_directory(&addressed, &caller_dir) {
            return Err(StoreError::UntiedSourceName {
                path: dir.display().to_string(),
            });
        }
        // The exact checked anchored directory opens through the
        // private helper — the caller's spelling is never
        // re-anchored against a second cwd snapshot.
        let p = Self::open_at(&caller_dir, &cwd, dir)?;
        p.set_source_name(name);
        Ok(p)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Another handle onto this open partition — same connections, poison
    /// flag and source name — for a write that runs in its own task.
    pub(crate) fn handle(&self) -> Partition {
        Partition {
            dir: self.dir.clone(),
            conn: self.conn.clone(),
            ro: self.ro.clone(),
            poisoned: self.poisoned.clone(),
            source_name: self.source_name.clone(),
        }
    }

    /// Record the authoritative source name from a caller that knows
    /// it exactly — the daemon, whose catalog identity is the
    /// directory path under `brains/` (rename-by-mv works there;
    /// catalog.rs). The daemon wiring that calls this is E2's; the
    /// store itself already records the same identity at
    /// [`Partition::open`] / [`Partition::open_in`] / create time.
    pub fn set_source_name(&self, name: BrainName) {
        *self.source_name.lock().unwrap() = SourceIdentity::Known(name);
    }

    /// The authoritative name of THIS partition as a source (what its
    /// pointers spell), in resolution order:
    ///
    /// 1. the name recorded at open/create — under a `brains/` root
    ///    the FULL catalog-relative directory path, so a
    ///    depth-changing rename-by-mv (`brains/space` →
    ///    `brains/team/space`) is seen exactly as the catalog sees
    ///    it — or an explicit [`Partition::set_source_name`];
    /// 2. outside any `brains/` tree, the directory wins over the
    ///    manifest — the catalog's rename-by-mv rule — taking the
    ///    directory's trailing segments (as many as the manifest name
    ///    has, so a same-depth rename is seen);
    /// 3. the manifest name, when no directory tail parses.
    ///
    /// A plain [`Partition::open`] that found several plausible
    /// brains roots has NO source name to return: it refuses with
    /// [`StoreError::AmbiguousSourceName`] until [`Partition::open_in`]
    /// or [`Partition::set_source_name`] supplies the explicit name,
    /// rather than silently binding one root's spelling. The same
    /// refusal, as [`StoreError::UntiedSourceName`], applies when
    /// the lexical catalog spelling designates a different
    /// directory than the caller's path traverses to (a symlink
    /// crossed by `..`): the fallback tail of that other spelling
    /// must never be stamped on this partition either.
    pub fn source_name(&self) -> Result<BrainName> {
        match self.source_name.lock().unwrap().clone() {
            SourceIdentity::Known(name) => return Ok(name),
            SourceIdentity::Ambiguous(candidates) => {
                return Err(StoreError::AmbiguousSourceName {
                    path: self.dir.display().to_string(),
                    candidates: candidates.iter().map(|c| c.as_str().to_string()).collect(),
                });
            }
            SourceIdentity::Untied => {
                return Err(StoreError::UntiedSourceName {
                    path: self.dir.display().to_string(),
                });
            }
            SourceIdentity::Unknown => {}
        }
        let manifest = self.manifest()?;
        // Unknown means the stored (IO) spelling was tied to its
        // lexical spelling at open, so the lexical tail below does
        // name this directory.
        Ok(fallback_name(&manifest.brain, &self.dir))
    }

    pub fn lance_dir(&self) -> PathBuf {
        self.dir.join(LANCE_DIR)
    }

    /// Exact-plane module access to the connection (same crate).
    pub(crate) fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap()
    }

    /// The read-only `SELECT` surface (§6): one statement, positional
    /// scalar params, a row cap, a result-byte budget, and a wall-clock
    /// timeout enforced by the progress handler (with the per-instruction
    /// bounds set in `open_readonly`). Anything but a read is refused at
    /// prepare time by the authorizer; `query_only` refuses writes below it.
    pub fn query(
        &self,
        sql: &str,
        params: &[serde_json::Value],
        limit: usize,
        timeout: std::time::Duration,
    ) -> Result<QueryResult> {
        self.run_query(sql, params, limit, QUERY_MAX_RESULT_BYTES, false, timeout)
    }

    /// The same read as [`Partition::query`] under a caller's byte budget
    /// (at most [`QUERY_MAX_RESULT_BYTES`]), where running out of budget
    /// TRUNCATES instead of refusing — a view's inline result (§8.3) is a
    /// preview whose query is echoed for the rerun, not the answer itself.
    /// The first row is always kept, so a non-empty result never comes
    /// back empty-but-truncated.
    pub fn query_preview(
        &self,
        sql: &str,
        params: &[serde_json::Value],
        limit: usize,
        max_bytes: usize,
        timeout: std::time::Duration,
    ) -> Result<QueryResult> {
        self.run_query(
            sql,
            params,
            limit,
            max_bytes.min(QUERY_MAX_RESULT_BYTES),
            true,
            timeout,
        )
    }

    fn run_query(
        &self,
        sql: &str,
        params: &[serde_json::Value],
        limit: usize,
        max_bytes: usize,
        truncate_on_budget: bool,
        timeout: std::time::Duration,
    ) -> Result<QueryResult> {
        let conn = self.ro.lock().unwrap();
        let deadline = std::time::Instant::now() + timeout;
        conn.progress_handler(1_000, Some(move || std::time::Instant::now() >= deadline))?;
        let run = || -> Result<QueryResult> {
            let mut stmt = conn.prepare(sql).map_err(|e| {
                let msg = e.to_string();
                StoreError::InvalidQuery(if msg.contains("not authorized") {
                    format!(
                        "{msg}: query runs SELECT only, without {} (their cost multiplies argument sizes past the timeout; use LIKE with a short pattern, substr, json_extract)",
                        QUERY_DENIED_FUNCTIONS.join(", ")
                    )
                } else {
                    msg
                })
            })?;
            if !stmt.readonly() {
                return Err(StoreError::InvalidQuery("only SELECT is allowed".into()));
            }
            let columns: Vec<String> = stmt.column_names().iter().map(|c| c.to_string()).collect();
            if columns.len() > QUERY_MAX_COLUMNS {
                return Err(StoreError::InvalidQuery(format!(
                    "{} result columns (at most {QUERY_MAX_COLUMNS})",
                    columns.len()
                )));
            }
            let bound: Vec<rusqlite::types::Value> =
                params.iter().map(sql_param).collect::<Result<_>>()?;
            let mut rows = stmt
                .query(rusqlite::params_from_iter(bound.iter()))
                .map_err(|e| StoreError::InvalidQuery(e.to_string()))?;
            let mut out = Vec::new();
            let mut truncated = false;
            let mut bytes = 0usize;
            loop {
                let row = match rows.next() {
                    Ok(Some(r)) => r,
                    Ok(None) => break,
                    Err(rusqlite::Error::SqliteFailure(e, _))
                        if e.code == rusqlite::ErrorCode::OperationInterrupted =>
                    {
                        return Err(StoreError::QueryTimeout(timeout));
                    }
                    Err(e) => return Err(StoreError::InvalidQuery(e.to_string())),
                };
                // The deadline is also checked between rows: the progress
                // handler cannot see time spent inside one instruction.
                if std::time::Instant::now() >= deadline {
                    return Err(StoreError::QueryTimeout(timeout));
                }
                if out.len() >= limit.max(1) {
                    truncated = true;
                    break;
                }
                // Charge the row BEFORE copying it out: the row cap alone
                // lets wide, near-limit cells add up to gigabytes.
                let cells: Vec<rusqlite::types::ValueRef<'_>> = (0..columns.len())
                    .map(|i| row.get_ref(i))
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .map_err(|e| StoreError::InvalidQuery(e.to_string()))?;
                bytes += cells.iter().map(cell_bytes).sum::<usize>();
                if bytes > max_bytes && truncate_on_budget && !out.is_empty() {
                    truncated = true;
                    break;
                }
                if bytes > QUERY_MAX_RESULT_BYTES {
                    return Err(StoreError::InvalidQuery(format!(
                        "result exceeds {} MiB after {} rows: select fewer or narrower columns (substr, length) or lower the limit",
                        QUERY_MAX_RESULT_BYTES >> 20,
                        out.len()
                    )));
                }
                out.push(cells.into_iter().map(json_cell).collect());
            }
            Ok(QueryResult {
                columns,
                rows: out,
                truncated,
            })
        };
        let result = run();
        let _ = conn.progress_handler(0, None::<fn() -> bool>);
        result
    }

    fn invalid(&self, detail: impl Into<String>) -> StoreError {
        StoreError::InvalidManifest {
            path: self.dir.join(STATE_DB).display().to_string(),
            detail: detail.into(),
        }
    }

    // ── manifest ────────────────────────────────────────────────────────

    fn write_manifest(&self, m: &Manifest) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        {
            let mut put = tx.prepare(
                "INSERT INTO manifest (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            )?;
            let pairs: Vec<(&str, String)> = vec![
                ("schema_version", schema::STATE_SCHEMA_VERSION.to_string()),
                ("brain", m.brain.to_string()),
                ("description", m.description.clone()),
                ("origin_user", m.origin.user.clone()),
                ("origin_host", m.origin.host.clone()),
                ("model", m.model.clone()),
                ("model_revision", m.model_revision.clone()),
                ("model_dim", m.model_dim.to_string()),
                ("pinned", if m.pinned { "1" } else { "0" }.to_string()),
                (
                    "default_window_days",
                    m.default_window_days
                        .map(|d| d.to_string())
                        .unwrap_or_default(),
                ),
                ("created_at", m.created_at.to_rfc3339()),
            ];
            for (k, v) in pairs {
                put.execute(params![k, v])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    fn manifest_get(&self, key: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().unwrap();
        Ok(conn
            .query_row(
                "SELECT value FROM manifest WHERE key = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()?)
    }

    fn manifest_require(&self, key: &str) -> Result<String> {
        self.manifest_get(key)?
            .ok_or_else(|| self.invalid(format!("missing manifest key {key:?}")))
    }

    pub fn manifest(&self) -> Result<Manifest> {
        // Kind keys are optional, but a PRESENT kind must be whole:
        // open validates the manifest through here, so a hollow
        // bundle refuses on open instead of reading as plain.
        self.partition_kind()?;
        let window = self.manifest_require("default_window_days")?;
        let brain = BrainName::parse(&self.manifest_require("brain")?)
            .map_err(|e| self.invalid(format!("brain: {e}")))?;
        let origin = HostOrigin::new(
            &self.manifest_require("origin_user")?,
            &self.manifest_require("origin_host")?,
        )
        .map_err(|e| self.invalid(format!("origin: {e}")))?;
        Ok(Manifest {
            brain,
            description: self.manifest_require("description")?,
            origin,
            model: self.manifest_require("model")?,
            model_revision: self.manifest_require("model_revision")?,
            model_dim: self
                .manifest_require("model_dim")?
                .parse()
                .map_err(|e| self.invalid(format!("model_dim: {e}")))?,
            pinned: match self.manifest_require("pinned")?.as_str() {
                "1" => true,
                "0" => false,
                other => {
                    // Pinning decides window bypass — a typo silently read
                    // as false would quietly age out a curated brain.
                    return Err(self.invalid(format!("pinned: expected 0|1, got {other:?}")));
                }
            },
            default_window_days: if window.is_empty() {
                None
            } else {
                Some(
                    window
                        .parse()
                        .map_err(|e| self.invalid(format!("default_window_days: {e}")))?,
                )
            },
            created_at: DateTime::parse_from_rfc3339(&self.manifest_require("created_at")?)
                .map_err(|e| self.invalid(format!("created_at: {e}")))?
                .with_timezone(&Utc),
        })
    }

    fn manifest_set(&self, key: &str, value: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO manifest (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn set_description(&self, description: &str) -> Result<()> {
        self.manifest_set("description", description)
    }

    pub fn set_pinned(&self, pinned: bool) -> Result<()> {
        self.manifest_set("pinned", if pinned { "1" } else { "0" })
    }

    /// This partition file's bus-source incarnation id: minted at
    /// creation and stored in the manifest, so it travels with
    /// the `state.sqlite` file itself. A cursor position earned
    /// against one incarnation must never be spent against a
    /// different log later recreated under the same canonical
    /// name (its fresh sequence restarts at 1), while the file
    /// that survives a failed delete — or a faithful copy of it —
    /// keeps its positions. Partitions created before the key
    /// existed derive a stable id from their manifest
    /// `created_at`, which is equally file-bound.
    pub fn bus_source_id(&self) -> Result<String> {
        if let Some(id) = self.manifest_get("bus_source_id")? {
            if !id.is_empty() {
                return Ok(id);
            }
        }
        Ok(format!("legacy:{}", self.manifest_require("created_at")?))
    }

    /// The partition's space/bundle kind (D1), from the OPTIONAL
    /// manifest keys — absent means plain, so pre-D1 partitions read
    /// plain. A present-but-broken kind (unknown value, bundle
    /// without its space, a stray `bundle_space`) refuses loudly,
    /// never degrades to plain.
    pub fn partition_kind(&self) -> Result<PartitionKind> {
        let kind = self.manifest_get("space_kind")?;
        let space = self.manifest_get("bundle_space")?;
        match (kind.as_deref(), space.as_deref()) {
            (None | Some(""), None | Some("")) => Ok(PartitionKind::Plain),
            (Some("space"), None | Some("")) => Ok(PartitionKind::Space),
            (Some("bundle"), Some(s)) if !s.is_empty() => Ok(PartitionKind::Bundle {
                space: BrainName::parse(s)
                    .map_err(|e| self.invalid(format!("bundle_space: {e}")))?,
            }),
            (Some("bundle"), _) => Err(self.invalid("space_kind 'bundle' without a bundle_space")),
            (Some("space"), Some(_)) => Err(self.invalid("bundle_space with space_kind 'space'")),
            (None | Some(""), Some(_)) => {
                Err(self.invalid("bundle_space without space_kind 'bundle'"))
            }
            (Some(other), _) => {
                Err(self.invalid(format!("space_kind: expected space|bundle, got {other:?}")))
            }
        }
    }

    /// Set-once kind setter (D1): creation is the intended caller;
    /// afterward an identical kind is a no-op and any DIFFERENT kind
    /// refuses — a brain's role on the bus never changes under it.
    pub fn set_space_kind(&self, kind: &PartitionKind) -> Result<()> {
        let existing = self.partition_kind()?;
        if existing == *kind {
            return Ok(());
        }
        if existing != PartitionKind::Plain {
            return Err(StoreError::PartitionKindConflict {
                existing: existing.label(),
                requested: kind.label(),
            });
        }
        if let PartitionKind::Bundle { space } = kind {
            if *space == self.manifest()?.brain {
                return Err(StoreError::PartitionKindConflict {
                    existing: existing.label(),
                    requested: format!("bundle({space}) is the bundle's own brain"),
                });
            }
        }
        if let Some(k) = kind.as_str() {
            self.manifest_set("space_kind", k)?;
        }
        if let PartitionKind::Bundle { space } = kind {
            self.manifest_set("bundle_space", &space.to_string())?;
        }
        Ok(())
    }

    pub fn set_default_window_days(&self, days: Option<u32>) -> Result<()> {
        self.manifest_set(
            "default_window_days",
            &days.map(|d| d.to_string()).unwrap_or_default(),
        )
    }

    /// The Lance dataset version the derived indexes were built against
    /// (freshness stamp — DESIGN-v1 §3).
    pub fn lance_version(&self) -> Result<Option<u64>> {
        self.manifest_get("lance_version")?
            .filter(|v| !v.is_empty())
            .map(|v| v.parse())
            .transpose()
            .map_err(|e| self.invalid(format!("lance_version: {e}")))
    }

    pub fn set_lance_version(&self, v: u64) -> Result<()> {
        self.manifest_set("lance_version", &v.to_string())
    }

    // ── derived indexes: shadow + link_index ────────────────────────────

    /// Apply one version's index update (the write path's step 4, and the
    /// incremental catch-up's unit). Idempotent under replay: a `rev` at or
    /// below the current one with the same version id is a no-op; the same
    /// `rev` under a DIFFERENT version id is a corruption signal, refused.
    pub fn apply_version(&self, meta: &VersionMeta) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        apply_version_tx(&tx, meta)?;
        tx.commit()?;
        Ok(())
    }

    /// Rebuild shadow + link_index from a full scan of record versions,
    /// stamping the Lance version they came from and this build's
    /// [`crate::knowledge::INDEX_FORMAT`] (the scan's metas were derived by
    /// it). Equivalent to replaying every version through
    /// [`Partition::apply_version`] in any order.
    pub fn rebuild_indexes<I>(&self, scan: I, lance_version: Option<u64>) -> Result<RebuildStats>
    where
        I: IntoIterator<Item = VersionMeta>,
    {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute("DELETE FROM shadow", [])?;
        tx.execute("DELETE FROM link_index", [])?;
        tx.execute("DELETE FROM topic_index", [])?;
        // Conflict detection must be order-independent: a duplicate rev
        // hiding behind an already-applied newer rev would slip past the
        // shadow-based check in apply_version_tx, so a full rebuild tracks
        // every (entity, rev) -> version mapping it has seen.
        let mut seen: std::collections::HashMap<(String, i64), String> =
            std::collections::HashMap::new();
        for meta in scan {
            match seen.entry((meta.entity_id.clone(), meta.rev)) {
                std::collections::hash_map::Entry::Occupied(e) => {
                    if e.get() != &meta.version_id {
                        return Err(StoreError::RevConflict {
                            entity_id: meta.entity_id.clone(),
                            rev: meta.rev,
                            existing: e.get().clone(),
                            incoming: meta.version_id.clone(),
                        });
                    }
                }
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert(meta.version_id.clone());
                }
            }
            apply_version_tx(&tx, &meta)?;
        }
        match lance_version {
            Some(v) => {
                tx.execute(
                    "INSERT INTO manifest (key, value) VALUES ('lance_version', ?1)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    params![v.to_string()],
                )?;
            }
            // An unstamped rebuild must not leave an earlier stamp lying:
            // the freshness check would treat unknown-provenance indexes
            // as aligned with that stale version.
            None => {
                tx.execute("DELETE FROM manifest WHERE key = 'lance_version'", [])?;
            }
        }
        tx.execute(
            "INSERT INTO manifest (key, value) VALUES ('index_format', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![crate::knowledge::INDEX_FORMAT.to_string()],
        )?;
        let stats = RebuildStats {
            entities: tx.query_row("SELECT COUNT(*) FROM shadow", [], |r| r.get::<_, i64>(0))?
                as usize,
            tombstoned: tx.query_row(
                "SELECT COUNT(*) FROM shadow WHERE tombstoned = 1",
                [],
                |r| r.get::<_, i64>(0),
            )? as usize,
            links: tx.query_row("SELECT COUNT(*) FROM link_index", [], |r| {
                r.get::<_, i64>(0)
            })? as usize,
        };
        tx.commit()?;
        Ok(stats)
    }

    /// Resolve an id to its shadow entry, falling back to the migration
    /// alias table so v0-era refs keep resolving (DESIGN-v1 §11).
    pub fn resolve(&self, id: &str) -> Result<Option<ShadowEntry>> {
        let conn = self.conn.lock().unwrap();
        let direct = shadow_get(&conn, id)?;
        if direct.is_some() {
            return Ok(direct);
        }
        let aliased: Option<String> = conn
            .query_row(
                "SELECT entity_id FROM aliases WHERE old_id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()?;
        match aliased {
            Some(entity) => shadow_get(&conn, &entity),
            None => Ok(None),
        }
    }

    /// Entities whose current version links to `to_ref` — the backlink
    /// leads, one per (entity, rel), by entity.
    pub fn backlinks(&self, to_ref: &str) -> Result<Vec<(String, String)>> {
        Ok(self
            .backlinks_at(to_ref, None)?
            .into_iter()
            .map(|b| (b.from_entity, b.rel))
            .collect())
    }

    /// Backlinks as seen from one chunk of `to_ref` (§8.5 ascent): the
    /// citations whose span COVERS `chunk` come first, tightest span first
    /// — a snippet's chapter summary before the book summary, and before
    /// the summaries of other chapters — then the rest by entity. Without
    /// a chunk, the plain order.
    pub fn backlinks_at(&self, to_ref: &str, chunk: Option<u32>) -> Result<Vec<Backlink>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT from_entity, rel, span_start, span_end FROM link_index WHERE to_ref = ?1",
        )?;
        let rows = stmt.query_map(params![to_ref], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })?;
        let mut grouped: std::collections::BTreeMap<(String, String), Option<(u32, u32)>> =
            std::collections::BTreeMap::new();
        for row in rows {
            let (from_entity, rel, a, b) = row?;
            let covering = match (chunk, u32::try_from(a).ok(), u32::try_from(b).ok()) {
                (Some(i), Some(au), Some(bu)) if au <= i && i <= bu => Some((au, bu)),
                _ => None,
            };
            let slot = grouped.entry((from_entity, rel)).or_insert(None);
            if let Some(c) = covering {
                if slot.is_none_or(|s| c.1 - c.0 < s.1 - s.0) {
                    *slot = Some(c);
                }
            }
        }
        let mut out: Vec<Backlink> = grouped
            .into_iter()
            .map(|((from_entity, rel), covers)| Backlink {
                from_entity,
                rel,
                covers,
            })
            .collect();
        // Stable: within each class the BTreeMap's (entity, rel) order holds.
        out.sort_by_key(|b| match b.covers {
            Some((a, z)) => (0, z - a),
            None => (1, 0),
        });
        Ok(out)
    }

    /// Live entities whose current version carries `topic` — the
    /// topic-neighbor leads.
    pub fn topic_members(&self, topic: &str) -> Result<Vec<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT t.entity_id FROM topic_index t
             JOIN shadow s ON s.entity_id = t.entity_id AND s.tombstoned = 0
             WHERE t.topic = ?1 ORDER BY t.entity_id",
        )?;
        let rows = stmt.query_map(params![topic], |r| r.get::<_, String>(0))?;
        rows.map(|r| Ok(r?)).collect()
    }

    pub fn add_alias(&self, old_id: &str, entity_id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO aliases (old_id, entity_id) VALUES (?1, ?2)
             ON CONFLICT(old_id) DO UPDATE SET entity_id = excluded.entity_id",
            params![old_id, entity_id],
        )?;
        Ok(())
    }

    // ── write-intent markers (DESIGN-v1 §8) ─────────────────────────────

    /// Record intent before a version's chunk rows are appended. A crash
    /// leaves the row behind, identifying the orphan chunks exactly.
    /// Refuses on a poisoned handle — this is the write entry point.
    pub fn begin_pending(&self, version_id: &str, entity_id: &str) -> Result<()> {
        self.check_writable()?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO pending_writes (version_id, entity_id, at) VALUES (?1, ?2, ?3)
             ON CONFLICT(version_id) DO UPDATE SET at = excluded.at",
            params![version_id, entity_id, Utc::now().to_rfc3339()],
        )?;
        Ok(())
    }

    pub fn clear_pending(&self, version_id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM pending_writes WHERE version_id = ?1",
            params![version_id],
        )?;
        Ok(())
    }

    /// Leftover intents from crashed writes: (version_id, entity_id).
    /// The daemon's open/catch-up deletes these versions' chunk rows.
    pub fn pending_writes(&self) -> Result<Vec<(String, String)>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt =
            conn.prepare("SELECT version_id, entity_id FROM pending_writes ORDER BY at")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.map(|r| Ok(r?)).collect()
    }

    // ── publication (DESIGN-v1 §8 step 4) ───────────────────────────────

    /// Mark the partition unwritable after an unhealable post-publication
    /// failure. Reads stay available; writes refuse until reopen.
    pub fn poison(&self) {
        self.poisoned
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn is_poisoned(&self) -> bool {
        self.poisoned.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Public so daemons in other crates can gate their own write paths.
    pub fn check_writable(&self) -> Result<()> {
        if self.is_poisoned() {
            Err(StoreError::Poisoned(self.dir.display().to_string()))
        } else {
            Ok(())
        }
    }

    /// The write path's step (4): fold the published version into the
    /// derived indexes, clear its write intent, and stamp the Lance
    /// version — one SQLite transaction, so the intent survives exactly
    /// until the indexes reflect the publication.
    ///
    /// E3 (item 26): the same transaction also writes the version's
    /// `bus_outbox` row when the version emits — a NON-tombstone
    /// version that becomes current and whose topics name at least
    /// one tag in the one namespace (a topic that parses as a
    /// brain/topic path). The emit is DERIVED here, purely from
    /// `meta`, because this is the one step both the live publish
    /// and `heal` run: a publish that crashed after its records
    /// append is completed by heal through this very function, and
    /// derivation + [`source_event_id_for_version`] make the healed
    /// attempt produce the identical row (insert-or-ignore collapses
    /// any overlap). It deliberately does NOT live in
    /// `apply_version_tx`: index rebuilds replay history through
    /// that fold and must never re-emit it. The target is this
    /// brain itself — a plain brain is its own space, and read-time
    /// matching (E2) over source brain + topic tags is the fanout.
    /// A failure to queue the emit never fails the publication
    /// (state writes win over bus backlog), but is NEVER swallowed
    /// either (E3 review): a successful outbox insert is a condition
    /// for clearing the version's pending-write intent, so a failed
    /// insert (or an unresolvable source identity on a tagged
    /// version) leaves the intent in place and `heal` re-runs this
    /// very step — re-deriving the identical row — until it lands.
    /// Target DELIVERY failures are the publisher's separate concern:
    /// they leave an existing outbox row unpublished for retry.
    pub fn finish_publish(&self, meta: &VersionMeta, lance_version: u64) -> Result<()> {
        self.finish_publish_inner(meta, lance_version, true)
    }

    /// `finish_publish` for a HISTORICAL import (v0 migration):
    /// identical publication, but no bus emit is derived — imported
    /// history must not surface as fresh completions (E3 review).
    /// Live crash recovery is untouched: heal on a daemon-opened
    /// handle always takes the live path.
    pub fn finish_publish_historical(&self, meta: &VersionMeta, lance_version: u64) -> Result<()> {
        self.finish_publish_inner(meta, lance_version, false)
    }

    fn finish_publish_inner(
        &self,
        meta: &VersionMeta,
        lance_version: u64,
        emit_bus: bool,
    ) -> Result<()> {
        self.check_writable()?;
        // Resolved BEFORE the conn lock; the error is PRESERVED for
        // tagged emissions (never a manifest fallback — a stale
        // manifest name after a rename could address another brain).
        let source_brain = self.source_name();
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        apply_version_tx(&tx, meta)?;
        let emit = if emit_bus {
            self.emit_publish_tx(&tx, meta, source_brain)
        } else {
            Ok(())
        };
        match emit {
            Ok(()) => {
                tx.execute(
                    "DELETE FROM pending_writes WHERE version_id = ?1",
                    params![meta.version_id],
                )?;
            }
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    entity = %meta.entity_id,
                    version = %meta.version_id,
                    "bus outbox emit failed; publication stands, write intent kept for heal"
                );
            }
        }
        tx.execute(
            "INSERT INTO manifest (key, value) VALUES ('lance_version', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![lance_version.to_string()],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The E3 knowledge emit, inside `finish_publish`'s transaction.
    /// Emits nothing for tombstones, for versions that did not become
    /// current (stale replay), and for untagged versions (no topic
    /// parses as a tag in the one namespace) — ordinary untagged
    /// learns produce no bus traffic at all.
    ///
    /// Qualification is RECORDED, not re-derived (9605 turn-2 F1):
    /// the first time a tagged version is seen current, a
    /// `pending_emissions` row lands in this transaction BEFORE the
    /// emit is attempted, and only the transaction whose outbox
    /// insert lands deletes it. A failed insert therefore leaves
    /// durable proof the version qualified while current, and a
    /// heal that runs after a newer revision (or tombstone)
    /// superseded it replays that obligation by version id —
    /// `is_current` alone would silently erase the completion the
    /// superseded learn is still owed.
    ///
    /// The obligation row is not the only durable proof (9605
    /// turn-3 F1): the version's `pending_writes` intent is
    /// recorded BEFORE its records append and cleared only when
    /// the emit lands, so a tagged version reached through heal
    /// (which supplies `meta` from the authoritative records
    /// table) qualifies on its surviving intent alone. That
    /// reconciles the two states where no obligation row can
    /// exist: a v7 partition whose outbox insert failed before
    /// the v8 table existed (the upgrade creates it empty), and a
    /// v8 publish whose obligation INSERT itself faulted — in both
    /// the intent survives, and heal emits against the version's
    /// OWN recorded topics, never against whoever is current now.
    fn emit_publish_tx(
        &self,
        tx: &Connection,
        meta: &VersionMeta,
        source_brain: Result<BrainName>,
    ) -> Result<()> {
        if meta.tombstone {
            return Ok(());
        }
        let tags: Vec<String> = meta
            .topics
            .iter()
            .filter(|t| BrainName::parse(t).is_ok())
            .cloned()
            .collect();
        if tags.is_empty() {
            return Ok(());
        }
        let obligation_at: Option<String> = tx
            .query_row(
                "SELECT at FROM pending_emissions WHERE version_id = ?1",
                params![meta.version_id],
                |r| r.get(0),
            )
            .optional()?;
        let intent_at: Option<String> = tx
            .query_row(
                "SELECT at FROM pending_writes WHERE version_id = ?1",
                params![meta.version_id],
                |r| r.get(0),
            )
            .optional()?;
        let obligated = obligation_at.is_some();
        let has_intent = intent_at.is_some();
        let is_current: bool = tx
            .query_row(
                "SELECT current_version_id = ?2 FROM shadow WHERE entity_id = ?1",
                params![meta.entity_id, meta.version_id],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(false);
        if !is_current && !obligated && !has_intent {
            return Ok(());
        }
        // The owed-since stamp (9605 turn-4 F3): the EARLIEST
        // durable stamp this version carries — the obligation's
        // `at` when one was recorded, the write intent's `at`
        // when the intent alone survives — never a fresh clock.
        // The obligation row written below and the outbox row
        // both carry it, so the backlog's oldest age survives
        // heal unchanged while delivery is still outstanding:
        // healing moves the evidence, it does not renew it.
        let stamp = [obligation_at, intent_at]
            .into_iter()
            .flatten()
            .min()
            .unwrap_or_else(|| Utc::now().to_rfc3339());
        // Durably mark THIS version's write intent qualified
        // (9605 turn-5 F2) BEFORE the obligation/outbox inserts
        // below are attempted: if either faults, the intent the
        // caller keeps already proves the version owes a bus
        // event, and the mark — keyed by version — survives a
        // later revision replacing this version in shadow and
        // topic_index. Without it the backlog could not tell
        // this owed completion from an ordinary in-flight or
        // never-published intent, which owes nothing. A version
        // reached without an intent row (a direct finish_publish
        // replay) simply marks nothing; its obligation/outbox
        // rows below are its proof.
        tx.execute(
            "UPDATE pending_writes SET bus_qualified = 1 WHERE version_id = ?1",
            params![meta.version_id],
        )?;
        if !obligated {
            tx.execute(
                "INSERT INTO pending_emissions (version_id, entity_id, at) \
                 VALUES (?1, ?2, ?3)",
                params![meta.version_id, meta.entity_id, stamp],
            )?;
        }
        // Tagged and qualified: the source identity is REQUIRED. Its
        // error propagates (the caller keeps the write intent AND
        // the obligation row above commits with it), so an ambiguous
        // handle defers the emit to a named heal rather than
        // guessing from the manifest.
        let brain = source_brain?;
        let record_ref = format!("{brain}:{}", meta.entity_id);
        let mut emit = OutboxEmit::new(
            source_event_id_for_version(&meta.version_id),
            brain.as_str(),
            EventClass::Completion,
            format!("record {record_ref} rev {} published", meta.rev),
        );
        emit.tags = tags;
        // The routing topics ride `tags` only (9605 turn-2): a
        // second copy in the body footer made the generated
        // completion's size depend on the accepted topic list.
        emit.data = serde_json::json!({
            "transition": "record_published",
            "record_ref": record_ref,
            "entity_id": meta.entity_id,
            "version_id": meta.version_id,
            "rev": meta.rev,
        });
        insert_outbox_tx(tx, &emit, None, &stamp)?;
        tx.execute(
            "DELETE FROM pending_emissions WHERE version_id = ?1",
            params![meta.version_id],
        )?;
        Ok(())
    }

    /// Entities whose current version is a tombstone — heal() sweeps any
    /// chunk rows still carrying them (pre-guard writes, crash windows).
    pub fn tombstoned_entities(&self) -> Result<Vec<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt =
            conn.prepare("SELECT entity_id FROM shadow WHERE tombstoned = 1 ORDER BY entity_id")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        rows.map(|r| Ok(r?)).collect()
    }

    /// The chunk-table denorm format this partition was written with
    /// (DESIGN-v1 §5): bumped whenever the pushdown denorm changes shape;
    /// a stale format means `braind reembed` must rebuild the chunk table.
    pub fn knowledge_format(&self) -> Result<Option<i32>> {
        self.manifest_get("knowledge_format")?
            .filter(|v| !v.is_empty())
            .map(|v| v.parse())
            .transpose()
            .map_err(|e| self.invalid(format!("knowledge_format: {e}")))
    }

    /// Re-pin the partition's model (`braind reembed` — the only writer:
    /// the Lance tables must have been rebuilt under it first).
    pub fn set_model_pin(&self, model: &str, revision: &str, dim: usize) -> Result<()> {
        self.manifest_set("model", model)?;
        self.manifest_set("model_revision", revision)?;
        self.manifest_set("model_dim", &dim.to_string())
    }

    pub fn set_knowledge_format(&self, v: i32) -> Result<()> {
        self.manifest_set("knowledge_format", &v.to_string())
    }

    /// The embed-text format the stored vectors were composed under
    /// (M4: `brain_embed::EMBED_TEXT_FORMAT`); `None` on a pre-M4
    /// partition, whose vectors are by definition the legacy format.
    pub fn embed_text_format(&self) -> Result<Option<i32>> {
        self.manifest_get("embed_text_format")?
            .filter(|v| !v.is_empty())
            .map(|v| v.parse())
            .transpose()
            .map_err(|e| self.invalid(format!("embed_text_format: {e}")))
    }

    pub fn set_embed_text_format(&self, v: i32) -> Result<()> {
        self.manifest_set("embed_text_format", &v.to_string())
    }

    /// Erase the stamp, recreating the pre-M4 on-disk shape (tests).
    pub fn clear_embed_text_format(&self) -> Result<()> {
        self.manifest_set("embed_text_format", "")
    }

    /// The derivation the shadow / link / topic indexes were last rebuilt
    /// under ([`crate::knowledge::INDEX_FORMAT`]); stamped by
    /// [`Partition::rebuild_indexes`] and at create.
    pub fn index_format(&self) -> Result<Option<i32>> {
        self.manifest_get("index_format")?
            .map(|v| v.parse::<i32>())
            .transpose()
            .map_err(|e| self.invalid(format!("index_format: {e}")))
    }

    /// Record a durable hard-forget intent (§8): the physical removal clears
    /// it, and [`crate::knowledge::heal`] completes any it finds.
    pub fn mark_hard_forget(&self, entity_id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO pending_hard_forgets (entity_id, at) VALUES (?1, ?2)
             ON CONFLICT(entity_id) DO UPDATE SET at = excluded.at",
            params![entity_id, Utc::now().to_rfc3339()],
        )?;
        Ok(())
    }

    pub fn hard_forgets(&self) -> Result<Vec<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT entity_id FROM pending_hard_forgets ORDER BY at")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        rows.map(|r| Ok(r?)).collect()
    }

    /// [`Partition::mark_hard_forget`], keeping the reason so a removal
    /// completed after a crash records it on the tombstone.
    pub(crate) fn mark_hard_forget_because(&self, entity_id: &str, reason: &str) -> Result<()> {
        self.manifest_set(&hard_forget_reason_key(entity_id), reason)?;
        self.mark_hard_forget(entity_id)
    }

    pub(crate) fn hard_forget_reason(&self, entity_id: &str) -> Result<Option<String>> {
        self.manifest_get(&hard_forget_reason_key(entity_id))
    }

    pub fn clear_hard_forget(&self, entity_id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM pending_hard_forgets WHERE entity_id = ?1",
            params![entity_id],
        )?;
        conn.execute(
            "DELETE FROM manifest WHERE key = ?1",
            params![hard_forget_reason_key(entity_id)],
        )?;
        Ok(())
    }

    /// Delete what a hard-forgotten entity leaves in the exact plane besides
    /// its shadow entry, which names the content-free tombstone.
    pub(crate) fn purge_forgotten(&self, entity_id: &str) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for sql in [
            "DELETE FROM feedback WHERE entity_id = ?1",
            "DELETE FROM link_index WHERE from_entity = ?1",
            "DELETE FROM topic_index WHERE entity_id = ?1",
            "DELETE FROM pending_writes WHERE entity_id = ?1",
            "DELETE FROM pending_emissions WHERE entity_id = ?1",
        ] {
            tx.execute(sql, params![entity_id])?;
        }
        // A ULID alias is opaque and keeps an old ref answering; any other
        // spelling could carry content.
        let aliases: Vec<String> = tx
            .prepare("SELECT old_id FROM aliases WHERE entity_id = ?1")?
            .query_map(params![entity_id], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for old_id in aliases {
            if ulid::Ulid::from_string(&old_id).is_err() {
                tx.execute("DELETE FROM aliases WHERE old_id = ?1", params![old_id])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Rewrite the database file and truncate the WAL, so that deleted rows
    /// survive neither in free pages nor in old frames.
    pub(crate) fn scrub(&self) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute_batch("VACUUM")?;
        let busy: i64 = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
        if busy != 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                format!(
                    "{}: a reader kept the write-ahead log from being truncated",
                    self.dir.display()
                ),
            )
            .into());
        }
        Ok(())
    }

    /// Live (non-tombstoned) entity count — the catalog's record_count.
    pub fn live_entity_count(&self) -> Result<usize> {
        let conn = self.conn.lock().unwrap();
        Ok(conn.query_row(
            "SELECT COUNT(*) FROM shadow WHERE tombstoned = 0",
            [],
            |r| r.get::<_, i64>(0),
        )? as usize)
    }

    // ── feedback → utility ──────────────────────────────────────────────

    pub fn record_feedback(
        &self,
        entity_id: &str,
        outcome: Outcome,
        actor: &str,
        note: Option<&str>,
    ) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO feedback (entity_id, outcome, at, actor, note)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                entity_id,
                outcome.to_string(),
                Utc::now().to_rfc3339(),
                actor,
                note
            ],
        )?;
        Ok(())
    }

    /// Utility term for the §5.3 blend: saturating tanh fold of feedback
    /// events (used +1, misleading −2, stale −1) — DESIGN-v1 §11.
    pub fn utility(&self, entity_id: &str) -> Result<f32> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT outcome FROM feedback WHERE entity_id = ?1")?;
        let mut sum = 0.0f32;
        let rows = stmt.query_map(params![entity_id], |r| r.get::<_, String>(0))?;
        for row in rows {
            sum += row?.parse::<Outcome>()?.weight();
        }
        Ok(sum.tanh())
    }
}

fn hard_forget_reason_key(entity_id: &str) -> String {
    format!("hard_forget_reason:{entity_id}")
}

fn shadow_get(conn: &Connection, entity_id: &str) -> Result<Option<ShadowEntry>> {
    Ok(conn
        .query_row(
            "SELECT entity_id, current_version_id, current_rev, tombstoned
             FROM shadow WHERE entity_id = ?1",
            params![entity_id],
            |r| {
                Ok(ShadowEntry {
                    entity_id: r.get(0)?,
                    current_version_id: r.get(1)?,
                    current_rev: r.get(2)?,
                    tombstoned: r.get::<_, i64>(3)? != 0,
                })
            },
        )
        .optional()?)
}

/// Newest-wins fold of one version into shadow + link_index, inside the
/// caller's transaction. Order-independent: replaying versions in any order
/// converges on max(rev) per entity.
fn apply_version_tx(tx: &Connection, meta: &VersionMeta) -> Result<()> {
    let current = shadow_get(tx, &meta.entity_id)?;
    if let Some(cur) = &current {
        if cur.current_rev == meta.rev && cur.current_version_id != meta.version_id {
            return Err(StoreError::RevConflict {
                entity_id: meta.entity_id.clone(),
                rev: meta.rev,
                existing: cur.current_version_id.clone(),
                incoming: meta.version_id.clone(),
            });
        }
        if cur.current_rev >= meta.rev {
            return Ok(()); // stale or idempotent replay
        }
    }
    tx.execute(
        "INSERT INTO shadow (entity_id, current_version_id, current_rev, tombstoned)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(entity_id) DO UPDATE SET
           current_version_id = excluded.current_version_id,
           current_rev = excluded.current_rev,
           tombstoned = excluded.tombstoned",
        params![
            meta.entity_id,
            meta.version_id,
            meta.rev,
            meta.tombstone as i64
        ],
    )?;
    // link_index and topic_index reflect the CURRENT version only; a
    // tombstone clears both.
    tx.execute(
        "DELETE FROM link_index WHERE from_entity = ?1",
        params![meta.entity_id],
    )?;
    tx.execute(
        "DELETE FROM topic_index WHERE entity_id = ?1",
        params![meta.entity_id],
    )?;
    if !meta.tombstone {
        let mut put = tx.prepare(
            "INSERT OR IGNORE INTO link_index (from_entity, rel, to_ref, span_start, span_end)
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        for e in &meta.links {
            let (a, b) = e.span.map_or((-1, -1), |(a, b)| (a as i64, b as i64));
            put.execute(params![meta.entity_id, e.rel, e.to_ref, a, b])?;
        }
        let mut put =
            tx.prepare("INSERT OR IGNORE INTO topic_index (topic, entity_id) VALUES (?1, ?2)")?;
        for topic in &meta.topics {
            put.execute(params![topic, meta.entity_id])?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(brain: &str) -> Manifest {
        Manifest {
            brain: BrainName::parse(brain).unwrap(),
            description: format!("test brain {brain}"),
            origin: HostOrigin::new("tester", "testhost").unwrap(),
            model: "BAAI/bge-m3".to_string(),
            model_revision: "abc123".to_string(),
            model_dim: 1024,
            pinned: false,
            default_window_days: Some(90),
            created_at: Utc::now(),
        }
    }

    fn observed(root: &str, name: Option<&str>, verified: bool) -> ObservedCandidate {
        ObservedCandidate {
            root: PathBuf::from(root),
            name: name.map(|n| BrainName::parse(n).unwrap()),
            verified,
        }
    }

    fn selection(candidates: Vec<ObservedCandidate>, dir: &Path) -> SourceSelection {
        let identity = select_identity(&candidates, dir);
        SourceSelection {
            identity,
            candidates,
        }
    }

    // Turn-4 (2), deterministic availability change: the final
    // decision is a pure function of ONE observed candidate
    // list, so a catalog that was unavailable when the
    // candidates were observed cannot validate the inner-root
    // name under any later state — there is no second probe to
    // observe it. The two snapshots of the
    // `staging.v1/brains/sub/space` layout (outer root's
    // relative name unaddressable) both stay untied, for their
    // own snapshot's reason.
    #[test]
    fn selection_decides_from_one_ownership_snapshot() {
        let dest = Path::new("/h/brains/staging.v1/brains/sub/space");
        let cwd = Path::new("/h/brains");
        let spelling = Path::new("staging.v1/brains/sub/space");

        // Snapshot taken while the outer catalog is unavailable:
        // selection falls to the unverified inner candidate, and
        // THAT candidate's own (unverified) observation is what
        // the cwd check reads — untied.
        let unavailable = selection(
            vec![
                observed("/h/brains", None, false),
                observed("/h/brains/staging.v1/brains", Some("sub/space"), false),
            ],
            dest,
        );
        assert!(matches!(
            unavailable.identity,
            SourceIdentity::Known(ref n) if n.as_str() == "sub/space"
        ));
        assert!(
            relative_spelling_is_untied(spelling, cwd, dest, &unavailable),
            "an inner name selected without outer evidence cannot be tied by it later"
        );

        // Snapshot taken while the outer catalog IS available:
        // the verified outer root owns the evidence and its
        // relative name is unaddressable — Untied at selection,
        // never a fall-through to the inner candidate.
        let available = selection(
            vec![
                observed("/h/brains", None, true),
                observed("/h/brains/staging.v1/brains", Some("sub/space"), false),
            ],
            dest,
        );
        assert!(matches!(available.identity, SourceIdentity::Untied));
        assert!(relative_spelling_is_untied(spelling, cwd, dest, &available));
    }

    // Turn-4 (2), stable nested home: eligibility reads the
    // SELECTED candidate's root, so an unrelated outer `brains`
    // ancestor cannot veto a verified inner home — and an
    // unverified inner root still cannot tie.
    #[test]
    fn ties_cwd_reads_the_producing_candidate_only() {
        let dest = Path::new("/srv/brains/work/.braind/brains/sub/space");
        let cwd = Path::new("/srv/brains/work/.braind/brains");
        let spelling = Path::new("sub/space");
        let nested = |inner_verified: bool| {
            selection(
                vec![
                    observed("/srv/brains", None, false),
                    observed(
                        "/srv/brains/work/.braind/brains",
                        Some("sub/space"),
                        inner_verified,
                    ),
                ],
                dest,
            )
        };
        let verified = nested(true);
        assert!(matches!(
            verified.identity,
            SourceIdentity::Known(ref n) if n.as_str() == "sub/space"
        ));
        assert!(
            !relative_spelling_is_untied(spelling, cwd, dest, &verified),
            "the verified producing root ties despite the outer ancestor"
        );

        let unverified = nested(false);
        assert!(
            relative_spelling_is_untied(spelling, cwd, dest, &unverified),
            "the same candidate unverified stays untied"
        );

        // A cwd outside the producing root does not tie either.
        assert!(relative_spelling_is_untied(
            spelling,
            Path::new("/srv/brains/work"),
            dest,
            &verified
        ));
    }

    // Turn-4 (1): the explicit-root exception needs a nonempty
    // valid suffix whose root/name pair addresses the opened
    // directory. A terminal partition named `brains`, an invalid
    // suffix, and a suffix addressing a different directory all
    // grant nothing.
    #[test]
    fn explicit_root_exception_needs_an_addressing_suffix() {
        // Terminal `brains`: one component, empty suffix.
        let dest = Path::new("/s/team/brains/sub/brains");
        let terminal = selection(
            vec![observed("/s/team/brains", Some("sub/brains"), false)],
            dest,
        );
        assert!(relative_spelling_is_untied(
            Path::new("brains"),
            Path::new("/s/team/brains/sub"),
            dest,
            &terminal
        ));

        let dest = Path::new("/h/brains/sub/space");
        let plain = selection(vec![observed("/h/brains", Some("sub/space"), false)], dest);
        // Nonempty valid suffix addressing the opened directory.
        assert!(!relative_spelling_is_untied(
            Path::new("brains/sub/space"),
            Path::new("/h"),
            dest,
            &plain
        ));
        // Suffix addressing a DIFFERENT directory.
        assert!(relative_spelling_is_untied(
            Path::new("brains/sub/space"),
            Path::new("/elsewhere"),
            dest,
            &plain
        ));
        // Invalid suffix (dot segment) parses as no name at all.
        let dest = Path::new("/h/brains/staging.v1/space");
        let invalid = selection(vec![observed("/h/brains", None, false)], dest);
        assert!(relative_spelling_is_untied(
            Path::new("brains/staging.v1/space"),
            Path::new("/h"),
            dest,
            &invalid
        ));
    }

    // Turn-5: the explicit-root exception must establish the
    // SELECTED root/name pair, not merely address the opened
    // directory. With a verified inner root producing
    // `sub/space` and no outer catalog, the spelled outer pair
    // (`/h/brains`, `team/brains/sub/space`) reaches the same
    // directory but disagrees with the producing candidate, so
    // it grants nothing; the spelling of the producing pair
    // itself still binds.
    #[test]
    fn explicit_root_exception_must_match_producing_candidate() {
        let dest = Path::new("/h/brains/team/brains/sub/space");
        let two_root = selection(
            vec![
                observed("/h/brains", Some("team/brains/sub/space"), false),
                observed("/h/brains/team/brains", Some("sub/space"), true),
            ],
            dest,
        );
        assert!(matches!(
            two_root.identity,
            SourceIdentity::Known(ref n) if n.as_str() == "sub/space"
        ));
        assert!(
            relative_spelling_is_untied(
                Path::new("brains/team/brains/sub/space"),
                Path::new("/h"),
                dest,
                &two_root
            ),
            "a spelled pair from a different root cannot validate the selected name"
        );
        assert!(
            !relative_spelling_is_untied(
                Path::new("brains/sub/space"),
                Path::new("/h/brains/team"),
                dest,
                &two_root
            ),
            "the producing candidate's own spelled pair still binds"
        );
    }

    // Turn-6: the mirror orientation. Only the OUTER catalog is
    // verified, so selection produces `team/brains/sub/space`;
    // the spelled INNER pair (`/h/brains/team/brains`,
    // `sub/space`) disagrees. The cwd (`/h/brains/team`) sits
    // under the verified outer root, so `ties_cwd` alone would
    // tie — but a spelled explicit pair is decisive: its
    // mismatch must not fall through to the cwd check. The
    // producing (outer) pair's own spelling still binds.
    #[test]
    fn explicit_pair_mismatch_never_falls_through_to_ties_cwd() {
        let dest = Path::new("/h/brains/team/brains/sub/space");
        let outer_verified = selection(
            vec![
                observed("/h/brains", Some("team/brains/sub/space"), true),
                observed("/h/brains/team/brains", Some("sub/space"), false),
            ],
            dest,
        );
        assert!(matches!(
            outer_verified.identity,
            SourceIdentity::Known(ref n) if n.as_str() == "team/brains/sub/space"
        ));
        assert!(
            relative_spelling_is_untied(
                Path::new("brains/sub/space"),
                Path::new("/h/brains/team"),
                dest,
                &outer_verified
            ),
            "a spelled inner pair mismatch must not be overridden by ties_cwd"
        );
        assert!(
            !relative_spelling_is_untied(
                Path::new("brains/team/brains/sub/space"),
                Path::new("/h"),
                dest,
                &outer_verified
            ),
            "the producing candidate's own spelled pair still binds"
        );
    }

    fn meta(entity: &str, version: &str, rev: i64) -> VersionMeta {
        VersionMeta {
            entity_id: entity.to_string(),
            version_id: version.to_string(),
            rev,
            tombstone: false,
            links: vec![],
            topics: vec![],
        }
    }

    #[test]
    fn create_open_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("alpha");
        let m = manifest("alpha");
        Partition::create(&path, &m).unwrap();
        let p = Partition::open(&path).unwrap();
        let got = p.manifest().unwrap();
        assert_eq!(got.brain.as_str(), "alpha");
        assert_eq!(got.origin.host, "testhost");
        assert_eq!(
            got.brain.canonical(&got.origin).unwrap().as_str(),
            "tester/testhost/alpha"
        );
        assert_eq!(got.default_window_days, Some(90));
        assert_eq!(got.model_dim, 1024);
        assert!(!got.pinned);
    }

    #[test]
    fn manifest_readonly_reads_without_migrating_and_refuses_behind() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("alpha");
        Partition::create(&path, &manifest("alpha")).unwrap();
        let got = Partition::manifest_readonly(&path).unwrap();
        assert_eq!(got.brain.as_str(), "alpha");
        assert_eq!(got.description, "test brain alpha");
        // Downgrade: read-only reader refuses behind-version and
        // leaves user_version untouched (no migration, no WAL stamp).
        let conn = Connection::open(path.join(STATE_DB)).unwrap();
        conn.pragma_update(None, "user_version", 2).unwrap();
        drop(conn);
        let err = Partition::manifest_readonly(&path).unwrap_err();
        assert!(matches!(err, StoreError::SchemaBehind { .. }), "{err}");
        let conn = Connection::open(path.join(STATE_DB)).unwrap();
        let v: i32 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, 2, "read-only reader must not migrate");
        drop(conn);
        // Missing partition refuses.
        assert!(matches!(
            Partition::manifest_readonly(&dir.path().join("nope")).unwrap_err(),
            StoreError::NotAPartition(_)
        ));
    }

    #[test]
    fn d1_space_bundle_manifest_kinds() {
        let dir = tempfile::tempdir().unwrap();
        // Plain (pre-D1 shape): no kind keys, opens as Plain forever.
        let plain_path = dir.path().join("plain");
        let p = Partition::create(&plain_path, &manifest("plain")).unwrap();
        assert_eq!(p.partition_kind().unwrap(), PartitionKind::Plain);
        drop(p);
        let p = Partition::open(&plain_path).unwrap();
        assert_eq!(p.partition_kind().unwrap(), PartitionKind::Plain);

        // Space kind set at creation round-trips reopen.
        let space_path = dir.path().join("space");
        let p = Partition::create_with_kind(&space_path, &manifest("space"), &PartitionKind::Space)
            .unwrap();
        assert_eq!(p.partition_kind().unwrap(), PartitionKind::Space);
        drop(p);
        let p = Partition::open(&space_path).unwrap();
        assert_eq!(p.partition_kind().unwrap(), PartitionKind::Space);
        // Re-kind refuses (set-once); same kind is a no-op.
        p.set_space_kind(&PartitionKind::Space).unwrap();
        let err = p
            .set_space_kind(&PartitionKind::Bundle {
                space: BrainName::parse("other").unwrap(),
            })
            .unwrap_err();
        assert!(
            matches!(err, StoreError::PartitionKindConflict { .. }),
            "{err}"
        );
        assert_eq!(p.partition_kind().unwrap(), PartitionKind::Space);

        // Bundle kind carries its space and round-trips reopen.
        let bundle_path = dir.path().join("bundle");
        let kind = PartitionKind::Bundle {
            space: BrainName::parse("space").unwrap(),
        };
        let p = Partition::create_with_kind(&bundle_path, &manifest("bundle"), &kind).unwrap();
        assert_eq!(p.partition_kind().unwrap(), kind);
        drop(p);
        let p = Partition::open(&bundle_path).unwrap();
        assert_eq!(p.partition_kind().unwrap(), kind);

        // A bundle pointing at itself refuses at creation.
        let err = Partition::create_with_kind(
            &dir.path().join("selfish"),
            &manifest("selfish"),
            &PartitionKind::Bundle {
                space: BrainName::parse("selfish").unwrap(),
            },
        )
        .unwrap_err();
        assert!(
            matches!(
                err,
                StoreError::InvalidManifest { .. } | StoreError::PartitionKindConflict { .. }
            ),
            "{err}"
        );

        // Bundle without bundle_space (corrupt manifest) refuses loudly.
        let corrupt_path = dir.path().join("corrupt");
        let p = Partition::create_with_kind(
            &corrupt_path,
            &manifest("corrupt"),
            &PartitionKind::Bundle {
                space: BrainName::parse("space").unwrap(),
            },
        )
        .unwrap();
        p.conn()
            .execute("DELETE FROM manifest WHERE key = 'bundle_space'", [])
            .unwrap();
        let err = p.partition_kind().unwrap_err();
        assert!(matches!(err, StoreError::InvalidManifest { .. }), "{err}");
        drop(p);
        let err = Partition::open(&corrupt_path).unwrap_err();
        assert!(
            matches!(err, StoreError::InvalidManifest { .. }),
            "hollow bundle refuses on open: {err}"
        );
        // An unknown kind value refuses too, never reads as plain.
        let weird_path = dir.path().join("weird");
        let p = Partition::create(&weird_path, &manifest("weird")).unwrap();
        p.manifest_set("space_kind", "galaxy").unwrap();
        assert!(matches!(
            p.partition_kind().unwrap_err(),
            StoreError::InvalidManifest { .. }
        ));
    }

    #[test]
    fn double_create_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("alpha");
        Partition::create(&path, &manifest("alpha")).unwrap();
        let err = Partition::create(&path, &manifest("alpha")).unwrap_err();
        assert!(matches!(err, StoreError::AlreadyExists(_)), "{err}");
    }

    #[test]
    fn open_non_partition_refused() {
        let dir = tempfile::tempdir().unwrap();
        let err = Partition::open(dir.path()).unwrap_err();
        assert!(matches!(err, StoreError::NotAPartition(_)), "{err}");
    }

    #[test]
    fn newest_wins_in_any_replay_order() {
        let dir = tempfile::tempdir().unwrap();
        let p = Partition::create(&dir.path().join("b"), &manifest("b")).unwrap();
        // Apply out of order: rev 3, then 1, then 2.
        p.apply_version(&meta("e1", "v3", 3)).unwrap();
        p.apply_version(&meta("e1", "v1", 1)).unwrap();
        p.apply_version(&meta("e1", "v2", 2)).unwrap();
        let s = p.resolve("e1").unwrap().unwrap();
        assert_eq!(s.current_version_id, "v3");
        assert_eq!(s.current_rev, 3);
        assert!(!s.tombstoned);
    }

    #[test]
    fn same_rev_different_version_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let p = Partition::create(&dir.path().join("b"), &manifest("b")).unwrap();
        p.apply_version(&meta("e1", "v1", 1)).unwrap();
        p.apply_version(&meta("e1", "v1", 1)).unwrap(); // idempotent replay ok
        let err = p.apply_version(&meta("e1", "vX", 1)).unwrap_err();
        assert!(matches!(err, StoreError::RevConflict { .. }), "{err}");
    }

    #[test]
    fn tombstone_clears_links_and_marks_shadow() {
        let dir = tempfile::tempdir().unwrap();
        let p = Partition::create(&dir.path().join("b"), &manifest("b")).unwrap();
        let mut v1 = meta("e1", "v1", 1);
        v1.links = vec![Edge::new("supports", "other:e9")];
        p.apply_version(&v1).unwrap();
        assert_eq!(p.backlinks("other:e9").unwrap().len(), 1);

        let mut tomb = meta("e1", "v2", 2);
        tomb.tombstone = true;
        p.apply_version(&tomb).unwrap();
        let s = p.resolve("e1").unwrap().unwrap();
        assert!(s.tombstoned);
        assert!(p.backlinks("other:e9").unwrap().is_empty());
        assert_eq!(p.live_entity_count().unwrap(), 0);
    }

    #[test]
    fn links_reflect_current_version_only() {
        let dir = tempfile::tempdir().unwrap();
        let p = Partition::create(&dir.path().join("b"), &manifest("b")).unwrap();
        let mut v1 = meta("e1", "v1", 1);
        v1.links = vec![Edge::new("supports", "x:a")];
        let mut v2 = meta("e1", "v2", 2);
        v2.links = vec![Edge::new("supports", "x:b")];
        p.apply_version(&v1).unwrap();
        p.apply_version(&v2).unwrap();
        assert!(p.backlinks("x:a").unwrap().is_empty());
        assert_eq!(p.backlinks("x:b").unwrap().len(), 1);
        // Stale replay of v1 must not resurrect its links.
        p.apply_version(&v1).unwrap();
        assert!(p.backlinks("x:a").unwrap().is_empty());
    }

    #[test]
    fn rebuild_equals_incremental_apply() {
        let dir = tempfile::tempdir().unwrap();
        let p = Partition::create(&dir.path().join("b"), &manifest("b")).unwrap();
        let mut versions = vec![
            meta("e1", "v1", 1),
            meta("e1", "v2", 2),
            meta("e2", "w1", 1),
        ];
        versions[1].links = vec![Edge::new("depends_on", "x:q")];
        let mut tomb = meta("e3", "t2", 2);
        tomb.tombstone = true;
        versions.push(meta("e3", "t1", 1));
        versions.push(tomb);

        for v in &versions {
            p.apply_version(v).unwrap();
        }
        let incremental = (
            p.resolve("e1").unwrap(),
            p.resolve("e2").unwrap(),
            p.resolve("e3").unwrap(),
            p.backlinks("x:q").unwrap(),
        );

        // Rebuild from the same scan, reversed to prove order independence.
        versions.reverse();
        let stats = p.rebuild_indexes(versions, Some(42)).unwrap();
        assert_eq!(stats.entities, 3);
        assert_eq!(stats.tombstoned, 1);
        assert_eq!(stats.links, 1);
        assert_eq!(p.lance_version().unwrap(), Some(42));
        let rebuilt = (
            p.resolve("e1").unwrap(),
            p.resolve("e2").unwrap(),
            p.resolve("e3").unwrap(),
            p.backlinks("x:q").unwrap(),
        );
        assert_eq!(incremental, rebuilt);
    }

    #[test]
    fn alias_resolution_falls_back() {
        let dir = tempfile::tempdir().unwrap();
        let p = Partition::create(&dir.path().join("b"), &manifest("b")).unwrap();
        p.apply_version(&meta("e-new", "v1", 1)).unwrap();
        p.add_alias("old-v0-id", "e-new").unwrap();
        let s = p.resolve("old-v0-id").unwrap().unwrap();
        assert_eq!(s.entity_id, "e-new");
        assert!(p.resolve("never-existed").unwrap().is_none());
    }

    #[test]
    fn feedback_folds_into_saturating_utility() {
        let dir = tempfile::tempdir().unwrap();
        let p = Partition::create(&dir.path().join("b"), &manifest("b")).unwrap();
        assert_eq!(p.utility("e1").unwrap(), 0.0);
        p.record_feedback("e1", Outcome::Used, "test", None)
            .unwrap();
        let one = p.utility("e1").unwrap();
        assert!((one - 1.0f32.tanh()).abs() < 1e-6);
        p.record_feedback("e1", Outcome::Misleading, "test", Some("wrong"))
            .unwrap();
        let net = p.utility("e1").unwrap();
        assert!((net - (-1.0f32).tanh()).abs() < 1e-6);
        // Saturation: any number of events stays bounded in [-1, 1].
        for _ in 0..50 {
            p.record_feedback("e1", Outcome::Misleading, "test", None)
                .unwrap();
        }
        let saturated = p.utility("e1").unwrap();
        assert!((-1.0..=1.0).contains(&saturated));
    }

    #[test]
    fn unknown_vocab_is_refused() {
        assert!("weird".parse::<Outcome>().is_err());
    }

    #[test]
    fn lance_version_stamp_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let p = Partition::create(&dir.path().join("b"), &manifest("b")).unwrap();
        assert_eq!(p.lance_version().unwrap(), None);
        p.set_lance_version(7).unwrap();
        assert_eq!(p.lance_version().unwrap(), Some(7));
    }

    #[test]
    fn open_refuses_foreign_sqlite_without_mutating_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stray");
        std::fs::create_dir_all(&path).unwrap();
        // A foreign SQLite database: some other tool's file, user_version 0.
        let foreign = Connection::open(path.join(STATE_DB)).unwrap();
        foreign
            .execute_batch("CREATE TABLE other_tool (x TEXT);")
            .unwrap();
        drop(foreign);

        let err = Partition::open(&path).unwrap_err();
        assert!(matches!(err, StoreError::NotAPartition(_)), "{err}");

        // The refusal must not have initialized our schema into it.
        let check = Connection::open(path.join(STATE_DB)).unwrap();
        let v: i32 = check
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, 0);
        let manifest_exists: i64 = check
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='manifest'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(manifest_exists, 0, "open must not create tables");
    }

    #[test]
    fn malformed_pinned_is_refused_not_defaulted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("b");
        Partition::create(&path, &manifest("b")).unwrap();
        let raw = Connection::open(path.join(STATE_DB)).unwrap();
        raw.execute(
            "UPDATE manifest SET value = 'true' WHERE key = 'pinned'",
            [],
        )
        .unwrap();
        drop(raw);
        let err = Partition::open(&path).unwrap_err();
        assert!(matches!(err, StoreError::InvalidManifest { .. }), "{err}");
    }

    #[test]
    fn unstamped_rebuild_clears_prior_stamp() {
        let dir = tempfile::tempdir().unwrap();
        let p = Partition::create(&dir.path().join("b"), &manifest("b")).unwrap();
        p.rebuild_indexes(vec![meta("e1", "v1", 1)], Some(42))
            .unwrap();
        assert_eq!(p.lance_version().unwrap(), Some(42));
        p.rebuild_indexes(vec![meta("e1", "v1", 1)], None).unwrap();
        assert_eq!(
            p.lance_version().unwrap(),
            None,
            "unknown-provenance indexes must not claim alignment with v42"
        );
    }

    #[test]
    fn rebuild_detects_rev_conflict_in_any_scan_order() {
        let dir = tempfile::tempdir().unwrap();
        let p = Partition::create(&dir.path().join("b"), &manifest("b")).unwrap();
        // The conflict (two versions at rev 1) hides BEHIND rev 2 in this
        // order — the shadow-based check alone would take the stale-replay
        // path for both rev-1 rows and accept the corruption silently.
        let scan = vec![
            meta("e1", "v2", 2),
            meta("e1", "v1a", 1),
            meta("e1", "v1b", 1),
        ];
        let err = p.rebuild_indexes(scan, None).unwrap_err();
        assert!(matches!(err, StoreError::RevConflict { .. }), "{err}");
        // And in the front-loaded order too.
        let scan = vec![
            meta("e1", "v1a", 1),
            meta("e1", "v1b", 1),
            meta("e1", "v2", 2),
        ];
        let err = p.rebuild_indexes(scan, None).unwrap_err();
        assert!(matches!(err, StoreError::RevConflict { .. }), "{err}");
        // Duplicate identical rows stay idempotent.
        let scan = vec![
            meta("e1", "v1a", 1),
            meta("e1", "v1a", 1),
            meta("e1", "v2", 2),
        ];
        p.rebuild_indexes(scan, None).unwrap();
    }

    #[test]
    fn pending_write_intents_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let p = Partition::create(&dir.path().join("b"), &manifest("b")).unwrap();
        assert!(p.pending_writes().unwrap().is_empty());
        p.begin_pending("v9", "e1").unwrap();
        assert_eq!(
            p.pending_writes().unwrap(),
            vec![("v9".to_string(), "e1".to_string())]
        );
        p.clear_pending("v9").unwrap();
        assert!(p.pending_writes().unwrap().is_empty());
    }

    // (E3 review F4) a tagged finish_publish on an ambiguous
    // handle preserves the identity ERROR: no manifest fallback
    // (even a stale manifest naming another brain), no outbox row,
    // and the write intent survives for a named heal — which then
    // emits exactly once under the explicit catalog identity.
    #[test]
    fn tagged_emit_on_ambiguous_handle_defers_to_named_heal() {
        let dir = tempfile::tempdir().unwrap();
        let brains = dir.path().join("brains");
        let p = Partition::create_in(&brains, &manifest("team/brains/space")).unwrap();
        let path = p.dir().to_path_buf();
        drop(p);
        // Plain reopen: team/brains/space vs space is ambiguous.
        let p = Partition::open(&path).unwrap();
        assert!(p.source_name().is_err());
        // A stale manifest pointing elsewhere must never be used.
        {
            let conn = p.conn();
            conn.execute(
                "UPDATE manifest SET value = 'other/space' WHERE key = 'brain'",
                [],
            )
            .unwrap();
        }
        let mut m = meta("e1", "v1", 1);
        m.topics = vec!["test/topic".to_string()];
        p.begin_pending("v1", "e1").unwrap();
        p.finish_publish(&m, 1).unwrap();
        assert!(
            p.bus().drain_outbox(10).unwrap().is_empty(),
            "no emit to a guessed (manifest) brain"
        );
        assert_eq!(
            p.bus().outbox_backlog().unwrap().0,
            1,
            "the deferred obligation still counts as owed (9605 turn-3 F2)"
        );
        assert_eq!(
            p.pending_writes().unwrap().len(),
            1,
            "identity failure keeps the recovery intent"
        );
        // The catalog identity, supplied before heal, unsticks it.
        p.set_source_name(BrainName::parse("team/brains/space").unwrap());
        p.finish_publish(&m, 1).unwrap();
        let rows = p.bus().drain_outbox(10).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].target_brain, "team/brains/space");
        assert!(p.pending_writes().unwrap().is_empty());
    }

    // (9605 turn-4 F3) healing must not reset the age of a
    // completion that is still unpublished: the outbox row heal
    // lands carries the ORIGINAL durable stamp — the obligation's
    // `at` when an obligation was recorded, the write intent's
    // `at` when the intent alone survives — so the backlog's
    // oldest age is the same before and after heal, while target
    // delivery is still outstanding.
    #[test]
    fn healed_emit_preserves_original_age() {
        let dir = tempfile::tempdir().unwrap();
        let p = Partition::create(&dir.path().join("b"), &manifest("b")).unwrap();
        let old = "2026-01-01T10:00:00+00:00";

        // Obligation path: the outbox insert faults after the
        // obligation was recorded.
        {
            let conn = p.conn();
            conn.execute_batch(
                "CREATE TRIGGER kill_outbox BEFORE INSERT ON bus_outbox \
                 BEGIN SELECT RAISE(ABORT, 'outbox fault'); END;",
            )
            .unwrap();
        }
        let mut m = meta("e1", "v1", 1);
        m.topics = vec!["test/topic".to_string()];
        p.begin_pending("v1", "e1").unwrap();
        p.finish_publish(&m, 1).unwrap();
        {
            let conn = p.conn();
            conn.execute(
                "UPDATE pending_emissions SET at = ?1 WHERE version_id = 'v1'",
                params![old],
            )
            .unwrap();
            conn.execute(
                "UPDATE pending_writes SET at = ?1 WHERE version_id = 'v1'",
                params![old],
            )
            .unwrap();
            conn.execute_batch("DROP TRIGGER kill_outbox;").unwrap();
        }
        assert_eq!(
            p.bus().outbox_backlog().unwrap(),
            (1, Some(old.to_string())),
            "aged by the obligation's original stamp before heal"
        );
        // Heal re-runs this very step; the row lands, still
        // unpublished, and the reported age must not move.
        p.finish_publish(&m, 1).unwrap();
        assert_eq!(
            p.bus().outbox_backlog().unwrap(),
            (1, Some(old.to_string())),
            "heal must not make a still-unpublished completion look new"
        );
        let rows = p.bus().drain_outbox(10).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].created_at, old);

        // Intent-alone path: the obligation insert itself faults,
        // so only the write intent's durable stamp remains.
        let older = "2026-01-01T09:00:00+00:00";
        {
            let conn = p.conn();
            conn.execute_batch(
                "CREATE TRIGGER kill_obligation BEFORE INSERT ON pending_emissions \
                 BEGIN SELECT RAISE(ABORT, 'obligation fault'); END;",
            )
            .unwrap();
        }
        let mut m2 = meta("e2", "w1", 1);
        m2.topics = vec!["test/topic".to_string()];
        p.begin_pending("w1", "e2").unwrap();
        p.finish_publish(&m2, 1).unwrap();
        {
            let conn = p.conn();
            let obligations: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM pending_emissions WHERE version_id = 'w1'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(obligations, 0, "the intent alone survives");
            conn.execute(
                "UPDATE pending_writes SET at = ?1 WHERE version_id = 'w1'",
                params![older],
            )
            .unwrap();
            conn.execute_batch("DROP TRIGGER kill_obligation;").unwrap();
        }
        assert_eq!(
            p.bus().outbox_backlog().unwrap(),
            (2, Some(older.to_string())),
            "the intent's stamp ages the second owed completion"
        );
        p.finish_publish(&m2, 1).unwrap();
        assert_eq!(
            p.bus().outbox_backlog().unwrap(),
            (2, Some(older.to_string())),
            "intent-alone recovery preserves the intent's age across heal"
        );
        let rows = p.bus().drain_outbox(10).unwrap();
        assert_eq!(rows.len(), 2);
        let w1 = rows
            .iter()
            .find(|r| r.source_event_id == source_event_id_for_version("w1"))
            .expect("the healed w1 row");
        assert_eq!(w1.created_at, older);
    }

    #[test]
    fn hard_forget_intents_are_durable() {
        let dir = tempfile::tempdir().unwrap();
        let p = Partition::create(&dir.path().join("b"), &manifest("b")).unwrap();
        assert!(p.hard_forgets().unwrap().is_empty());
        p.mark_hard_forget("e1").unwrap();
        p.mark_hard_forget("e1").unwrap(); // idempotent
        drop(p);
        let p = Partition::open(&dir.path().join("b")).unwrap();
        assert_eq!(p.hard_forgets().unwrap(), vec!["e1".to_string()]);
        p.clear_hard_forget("e1").unwrap();
        assert!(p.hard_forgets().unwrap().is_empty());
    }

    #[test]
    fn poison_blocks_the_write_entry_points() {
        let dir = tempfile::tempdir().unwrap();
        let p = Partition::create(&dir.path().join("b"), &manifest("b")).unwrap();
        p.poison();
        let err = p.begin_pending("v1", "e1").unwrap_err();
        assert!(matches!(err, StoreError::Poisoned(_)), "{err}");
        let err = p.finish_publish(&meta("e1", "v1", 1), 1).unwrap_err();
        assert!(matches!(err, StoreError::Poisoned(_)), "{err}");
        // Reads stay available on a poisoned handle.
        assert!(p.resolve("e1").unwrap().is_none());
        // Reopen recovers writability.
        drop(p);
        let p = Partition::open(&dir.path().join("b")).unwrap();
        p.begin_pending("v1", "e1").unwrap();
    }

    #[test]
    fn foreign_db_with_colliding_version_is_refused_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("imposter");
        std::fs::create_dir_all(&path).unwrap();
        let foreign = Connection::open(path.join(STATE_DB)).unwrap();
        foreign
            .execute_batch(&format!(
                "CREATE TABLE other_tool (x TEXT); PRAGMA user_version = {};",
                schema::STATE_SCHEMA_VERSION
            ))
            .unwrap();
        drop(foreign);

        let err = Partition::open(&path).unwrap_err();
        assert!(matches!(err, StoreError::NotAPartition(_)), "{err}");

        // Untouched: still in the default rollback-journal mode, not WAL.
        let check = Connection::open(path.join(STATE_DB)).unwrap();
        let mode: String = check
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        assert_ne!(
            mode.to_lowercase(),
            "wal",
            "pragmas must not touch a foreign db"
        );
    }

    #[test]
    fn read_only_query_surface_is_select_only_capped_and_timed() {
        let dir = tempfile::tempdir().unwrap();
        let p = Partition::create(&dir.path().join("b"), &manifest("b")).unwrap();
        let t = std::time::Duration::from_secs(5);
        for i in 0..5 {
            p.ledger()
                .add(
                    &crate::ledger::NewItem {
                        item_type: "task".into(),
                        title: format!("task {i}"),
                        priority: i,
                        ..Default::default()
                    },
                    "test",
                )
                .unwrap();
        }
        let r = p
            .query(
                "SELECT id, title, priority FROM items WHERE priority >= ?1 ORDER BY id",
                &[serde_json::json!(3)],
                10,
                t,
            )
            .unwrap();
        assert_eq!(r.columns, ["id", "title", "priority"]);
        assert_eq!(r.rows.len(), 2);
        assert_eq!(r.rows[0][1], "task 3");
        assert!(!r.truncated);
        let capped = p.query("SELECT id FROM items", &[], 2, t).unwrap();
        assert_eq!((capped.rows.len(), capped.truncated), (2, true));

        // Everything but a read refuses at prepare time — and the ledger
        // is untouched afterwards.
        for sql in [
            "INSERT INTO items (item_type, title, created_at, updated_at) VALUES ('x','y','z','z')",
            "UPDATE items SET title = 'pwned'",
            "DELETE FROM items",
            "DROP TABLE items",
            "PRAGMA journal_mode = DELETE",
            "ATTACH DATABASE '/tmp/x' AS other",
            "CREATE TABLE t (x)",
            "SELECT 1; SELECT 2",
        ] {
            let err = p.query(sql, &[], 10, t).unwrap_err();
            assert!(matches!(err, StoreError::InvalidQuery(_)), "{sql}: {err}");
        }
        assert_eq!(p.ledger().count().unwrap(), 5);
        assert!(p
            .ledger()
            .list(&Default::default())
            .unwrap()
            .iter()
            .all(|i| i.title != "pwned"));

        // A runaway query is interrupted by the wall clock.
        let err = p
            .query(
                "WITH RECURSIVE r(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM r) SELECT COUNT(*) FROM r",
                &[],
                10,
                std::time::Duration::from_millis(50),
            )
            .unwrap_err();
        assert!(matches!(err, StoreError::QueryTimeout(_)), "{err}");
        // A cheap-instruction expensive expression cannot run unbounded:
        // the length limit refuses it outright.
        let err = p
            .query(
                "SELECT length(hex(zeroblob(100000000)))",
                &[],
                1,
                std::time::Duration::from_secs(5),
            )
            .unwrap_err();
        assert!(
            matches!(err, StoreError::InvalidQuery(ref m) if m.contains("too big")),
            "{err}"
        );
        // And the connection is reusable afterwards.
        assert_eq!(p.query("SELECT 1", &[], 1, t).unwrap().rows[0][0], 1);
        let err = p
            .query("SELECT ?1", &[serde_json::json!([1, 2])], 1, t)
            .unwrap_err();
        assert!(matches!(err, StoreError::InvalidQuery(_)), "{err}");
    }

    #[test]
    fn query_work_is_bounded_per_instruction_and_per_result() {
        let dir = tempfile::tempdir().unwrap();
        let p = Partition::create(&dir.path().join("b"), &manifest("b")).unwrap();
        // The daemon's real timeout: everything below must finish within it.
        let t = std::time::Duration::from_secs(2);
        let invalid = |sql: &str, params: &[serde_json::Value], needle: &str| {
            let err = p.query(sql, params, 100, t).unwrap_err();
            assert!(
                matches!(err, StoreError::InvalidQuery(ref m) if m.contains(needle)),
                "{sql}: {err}"
            );
        };

        // LIKE/GLOB: a pattern past the cap refuses; the worst-case pattern
        // AT the cap over a value AT the cap completes inside the timeout.
        let long = format!("%{}b", "a".repeat(QUERY_MAX_PATTERN_BYTES as usize));
        invalid(
            "SELECT 'a' LIKE ?1",
            &[serde_json::json!(long)],
            "too complex",
        );
        let worst = format!("%{}b", "a".repeat(QUERY_MAX_PATTERN_BYTES as usize - 2));
        let near_cap = QUERY_MAX_VALUE_BYTES - 64;
        for op in ["LIKE", "GLOB"] {
            let pattern = if op == "GLOB" {
                worst.replace('%', "*")
            } else {
                worst.clone()
            };
            let r = p
                .query(
                    &format!("SELECT printf('%.*c', ?1, 'a') {op} ?2"),
                    &[serde_json::json!(near_cap), serde_json::json!(pattern)],
                    1,
                    t,
                )
                .unwrap();
            assert_eq!(r.rows[0][0], 0, "{op}");
        }

        // A value just past the cap refuses (2 hex chars per byte).
        invalid(
            "SELECT length(hex(zeroblob(?1)))",
            &[serde_json::json!(QUERY_MAX_VALUE_BYTES / 2 + 1)],
            "too big",
        );

        // Built-ins whose cost multiplies their argument sizes refuse at
        // prepare, with the alternatives named — in any case spelling.
        for sql in [
            "SELECT instr('abc', 'b')",
            "SELECT INSTR('abc', 'b')",
            "SELECT replace('abc', 'b', 'x')",
            "SELECT trim(' a ')",
            "SELECT ltrim('a', 'b')",
            "SELECT rtrim('a')",
            "SELECT unhex('00')",
            "SELECT json_patch('{}', '{}')",
            "SELECT title FROM items WHERE instr(title, 'x') > 0",
        ] {
            invalid(sql, &[], "use LIKE");
        }
        // Their linear neighbours stay available.
        let r = p
            .query(
                "SELECT substr('abc', 2), length('abc'), 'abc' LIKE '%b%', json_extract('{\"a\":1}', '$.a')",
                &[],
                1,
                t,
            )
            .unwrap();
        assert_eq!(
            r.rows[0],
            [serde_json::json!("bc"), 3.into(), 1.into(), 1.into()]
        );

        // Column cap.
        let wide = format!("SELECT {}", vec!["1"; QUERY_MAX_COLUMNS + 1].join(", "));
        invalid(&wide, &[], "result columns");
        let ok = format!("SELECT {}", vec!["1"; QUERY_MAX_COLUMNS].join(", "));
        assert_eq!(
            p.query(&ok, &[], 1, t).unwrap().columns.len(),
            QUERY_MAX_COLUMNS
        );

        // Result budget: rows of near-cap cells refuse once their total
        // passes the budget, long before the row cap.
        invalid(
            "WITH RECURSIVE r(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM r WHERE n < 10)
             SELECT printf('%.*c', ?1, 'x') FROM r",
            &[serde_json::json!(near_cap)],
            "result exceeds",
        );
        // ...and the same rows under the budget pass.
        let r = p
            .query(
                "WITH RECURSIVE r(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM r WHERE n < 3)
                 SELECT printf('%.*c', ?1, 'x') FROM r",
                &[serde_json::json!(near_cap)],
                100,
                t,
            )
            .unwrap();
        assert_eq!(r.rows.len(), 3);

        // A preview under a small byte budget TRUNCATES instead of
        // refusing, and always keeps the first row.
        let ten = "WITH RECURSIVE r(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM r WHERE n < 10)
                   SELECT printf('%.*c', ?1, 'x') FROM r";
        let r = p
            .query_preview(ten, &[serde_json::json!(100)], 100, 250, t)
            .unwrap();
        assert_eq!((r.rows.len(), r.truncated), (2, true));
        let r = p
            .query_preview(ten, &[serde_json::json!(near_cap)], 100, 16, t)
            .unwrap();
        assert_eq!((r.rows.len(), r.truncated), (1, true));
        let r = p
            .query_preview(ten, &[serde_json::json!(1)], 100, 4096, t)
            .unwrap();
        assert_eq!((r.rows.len(), r.truncated), (10, false));
        // The preview is still read-only and still bounded per instruction.
        assert!(p
            .query_preview("DELETE FROM items", &[], 10, 4096, t)
            .is_err());
        assert!(p
            .query_preview("SELECT instr('a', 'b')", &[], 10, 4096, t)
            .is_err());
    }

    #[test]
    fn owned_db_behind_the_build_is_refused_not_reinterpreted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("b");
        Partition::create(&path, &manifest("b")).unwrap();
        let raw = Connection::open(path.join(STATE_DB)).unwrap();
        raw.execute_batch("PRAGMA user_version = 0;").unwrap();
        drop(raw);
        // Version 0 on open means "not one of ours" (never initializes).
        let err = Partition::open(&path).unwrap_err();
        assert!(matches!(err, StoreError::NotAPartition(_)), "{err}");

        // An OWNED partition behind every migration (a pre-collections v1
        // partition) is refused loudly, never reinterpreted.
        let raw = Connection::open(path.join(STATE_DB)).unwrap();
        raw.execute_batch("PRAGMA user_version = 1;").unwrap();
        drop(raw);
        let err = Partition::open(&path).unwrap_err();
        assert!(matches!(err, StoreError::SchemaBehind { .. }), "{err}");
    }

    #[test]
    fn a_v2_partition_migrates_its_derived_link_index_forward() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("b");
        Partition::create(&path, &manifest("b")).unwrap();
        // Rewind to the v2 shape: a span-less link index, stamped current,
        // and NO bus tables — a genuine v2 database predates them, and the
        // strict v3->v4 migration refuses pre-existing bus objects rather
        // than absorbing them.
        let raw = Connection::open(path.join(STATE_DB)).unwrap();
        raw.execute_batch(
            "DROP TABLE bus_legacy_keys; DROP TABLE bus_outbox; DROP TABLE bus_acks;
             DROP TABLE bus_event_tags; DROP TABLE bus_events_archive; DROP TABLE bus_events; DROP TABLE item_checklist; DROP TABLE item_blockers; DROP TABLE bus_pins; DROP TABLE pending_emissions; ALTER TABLE pending_writes DROP COLUMN bus_qualified;
             DROP TABLE link_index;
             CREATE TABLE link_index (from_entity TEXT NOT NULL, rel TEXT NOT NULL,
               to_ref TEXT NOT NULL, PRIMARY KEY (from_entity, rel, to_ref));
             INSERT INTO link_index VALUES ('e1', 'cites', 'b:e0');
             UPDATE manifest SET value = '2' WHERE key = 'index_format';
             PRAGMA user_version = 2;",
        )
        .unwrap();
        drop(raw);
        let p = Partition::open(&path).unwrap();
        let version: i32 = p
            .conn()
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, schema::STATE_SCHEMA_VERSION);
        // The derived table is recreated empty with the span columns, and
        // its stamp cleared so heal rebuilds it from the records.
        assert!(p.backlinks("b:e0").unwrap().is_empty());
        assert_eq!(p.index_format().unwrap(), None);
        let mut covering = meta("e2", "v2", 1);
        covering.links = vec![Edge {
            rel: "cites".into(),
            to_ref: "b:e0".into(),
            span: Some((3, 5)),
        }];
        p.apply_version(&covering).unwrap();
        let mut whole = meta("e1", "v1", 1);
        whole.links = vec![Edge::new("cites", "b:e0")];
        p.apply_version(&whole).unwrap();
        // Seen from chunk 4 the covering citation leads; from chunk 9, or
        // with no chunk, the plain entity order.
        let order = |chunk: Option<u32>| -> Vec<(String, Option<(u32, u32)>)> {
            p.backlinks_at("b:e0", chunk)
                .unwrap()
                .into_iter()
                .map(|b| (b.from_entity, b.covers))
                .collect()
        };
        assert_eq!(
            order(Some(4)),
            [("e2".to_string(), Some((3, 5))), ("e1".to_string(), None)]
        );
        assert_eq!(
            order(Some(9)),
            [("e1".to_string(), None), ("e2".to_string(), None)]
        );
        assert_eq!(order(None), order(Some(9)));
    }
}
