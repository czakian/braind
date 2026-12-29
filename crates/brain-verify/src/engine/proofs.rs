//! Opt-in proof builds for named generated imports. Each Lean invocation
//! sees its own source, the pin, and private copies of the compiled import
//! closure. The mutable Rust snapshot is outside the proof's build directory.
use super::*;
use std::sync::atomic::Ordering;

type Names = BTreeSet<String>;

pub(super) struct Proofs {
    // All transitive local imports, including internal extraction groups.
    inputs: BTreeMap<String, Names>,
    builds: BTreeMap<String, Build>,
}

struct Build {
    direct: Names,
    source: Vec<u8>,
    objects: Vec<(String, Vec<u8>)>,
}

pub(super) struct Context<'a> {
    pub work: &'a Path,
    pub lp: &'a str,
    pub opts: &'a ReplayOptions,
}

impl Context<'_> {
    // Ask the pinned Lean frontend. Only local artifacts named by Lean
    // are staged. The rest must resolve from the fixed toolchain/backend.
    fn direct(&self, name: &str) -> Result<Names> {
        let out = require_success(
            run_bounded_command(
                self.opts.timeout_secs,
                &resolve_toolchain_bin_checked("lean", "lean --deps")?,
                &["--deps".to_owned(), format!("{name}.lean")],
                self.work,
                &[
                    ("TMPDIR", &self.work.to_string_lossy()),
                    ("LEAN_PATH", self.lp),
                ],
                MAX_OUTPUT_BYTES,
                "lean --deps",
            )?,
            "lean --deps",
        )?;
        let mut direct = Names::new();
        for line in out.stdout.lines() {
            let file = Path::new(line);
            if !file.is_absolute() {
                return Err(VerifyError::Toolchain(format!(
                    "unexpected Lean dependency {line:?}"
                )));
            }
            if let Ok(local) = file.strip_prefix(self.work) {
                let module = local
                    .to_str()
                    .and_then(|s| s.strip_suffix(".olean"))
                    .filter(|s| !s.contains('/'))
                    .ok_or_else(|| {
                        VerifyError::Toolchain(format!("unexpected local import {line:?}"))
                    })?;
                direct.insert(module.into());
            }
        }
        Ok(direct)
    }

    fn compile(
        &self,
        name: &str,
        source: &[u8],
        inputs: &Names,
        negative: bool,
    ) -> Result<CmdOutcome> {
        // Outside the snapshot tree, including for the positive build.
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        fs::copy(self.work.join("lean-toolchain"), dir.join("lean-toolchain"))?;
        fs::write(dir.join(format!("{name}.lean")), source)?;
        for input in inputs {
            for ext in partition::ARTIFACTS {
                let filename = format!("{input}.{ext}");
                let path = self.work.join(&filename);
                if ext == "olean" || path.try_exists()? {
                    fs::copy(path, dir.join(filename))?;
                }
            }
        }
        let backend = self
            .lp
            .strip_prefix(&format!("{}:", self.work.display()))
            .ok_or_else(|| VerifyError::Toolchain("unexpected proof search path".into()))?;
        let lp = format!("{}:{backend}", dir.display());
        let out = run_lean_module(
            name,
            true,
            dir,
            &lp,
            self.opts.timeout_secs,
            self.opts.memory_mib,
            negative,
        )?;
        if out.success {
            for ext in partition::ARTIFACTS {
                let filename = format!("{name}.{ext}");
                let path = dir.join(&filename);
                if ext == "olean" || path.try_exists()? {
                    let bytes = read_bounded_file(&path, MAX_ARTIFACT_BYTES)?;
                    publish(self.work, &filename, &bytes)?;
                }
            }
        }
        Ok(out)
    }
}

fn publish(work: &Path, filename: &str, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    fs::File::create_new(work.join(filename))?.write_all(bytes)?;
    Ok(())
}

impl Proofs {
    pub(super) fn new(partition: &partition::Partition) -> Self {
        Self {
            inputs: partition.inputs(),
            builds: BTreeMap::new(),
        }
    }

