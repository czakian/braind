//! The shared hook runtime (contract plan/braind-hooks:01M8ZTF3WBBJ6Y6N09WHQVFF1N):
//! everything a harness adapter needs that is not harness-specific —
//! the owner-pending policy constants, the sweep switch, the project-brain
//! marker, the harness-ancestor argv walk, the sweep ledger with its dedup
//! rule, and the reason's token budget. No daemon contact, no transcript
//! reads: every signal here is structural.

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use brain_core::BrainName;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// Hard cap on what a hook reads from stdin.
pub const STDIN_CAP: usize = 1 << 20;
/// How long a hook waits for its stdin before failing open.
pub const STDIN_DEADLINE: Duration = Duration::from_secs(3);
/// The ledger tail dedup inspects.
pub const LEDGER_TAIL: u64 = 64 * 1024;
/// Default cooldown window of dedup option C.
pub const DEFAULT_COOLDOWN_SECS: u64 = 1800;
/// The sweep reason's budget, in `est_tokens`.
pub const REASON_BUDGET_TOKENS: usize = 200;
/// Ancestor levels the argv walk inspects.
pub const MAX_ANCESTOR_LEVELS: usize = 8;

/// OWNER-PENDING (agy contract F6): what an interactive agy turn gets.
/// `Suppress`: agy is default-off like muse, opt-in by file or switch.
/// `Narrow`: default-on when interactive; an interactive turn may gain
/// one short sentence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interactive {
    Suppress,
    Narrow,
}

impl Interactive {
    pub fn code(self) -> &'static str {
        match self {
            Interactive::Suppress => "S",
            Interactive::Narrow => "N",
        }
    }
}

/// OWNER-PENDING (runtime contract F12): how the Stop sweep dedups.
/// `Turn`: suppress only a same harness+session+turn_id line.
/// `Cooldown`: suppress a same harness+session line inside the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dedup {
    Turn,
    Cooldown,
}

impl Dedup {
    pub fn code(self) -> &'static str {
        match self {
            Dedup::Turn => "T",
            Dedup::Cooldown => "C",
        }
    }
}

/// The compiled policy; the proof and live items bind to `hook policy`.
pub const INTERACTIVE: Interactive = Interactive::Narrow;
pub const DEDUP: Dedup = Dedup::Cooldown;

/// The one line `braind hook policy` prints.
/// A Stop payload: exactly one JSON object of type `T`, else `None` (the
/// no-op). A derived struct also deserializes from a JSON array,
/// positionally, so the first non-whitespace byte must be `{`; `T`'s derive
/// refuses a missing, mistyped or duplicate field, and `from_slice` refuses
/// trailing bytes.
pub fn parse_object<T: DeserializeOwned>(input: &[u8]) -> Option<T> {
    if input.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
        return None;
    }
    serde_json::from_slice(input).ok()
}

pub fn policy_line(interactive: Interactive, dedup: Dedup) -> String {
    format!(
        "{{\"interactive\":\"{}\",\"dedup\":\"{}\"}}",
        interactive.code(),
        dedup.code()
    )
}

// ---------------------------------------------------------------- switch

/// `BRAIND_STOP_SWEEP`: an explicit operator choice over the harness default.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Switch {
    Off,
    On,
    Default,
}

pub fn parse_switch(value: Option<&str>) -> Switch {
    match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("0" | "false" | "no" | "off") => Switch::Off,
        Some("1" | "true" | "yes" | "on") => Switch::On,
        _ => Switch::Default,
    }
}

pub fn sweep_switch() -> Switch {
    parse_switch(std::env::var("BRAIND_STOP_SWEEP").ok().as_deref())
}

impl Switch {
    /// Whether sweeping is on, given the harness's own default.
    pub fn enabled(self, harness_default: bool) -> bool {
        match self {
            Switch::Off => false,
            Switch::On => true,
            Switch::Default => harness_default,
        }
    }
}

// ---------------------------------------------------------------- marker

#[derive(Debug, PartialEq, Eq)]
pub enum MarkerError {
    /// The directories name different project brains: no sweep.
    Conflict,
    /// A marker names something that is not a valid brain name.
    Invalid(String),
}

