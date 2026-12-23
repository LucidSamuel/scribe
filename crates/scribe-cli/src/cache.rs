//! D4 — fingerprint caching: unchanged circuits cost nothing.
//!
//! The fingerprint is SHA-256 over the canonical JSON of the `CircuitIR` with
//! `provenance.source_rev` cleared. It therefore covers the constraint set,
//! the variables, the definitions, the hypotheses — and the spec, so editing
//! a spec invalidates the cache even when the circuit is untouched.
//!
//! The cache lives in `target/scribe/` and is only an *index*: the evidence
//! is the committed kernel-checked Lean artifact the record points at, and a
//! hit requires that artifact to still hash exactly as recorded. A cache
//! record whose artifact drifted is ignored, never trusted.

use std::io;
use std::path::{Path, PathBuf};

use circuit_ir::CircuitIR;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// SHA-256 hex of the canonical IR JSON, excluding `provenance.source_rev`
/// and every `Constraint.origin`.
///
/// Origins are diagnostic metadata (which source line a constraint came
/// from), not circuit semantics: they never reach the emitted Lean, so the
/// theorem, the proof, and the evidence are identical with or without them.
/// Including them would invalidate every cached verdict whenever a comment
/// edit shifts line numbers in a gadget file — cache churn with no semantic
/// change. The spec and the constraint set itself remain fully covered.
pub fn fingerprint(ir: &CircuitIR) -> String {
    // The canonicalization lives in circuit-ir so every consumer (this
    // cache, corpus content fingerprints) agrees on it by construction.
    ir.semantic_fingerprint()
}

/// SHA-256 hex of a file's contents.
pub fn file_sha256(path: &Path) -> io::Result<String> {
    Ok(hex(&Sha256::digest(std::fs::read(path)?)))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Short display form of a fingerprint for terminal output.
pub fn short(fp: &str) -> &str {
    &fp[..fp.len().min(12)]
}

/// What the kernel established for a fingerprint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CachedVerdict {
    /// A kernel-accepted proof of the soundness spec exists.
    Sound,
    /// A kernel-checked counterexample to the soundness spec exists.
    Unsound,
}

/// What was actually audited when this record was created. Facts about runs
/// that happened, not scans of what might have.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditReport {
    /// `#audit_axioms` passed on the bound declaration in the binding probe
    /// (kernel-run at record time). Recording refuses to proceed without it,
    /// so this is `true` in every stored record — kept explicit so the
    /// rendering never has to assume.
    pub axioms_ok: bool,
    /// C1 (`#audit_uses`) outcome from its own probe; `None` when it was not
    /// run (refutation artifacts have no hypotheses to audit).
    pub uses_ok: Option<bool>,
    /// `#audit_*` commands the artifact itself executes — line-anchored scan
    /// of a file that lake-built green at record time, so these commands ran
    /// and passed during that build.
    pub artifact_audits: Vec<String>,
}

/// One cache entry: fingerprint → committed kernel-checked artifact.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CacheRecord {
    pub fingerprint: String,
    pub circuit_name: String,
    pub verdict: CachedVerdict,
    /// Path to the committed Lean artifact (proof or refutation).
    pub artifact: String,
    /// SHA-256 of the artifact at record time.
    pub artifact_sha256: String,
    /// Fingerprint of the proof environment (toolchain, manifest, Lean
    /// library sources) at record time. A kernel verdict is only as good as
    /// the environment that checked it.
    pub env_fingerprint: String,
    /// Probe prime, for refutation artifacts.
    pub prime: Option<u64>,
    /// What was audited at record time.
    pub audits: AuditReport,
    /// What created the record (`judge`, `check --record`).
    pub recorded_by: String,
}

/// Cache directory: `$SCRIBE_CACHE_DIR`, else `target/scribe/cache`.
pub fn default_dir() -> PathBuf {
    match std::env::var("SCRIBE_CACHE_DIR") {
        Ok(dir) => PathBuf::from(dir),
        Err(_) => Path::new("target").join("scribe").join("cache"),
    }
}

