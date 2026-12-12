use super::run;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Command, Stdio},
};

pub const EXAMPLE: [(&str, &str); 8] = [
    (
        "ProofIndex.lean",
        include_str!("../example/ProofIndex.lean"),
    ),
    ("Hierarchy.lean", include_str!("../example/Hierarchy.lean")),
    ("index.json", include_str!("../example/index.json")),
    ("lean-toolchain", include_str!("../example/lean-toolchain")),
    ("lakefile.toml", include_str!("../example/lakefile.toml")),
    ("Example.lean", include_str!("../example/Example.lean")),
    ("bound.rs", include_str!("../example/bound.rs")),
    (
        "BoundProof.lean",
        include_str!("../example/BoundProof.lean"),
    ),
];

// Charon can exit successfully after a short write. Diagnose that here,
// before Aeneas tries to decode an incomplete crate.
pub(super) fn check_llbc(path: &Path) -> Result<()> {
    let bytes =
        fs::read(path).with_context(|| format!("reading Charon output {}", path.display()))?;
    let crate_json: Value = serde_json::from_slice(&bytes).with_context(|| {
        format!(
            "invalid Charon output {} ({} bytes). Check free space and your user quota, or set TMPDIR to a directory with room for the build",
            path.display(),
            bytes.len()
        )
    })?;
    let name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .context("missing LLBC crate name")?;
    ensure!(
        crate_json["has_errors"] == false && crate_json["translated"]["crate_name"] == name,
        "Charon did not export an error-free {name} crate to {}",
        path.display()
    );
    Ok(())
}

pub(super) fn lean_path(data: &Path, tmp: &Path) -> Result<String> {
    let a = data.join("b89ab1e");
    let backend = a.join("backends/lean");
    let paths = Command::new("lake")
        .current_dir(backend)
        .args(["env", "printenv", "LEAN_PATH"])
        .output()?;
    ensure!(paths.status.success(), "cannot resolve Aeneas Lean imports");
    Ok(format!(
        "{}:{}",
        tmp.display(),
        String::from_utf8(paths.stdout)?.trim()
    ))
}

pub fn rust_proof(data: &Path, tmp: &Path) -> Result<()> {
    let lean_path = lean_path(data, tmp)?;
    run(Command::new("lake").current_dir(tmp).args(["build"]))?;
    run(Command::new("timeout").current_dir(tmp).args([
        "120",
        "lean",
        "-j1",
        "-M2400",
        "-DwarningAsError=true",
        "-o",
        "ProofIndex.olean",
        "ProofIndex.lean",
    ]))?;
    let index = Command::new("timeout")
        .current_dir(tmp)
        .env("LEAN_PATH", tmp)
        .args([
            "120",
            "lean",
            "-j1",
            "-M2400",
            "-DwarningAsError=true",
            "Hierarchy.lean",
        ])
        .output()?;
    ensure!(
        index.status.success(),
        "proof indexing failed ({}) {} {}",
        index.status,
        String::from_utf8_lossy(&index.stdout),
        String::from_utf8_lossy(&index.stderr)
    );
    ensure!(
        serde_json::from_slice::<Value>(&index.stdout)?
            == serde_json::from_str::<Value>(include_str!("../example/index.json"))?,
        "proof hierarchy changed"
    );
    println!("Lean hierarchy, reuse theorem and axiom audit passed");
    run(Command::new("charon").current_dir(tmp).args([
        "rustc",
        "--preset=aeneas",
        "--sysroot",
        "default",
        "--",
        "--crate-type=lib",
        "--edition=2024",
        "bound.rs",
    ]))?;
    check_llbc(&tmp.join("bound.llbc"))?;
    run(Command::new("aeneas")
        .current_dir(tmp)
        .args(["-backend", "lean", "bound.llbc"]))?;
    for args in [
        &["-o", "Bound.olean", "Bound.lean"][..],
        &["BoundProof.lean"],
    ] {
        let proof = Command::new("timeout")
            .current_dir(tmp)
            .env("LEAN_PATH", &lean_path)
            .args(["120", "lean", "-j1", "-M4200", "-DwarningAsError=true"])
            .args(args)
            .output()?;
        let log = String::from_utf8(proof.stdout)?;
        ensure!(
            proof.status.success(),
            "Lean failed ({}) {log} {}",
            proof.status,
            String::from_utf8_lossy(&proof.stderr)
        );
        if args.len() == 1 {
            ensure!(
                log.trim()
                    == "'within_spec' depends on axioms: [propext, Classical.choice, Quot.sound]",
                "unexpected proof audit {log}"
            );
        }
    }
    println!("Charon → Aeneas → Lean within_spec passed");
    Ok(())
}