/// The project brain the given directories agree on: each directory's
/// marker (walking up) must name a valid brain, and every one the same.
/// `Ok(None)` is "no marker anywhere".
pub fn marker_brain(dirs: &[PathBuf]) -> Result<Option<BrainName>, MarkerError> {
    let mut found: Option<BrainName> = None;
    for dir in dirs {
        let Some(raw) = crate::marker::project_brain(dir) else {
            continue;
        };
        let name = BrainName::parse(&raw).map_err(|_| MarkerError::Invalid(raw))?;
        match &found {
            Some(prev) if *prev != name => return Err(MarkerError::Conflict),
            _ => found = Some(name),
        }
    }
    Ok(found)
}

// ---------------------------------------------------------------- ancestry

fn proc_ppid(proc_root: &Path, pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(proc_root.join(pid.to_string()).join("stat")).ok()?;
    // `pid (comm) state ppid ...`: comm may hold spaces and parens, so
    // split after the LAST `)`.
    let rest = &stat[stat.rfind(')')? + 1..];
    rest.split_whitespace().nth(1)?.parse().ok()
}

fn proc_argv(proc_root: &Path, pid: u32) -> Option<Vec<String>> {
    let raw = std::fs::read(proc_root.join(pid.to_string()).join("cmdline")).ok()?;
    let mut argv: Vec<String> = raw
        .split(|b| *b == 0)
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect();
    if argv.last().is_some_and(String::is_empty) {
        argv.pop();
    }
    (!argv.is_empty()).then_some(argv)
}

/// Walk `start` and its ancestors (at most `max_levels` processes) in the
/// process table under `proc_root`; the first whose argv[0] basename
/// satisfies `matches` yields its pid and full argv.
pub fn find_ancestor(
    proc_root: &Path,
    start: u32,
    max_levels: usize,
    matches: &dyn Fn(&str) -> bool,
) -> Option<(u32, Vec<String>)> {
    let mut pid = start;
    for _ in 0..max_levels {
        if pid <= 1 {
            return None;
        }
        if let Some(argv) = proc_argv(proc_root, pid) {
            let base = Path::new(&argv[0])
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            if matches(base) {
                return Some((pid, argv));
            }
        }
        pid = proc_ppid(proc_root, pid)?;
    }
    None
}

/// [`find_ancestor`], argv only.
pub fn find_ancestor_argv(
    proc_root: &Path,
    start: u32,
    max_levels: usize,
    matches: &dyn Fn(&str) -> bool,
) -> Option<Vec<String>> {
    find_ancestor(proc_root, start, max_levels, matches).map(|(_, argv)| argv)
}

/// The pid and argv of this hook's harness ancestor, starting at its parent.
pub fn harness_ancestor(matches: &dyn Fn(&str) -> bool) -> Option<(u32, Vec<String>)> {
    find_ancestor(
        Path::new("/proc"),
        std::os::unix::process::parent_id(),
        MAX_ANCESTOR_LEVELS,
        matches,
    )
}

/// The argv of this hook's harness ancestor, starting at its parent.
pub fn harness_argv(matches: &dyn Fn(&str) -> bool) -> Option<Vec<String>> {
    harness_ancestor(matches).map(|(_, argv)| argv)
}

/// Whether process `pid` has a terminal for stdout: `<proc_root>/<pid>/fd/1`
/// resolves to a `/dev/pts/*` or `/dev/tty*` device. A pipe, socket, file,
/// /dev/null, an unreadable link or a missing process is not a terminal.
pub fn stdout_is_tty(proc_root: &Path, pid: u32) -> bool {
    std::fs::read_link(proc_root.join(pid.to_string()).join("fd/1"))
        .ok()
        .and_then(|t| {
            t.to_str()
                .map(|t| t.starts_with("/dev/pts/") || t.starts_with("/dev/tty"))
        })
        .unwrap_or(false)
}

// ---------------------------------------------------------------- stdin

/// Read `reader` to its end through a thread, within `deadline` and `cap`.
/// Over the cap, past the deadline or on a read error it is `None`; a
/// reader still blocked is abandoned (the process exits regardless).
pub fn read_bounded<R: Read + Send + 'static>(
    reader: R,
    cap: usize,
    deadline: Duration,
) -> Option<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let r = reader
            .take(cap as u64 + 1)
            .read_to_end(&mut buf)
            .map(|_| buf);
        let _ = tx.send(r);
    });
    match rx.recv_timeout(deadline) {
        Ok(Ok(buf)) if buf.len() <= cap => Some(buf),
        _ => None,
    }
}