fn record_path(dir: &Path, fp: &str) -> PathBuf {
    dir.join(format!("{fp}.json"))
}

/// Persist a record under its fingerprint.
pub fn store(dir: &Path, record: &CacheRecord) -> io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let path = record_path(dir, &record.fingerprint);
    let json = serde_json::to_string_pretty(record).expect("record serializes");
    std::fs::write(&path, json)?;
    Ok(path)
}

/// Read a record. Missing or corrupt files are simply misses.
pub fn lookup(dir: &Path, fp: &str) -> Option<CacheRecord> {
    let text = std::fs::read_to_string(record_path(dir, fp)).ok()?;
    let record: CacheRecord = serde_json::from_str(&text).ok()?;
    (record.fingerprint == fp).then_some(record)
}

/// Fingerprint of the proof environment: `lean-toolchain`, `lakefile.toml`,
/// `lake-manifest.json`, and local `.lean` sources under the lake
/// project (excluding generated `Bench/` scratch files). A cached verdict is
/// invalid the moment any of these change — a different Mathlib revision or
/// an edited `Audit.lean` re-opens the question the kernel answered.
pub fn environment_fingerprint(lake_dir: &str) -> io::Result<String> {
    environment_fingerprint_inner(lake_dir, true)
}

/// Fingerprint of the Lake project's immutable source inputs (`lean-toolchain`,
/// `lakefile.toml`, and local `.lean` files, excluding `lake-manifest.json`
/// which `lake build` may materialize on a fresh external project's first run).
pub fn sources_fingerprint(lake_dir: &str) -> io::Result<String> {
    environment_fingerprint_inner(lake_dir, false)
}

fn environment_fingerprint_inner(lake_dir: &str, include_manifest: bool) -> io::Result<String> {
    let lake = Path::new(lake_dir);
    let mut entries: Vec<(String, Vec<u8>)> = Vec::new();

    let meta_files: &[&str] = if include_manifest {
        &["lean-toolchain", "lakefile.toml", "lake-manifest.json"]
    } else {
        &["lean-toolchain", "lakefile.toml"]
    };
    for meta in meta_files {
        let p = lake.join(meta);
        match std::fs::read(&p) {
            Ok(bytes) => entries.push(((*meta).to_string(), bytes)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }

    let mut lean_files: Vec<PathBuf> = Vec::new();
    collect_lean_sources(lake, lake, &mut Vec::new(), &mut lean_files)?;
    for p in lean_files {
        let rel = p
            .strip_prefix(lake)
            .unwrap_or(&p)
            .to_string_lossy()
            .into_owned();
        let bytes = std::fs::read(&p)?;
        entries.push((rel, bytes));
    }

    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let mut hasher = Sha256::new();
    for (name, bytes) in &entries {
        hasher.update(name.as_bytes());
        hasher.update([0u8]);
        hasher.update(bytes);
        hasher.update([0u8]);
    }
    Ok(hex(&hasher.finalize()))
}

fn collect_lean_sources(
    root: &Path,
    dir: &Path,
    ancestors: &mut Vec<PathBuf>,
    out: &mut Vec<PathBuf>,
) -> io::Result<()> {
    // Track only the active chain. Two aliases for the same directory are
    // distinct Lean module paths and must both contribute to the fingerprint.
    let canonical = dir.canonicalize()?;
    if ancestors.contains(&canonical) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("cycle in Lean source directories at {}", dir.display()),
        ));
    }
    ancestors.push(canonical);
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let lean = path.extension().is_some_and(|e| e == "lean");
        // Skip build/VCS directories and Scribe scratch paths, but retain
        // legitimate external Bench directories and hidden Lean source files.
        let hidden = entry.file_name().to_string_lossy().starts_with('.');
        if (hidden && !lean)
            || path == root.join("ZkGadgets/Bench")
            || path == root.join("ZkGadgets/Evidence")
        {
            continue;
        }
        let mut kind = entry.file_type()?;
        if kind.is_symlink() {
            // Follow both file and directory links. Unresolved targets must
            // prevent cache hits rather than silently disappear from the input.
            kind = std::fs::metadata(&path)?.file_type();
        }
        if kind.is_dir() && !hidden {
            collect_lean_sources(root, &path, ancestors, out)?;
        } else if kind.is_file() && lean {
            out.push(path);
        }
    }
    ancestors.pop();
    Ok(())
}