// Exercise the configured stdio transport, with one real sync and no hosted agent request.
pub fn mcp(client: &str, beam: &Path, tmp: &Path) -> Result<()> {
    let mut child = Command::new("timeout")
        .arg("90")
        .arg(beam)
        .current_dir(tmp)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut input = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut request = |id: u32, method: &str, params: Value| -> Result<Value> {
        let mut msg = json!({"jsonrpc":"2.0","method":method,"params":params});
        if id != 0 {
            msg["id"] = id.into();
        }
        writeln!(input, "{msg}")?;
        if id == 0 {
            return Ok(Value::Null);
        }
        loop {
            let reply: Value = serde_json::from_str(&lines.next().context("Beam closed early")??)?;
            if reply["id"] == id {
                ensure!(
                    reply["error"].is_null() && reply["result"]["isError"] != true,
                    "Beam failure {reply}"
                );
                return Ok(reply["result"].clone());
            }
        }
    };
    let result = (|| -> Result<()> {
        let hello = request(
            1,
            "initialize",
            json!({"protocolVersion":"2025-11-25","clientInfo":{"name":format!("braind-smoke-{client}"),"version":"1"},"capabilities":{}}),
        )?;
        ensure!(
            hello["serverInfo"]["name"] == "lean-beam-mcp",
            "unexpected server"
        );
        request(0, "notifications/initialized", json!({}))?;
        let tools = request(2, "tools/list", json!({}))?;
        ensure!(
            tools["tools"]
                .as_array()
                .is_some_and(|l| l.iter().any(|t| t["name"] == "lean_goals")),
            "missing lean_goals"
        );
        let workspace = json!({"root":tmp});
        let reply = request(
            3,
            "tools/call",
            json!({"name":"lean_sync","arguments":{"workspace":workspace,"path":"Example.lean","diagnostics_in_result":true}}),
        )?;
        let report = &reply["structuredContent"];
        let dropped = request(
            4,
            "tools/call",
            json!({"name":"lean_drop_workspace","arguments":{"workspace":workspace}}),
        )?;
        ensure!(
            dropped["structuredContent"]["dropped"] == true,
            "workspace not released"
        );
        ensure!(
            report["readiness"]["save_ready"] == true
                && report["diagnostics"]["counts"]["error"] == 0
                && report["document_progress"]["done"] == true,
            "unclean Lean result {report}"
        );
        Ok(())
    })();
    drop(input);
    let status = child.wait()?;
    result?;
    ensure!(status.success(), "Beam exited {status}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_short_charon_write_before_aeneas() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("bound.llbc");
        let mut bytes = br#"{"translated":{"crate_name":"bound","data":""#.to_vec();
        bytes.resize(20_480, b'x');
        fs::write(&path, &bytes)?;
        let message = check_llbc(&path).unwrap_err().to_string();
        assert!(message.contains("20480 bytes") && message.contains("TMPDIR"));
        bytes.extend_from_slice(br#""},"has_errors":false}"#);
        fs::write(&path, bytes)?;
        check_llbc(&path)?;
        let wrong = dir.path().join("kernels.llbc");
        fs::copy(&path, &wrong)?;
        assert!(check_llbc(&wrong).is_err());
        fs::write(
            &path,
            br#"{"translated":{"crate_name":"bound"},"has_errors":true}"#,
        )?;
        assert!(check_llbc(&path).is_err());
        Ok(())
    }
}
