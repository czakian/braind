use anyhow::{bail, ensure, Context, Result};
use braind_artifacts_mcp::retention::expired;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    env,
    fs::{self, DirEntry, File},
    io::{Read, Write},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use ulid::Ulid;

const LIMIT: u64 = 64 * 1024 * 1024;
const TTL_MS: u64 = 30 * 24 * 60 * 60 * 1000;

pub fn clock() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_millis()
        .try_into()?)
}

fn directory(p: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(p)?;
    ensure!(
        p.symlink_metadata()?.is_dir(),
        "expected a private directory"
    );
    Ok(())
}

pub fn safe_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 100
        && !s.starts_with('.')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

#[derive(Debug)]
pub struct Key {
    pub id: String,
    pub created: u64,
    pub day: String,
}
impl Key {
    pub fn parse(id: &str) -> Result<Self> {
        let (prefix, name) = id
            .split_once('-')
            .context("expected ID from artifacts_create")?;
        let ulid: Ulid = prefix.parse()?;
        ensure!(
            ulid.to_string() == prefix && safe_name(name),
            "invalid artifact ID"
        );
        let created = ulid.timestamp_ms();
        let day = date(created)?.format("%Y-%m-%d").to_string();
        Ok(Self {
            id: id.into(),
            created,
            day,
        })
    }
    pub fn name(&self) -> &str {
        &self.id[27..]
    }
    pub fn expires(&self) -> Result<String> {
        Ok(date(self.created + TTL_MS)?.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
    }
    fn digest(&self) -> String {
        format!("{:x}", Sha256::digest(self.id.as_bytes()))
    }
}

fn date(t: u64) -> Result<DateTime<Utc>> {
    DateTime::from_timestamp_millis(t.try_into()?).context("invalid UNIX time")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub origin: String,
    pub port: u16,
}

pub struct Store {
    pub root: PathBuf,
    pub config: Config,
}

impl Store {
    pub fn open() -> Result<Self> {
        let home = env::var_os("BRAIND_HOME")
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".braind")))
            .context("set BRAIND_HOME")?;
        ensure!(home.is_absolute(), "BRAIND_HOME must be absolute");
        let config: Config = match fs::read(home.join("artifacts.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Config {
                origin: "http://127.0.0.1:18781".into(),
                port: 18781,
            },
            Err(e) => return Err(e.into()),
        };
        let local = format!("http://127.0.0.1:{}", config.port);
        ensure!(
            config.port > 0
                && (config.origin == local
                    || config
                        .origin
                        .strip_prefix("https://")
                        .is_some_and(|h| !h.is_empty()
                            && h.bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b".-:".contains(&b)))),
            "artifacts.json needs a valid HTTPS origin or matching loopback URL"
        );
        Self::at(home.join("artifacts"), config)
    }
    pub fn at(root: PathBuf, config: Config) -> Result<Self> {
        directory(&root)?;
        for part in ["days", "receipts", "inbox"] {
            directory(&root.join(part))?
        }
        Ok(Self { root, config })
    }
    // Mutations and lazy expiry take an exclusive lock; non-expired reads take
    // a shared lock and upgrade only when an expired file needs retirement.
    pub fn lock(&self) -> Result<File> {
        let file = File::open(&self.root)?;
        file.lock()?;
        Ok(file)
    }
    pub fn lock_shared(&self) -> Result<File> {
        let file = File::open(&self.root)?;
        file.lock_shared()?;
        Ok(file)
    }
    pub fn live_readonly(&self, key: &Key, now: u64) -> Result<Option<bool>> {
        let p = self.path(key);
        if !p.try_exists()? {
            return Ok(Some(false));
        }
        ensure!(
            p.parent().unwrap().symlink_metadata()?.is_dir() && p.symlink_metadata()?.is_file(),
            "invalid artifact path"
        );
        if expired(key.created, now) {
            return Ok(None);
        }
        Ok(Some(true))
    }
    pub(crate) fn path(&self, key: &Key) -> PathBuf {
        self.root.join("days").join(&key.day).join(&key.id)
    }
    fn receipt(&self, key: &Key) -> PathBuf {
        self.root.join("receipts").join(key.digest())
    }
    pub fn metadata(&self, key: &Key, bytes: u64) -> Result<Value> {
        Ok(
            json!({"id":key.id,"bytes":bytes,"url":format!("{}/a/{}",self.config.origin,key.id),
            "expires_at":key.expires()?,"retention":"Temporary copy. Updates preserve the original 30-day deadline."}),
        )
    }
    pub fn staged(&self, name: &str) -> Result<PathBuf> {
        ensure!(
            safe_name(name),
            "staged_file must be a basename inside the artifacts inbox"
        );
        let p = self.root.join("inbox").join(name);
        ensure!(
            p.symlink_metadata()?.is_file(),
            "stage a regular file, not a link"
        );
        Ok(p)
    }
    pub fn publish(&self, key: &Key, mut data: impl Read, update: bool) -> Result<Value> {
        let target = self.path(key);
        let dir = target.parent().unwrap();
        if update {
            ensure!(self.live(key, clock()?)?, "no live artifact with that ID")
        } else {
            directory(dir)?;
            ensure!(!self.receipt(key).try_exists()?, "ID already retired")
        }
        let mut tmp = tempfile::Builder::new()
            .prefix(".publishing-")
            .tempfile_in(dir)?;
        let size = std::io::copy(&mut data.by_ref().take(LIMIT + 1), &mut tmp)?;
        ensure!(size <= LIMIT, "maximum 64 MiB");
        tmp.as_file().sync_all()?;
        ensure!(
            !expired(key.created, clock()?),
            "deadline reached during publication"
        );
        if update {
            tmp.persist(&target)?;
        } else {
            tmp.persist_noclobber(&target)?;
        }
        File::open(dir)?.sync_all()?;
        self.metadata(key, size)
    }
    // Return success only after unlink, directory sync and absence verification.
    // The receipt holds no file name or content and is not a secure-erase claim.
    pub fn remove(&self, key: &Key, now: u64, reason: &str) -> Result<Value> {
        let p = self.path(key);
        let parent = p.parent().unwrap();
        ensure!(
            parent.symlink_metadata()?.is_dir() && p.symlink_metadata()?.is_file(),
            "not a managed file"
        );
        // Feedback belongs to this entire ID, including earlier revisions.
        // Remove it first so a partial failure still leaves a sweep target.
        let notes = self.comments_path(key);
        if notes.symlink_metadata().is_ok() {
            fs::remove_file(&notes)?;
        }
        fs::remove_file(&p)?;
        File::open(parent)?.sync_all()?;
        ensure!(
            p.symlink_metadata().is_err() && notes.symlink_metadata().is_err(),
            "file or feedback still present"
        );
        let receipt = json!({
            "id_sha256": key.digest(),
            "reason": reason,
            "expires_at": key.expires()?,
            "absent": true,
            "decision_at": date(now)?.to_rfc3339_opts(chrono::SecondsFormat::Millis,true),
            "checked_at": date(clock()?)?.to_rfc3339_opts(chrono::SecondsFormat::Millis,true)
        });
        let mut f = File::create_new(self.receipt(key))?;
        writeln!(f, "{receipt}")?;
        f.sync_all()?;
        File::open(self.root.join("receipts"))?.sync_all()?;
        Ok(receipt)
    }
    pub fn live(&self, key: &Key, now: u64) -> Result<bool> {
        let p = self.path(key);
        if !p.try_exists()? {
            return Ok(false);
        }
        ensure!(
            p.parent().unwrap().symlink_metadata()?.is_dir() && p.symlink_metadata()?.is_file(),
            "invalid artifact path"
        );
        if expired(key.created, now) {
            self.remove(key, now, "expired")?;
            return Ok(false);
        }
        Ok(true)
    }
    pub fn bytes(&self, key: &Key) -> Result<Vec<u8>> {
        Ok(fs::read(self.path(key))?)
    }
    pub fn read(&self, key: &Key, now: u64, content: bool) -> Result<Value> {
        if !self.live(key, now)? {
            let file = fs::read(self.receipt(key))
                .context("no artifact or deletion receipt for this ID")?;
            return Ok(json!({"deleted":true,"receipt":serde_json::from_slice::<Value>(&file)?}));
        }
        let size = self.path(key).metadata()?.len();
        let mut meta = self.metadata(key, size)?;
        if content {
            ensure!(size <= 65536, "use the download link for files over 64 KiB");
            meta["text"] = Value::String(String::from_utf8(self.bytes(key)?)?);
        }
        Ok(meta)
    }
    /// Removes expired artifacts, orphaned comment files and abandoned uploads.
    /// A failure is logged and the pass carries on through the remaining files,
    /// then returns an error.
    pub fn sweep(&self, now: u64) -> Result<usize> {
        let mut count = 0;
        let mut failed = false;
        let mut report = |e: anyhow::Error| {
            eprintln!("artifact removal failed: {e:#}");
            failed = true;
        };
        for entry in fs::read_dir(self.root.join("days"))? {
            if let Err(e) = entry
                .map_err(Into::into)
                .and_then(|dir| self.sweep_day(&dir, now, &mut count, &mut report))
            {
                report(e);
            }
        }
        if failed {
            bail!("one or more expired files could not be removed")
        }
        Ok(count)
    }
    fn sweep_day(
        &self,
        dir: &DirEntry,
        now: u64,
        count: &mut usize,
        report: &mut impl FnMut(anyhow::Error),
    ) -> Result<()> {
        if !dir.file_type()?.is_dir() {
            return Ok(());
        }
        let day = dir.file_name();
        let day = day.to_string_lossy();
        if chrono::NaiveDate::parse_from_str(&day, "%Y-%m-%d").is_err() {
            return Ok(());
        }
        for entry in fs::read_dir(dir.path())? {
            match entry
                .map_err(Into::into)
                .and_then(|file| self.sweep_file(&day, &file, now))
            {
                Ok(expired) => *count += usize::from(expired),
                Err(e) => report(e.context(format!("in {day}"))),
            }
        }
        if fs::read_dir(dir.path())?.next().is_none() {
            fs::remove_dir(dir.path())?
        }
        Ok(())
    }
    // True when an expired artifact was removed. Removing an artifact also
    // removes its comments, so a listed file may already be gone.
    fn sweep_file(&self, day: &str, file: &DirEntry, now: u64) -> Result<bool> {
        match file.file_type() {
            Ok(kind) if kind.is_file() => (),
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => return Ok(false),
        }
        let name = file.file_name();
        let Some(name) = name.to_str() else {
            return Ok(false);
        };
        // The exclusive lock rules out a concurrent publisher.
        if name.starts_with(".publishing-") {
            discard(&file.path())?;
            return Ok(false);
        }
        if let Some(id) = name.strip_prefix(".comments-") {
            let keep = Key::parse(id).is_ok_and(|k| {
                day == k.day.as_str() && !expired(k.created, now) && self.path(&k).is_file()
            });
            if !keep {
                discard(&file.path())?;
            }
            return Ok(false);
        }
        let Ok(key) = Key::parse(name) else {
            return Ok(false);
        };
        if day != key.day.as_str() || !expired(key.created, now) {
            return Ok(false);
        }
        self.remove(&key, now, "expired")?;
        Ok(true)
    }
}

fn discard(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}