/// Full hit verification: the artifact must hash as recorded AND the proof
/// environment must match record time.
pub fn verify_hit(record: &CacheRecord, lake_dir: &str) -> Result<(), String> {
    verify_artifact(record)?;
    let env = environment_fingerprint(lake_dir)
        .map_err(|e| format!("cannot fingerprint the proof environment: {e}"))?;
    if env != record.env_fingerprint {
        return Err(
            "the proof environment (toolchain / Mathlib / Lean sources) changed since this \
             verdict was recorded — re-judge or re-record to refresh the evidence"
                .to_string(),
        );
    }
    Ok(())
}

/// A hit is only a hit while the evidence stands: the artifact must exist and
/// hash exactly as recorded.
pub fn verify_artifact(record: &CacheRecord) -> Result<(), String> {
    let actual = file_sha256(Path::new(&record.artifact)).map_err(|e| {
        format!(
            "artifact {} is unreadable ({e}) — the evidence is gone, ignoring the cache record",
            record.artifact
        )
    })?;
    if actual != record.artifact_sha256 {
        return Err(format!(
            "artifact {} changed since it was recorded — re-judge to refresh the evidence",
            record.artifact
        ));
    }
    Ok(())
}

/// Convenience: record a verdict for `ir`'s fingerprint, hashing the artifact
/// and the proof environment now. Callers must have bound the artifact to the
/// IR first (binding probe) — this function records evidence, it does not
/// create it.
#[allow(clippy::too_many_arguments)]
pub fn record_verdict(
    dir: &Path,
    ir: &CircuitIR,
    verdict: CachedVerdict,
    artifact: &str,
    recorded_by: &str,
    lake_dir: &str,
    prime: Option<u64>,
    audits: AuditReport,
) -> io::Result<PathBuf> {
    let record = CacheRecord {
        fingerprint: fingerprint(ir),
        circuit_name: ir.name.clone(),
        verdict,
        artifact: artifact.to_string(),
        artifact_sha256: file_sha256(Path::new(artifact))?,
        env_fingerprint: environment_fingerprint(lake_dir)?,
        prime,
        audits,
        recorded_by: recorded_by.to_string(),
    };
    store(dir, &record)
}

#[cfg(test)]
mod tests {
    use super::*;
    use circuit_ir::{Constraint, Provenance, Term, Variable};

    fn ir() -> CircuitIR {
        CircuitIR {
            name: "t".into(),
            modulus: "17".into(),
            provenance: Provenance {
                frontend: "toml".into(),
                frontend_version: "0.1.0".into(),
                source: "t.toml".into(),
                source_rev: Some("rev-a".into()),
            },
            private: vec![Variable {
                id: 0,
                name: "x".into(),
            }],
            constraints: vec![Constraint {
                label: "c".into(),
                terms: vec![Term {
                    coeff: "1".into(),
                    vars: vec![0],
                }],
                origin: None,
            }],
            soundness_spec: Some("x = 0".into()),
            ..Default::default()
        }
    }

