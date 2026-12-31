//! Link-scoped review notes. The caller holds the store lock for all reads and writes.
use crate::store::{clock, Key, Store};
use anyhow::{ensure, Result};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    path::PathBuf,
    sync::Arc,
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Anchor {
    kind: String,
    tag: String,
    index: u32,
    x: f64,
    y: f64,
    width: u32,
    height: u32,
    quote: String,
    seconds: Option<f64>,
    view: Option<Value>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Draft {
    revision: String,
    body: String,
    anchor: Anchor,
}

impl Draft {
    fn valid(&self) -> bool {
        let a = &self.anchor;
        !self.body.trim().is_empty()
            && self.body.chars().count() <= 2000
            && self.revision.len() == 64
            && self.revision.bytes().all(|c| c.is_ascii_hexdigit())
            && matches!(
                a.kind.as_str(),
                "paragraph" | "image" | "video" | "audio" | "canvas" | "element"
            )
            && !a.tag.is_empty()
            && a.tag.len() <= 64
            && a.tag
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':'))
            && (0.0..=1.0).contains(&a.x)
            && (0.0..=1.0).contains(&a.y)
            && a.width > 0
            && a.height > 0
            && a.quote.chars().count() <= 700
            && a.seconds.is_none_or(|s| s.is_finite() && s >= 0.0)
            && (a.kind != "video" || a.seconds.is_some())
            && a.view
                .as_ref()
                .is_none_or(|v| v.is_object() && v.to_string().len() <= 4096)
    }
}

impl Store {
    pub fn comments_path(&self, key: &Key) -> PathBuf {
        self.path(key)
            .with_file_name(format!(".comments-{}", key.id))
    }
    pub fn revision(&self, key: &Key) -> Result<String> {
        let mut f = File::open(self.path(key))?;
        let mut hasher = Sha256::new();
        std::io::copy(&mut f, &mut hasher)?;
        Ok(format!("{:x}", hasher.finalize()))
    }
    fn comments(&self, key: &Key) -> Result<Vec<Value>> {
        let p = self.comments_path(key);
        if !p.try_exists()? {
            return Ok(vec![]);
        }
        ensure!(p.symlink_metadata()?.is_file(), "invalid feedback path");
        Ok(serde_json::from_slice(&fs::read(p)?)?)
    }
    pub fn attach_comments(&self, key: &Key, data: &mut Value, from: Option<u64>) -> Result<()> {
        let all = self.comments(key)?;
        let offset = from
            .map(|n| n.min(all.len() as u64) as usize)
            .unwrap_or_else(|| all.len().saturating_sub(10));
        let rev = self.revision(key)?;
        let mut page = all[offset..all.len().min(offset + 10)].to_vec();
        for note in &mut page {
            note["current_revision"] = json!(note["revision"] == rev);
            note["url"] = json!(format!(
                "{}/a/{}#comment-{}",
                self.config.origin, key.id, note["number"]
            ));
        }
        data["revision"] = json!(rev);
        data["comments_from"] = json!(offset);
        data["comment_count"] = json!(all.len());
        data["comments"] = json!(page);
        Ok(())
    }

    fn feedback(&self, id: String, post: Option<Draft>) -> Result<Response> {
        let Ok(key) = Key::parse(&id) else {
            return Ok(StatusCode::NOT_FOUND.into_response());
        };
        if post.is_none() {
            let guard = self.lock_shared()?;
            match self.live_readonly(&key, clock()?)? {
                Some(false) => return Ok(StatusCode::NOT_FOUND.into_response()),
                Some(true) => {
                    let all = self.comments(&key)?;
                    let rev = self.revision(&key)?;
                    return Ok(Json(json!({"revision":rev,"comments":all})).into_response());
                }
                None => drop(guard),
            }
        }
        let _lock = self.lock()?;
        if !self.live(&key, clock()?)? {
            return Ok(StatusCode::NOT_FOUND.into_response());
        }
        let mut all = self.comments(&key)?;
        let rev = self.revision(&key)?;
        if let Some(draft) = post {
            if !draft.valid() {
                return Ok(StatusCode::BAD_REQUEST.into_response());
            }
            if draft.revision != rev {
                return Ok(StatusCode::CONFLICT.into_response());
            }
            if all.len() >= 250 {
                return Ok(StatusCode::TOO_MANY_REQUESTS.into_response());
            }
            let p = self.comments_path(&key);
            let dir = p.parent().unwrap();
            let note = json!({"number":all.len()+1,"at":Utc::now(),"revision":rev,
                "body":draft.body.trim(),"anchor":draft.anchor});
            all.push(note);
            let mut tmp = tempfile::Builder::new()
                .prefix(".publishing-")
                .tempfile_in(dir)?;
            serde_json::to_writer(&mut tmp, &all)?;
            tmp.as_file().sync_all()?;
            if !self.live(&key, clock()?)? {
                return Ok(StatusCode::NOT_FOUND.into_response());
            }
            tmp.persist(&p)?;
            File::open(dir)?.sync_all()?;
        }
        Ok(Json(json!({"revision":rev,"comments":all})).into_response())
    }
}

async fn dispatch(s: Arc<Store>, id: String, draft: Option<Draft>) -> Response {
    match tokio::task::spawn_blocking(move || s.feedback(id, draft)).await {
        Ok(Ok(r)) => r,
        _ => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}
pub async fn list(State(s): State<Arc<Store>>, Path(id): Path<String>) -> Response {
    dispatch(s, id, None).await
}
pub async fn post(
    State(s): State<Arc<Store>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    // Only the outer first-party review page submits. No CORS or null-origin frames.
    if headers.get("x-artifact-review").is_none_or(|v| v != "1")
        || headers.get("origin").is_none_or(|v| v == "null")
        || headers
            .get("sec-fetch-site")
            .is_none_or(|v| v != "same-origin")
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Ok(draft) = serde_json::from_slice::<Draft>(&body) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    dispatch(s, id, Some(draft)).await
}