    pub(super) fn positive(
        &mut self,
        name: &str,
        ctx: &Context,
        timing: &mut ModuleTiming,
    ) -> Result<()> {
        let direct = ctx.direct(name)?;
        let mut inputs = direct.clone();
        for dep in &direct {
            let ancestors = self.inputs.get(dep).ok_or_else(|| {
                VerifyError::Toolchain(format!(
                    "unexpected or unordered proof import {name} -> {dep}"
                ))
            })?;
            inputs.extend(ancestors.iter().cloned());
        }
        let source = read_bounded_file(
            &ctx.work.join(format!("{name}.lean")),
            MAX_SOURCE_INPUT_BYTES,
        )?;
        require_success(
            ctx.compile(name, &source, &inputs, false)?,
            &format!("lean {name}"),
        )?;
        let mut objects = Vec::new();
        for ext in partition::ARTIFACTS {
            let filename = format!("{name}.{ext}");
            let path = ctx.work.join(&filename);
            if ext == "olean" || path.try_exists()? {
                objects.push((filename, read_bounded_file(&path, MAX_ARTIFACT_BYTES)?));
            }
        }
        timing.proof_imports = Some(direct.iter().cloned().collect());
        self.inputs.insert(name.into(), inputs);
        self.builds.insert(
            name.into(),
            Build {
                source,
                direct,
                objects,
            },
        );
        Ok(())
    }

    // Cross-check --deps with Lean's actual module headers in the
    // successfully audited environment before authorizing any reuse.
    pub(super) fn agrees(&self, imports: &imports::Imports) -> bool {
        let names = self.inputs.keys().cloned().collect();
        self.builds
            .iter()
            .all(|(name, b)| imports.matches(name, &b.direct, &names))
    }

    pub(super) fn mutant(
        &self,
        name: &str,
        ctx: &Context,
        clean: &mut Names,
        allow: bool,
        timing: &ModuleTiming,
    ) -> Result<Option<CmdOutcome>> {
        let built = &self.builds[name];
        let source = read_bounded_file(
            &ctx.work.join(format!("{name}.lean")),
            MAX_SOURCE_INPUT_BYTES,
        )?;
        // Rust-only controls have no authority to change a proof source.
        if built.source != source {
            return Err(VerifyError::Toolchain(format!(
                "proof source changed during Rust mutation: {name}"
            )));
        }
        let inputs = &self.inputs[name];
        // Verify.matchesAll checks the conjunction. No changed input, even
        // through an unselected helper, may leave a downstream proof clean.
        let mut checks = vec![allow, !inputs.is_empty()];
        checks.extend(inputs.iter().map(|dep| clean.contains(dep)));
        if policy::all(&checks) {
            for (file, bytes) in &built.objects {
                publish(ctx.work, file, bytes)?;
            }
            clean.insert(name.into());
            timing.negative_reuses.fetch_add(1, Ordering::Relaxed);
            return Ok(None);
        }
        Ok(Some(ctx.compile(name, &source, inputs, true)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::LeanModuleSpec;

    fn graph() -> Proofs {
        Proofs {
            inputs: BTreeMap::from([
                ("Types".into(), Names::new()),
                ("Helper".into(), Names::from(["Types".into()])),
            ]),
            builds: BTreeMap::from([(
                "Helper".into(),
                Build {
                    direct: Names::from(["Types".into()]),
                    source: b"import Types".to_vec(),
                    objects: vec![("Helper.olean".into(), vec![1, 2, 3])],
                },
            )]),
        }
    }

    #[test]
    fn audit_and_frontend_must_agree_about_generated_edges() {
        let graph = graph();
        let modules = [LeanModuleSpec {
            name: "Helper".into(),
            emit_olean: true,
        }];
        let imports = |local: &str| {
            let msg =
                format!("__brain_verify_imports [[[\"Helper\",[\"Init\"{local}]]],[]]\nindex");
            imports::split(&msg, &modules).1.unwrap()
        };
        assert!(graph.agrees(&imports(",\"Types\"")));
        assert!(!graph.agrees(&imports("")));
    }

    #[test]
    fn copies_are_private_and_cannot_clobber_or_outlive_a_source_edit() {
        let graph = graph();
        let opts = ReplayOptions::default();
        let timer = ModuleTiming::default();
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let copy = |dir: &Path| {
            let ctx = Context {
                work: dir,
                lp: "",
                opts: &opts,
            };
            let mut clean = Names::from(["Types".into()]);
            graph.mutant("Helper", &ctx, &mut clean, true, &timer)
        };
        for dir in [first.path(), second.path()] {
            fs::write(dir.join("Helper.lean"), b"import Types").unwrap();
            assert!(copy(dir).unwrap().is_none());
            let path = dir.join("Helper.olean");
            assert_eq!(fs::read(&path).unwrap(), [1, 2, 3]);
            fs::write(&path, [4]).unwrap();
            assert!(copy(dir).is_err());
            assert_eq!(fs::read(&path).unwrap(), [4]);
        }
        fs::remove_file(first.path().join("Helper.olean")).unwrap();
        fs::write(first.path().join("Helper.lean"), b"import Different").unwrap();
        assert!(matches!(copy(first.path()), Err(VerifyError::Toolchain(_))));
        assert!(!first.path().join("Helper.olean").exists());
        assert_eq!(timer.negative_reuses.load(Ordering::Relaxed), 2);
    }
}