    fn tmp() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "scribe-cache-test-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn fingerprint_is_stable_and_excludes_source_rev() {
        let a = ir();
        let mut b = ir();
        assert_eq!(fingerprint(&a), fingerprint(&b));
        // source_rev must not participate — same circuit at another commit
        b.provenance.source_rev = Some("rev-b".into());
        assert_eq!(fingerprint(&a), fingerprint(&b));
        b.provenance.source_rev = None;
        assert_eq!(fingerprint(&a), fingerprint(&b));
    }

    #[test]
    fn spec_edit_invalidates() {
        let a = ir();
        let mut b = ir();
        b.soundness_spec = Some("x = 1".into());
        assert_ne!(
            fingerprint(&a),
            fingerprint(&b),
            "a spec edit with an unchanged circuit MUST invalidate the cache"
        );
    }

    #[test]
    fn constraint_edit_invalidates() {
        let a = ir();
        let mut b = ir();
        b.constraints[0].terms[0].coeff = "2".into();
        assert_ne!(fingerprint(&a), fingerprint(&b));
    }

    #[test]
    fn origin_spans_do_not_participate() {
        // Origins are diagnostics, not semantics: a comment edit shifting a
        // gadget's line numbers must not invalidate its cached verdict.
        let a = ir();
        let mut b = ir();
        b.constraints[0].origin = Some(circuit_ir::SourceSpan {
            file: "boolean.rs".into(),
            line: 61,
            label: None,
        });
        assert_eq!(fingerprint(&a), fingerprint(&b));
    }

    fn audits() -> AuditReport {
        AuditReport {
            axioms_ok: true,
            uses_ok: Some(true),
            artifact_audits: vec!["#audit_axioms".into()],
        }
    }

    /// A minimal fake lake project the environment fingerprint can hash.
    fn fake_lake(dir: &Path) -> PathBuf {
        let lake = dir.join("lake");
        std::fs::create_dir_all(lake.join("ZkGadgets")).unwrap();
        std::fs::create_dir_all(lake.join("ZkGadgets/Bench")).unwrap();
        std::fs::write(lake.join("lean-toolchain"), "leanprover/lean4:v4.x").unwrap();
        std::fs::write(lake.join("lake-manifest.json"), "{\"mathlib\": \"rev-a\"}").unwrap();
        std::fs::write(lake.join("ZkGadgets/Audit.lean"), "-- audit commands").unwrap();
        lake
    }

    #[test]
    fn store_lookup_roundtrip_and_artifact_verification() {
        let dir = tmp();
        let lake = fake_lake(&dir);
        let artifact = dir.join("Proof.lean");
        std::fs::write(&artifact, "theorem t : True := trivial").unwrap();

        let path = record_verdict(
            &dir,
            &ir(),
            CachedVerdict::Sound,
            artifact.to_str().unwrap(),
            "test",
            lake.to_str().unwrap(),
            None,
            audits(),
        )
        .unwrap();
        assert!(path.exists());

        let rec = lookup(&dir, &fingerprint(&ir())).expect("hit");
        assert_eq!(rec.circuit_name, "t");
        assert_eq!(rec.verdict, CachedVerdict::Sound);
        assert!(rec.audits.axioms_ok);
        assert!(verify_hit(&rec, lake.to_str().unwrap()).is_ok());
        std::fs::copy(&path, record_path(&dir, "another-fingerprint")).unwrap();
        assert!(lookup(&dir, "another-fingerprint").is_none());

        // evidence drift is detected, not trusted
        std::fs::write(&artifact, "theorem t : True := sorry").unwrap();
        let err = verify_artifact(&rec).unwrap_err();
        assert!(err.contains("changed since it was recorded"));

        // evidence removal too
        std::fs::remove_file(&artifact).unwrap();
        assert!(verify_artifact(&rec).unwrap_err().contains("unreadable"));

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn environment_change_invalidates_a_hit() {
        let dir = tmp();
        let lake = fake_lake(&dir);
        let artifact = dir.join("Proof.lean");
        std::fs::write(&artifact, "theorem t : True := trivial").unwrap();

        record_verdict(
            &dir,
            &ir(),
            CachedVerdict::Sound,
            artifact.to_str().unwrap(),
            "test",
            lake.to_str().unwrap(),
            None,
            audits(),
        )
        .unwrap();
        let rec = lookup(&dir, &fingerprint(&ir())).unwrap();
        assert!(verify_hit(&rec, lake.to_str().unwrap()).is_ok());

        // editing a library source (e.g. the audit definitions!) re-opens the
        // question — the artifact hash alone would not catch this
        std::fs::write(lake.join("ZkGadgets/Audit.lean"), "-- tampered").unwrap();
        let err = verify_hit(&rec, lake.to_str().unwrap()).unwrap_err();
        assert!(err.contains("proof environment"));

        // toolchain bump too
        std::fs::write(lake.join("ZkGadgets/Audit.lean"), "-- audit commands").unwrap();
        assert!(verify_hit(&rec, lake.to_str().unwrap()).is_ok());
        std::fs::write(lake.join("lean-toolchain"), "leanprover/lean4:v4.y").unwrap();
        assert!(verify_hit(&rec, lake.to_str().unwrap()).is_err());

        std::fs::write(lake.join("lean-toolchain"), "leanprover/lean4:v4.x").unwrap();
        std::fs::write(lake.join("lakefile.toml"), "name = \"new-project\"").unwrap();
        assert!(verify_hit(&rec, lake.to_str().unwrap()).is_err());

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn environment_fingerprint_ignores_generated_bench_files() {
        let dir = tmp();
        let lake = fake_lake(&dir);
        let before = environment_fingerprint(lake.to_str().unwrap()).unwrap();
        // per-run scaffolds and probes must not churn the environment
        std::fs::write(lake.join("ZkGadgets/Bench/JudgeFoo.lean"), "scratch").unwrap();
        let after = environment_fingerprint(lake.to_str().unwrap()).unwrap();
        assert_eq!(before, after);
        // but a real library file does
        std::fs::write(
            lake.join("ZkGadgets/New.lean"),
            "theorem n : True := trivial",
        )
        .unwrap();
        assert_ne!(
            before,
            environment_fingerprint(lake.to_str().unwrap()).unwrap()
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_sources_invalidate_existing_verdicts() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let lake = fake_lake(root);
        let project = lake.to_str().unwrap();
        let artifact = root.join("Proof.lean");
        std::fs::write(&artifact, "theorem t : True := trivial").unwrap();
        let library = root.join("Library");
        std::fs::create_dir(&library).unwrap();
        let direct = root.join("Direct.lean");
        let nested = library.join("Nested.lean");
        std::fs::write(&direct, "-- direct").unwrap();
        std::fs::write(&nested, "-- nested").unwrap();
        symlink(&direct, lake.join("Direct.lean")).unwrap();
        symlink(&library, lake.join("Linked")).unwrap();
        // Two logical import paths to the same directory are not a cycle.
        symlink(&library, lake.join("Alias")).unwrap();
        for file in [direct, nested] {
            let sources = sources_fingerprint(project).unwrap();
            record_verdict(
                root,
                &ir(),
                CachedVerdict::Sound,
                artifact.to_str().unwrap(),
                "test",
                project,
                None,
                audits(),
            )
            .unwrap();
            let record = lookup(root, &fingerprint(&ir())).unwrap();
            verify_hit(&record, project).unwrap();
            std::fs::write(file, "-- changed").unwrap();
            assert!(verify_hit(&record, project).is_err());
            assert_ne!(sources, sources_fingerprint(project).unwrap());
        }
    }

    #[cfg(unix)]
    #[test]
    fn symlink_cycles_and_missing_targets_prevent_fingerprinting() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let lake = fake_lake(tmp.path());
        let project = lake.to_str().unwrap();
        let link = lake.join("ZkGadgets/Loop");
        symlink("..", &link).unwrap();
        assert!(environment_fingerprint(project).is_err());
        assert!(sources_fingerprint(project).is_err());
        std::fs::remove_file(link).unwrap();
        symlink("Absent.lean", lake.join("Missing.lean")).unwrap();
        assert!(environment_fingerprint(project).is_err());
        assert!(sources_fingerprint(project).is_err());
    }

    #[test]
    fn corrupt_records_are_misses() {
        let dir = tmp();
        let fp = fingerprint(&ir());
        std::fs::write(dir.join(format!("{fp}.json")), "not json").unwrap();
        assert!(lookup(&dir, &fp).is_none());
        std::fs::remove_dir_all(&dir).ok();
    }
}
