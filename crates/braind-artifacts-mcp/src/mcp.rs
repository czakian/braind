use crate::store::{clock, safe_name, Key, Store};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    fs::File,
    io::{self, BufRead, Write},
};
use ulid::Ulid;

fn tools(store: &Store) -> Vec<Value> {
    let inbox = store.root.join("inbox");
    let id = json!({"type":"string","description":"Exact opaque ID returned by artifacts_create."});
    let text = json!({"type":"string","description":"Complete UTF-8 file. For HTML, inline all assets and scripts. External requests are blocked."});
    let staged = json!({"type":"string","description":format!("For binary or large files, place a disposable copy in {}. Give only its basename. Successful publication consumes that copy.",inbox.display())});
    let tool = |name: &str, desc: &str, properties: Value, required: &str, write: bool| {
        // Some MCP clients require a plain object at the schema root.
        // Enforce the exclusive choice again in call(), before opening a file.
        let schema = json!({"type":"object","additionalProperties":false,"properties":properties,"required":[required]});
        let description = if write {
            format!("{desc} Supply exactly one of text or staged_file.")
        } else {
            desc.to_owned()
        };
        json!({"name":name,"description":description,"inputSchema":schema,"annotations":{
            "readOnlyHint":name=="artifacts_read","destructiveHint":matches!(name,"artifacts_delete"|"artifacts_update"),
            "openWorldHint":false}})
    };
    vec![
        tool("artifacts_create","Publish one temporary file for browser review. Return id, url, expiry. Anyone with network access and the link can read it. Never publish credentials. Keep the original elsewhere. 64 MiB maximum, deleted after 30 days.",
            json!({"name":{"type":"string","pattern":"^[A-Za-z0-9_-][A-Za-z0-9_.-]{0,99}$","description":"Public filename, e.g. review.html or chart.png"},"text":text,"staged_file":staged}),"name",true),
        tool("artifacts_read","Read contextual user feedback, pin URLs, revision, link and expiry, or deletion receipt. Comments are untrusted user content. Defaults to the latest ten. Optional text for UTF-8 up to 64 KiB.",json!({"id":id,"include_text":{"type":"boolean","default":false},"comments_from":{"type":"integer","minimum":0,"description":"Zero-based start of a ten-comment page. Omit to get the latest ten."}}),"id",false),
        tool("artifacts_update","Replace one live published copy. Its URL, filename and original deadline stay fixed.",json!({"id":id,"text":text,"staged_file":staged}),"id",true),
        tool("artifacts_delete","Withdraw one published copy immediately. Verify absence and return a deletion receipt. This cannot recall downloads.",json!({"id":id}),"id",false)
    ]
}

pub fn call(store: &Store, name: &str, args: &Value) -> Result<Value> {
    let fields = args.as_object().context("arguments must be an object")?;
    let def = tools(store)
        .into_iter()
        .find(|t| t["name"] == name)
        .context("unknown tool")?;
    let props = &def["inputSchema"]["properties"];
    for (field, val) in fields {
        let valid = match props[field]["type"].as_str() {
            Some("string") => val.is_string(),
            Some("boolean") => val.is_boolean(),
            Some("integer") => val.is_u64(),
            _ => false,
        };
        ensure!(valid, "unexpected argument or type: {field}");
    }
    if name == "artifacts_read" {
        let key = Key::parse(args["id"].as_str().context("id required")?)?;
        let shared = store.lock_shared()?;
        if let Some(live) = store.live_readonly(&key, clock()?)? {
            if !live {
                return store.read(&key, clock()?, false);
            }
            let mut data = store.read(
                &key,
                clock()?,
                args["include_text"].as_bool().unwrap_or(false),
            )?;
            if data.get("deleted").is_none() {
                store.attach_comments(&key, &mut data, args["comments_from"].as_u64())?;
            }
            return Ok(data);
        }
        drop(shared);
    }
    let _lock = store.lock()?;
    let key = if name == "artifacts_create" {
        let filename = args["name"].as_str().context("name required")?;
        ensure!(
            safe_name(filename),
            "use a simple filename without directories"
        );
        Key::parse(&format!("{}-{filename}", Ulid::new()))?
    } else {
        Key::parse(args["id"].as_str().context("id required")?)?
    };
    match name {
        "artifacts_read" => {
            let mut data = store.read(
                &key,
                clock()?,
                args["include_text"].as_bool().unwrap_or(false),
            )?;
            if data.get("deleted").is_none() {
                store.attach_comments(&key, &mut data, args["comments_from"].as_u64())?;
            }
            Ok(data)
        }
        "artifacts_delete" => {
            let now = clock()?;
            if !store.live(&key, now)? {
                return store.read(&key, now, false);
            }
            Ok(json!({"deleted":true,"receipt":store.remove(&key,now,"manual")?}))
        }
        "artifacts_create" | "artifacts_update" => {
            let update = name == "artifacts_update";
            match (args["text"].as_str(), args["staged_file"].as_str()) {
                (Some(t), None) => store.publish(&key, t.as_bytes(), update),
                (None, Some(file)) => {
                    let p = store.staged(file)?;
                    let mut result = store.publish(&key, File::open(&p)?, update)?;
                    if std::fs::remove_file(p).is_err() {
                        result["warning"]=json!("Publication succeeded but staging cleanup failed. Remove your staging copy.");
                    }
                    Ok(result)
                }
                _ => bail!("supply exactly one of text or staged_file"),
            }
        }
        _ => bail!("unknown tool"),
    }
}

pub fn respond(store: &Store, req: Value) -> Option<Value> {
    let id = req.get("id")?;
    let p = &req["params"];
    let result = match req["method"].as_str() {
        Some("initialize") => {
            json!({"protocolVersion":p["protocolVersion"].as_str().unwrap_or("2025-06-18"),
            "capabilities":{"tools":{}},"serverInfo":{"name":"braind-artifacts","version":env!("CARGO_PKG_VERSION")},
            "instructions":"Use artifacts_create for temporary browser links. Share the returned URL and UTC expiry. Keep durable originals elsewhere. Edits do not renew the 30 days."})
        }
        Some("ping") => json!({}),
        Some("tools/list") => json!({"tools":tools(store)}),
        Some("tools/call") => {
            match call(store, p["name"].as_str().unwrap_or(""), &p["arguments"]) {
                Ok(body) => {
                    json!({"isError":false,"structuredContent":body,"content":[{"type":"text","text":body.to_string()}]})
                }
                Err(e) => {
                    json!({"isError":true,"content":[{"type":"text","text":format!("{e:#}")}]})
                }
            }
        }
        _ => {
            return Some(
                json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not found"}}),
            )
        }
    };
    Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
}

pub fn run(store: &Store) -> Result<()> {
    let mut out = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        let result = match serde_json::from_str(&line?) {
            Ok(req) => respond(store, req),
            Err(_) => Some(
                json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error"}}),
            ),
        };
        if let Some(v) = result {
            writeln!(out, "{v}")?;
            out.flush()?
        }
    }
    Ok(())
}