pub fn read_stdin() -> Option<Vec<u8>> {
    read_bounded(std::io::stdin(), STDIN_CAP, STDIN_DEADLINE)
}

// ---------------------------------------------------------------- ledger

/// One swept Stop, as the ledger records it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SweepLine {
    pub ts: u64,
    pub event: String,
    pub harness: String,
    pub session_id: String,
    #[serde(default)]
    pub turn_id: Option<String>,
    pub cwd: String,
    pub brain: String,
}

impl SweepLine {
    pub fn stop_sweep(
        now: u64,
        harness: &str,
        session_id: &str,
        turn_id: Option<&str>,
        cwd: &str,
        brain: &str,
    ) -> Self {
        SweepLine {
            ts: now,
            event: "StopSweep".into(),
            harness: harness.into(),
            session_id: session_id.into(),
            turn_id: turn_id.map(str::to_string),
            cwd: cwd.into(),
            brain: brain.into(),
        }
    }
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The cooldown window: `BRAIND_STOP_SWEEP_COOLDOWN_SECS` over the default.
pub fn parse_cooldown(value: Option<&str>) -> u64 {
    value
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(DEFAULT_COOLDOWN_SECS)
}

pub fn cooldown_secs() -> u64 {
    parse_cooldown(
        std::env::var("BRAIND_STOP_SWEEP_COOLDOWN_SECS")
            .ok()
            .as_deref(),
    )
}

pub fn home_from_env() -> PathBuf {
    std::env::var_os("BRAIND_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".braind")))
        .unwrap_or_else(|| PathBuf::from(".braind"))
}

/// `$BRAIND_HOME/hooks/counters.jsonl`: append-only, one line per sweep.
pub struct Ledger {
    path: PathBuf,
}

impl Ledger {
    pub fn at(home: &Path) -> Self {
        Ledger {
            path: home.join("hooks").join("counters.jsonl"),
        }
    }

    pub fn from_env() -> Self {
        Self::at(&home_from_env())
    }

    /// One `O_APPEND` write of the whole line (the directory is created).
    pub fn append(&self, line: &SweepLine) -> std::io::Result<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut text = serde_json::to_string(line).map_err(std::io::Error::other)?;
        text.push('\n');
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        file.write_all(text.as_bytes())
    }

    /// The parseable `StopSweep` lines of the last `LEDGER_TAIL` bytes.
    /// A missing ledger, a cut first line and corrupt lines read as nothing.
    fn tail(&self) -> Vec<SweepLine> {
        let Ok(mut file) = std::fs::File::open(&self.path) else {
            return Vec::new();
        };
        let len = file.metadata().map_or(0, |m| m.len());
        let start = len.saturating_sub(LEDGER_TAIL);
        let mut bytes = Vec::new();
        if file.seek(SeekFrom::Start(start)).is_err() || file.read_to_end(&mut bytes).is_err() {
            return Vec::new();
        }
        String::from_utf8_lossy(&bytes)
            .lines()
            .filter_map(|l| serde_json::from_str::<SweepLine>(l).ok())
            .filter(|l| l.event == "StopSweep")
            .collect()
    }

    /// Whether this Stop is a duplicate of one already swept, under the
    /// compiled option and the environment's cooldown window.
    pub fn dedup(&self, harness: &str, session_id: &str, turn_id: Option<&str>, now: u64) -> bool {
        self.dedup_with(DEDUP, cooldown_secs(), harness, session_id, turn_id, now)
    }

    /// Dedup under an explicit option. T needs a verified turn id and
    /// falls back to C without one.
    pub fn dedup_with(
        &self,
        option: Dedup,
        window_secs: u64,
        harness: &str,
        session_id: &str,
        turn_id: Option<&str>,
        now: u64,
    ) -> bool {
        let same_session = |l: &SweepLine| l.harness == harness && l.session_id == session_id;
        let lines = self.tail();
        match (option, turn_id) {
            (Dedup::Turn, Some(turn)) => lines
                .iter()
                .any(|l| same_session(l) && l.turn_id.as_deref() == Some(turn)),
            _ => lines
                .iter()
                .any(|l| same_session(l) && now.saturating_sub(l.ts) < window_secs),
        }
    }
}

// ---------------------------------------------------------------- budget

/// Whether a sweep reason fits its budget.
pub fn budget_ok(reason: &str) -> bool {
    brain_core::chunk::est_tokens(reason) <= REASON_BUDGET_TOKENS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marked(root: &Path, body: &str) {
        std::fs::create_dir_all(root.join(".braind")).unwrap();
        std::fs::write(root.join(".braind/brain.toml"), body).unwrap();
    }

    // ---- policy / switch

    #[test]
    fn policy_line_is_exact_for_every_setting() {
        let line = |i, d| policy_line(i, d);
        assert_eq!(
            line(Interactive::Suppress, Dedup::Cooldown),
            r#"{"interactive":"S","dedup":"C"}"#
        );
        assert_eq!(
            line(Interactive::Narrow, Dedup::Turn),
            r#"{"interactive":"N","dedup":"T"}"#
        );
        assert_eq!(
            line(Interactive::Suppress, Dedup::Turn),
            r#"{"interactive":"S","dedup":"T"}"#
        );
        assert_eq!(
            line(Interactive::Narrow, Dedup::Cooldown),
            r#"{"interactive":"N","dedup":"C"}"#
        );
    }

    #[test]
    fn compiled_defaults_are_the_owner_pair_n_and_c() {
        assert_eq!(INTERACTIVE, Interactive::Narrow);
        assert_eq!(DEDUP, Dedup::Cooldown);
    }

    #[test]
    fn switch_parses_and_overrides_the_harness_default() {
        for v in ["0", "false", "No", " OFF "] {
            assert_eq!(parse_switch(Some(v)), Switch::Off, "{v}");
        }
        for v in ["1", "true", "YES", "on"] {
            assert_eq!(parse_switch(Some(v)), Switch::On, "{v}");
        }
        for v in [None, Some(""), Some("maybe")] {
            assert_eq!(parse_switch(v), Switch::Default, "{v:?}");
        }
        assert!(!Switch::Off.enabled(true));
        assert!(Switch::On.enabled(false));
        assert!(Switch::Default.enabled(true));
        assert!(!Switch::Default.enabled(false));
    }

    // ---- marker

    #[test]
    fn marker_brain_walks_up_and_agrees_across_dirs() {
        let t = tempfile::tempdir().unwrap();
        marked(t.path(), "brain = \"proj\"\n");
        let a = t.path().join("a");
        let b = t.path().join("b/c");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let got = marker_brain(&[a, b, t.path().join("missing")]).unwrap();
        assert_eq!(got.unwrap().as_str(), "proj");
        assert_eq!(marker_brain(&[]).unwrap(), None);
        let bare = tempfile::tempdir().unwrap();
        assert_eq!(marker_brain(&[bare.path().to_path_buf()]).unwrap(), None);
    }

    #[test]
    fn distinct_marker_brains_conflict() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        marked(&a, "brain = \"one\"\n");
        marked(&b, "brain = \"two\"\n");
        assert_eq!(marker_brain(&[a, b]), Err(MarkerError::Conflict));
    }

