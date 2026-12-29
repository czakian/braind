use crate::store::{clock, Key, Store};
use anyhow::Result;
use axum::{
    body::Bytes,
    extract::{Path, State},
    http::{header, HeaderMap, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::get,
    Router,
};
use std::{sync::Arc, time::Duration};

fn kind(name: &str) -> &'static str {
    match name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .as_deref()
    {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("txt" | "md" | "csv" | "json") => "text/plain; charset=utf-8",
        Some("jpeg" | "jpg") => "image/jpeg",
        Some("png") => "image/png",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("pdf") => "application/pdf",
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        Some("wav") => "audio/wav",
        Some("mp3") => "audio/mpeg",
        _ => "application/octet-stream",
    }
}

fn page(inner: String) -> Response {
    let html = include_str!("page.html").replace("<!--body-->", &inner);
    let mut res = Html(html).into_response();
    res.headers_mut().insert(header::CONTENT_SECURITY_POLICY,
        "default-src 'none'; frame-src 'self'; connect-src 'self'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; base-uri 'none'; frame-ancestors 'none'".parse().unwrap());
    res
}
fn missing() -> Response {
    let mut r = page(
        concat!(
            "<main><strong>Preview unavailable</strong>",
            "<p>This link has expired, was withdrawn, or is incorrect.</p></main>"
        )
        .into(),
    );
    *r.status_mut() = StatusCode::NOT_FOUND;
    r
}

fn frame(store: &Store, key: &Key, mime: &str) -> Result<Response> {
    let id = &key.id;
    let mut content = if mime.starts_with("text/html") {
        String::from_utf8_lossy(&store.bytes(key)?).into_owned()
    } else {
        let src = format!("/file/{id}");
        let item = if mime.starts_with("image/") {
            format!(r#"<img alt="{}" src="{src}">"#, key.name())
        } else if mime.starts_with("video/") {
            format!(r#"<video playsinline controls preload="metadata" src="{src}"></video>"#)
        } else if mime.starts_with("audio/") {
            format!(r#"<audio controls src="{src}"></audio>"#)
        } else if mime.starts_with("text/") {
            let text = String::from_utf8_lossy(&store.bytes(key)?)
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;");
            format!(
                "<article>{}</article>",
                text.split('\n')
                    .map(|s| format!("<p>{s}</p>"))
                    .collect::<String>()
            )
        } else {
            "<p>Use Save file to open this file locally.</p>".to_string()
        };
        format!(
            r#"<!doctype html><meta charset="utf-8"><style>body{{margin:0;background:#101722;color:#f1f4fc;font:15px system-ui;display:grid;place-items:center;min-height:100dvh}}article{{width:min(94vw,80ch);white-space:pre-wrap;overflow-wrap:anywhere;font:14px/1.55 monospace;padding-block:2rem}}article p{{margin:0;min-height:1.55em}}img,video{{max-width:100%;max-height:100dvh}}</style><body>{item}</body>"#
        )
    };
    content.push_str("<script>");
    content.push_str(include_str!("bridge.js"));
    content.push_str("</script>");
    let mut r = Html(content).into_response();
    let media = if mime.starts_with("text/html") {
        ""
    } else {
        "'self'"
    };
    r.headers_mut().insert(header::CONTENT_SECURITY_POLICY,format!(
        "sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob: {media}; media-src data: blob: {media}; font-src data:; frame-ancestors 'self'; base-uri 'none'; form-action 'none'").parse()?);
    Ok(r)
}

fn ranged(bytes: Vec<u8>, range: Option<&str>) -> Result<Response> {
    let Some(request) = range.filter(|_| !bytes.is_empty()) else {
        return Ok(bytes.into_response());
    };
    let len = bytes.len() as u64;
    let parsed = http_range_header::parse_range_header(request).and_then(|r| r.validate(len));
    let Ok(parts) = parsed else {
        let mut r = StatusCode::RANGE_NOT_SATISFIABLE.into_response();
        r.headers_mut()
            .insert(header::CONTENT_RANGE, format!("bytes */{len}").parse()?);
        return Ok(r);
    };
    let [part] = parts.as_slice() else {
        return Ok(bytes.into_response());
    };
    let (start, end) = (*part.start() as usize, *part.end() as usize);
    let mut r = (
        StatusCode::PARTIAL_CONTENT,
        Bytes::from(bytes).slice(start..=end),
    )
        .into_response();
    r.headers_mut().insert(
        header::CONTENT_RANGE,
        format!("bytes {start}-{end}/{len}").parse()?,
    );
    Ok(r)
}

pub fn serve(
    store: &Store,
    route: &str,
    id: &str,
    range: Option<&str>,
    revision: Option<&str>,
) -> Result<Response> {
    let Ok(key) = Key::parse(id) else {
        return Ok(missing());
    };
    let _guard = store.lock()?;
    if !store.live(&key, clock()?)? {
        return Ok(missing());
    }
    let mime = kind(key.name());
    if route == "a" {
        let expiry = key.expires()?;
        let html = include_str!("review.html")
            .replace("@@id@@", id)
            .replace("@@name@@", key.name())
            .replace("@@expiry@@", &expiry[..16].replace('T', " "))
            .replace("@@rev@@", &store.revision(&key)?);
        return Ok(page(html));
    }
    if route == "frame" {
        if revision != Some(&store.revision(&key)?) {
            return Ok(StatusCode::CONFLICT.into_response());
        }
        return frame(store, &key, mime);
    }
    let mut r = ranged(store.bytes(&key)?, range)?;
    r.headers_mut()
        .insert(header::ACCEPT_RANGES, "bytes".parse()?);
    r.headers_mut().insert(header::CONTENT_TYPE, mime.parse()?);
    r.headers_mut().insert(header::CONTENT_SECURITY_POLICY,
        "sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; media-src data: blob:; font-src data:; frame-ancestors 'self'; base-uri 'none'; form-action 'none'".parse()?);
    if route == "save" {
        r.headers_mut().insert(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{}\"", key.name()).parse()?,
        );
    }
    Ok(r)
}

async fn handle(
    State(s): State<Arc<Store>>,
    Path((route, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    if !matches!(route.as_str(), "a" | "file" | "save") {
        return missing();
    }
    let range = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(String::from);
    render(s, route, id, range, None).await
}
async fn show_frame(
    State(s): State<Arc<Store>>,
    Path((id, rev)): Path<(String, String)>,
) -> Response {
    render(s, "frame".into(), id, None, Some(rev)).await
}
async fn render(
    s: Arc<Store>,
    route: String,
    id: String,
    range: Option<String>,
    rev: Option<String>,
) -> Response {
    match tokio::task::spawn_blocking(move || {
        serve(&s, &route, &id, range.as_deref(), rev.as_deref())
    })
    .await
    {
        Ok(Ok(r)) => r,
        e => {
            eprintln!("artifact read error: {e:?}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}
async fn home() -> Response {
    page(
        concat!(
        "<main><strong>Temporary artifacts</strong>",
        "<p>Use the link from your session to open a preview.</p>",
        "<p>Files are removed after 30 days. Keep a separate copy of anything you need.</p></main>"
    )
        .into(),
    )
}

pub fn router(store: Arc<Store>) -> Router {
    Router::new()
        .route(
            "/a/{id}/comments",
            get(crate::feedback::list).post(crate::feedback::post),
        )
        .route("/a/{id}/frame/{revision}", get(show_frame))
        .layer(axum::extract::DefaultBodyLimit::max(24 * 1024))
        .route("/", get(home))
        .route("/{route}/{id}", get(handle))
        .fallback(|| async { missing() })
        .layer(axum::middleware::map_response(
            |mut res: Response| async move {
                let headers = res.headers_mut();
                headers.insert(header::CACHE_CONTROL, "private, no-store".parse().unwrap());
                headers.insert(header::X_CONTENT_TYPE_OPTIONS, "nosniff".parse().unwrap());
                headers.insert(header::REFERRER_POLICY, "no-referrer".parse().unwrap());
                headers.insert(
                    "x-robots-tag",
                    "noindex, nofollow, noarchive".parse().unwrap(),
                );
                res
            },
        ))
        .with_state(store)
}

pub fn sweep(s: &Store) -> Result<usize> {
    let _guard = s.lock()?;
    s.sweep(clock()?)
}
pub async fn run(store: Store) -> Result<()> {
    let listener =
        tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, store.config.port)).await?;
    sweep(&store)?;
    let store = Arc::new(store);
    let s = store.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(30)).await;
            let state = s.clone();
            match tokio::task::spawn_blocking(move || sweep(&state)).await {
                Ok(Ok(0)) => (),
                Ok(Ok(n)) => eprintln!("expired {n} artifacts"),
                err => eprintln!("artifact sweep failed: {err:?}"),
            }
        }
    });
    axum::serve(listener, router(store)).await?;
    Ok(())
}