    #[test]
    fn legacy_name_marker_maps_and_invalid_names_are_refused() {
        let t = tempfile::tempdir().unwrap();
        marked(t.path(), "name = \"plan--x\"\n");
        let got = marker_brain(&[t.path().to_path_buf()]).unwrap();
        assert_eq!(got.unwrap().as_str(), "plan/x");
        marked(t.path(), "brain = \"Not A Brain!\"\n");
        assert_eq!(
            marker_brain(&[t.path().to_path_buf()]),
            Err(MarkerError::Invalid("Not A Brain!".into()))
        );
    }

    // ---- ancestry

    fn fake_proc(root: &Path, pid: u32, ppid: u32, argv: &[&str]) {
        let dir = root.join(pid.to_string());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("stat"),
            format!("{pid} (we ird) ) S {ppid} 1 1 0\n"),
        )
        .unwrap();
        let mut raw = Vec::new();
        for a in argv {
            raw.extend_from_slice(a.as_bytes());
            raw.push(0);
        }
        std::fs::write(dir.join("cmdline"), raw).unwrap();
    }

    #[test]
    fn ancestor_walk_matches_basename_and_returns_the_full_argv() {
        let p = tempfile::tempdir().unwrap();
        fake_proc(p.path(), 100, 50, &["/usr/bin/braind", "hook"]);
        fake_proc(p.path(), 50, 40, &["/bin/sh", "-c", "braind hook; true"]);
        fake_proc(p.path(), 40, 30, &["/opt/agy/agy", "--print", "-x"]);
        fake_proc(p.path(), 30, 1, &["/sbin/init"]);
        let is_agy = |b: &str| b == "agy";
        let got = find_ancestor_argv(p.path(), 100, 8, &is_agy).unwrap();
        assert_eq!(got, ["/opt/agy/agy", "--print", "-x"]);
        // no match anywhere → None
        assert_eq!(find_ancestor_argv(p.path(), 100, 8, &|b| b == "muse"), None);
    }

    #[test]
    fn ancestor_walk_is_bounded_to_eight_levels() {
        let p = tempfile::tempdir().unwrap();
        // pid 100 is level 1 ... pid 93 is level 8, pid 92 is level 9.
        for (i, pid) in (92..=100u32).rev().enumerate() {
            let _ = i;
            let argv: &[&str] = if pid == 92 { &["agy"] } else { &["sh"] };
            fake_proc(p.path(), pid, pid - 1, argv);
        }
        fake_proc(p.path(), 91, 1, &["init"]);
        assert_eq!(find_ancestor_argv(p.path(), 100, 8, &|b| b == "agy"), None);
        assert!(find_ancestor_argv(p.path(), 100, 9, &|b| b == "agy").is_some());
    }

    #[test]
    fn ancestor_walk_survives_a_ppid_cycle_and_a_missing_process() {
        let p = tempfile::tempdir().unwrap();
        fake_proc(p.path(), 10, 11, &["sh"]);
        fake_proc(p.path(), 11, 10, &["sh"]);
        assert_eq!(find_ancestor_argv(p.path(), 10, 8, &|b| b == "agy"), None);
        assert_eq!(find_ancestor_argv(p.path(), 999, 8, &|b| b == "agy"), None);
    }

    #[test]
    fn a_real_symlinked_ancestor_is_found_through_the_live_proc_table() {
        let s = tempfile::tempdir().unwrap();
        let agy = s.path().join("muse-bin-1.4.25");
        std::os::unix::fs::symlink("/bin/sh", &agy).unwrap();
        let mut child = std::process::Command::new(&agy)
            .args(["-c", "sleep 30; true", "exec", "--print"])
            .spawn()
            .unwrap();
        let shell = child.id();
        // the sleep is the shell's child: wait for it to appear
        let kids = format!("/proc/{shell}/task/{shell}/children");
        let mut sleeper = None;
        for _ in 0..200 {
            if let Some(pid) = std::fs::read_to_string(&kids).ok().and_then(|t| {
                t.split_whitespace()
                    .next()
                    .and_then(|p| p.parse::<u32>().ok())
            }) {
                sleeper = Some(pid);
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let sleeper = sleeper.expect("the shell forked sleep");
        let is_muse = |b: &str| b == "muse" || b.starts_with("muse-bin-");
        let got = find_ancestor_argv(Path::new("/proc"), sleeper, 8, &is_muse);
        let _ = child.kill();
        let _ = child.wait();
        let argv = got.expect("the muse-bin ancestor");
        assert_eq!(&argv[1..], ["-c", "sleep 30; true", "exec", "--print"]);
        assert!(argv[0].ends_with("muse-bin-1.4.25"));
    }

    #[test]
    fn find_ancestor_returns_the_pid_of_the_first_matching_ancestor() {
        let p = tempfile::tempdir().unwrap();
        fake_proc(p.path(), 100, 60, &["/usr/bin/braind", "hook"]);
        fake_proc(p.path(), 60, 50, &["/bin/sh", "-c", "x"]);
        fake_proc(p.path(), 50, 40, &["/opt/a/claude", "-p"]);
        fake_proc(p.path(), 40, 30, &["/opt/b/claude", "--print"]);
        fake_proc(p.path(), 30, 1, &["/sbin/init"]);
        let is_claude = |b: &str| b == "claude";
        let (pid, argv) = find_ancestor(p.path(), 100, 8, &is_claude).unwrap();
        assert_eq!((pid, argv), (50, vec!["/opt/a/claude".into(), "-p".into()]));
        assert_eq!(find_ancestor(p.path(), 100, 8, &|b| b == "agy"), None);
        // the argv wrapper agrees
        assert_eq!(
            find_ancestor_argv(p.path(), 100, 8, &is_claude),
            Some(vec!["/opt/a/claude".to_string(), "-p".to_string()])
        );
    }

    fn fake_fd1(root: &Path, pid: u32, target: &str) {
        let fd = root.join(pid.to_string()).join("fd");
        std::fs::create_dir_all(&fd).unwrap();
        std::os::unix::fs::symlink(target, fd.join("1")).unwrap();
    }

    #[test]
    fn stdout_is_tty_only_for_a_pts_or_tty_device() {
        let p = tempfile::tempdir().unwrap();
        for (pid, target, want) in [
            (1001, "/dev/pts/3", true),
            (1002, "/dev/tty1", true),
            (1003, "/dev/tty", true),
            (1004, "pipe:[123]", false),
            (1005, "socket:[9]", false),
            (1006, "/tmp/answer.txt", false),
            (1007, "/dev/null", false),
            (1008, "/dev/ptsx/3", false),
            (1009, "/tmp/dev/pts/3", false),
        ] {
            fake_fd1(p.path(), pid, target);
            assert_eq!(stdout_is_tty(p.path(), pid), want, "{target}");
        }
    }

    #[test]
    fn stdout_is_tty_is_false_when_fd1_or_the_process_is_missing() {
        let p = tempfile::tempdir().unwrap();
        // no process at all, a process without fd/, and fd/ without a 1
        assert!(!stdout_is_tty(p.path(), 2001));
        std::fs::create_dir_all(p.path().join("2002")).unwrap();
        assert!(!stdout_is_tty(p.path(), 2002));
        std::fs::create_dir_all(p.path().join("2003/fd")).unwrap();
        assert!(!stdout_is_tty(p.path(), 2003));
        // fd/1 that is a regular file, not a link (unreadable as a link)
        std::fs::write(p.path().join("2003/fd/1"), "x").unwrap();
        assert!(!stdout_is_tty(p.path(), 2003));
    }

    // ---- stdin

    #[test]
    fn bounded_read_returns_data_and_refuses_over_cap() {
        let ok = read_bounded(&b"hello"[..], 16, Duration::from_secs(2));
        assert_eq!(ok.as_deref(), Some(&b"hello"[..]));
        let big = vec![b'x'; 17];
        assert_eq!(
            read_bounded(std::io::Cursor::new(big), 16, Duration::from_secs(2)),
            None
        );
        let exact = vec![b'x'; 16];
        assert!(read_bounded(std::io::Cursor::new(exact), 16, Duration::from_secs(2)).is_some());
    }

    #[test]
    fn bounded_read_gives_up_on_a_reader_that_never_finishes() {
        struct Stuck;
        impl Read for Stuck {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                std::thread::sleep(Duration::from_secs(10));
                Ok(0)
            }
        }
        let t0 = std::time::Instant::now();
        assert_eq!(read_bounded(Stuck, 16, Duration::from_millis(100)), None);
        assert!(t0.elapsed() < Duration::from_secs(5));
    }

    // ---- ledger

    fn line(ts: u64, session: &str, turn: Option<&str>) -> SweepLine {
        SweepLine::stop_sweep(ts, "muse", session, turn, "/repo", "proj")
    }

    #[test]
    fn ledger_append_creates_the_dir_and_writes_one_json_line_each() {
        let h = tempfile::tempdir().unwrap();
        let l = Ledger::at(h.path());
        l.append(&line(10, "s1", Some("t1"))).unwrap();
        l.append(&line(20, "s2", None)).unwrap();
        let text = std::fs::read_to_string(h.path().join("hooks/counters.jsonl")).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        let v: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(v["event"], "StopSweep");
        assert_eq!(v["turn_id"], "t1");
        assert_eq!(v["brain"], "proj");
        let v: serde_json::Value = serde_json::from_str(lines[1]).unwrap();
        assert!(v["turn_id"].is_null());
    }

    #[test]
    fn ledger_append_fails_loudly_when_the_home_is_unwritable() {
        let h = tempfile::tempdir().unwrap();
        std::fs::write(h.path().join("hooks"), "a file where the dir should be").unwrap();
        assert!(Ledger::at(h.path()).append(&line(1, "s", None)).is_err());
    }

    #[test]
    fn corrupt_and_foreign_lines_are_skipped() {
        let h = tempfile::tempdir().unwrap();
        let l = Ledger::at(h.path());
        l.append(&line(100, "s1", Some("t1"))).unwrap();
        let path = h.path().join("hooks/counters.jsonl");
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        f.write_all(b"{not json\n{\"ts\":1,\"event\":\"Other\",\"harness\":\"muse\",\"session_id\":\"s9\",\"cwd\":\"\",\"brain\":\"\"}\n\n")
            .unwrap();
        assert!(l.dedup_with(Dedup::Cooldown, 1800, "muse", "s1", None, 101));
        assert!(!l.dedup_with(Dedup::Cooldown, 1800, "muse", "s9", None, 2));
    }

    #[test]
    fn only_the_last_64kib_is_read() {
        let h = tempfile::tempdir().unwrap();
        let l = Ledger::at(h.path());
        l.append(&line(100, "old", Some("t"))).unwrap();
        for i in 0..1000 {
            l.append(&line(100, &format!("pad-{i}"), None)).unwrap();
        }
        // "old" was pushed out of the tail window
        assert!(!l.dedup_with(Dedup::Cooldown, 1800, "muse", "old", None, 101));
        assert!(l.dedup_with(Dedup::Cooldown, 1800, "muse", "pad-999", None, 101));
    }

    #[test]
    fn a_missing_ledger_dedups_nothing() {
        let h = tempfile::tempdir().unwrap();
        let l = Ledger::at(h.path());
        for opt in [Dedup::Turn, Dedup::Cooldown] {
            assert!(!l.dedup_with(opt, 1800, "muse", "s", Some("t"), 5));
        }
    }

    #[test]
    fn same_turn_reentry_is_suppressed_under_both_options() {
        let h = tempfile::tempdir().unwrap();
        let l = Ledger::at(h.path());
        l.append(&line(1000, "s1", Some("turn-1"))).unwrap();
        for opt in [Dedup::Turn, Dedup::Cooldown] {
            assert!(
                l.dedup_with(opt, 1800, "muse", "s1", Some("turn-1"), 1005),
                "{opt:?}"
            );
        }
    }

    #[test]
    fn two_distinct_turns_in_the_window_t_sweeps_both_c_suppresses_the_second() {
        let h = tempfile::tempdir().unwrap();
        let l = Ledger::at(h.path());
        l.append(&line(1000, "s1", Some("turn-1"))).unwrap();
        // turn-2 arrives 60 s later in the same session
        assert!(!l.dedup_with(Dedup::Turn, 1800, "muse", "s1", Some("turn-2"), 1060));
        assert!(l.dedup_with(Dedup::Cooldown, 1800, "muse", "s1", Some("turn-2"), 1060));
    }

    #[test]
    fn turn_option_without_a_turn_id_falls_back_to_the_cooldown() {
        let h = tempfile::tempdir().unwrap();
        let l = Ledger::at(h.path());
        l.append(&line(1000, "s1", None)).unwrap();
        assert!(l.dedup_with(Dedup::Turn, 1800, "muse", "s1", None, 1060));
        assert!(!l.dedup_with(Dedup::Turn, 1800, "muse", "s1", None, 1000 + 1800));
    }

    #[test]
    fn cooldown_expires_and_never_crosses_sessions_or_harnesses() {
        let h = tempfile::tempdir().unwrap();
        let l = Ledger::at(h.path());
        l.append(&line(1000, "s1", None)).unwrap();
        assert!(l.dedup_with(Dedup::Cooldown, 1800, "muse", "s1", None, 2799));
        assert!(!l.dedup_with(Dedup::Cooldown, 1800, "muse", "s1", None, 2800));
        assert!(!l.dedup_with(Dedup::Cooldown, 1800, "muse", "s2", None, 1001));
        assert!(!l.dedup_with(Dedup::Cooldown, 1800, "agy", "s1", None, 1001));
        // a shorter window (the env override) expires sooner
        assert!(!l.dedup_with(Dedup::Cooldown, 30, "muse", "s1", None, 1060));
    }

    #[test]
    fn cooldown_override_parses() {
        assert_eq!(parse_cooldown(None), 1800);
        assert_eq!(parse_cooldown(Some(" 45 ")), 45);
        assert_eq!(parse_cooldown(Some("soon")), 1800);
    }

    // ---- budget

    #[test]
    fn budget_gate_is_two_hundred_estimated_tokens() {
        assert!(budget_ok("short"));
        assert!(!budget_ok(&"word ".repeat(2000)));
    }
}
