//! Cargo test-suite mutation calibration oracle for Scribe.
//!
//! Treats a Rust project's `cargo test` suite as an [`Oracle`] over
//! [`CargoInvariantClaim`] and measures its discrimination power against a
//! manifest of known-safe controls and known-harmful semantic mutants using
//! [`scribe_core::validate`].
//!
//! Crucially, compiler errors, doctest compile errors, missing binaries,
//! ambiguous mutant patches, zero-test runs, and timeouts always return
//! [`Outcome::Undetermined`] — never a false [`Outcome::Reject`]. Only genuine
//! Rust test failures count as catching a harmful mutant, and any harmful
//! mutant where `cargo test` exits 0 with executed tests surfaces as an
//! **escape alarm** in [`DiscriminationReport::escaped`].

use scribe_core::{
    Claim, Corpus, Diagnostics, Discrimination, DiscriminationReport, Evidence, Instance, Oracle,
    Outcome, Reason, Verdict,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs,
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use tempfile::TempDir;

/// A single source-level mutation defined in `mutants.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CargoMutant {
    pub id: String,
    pub description: String,
    /// Relative path inside the Cargo project (e.g. `"src/lib.rs"`).
    pub file: String,
    /// Exact substring to locate in `file`. Must match exactly once or the oracle
    /// fails closed with [`Outcome::Undetermined`].
    pub target: String,
    /// Exact replacement text.
    pub replacement: String,
    /// `true` for harmful bugs the test suite MUST reject; `false` for safe controls
    /// the test suite MUST accept.
    pub expected_harmful: bool,
}

/// Manifest of mutants loaded from `mutants.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MutantManifest {
    pub corpus_version: String,
    pub mutants: Vec<CargoMutant>,
}

impl MutantManifest {
    pub fn from_path(path: impl AsRef<Path>) -> Result<Self, String> {
        let raw = fs::read_to_string(path.as_ref()).map_err(|e| {
            format!(
                "failed to read mutant manifest {}: {e}",
                path.as_ref().display()
            )
        })?;
        Self::from_json(&raw)
    }

    pub fn from_json(json: &str) -> Result<Self, String> {
        let manifest: Self =
            serde_json::from_str(json).map_err(|e| format!("invalid mutant manifest JSON: {e}"))?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Validate manifest invariants: non-empty `corpus_version`, non-empty
    /// mutant IDs, no reserved `"baseline"` ID, and no duplicate mutant IDs.
    pub fn validate(&self) -> Result<(), String> {
        if self.corpus_version.trim().is_empty() {
            return Err("mutant manifest corpus_version must not be empty".into());
        }
        let mut seen_ids = HashSet::with_capacity(self.mutants.len());
        for mutant in &self.mutants {
            let trimmed = mutant.id.trim();
            if trimmed.is_empty() {
                return Err("mutant manifest contains an entry with an empty id".into());
            }
            if trimmed == "baseline" {
                return Err(
                    "mutant manifest id 'baseline' is reserved for the unmodified project".into(),
                );
            }
            if !seen_ids.insert(mutant.id.as_str()) {
                return Err(format!(
                    "mutant manifest contains duplicate mutant id '{}'",
                    mutant.id
                ));
            }
        }
        Ok(())
    }
}

/// Subject adjudicated by [`CargoOracle`]: a Cargo project directory plus an
/// optional single-site mutation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CargoSubject {
    pub project_dir: PathBuf,
    pub mutant: Option<CargoMutant>,
}

impl CargoSubject {
    pub fn baseline(project_dir: impl Into<PathBuf>) -> Self {
        Self {
            project_dir: project_dir.into(),
            mutant: None,
        }
    }

    pub fn mutated(project_dir: impl Into<PathBuf>, mutant: CargoMutant) -> Self {
        Self {
            project_dir: project_dir.into(),
            mutant: Some(mutant),
        }
    }
}

/// Claim that a Cargo test suite enforces its cryptographic or protocol invariants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CargoInvariantClaim {
    pub name: String,
}

impl CargoInvariantClaim {
    pub fn new(name: impl Into<String>) -> Self {
        Self { name: name.into() }
    }
}

impl Default for CargoInvariantClaim {
    fn default() -> Self {
        Self {
            name: "cargo-test-suite".into(),
        }
    }
}

impl Claim for CargoInvariantClaim {
    type Subject = CargoSubject;

    fn kind(&self) -> &'static str {
        "cargo-invariant"
    }

    fn describe(&self) -> String {
        format!(
            "Cargo test suite '{}' accepts baseline/safe controls and rejects harmful mutants",
            self.name
        )
    }
}

/// Calibration corpus built from a Cargo project and its [`MutantManifest`].
///
/// - `positives()` contains the unmodified `"baseline"` plus every mutant with
///   `expected_harmful == false`.
/// - `negatives()` contains every mutant with `expected_harmful == true`.
#[derive(Debug, Clone)]
pub struct CargoMutationCorpus {
    pub project_dir: PathBuf,
    pub manifest: MutantManifest,
    pub claim: CargoInvariantClaim,
}

impl CargoMutationCorpus {
    pub fn load(
        project_dir: impl Into<PathBuf>,
        manifest_path: impl AsRef<Path>,
    ) -> Result<Self, String> {
        let project_dir = project_dir.into();
        if !project_dir.is_dir() {
            return Err(format!(
                "Cargo project directory does not exist: {}",
                project_dir.display()
            ));
        }
        if !project_dir.join("Cargo.toml").is_file() {
            return Err(format!(
                "Cargo project directory is missing Cargo.toml: {}",
                project_dir.display()
            ));
        }
        let manifest = MutantManifest::from_path(manifest_path)?;
        Ok(Self::from_manifest(project_dir, manifest))
    }

    pub fn from_manifest(project_dir: PathBuf, manifest: MutantManifest) -> Self {
        let name = project_dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("cargo-project")
            .to_string();
        Self {
            project_dir,
            manifest,
            claim: CargoInvariantClaim::new(name),
        }
    }
}

impl Corpus<CargoInvariantClaim> for CargoMutationCorpus {
    fn negatives(&self) -> Vec<Instance<CargoInvariantClaim>> {
        self.manifest
            .mutants
            .iter()
            .filter(|m| m.expected_harmful)
            .map(|m| Instance {
                id: m.id.clone().into(),
                claim: self.claim.clone(),
                subject: CargoSubject::mutated(self.project_dir.clone(), m.clone()),
            })
            .collect()
    }

    fn positives(&self) -> Vec<Instance<CargoInvariantClaim>> {
        let mut out = vec![Instance {
            id: "baseline".into(),
            claim: self.claim.clone(),
            subject: CargoSubject::baseline(self.project_dir.clone()),
        }];
        for m in self.manifest.mutants.iter().filter(|m| !m.expected_harmful) {
            out.push(Instance {
                id: m.id.clone().into(),
                claim: self.claim.clone(),
                subject: CargoSubject::mutated(self.project_dir.clone(), m.clone()),
            });
        }
        out
    }

    fn version(&self) -> &str {
        &self.manifest.corpus_version
    }
}

/// Parameters passed to a [`CommandRunner`] invocation.
#[derive(Debug, Clone)]
pub struct CommandSpec {
    pub cwd: PathBuf,
    pub args: Vec<String>,
    pub timeout: Duration,
    pub env: Vec<(String, String)>,
}

/// Captured result of running `cargo test`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
}

/// Infrastructure error launching or monitoring the command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandError {
    SpawnFailed(String),
    Io(String),
}

impl std::fmt::Display for CommandError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CommandError::SpawnFailed(msg) => write!(f, "failed to launch cargo: {msg}"),
            CommandError::Io(msg) => write!(f, "command I/O error: {msg}"),
        }
    }
}

/// Abstract runner so unit tests can exercise every classification path offline.
pub trait CommandRunner: Send + Sync {
    fn run(&self, spec: &CommandSpec) -> Result<CommandOutput, CommandError>;
}

/// Minimal toolchain environment variables forwarded to child `cargo test` runs.
/// Everything else is cleared via `env_clear()` so host secrets and tokens are
/// never exposed to untrusted build scripts, proc macros, or test binaries.
const ALLOWED_ENV_VARS: &[&str] = &[
    "PATH",
    "HOME",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "RUSTUP_TOOLCHAIN",
    "USER",
    "USERPROFILE",
    "SYSTEMROOT",
    "TEMP",
    "TMP",
    "TMPDIR",
    "CC",
    "CXX",
    "AR",
    "SDKROOT",
    "DEVELOPER_DIR",
];

/// Real `cargo` subprocess runner with process-group isolation, log-file
/// capture (preventing pipe-FD deadlocks from grandchildren), and hard
/// wall-clock timeouts.
#[derive(Debug, Clone)]
pub struct RealCargoRunner {
    pub cargo_bin: PathBuf,
}

impl RealCargoRunner {
    pub fn new(cargo_bin: impl Into<PathBuf>) -> Self {
        Self {
            cargo_bin: cargo_bin.into(),
        }
    }

    pub fn discover() -> Self {
        if let Ok(explicit) = std::env::var("CARGO_BIN") {
            let trimmed = explicit.trim();
            if !trimmed.is_empty() {
                return Self::new(trimmed);
            }
        }
        if let Ok(cargo) = std::env::var("CARGO") {
            let p = PathBuf::from(cargo.trim());
            if p.is_file() {
                return Self::new(p);
            }
        }
        Self::new("cargo")
    }
}

impl CommandRunner for RealCargoRunner {
    fn run(&self, spec: &CommandSpec) -> Result<CommandOutput, CommandError> {
        let log_dir = TempDir::new().map_err(|e| CommandError::Io(e.to_string()))?;
        let out_path = log_dir.path().join("stdout.log");
        let err_path = log_dir.path().join("stderr.log");

        let stdout_file =
            fs::File::create(&out_path).map_err(|e| CommandError::Io(e.to_string()))?;
        let stderr_file =
            fs::File::create(&err_path).map_err(|e| CommandError::Io(e.to_string()))?;

        let mut cmd = Command::new(&self.cargo_bin);
        cmd.env_clear()
            .args(&spec.args)
            .current_dir(&spec.cwd)
            .stdin(Stdio::null())
            .stdout(stdout_file)
            .stderr(stderr_file);
        for var in ALLOWED_ENV_VARS {
            if let Some(value) = std::env::var_os(var) {
                cmd.env(var, value);
            }
        }
        for (k, v) in &spec.env {
            cmd.env(k, v);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }

        let start = Instant::now();
        let mut child = cmd
            .spawn()
            .map_err(|e| CommandError::SpawnFailed(format!("{}: {e}", self.cargo_bin.display())))?;

        let terminate = |child: &mut std::process::Child| {
            #[cfg(unix)]
            {
                let _ = Command::new("kill")
                    .args(["-KILL", "--", &format!("-{}", child.id())])
                    .status();
            }
            let _ = child.kill();
            let _ = child.wait();
        };

        let mut timed_out = false;
        let exit_code = loop {
            if start.elapsed() >= spec.timeout {
                terminate(&mut child);
                timed_out = true;
                break None;
            }
            match child.try_wait() {
                Ok(Some(status)) => break status.code(),
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                Err(e) => {
                    terminate(&mut child);
                    return Err(CommandError::Io(e.to_string()));
                }
            }
        };

        let stdout = fs::read_to_string(&out_path).unwrap_or_default();
        let stderr = fs::read_to_string(&err_path).unwrap_or_default();

        Ok(CommandOutput {
            exit_code,
            stdout,
            stderr,
            timed_out,
        })
    }
}

/// Oracle executing `cargo test` inside an isolated temporary copy of a project.
#[derive(Debug, Clone)]
pub struct CargoOracle<R: CommandRunner = RealCargoRunner> {
    runner: R,
    timeout: Duration,
    cargo_args: Vec<String>,
    test_filter: Option<String>,
    env: Vec<(String, String)>,
}

impl<R: CommandRunner> CargoOracle<R> {
    pub fn new(runner: R) -> Self {
        Self {
            runner,
            timeout: Duration::from_secs(120),
            cargo_args: vec!["test".into(), "--color".into(), "never".into()],
            test_filter: None,
            env: Vec::new(),
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn with_offline(mut self, offline: bool) -> Self {
        if offline && !self.cargo_args.iter().any(|a| a == "--offline") {
            self.cargo_args.push("--offline".into());
        }
        self
    }

    /// Filter tests passed after `--` so the filter can never inject Cargo CLI flags.
    pub fn with_test_filter(mut self, filter: impl Into<String>) -> Self {
        let f = filter.into();
        let trimmed = f.trim();
        if !trimmed.is_empty() && !trimmed.starts_with('-') {
            self.test_filter = Some(trimmed.to_string());
        }
        self
    }

    pub fn with_extra_args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.cargo_args.extend(args.into_iter().map(Into::into));
        self
    }

    pub fn with_env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }

    fn effective_args(&self) -> Vec<String> {
        let mut args = self.cargo_args.clone();
        if let Some(filter) = &self.test_filter {
            args.push("--".into());
            args.push(filter.clone());
        }
        args
    }
}

impl<R: CommandRunner> Oracle<CargoInvariantClaim> for CargoOracle<R> {
    fn adjudicate(&self, _claim: &CargoInvariantClaim, subject: &CargoSubject) -> Outcome {
        if !subject.project_dir.is_dir() {
            return Outcome::Undetermined(Reason {
                summary: format!(
                    "Cargo project directory does not exist: {}",
                    subject.project_dir.display()
                ),
            });
        }

        let staging = match TempDir::new() {
            Ok(dir) => dir,
            Err(e) => {
                return Outcome::Undetermined(Reason {
                    summary: format!("failed to create staging tempdir: {e}"),
                })
            }
        };

        if let Err(e) = copy_project(&subject.project_dir, staging.path()) {
            return Outcome::Undetermined(Reason {
                summary: format!("failed to copy Cargo project into staging dir: {e}"),
            });
        }

        let patch_note = match &subject.mutant {
            None => "subject: unmodified baseline".to_string(),
            Some(mutant) => match apply_mutant(staging.path(), mutant) {
                Ok(digest) => format!(
                    "mutant '{}' applied to {} (sha256: {})",
                    mutant.id, mutant.file, digest
                ),
                Err(reason) => {
                    return Outcome::Undetermined(Reason { summary: reason });
                }
            },
        };

        let mut env = self.env.clone();
        // Ensure `cargo test` never mutates any external `CARGO_TARGET_DIR`
        // unless explicitly configured by `calibrate()` or caller.
        if !env.iter().any(|(k, _)| k == "CARGO_TARGET_DIR") {
            env.push((
                "CARGO_TARGET_DIR".into(),
                staging.path().join("target").to_string_lossy().into_owned(),
            ));
        }

        let spec = CommandSpec {
            cwd: staging.path().to_path_buf(),
            args: self.effective_args(),
            timeout: self.timeout,
            env,
        };

        let output = match self.runner.run(&spec) {
            Ok(out) => out,
            Err(err) => {
                return Outcome::Undetermined(Reason {
                    summary: format!("{err}; {patch_note}"),
                })
            }
        };

        classify_cargo_output(&output, &patch_note)
    }
}

fn is_excluded_entry(name_lower: &str, depth: usize, in_dot_cargo: bool) -> bool {
    if depth == 0 && name_lower == "target" {
        return true;
    }
    if in_dot_cargo && (name_lower == "credentials" || name_lower == "credentials.toml") {
        return true;
    }
    matches!(
        name_lower,
        ".git"
            | ".lake"
            | ".local"
            | ".aws"
            | ".ssh"
            | ".docker"
            | ".kube"
            | ".gnupg"
            | ".envrc"
            | ".netrc"
            | ".pypirc"
            | ".npmrc"
            | "secrets"
            | ".secrets"
            | "credentials.json"
            | "secrets.json"
            | "id_rsa"
            | "id_ed25519"
    ) || name_lower.ends_with(".env")
        || name_lower.contains(".env.")
        || name_lower.starts_with(".envrc.")
        || name_lower.ends_with(".pem")
        || name_lower.ends_with(".key")
        || name_lower.ends_with(".p12")
        || name_lower.ends_with(".pfx")
}

fn copy_project(src: &Path, dst: &Path) -> Result<(), String> {
    copy_project_at(src, dst, 0, false)
}

fn copy_project_at(src: &Path, dst: &Path, depth: usize, in_dot_cargo: bool) -> Result<(), String> {
    let entries = fs::read_dir(src).map_err(|e| format!("read_dir {}: {e}", src.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        let name_lower = name_str.to_ascii_lowercase();
        if is_excluded_entry(&name_lower, depth, in_dot_cargo) {
            continue;
        }
        let src_path = entry.path();
        let dst_path = dst.join(&name);
        let file_type = entry.file_type().map_err(|e| e.to_string())?;
        if file_type.is_dir() {
            fs::create_dir_all(&dst_path).map_err(|e| e.to_string())?;
            let child_dot_cargo = name_lower == ".cargo";
            copy_project_at(&src_path, &dst_path, depth + 1, child_dot_cargo)?;
        } else if file_type.is_file() {
            fs::copy(&src_path, &dst_path).map_err(|e| {
                format!("copy {} -> {}: {e}", src_path.display(), dst_path.display())
            })?;
        }
    }
    Ok(())
}

fn validate_relative_path(rel: &str) -> Result<PathBuf, String> {
    let p = Path::new(rel);
    if rel.trim().is_empty() || p.is_absolute() {
        return Err(format!("mutant file path must be relative: '{rel}'"));
    }
    for comp in p.components() {
        match comp {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("mutant file path escapes project root: '{rel}'"));
            }
        }
    }
    Ok(p.to_path_buf())
}

fn apply_mutant(staging_root: &Path, mutant: &CargoMutant) -> Result<String, String> {
    if mutant.target.is_empty() {
        return Err(format!(
            "mutant '{}' has an empty target string (fail-closed)",
            mutant.id
        ));
    }
    let rel = validate_relative_path(&mutant.file)?;
    let target_path = staging_root.join(&rel);
    let canonical_root = fs::canonicalize(staging_root).map_err(|e| e.to_string())?;
    let canonical_target = fs::canonicalize(&target_path).map_err(|e| {
        format!(
            "mutant '{}' target file '{}' not found: {e}",
            mutant.id, mutant.file
        )
    })?;
    if !canonical_target.starts_with(&canonical_root) {
        return Err(format!(
            "mutant '{}' target file '{}' resolves outside staging directory",
            mutant.id, mutant.file
        ));
    }

    let source = fs::read_to_string(&canonical_target)
        .map_err(|e| format!("failed to read mutant target file '{}': {e}", mutant.file))?;

    let match_count = source.matches(&mutant.target).count();
    if match_count == 0 {
        return Err(format!(
            "mutant '{}' target text not found in '{}' (fail-closed)",
            mutant.id, mutant.file
        ));
    }
    if match_count > 1 {
        return Err(format!(
            "mutant '{}' target text is ambiguous in '{}' (matched {match_count} times; fail-closed)",
            mutant.id, mutant.file
        ));
    }

    let mutated = source.replacen(&mutant.target, &mutant.replacement, 1);
    let digest = format!("{:x}", Sha256::digest(mutated.as_bytes()));
    fs::write(&canonical_target, &mutated)
        .map_err(|e| format!("failed to write mutated file '{}': {e}", mutant.file))?;
    Ok(digest)
}

#[derive(Debug, Default)]
struct CargoTestCounts {
    suites_seen: usize,
    passed: u64,
    failed: u64,
    summary_lines: Vec<String>,
}

fn parse_count_before(line: &str, suffix: &str) -> Option<u64> {
    let idx = line.find(suffix)?;
    let prefix = line[..idx].trim_end();
    let digits_start = prefix.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    if digits_start >= prefix.len() {
        return None;
    }
    prefix[digits_start..].parse::<u64>().ok()
}

fn parse_cargo_test_counts(stdout: &str) -> CargoTestCounts {
    let mut counts = CargoTestCounts::default();
    for line in stdout.lines() {
        // libtest writes `test result:` anchored at column 0 of stdout.
        if let Some(rest) = line.strip_prefix("test result:") {
            let passed = parse_count_before(rest, " passed");
            let failed = parse_count_before(rest, " failed");
            if let (Some(p), Some(f)) = (passed, failed) {
                counts.suites_seen += 1;
                counts.passed = counts.passed.saturating_add(p);
                counts.failed = counts.failed.saturating_add(f);
                counts.summary_lines.push(line.to_string());
            }
        }
    }
    counts
}

/// Classify `cargo test` output conservatively:
/// - timeout → `Undetermined`
/// - exit 0 with `passed > 0` and `failed == 0` → `Accept`
/// - exit 0 with zero executed tests → `Undetermined`
/// - compiler/doctest-compile/build/manifest error without genuine test failures → `Undetermined`
/// - non-zero exit with concrete libtest failures on stdout → `Reject`
/// - non-zero exit without test failure evidence → `Undetermined`
pub fn classify_cargo_output(output: &CommandOutput, patch_note: &str) -> Outcome {
    if output.timed_out {
        return Outcome::Undetermined(Reason {
            summary: format!("cargo test timed out ({patch_note})"),
        });
    }

    // Parse libtest summaries and failure lines strictly from stdout so rustc
    // diagnostics on stderr (which may quote source text) can never spoof a
    // test rejection or zero-test error.
    let counts = parse_cargo_test_counts(&output.stdout);
    let combined = format!("{}\n{}", output.stdout, output.stderr);
    let trimmed_combined = combined.trim();

    if output.exit_code == Some(0) {
        if counts.suites_seen == 0 || counts.passed == 0 {
            return Outcome::Undetermined(Reason {
                summary: format!("cargo test exited 0 but executed no tests ({patch_note})"),
            });
        }
        if counts.failed > 0 {
            return Outcome::Undetermined(Reason {
                summary: format!(
                    "cargo test exited 0 despite {} failed test(s) ({patch_note})",
                    counts.failed
                ),
            });
        }
        let mut details = vec![patch_note.to_string()];
        details.extend(counts.summary_lines.into_iter().take(10));
        return Outcome::Accept(Evidence {
            summary: format!(
                "cargo test passed ({} test(s) passed; {patch_note})",
                counts.passed
            ),
            details,
        });
    }

    let failed_test_lines: Vec<String> = output
        .stdout
        .lines()
        .filter(|l| l.starts_with("test ") && l.ends_with("... FAILED"))
        .map(str::to_string)
        .collect();

    let compiler_markers = [
        "error: could not compile",
        "could not compile `",
        "error: aborting due to",
        "error: failed to parse manifest",
        "error: no matching package named",
        "error: failed to get `",
        "error: linker `",
    ];
    let has_compiler_error = compiler_markers.iter().any(|m| output.stderr.contains(m))
        || output.stderr.lines().any(|l| {
            let t = l.trim_start();
            t.starts_with("error[E") && t.contains("]:")
        });

    if has_compiler_error && counts.failed == 0 && failed_test_lines.is_empty() {
        let excerpt = excerpt_lines(trimmed_combined, 6);
        return Outcome::Undetermined(Reason {
            summary: format!(
                "Cargo compilation/build error (never treated as test rejection; {patch_note}): {excerpt}"
            ),
        });
    }

    // Doctest compilation failures print `Couldn't compile the test.` along with
    // `test result: FAILED.`; fail closed as Undetermined when all failures are
    // doctest compilation errors.
    let doctest_compile_errors = output.stdout.matches("Couldn't compile the test.").count() as u64;
    let total_reported_failures = counts.failed.max(failed_test_lines.len() as u64);
    if doctest_compile_errors > 0 && doctest_compile_errors >= total_reported_failures {
        let excerpt = excerpt_lines(trimmed_combined, 6);
        return Outcome::Undetermined(Reason {
            summary: format!(
                "Rust doctest compilation error (never treated as test rejection; {patch_note}): {excerpt}"
            ),
        });
    }

    if total_reported_failures > 0 {
        let mut details = vec![patch_note.to_string()];
        details.extend(failed_test_lines.into_iter().take(20));
        details.extend(counts.summary_lines.into_iter().take(10));
        let failure_excerpt = extract_failure_excerpt(&output.stdout, 12);
        if !failure_excerpt.is_empty() {
            details.push(format!("failure excerpt:\n{failure_excerpt}"));
        }
        return Outcome::Reject(Diagnostics {
            summary: format!(
                "cargo test rejected subject with {total_reported_failures} failing test(s) ({patch_note})"
            ),
            details,
        });
    }

    let code_str = output
        .exit_code
        .map(|c| c.to_string())
        .unwrap_or_else(|| "signal".into());
    let excerpt = excerpt_lines(trimmed_combined, 6);
    Outcome::Undetermined(Reason {
        summary: format!(
            "cargo test exited with code {code_str} without test failure lines (infrastructure/build error; {patch_note}): {excerpt}"
        ),
    })
}

fn excerpt_lines(text: &str, max_lines: usize) -> String {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .take(max_lines)
        .collect::<Vec<_>>()
        .join(" | ")
}

fn extract_failure_excerpt(text: &str, max_lines: usize) -> String {
    let mut collecting = false;
    let mut lines = Vec::new();
    for line in text.lines() {
        if line.trim() == "failures:"
            || (line.starts_with("---- ") && line.ends_with(" stdout ----"))
        {
            collecting = true;
        }
        if collecting && !line.trim().is_empty() {
            lines.push(line.to_string());
            if lines.len() >= max_lines {
                break;
            }
        }
    }
    lines.join("\n")
}

/// Per-case result inside [`CargoCalibrationReport`].
#[derive(Debug, Clone, Serialize)]
pub struct MutantCaseReport {
    pub id: String,
    pub description: String,
    pub expected_harmful: bool,
    pub elapsed_ms: u128,
    pub verdict: Verdict,
}

/// Serializable calibration report wrapping [`DiscriminationReport`] and every
/// per-mutant [`Verdict`].
#[derive(Debug, Clone, Serialize)]
pub struct CargoCalibrationReport {
    pub schema_version: u32,
    pub corpus_version: String,
    pub discrimination: DiscriminationReport,
    pub cases: Vec<MutantCaseReport>,
}

/// Run the Cargo oracle once per corpus instance, measure discrimination via
/// [`scribe_core::validate`], and attach the measured [`Discrimination`] to every
/// emitted [`Verdict`].
///
/// Dependencies are cached across sequential mutants in a fresh per-calibration
/// temporary `CARGO_TARGET_DIR` (cleaned up on return), so external crates are
/// compiled once while each mutant's own source directory stays completely isolated.
pub fn calibrate<R: CommandRunner + Clone>(
    oracle: &CargoOracle<R>,
    corpus: &CargoMutationCorpus,
) -> CargoCalibrationReport {
    let shared_target = TempDir::new().ok();
    let effective_oracle = match &shared_target {
        Some(dir) if !oracle.env.iter().any(|(k, _)| k == "CARGO_TARGET_DIR") => {
            oracle.clone().with_env(
                "CARGO_TARGET_DIR",
                dir.path().to_string_lossy().into_owned(),
            )
        }
        _ => oracle.clone(),
    };

    let positives = corpus.positives();
    let negatives = corpus.negatives();

    struct EvaluatedRow {
        subject: CargoSubject,
        id: String,
        description: String,
        expected_harmful: bool,
        elapsed_ms: u128,
        outcome: Outcome,
    }

    let mut evaluated: Vec<EvaluatedRow> = Vec::with_capacity(positives.len() + negatives.len());

    for inst in positives.iter().chain(negatives.iter()) {
        let start = Instant::now();
        let outcome = effective_oracle.adjudicate(&inst.claim, &inst.subject);
        let elapsed_ms = start.elapsed().as_millis();
        let (description, expected_harmful) = match &inst.subject.mutant {
            None => ("Unmodified baseline project".to_string(), false),
            Some(m) => (m.description.clone(), m.expected_harmful),
        };
        evaluated.push(EvaluatedRow {
            subject: inst.subject.clone(),
            id: inst.id.0.clone(),
            description,
            expected_harmful,
            elapsed_ms,
            outcome,
        });
    }

    struct CachedOracle<'a> {
        rows: &'a [EvaluatedRow],
    }

    impl Oracle<CargoInvariantClaim> for CachedOracle<'_> {
        fn adjudicate(&self, _claim: &CargoInvariantClaim, subject: &CargoSubject) -> Outcome {
            self.rows
                .iter()
                .find(|row| row.subject == *subject)
                .map(|row| row.outcome.clone())
                .unwrap_or_else(|| {
                    let key = subject
                        .mutant
                        .as_ref()
                        .map(|m| m.id.as_str())
                        .unwrap_or("baseline");
                    Outcome::Undetermined(Reason {
                        summary: format!("missing cached outcome for '{key}'"),
                    })
                })
        }
    }

    let discrimination = scribe_core::validate(&CachedOracle { rows: &evaluated }, corpus);
    let cases = evaluated
        .into_iter()
        .map(|row| MutantCaseReport {
            id: row.id,
            description: row.description,
            expected_harmful: row.expected_harmful,
            elapsed_ms: row.elapsed_ms,
            verdict: Verdict::new(
                row.outcome,
                Discrimination::Measured(discrimination.clone()),
            ),
        })
        .collect();

    CargoCalibrationReport {
        schema_version: 1,
        corpus_version: corpus.version().to_string(),
        discrimination,
        cases,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    type MockHandler =
        Arc<dyn Fn(&CommandSpec) -> Result<CommandOutput, CommandError> + Send + Sync>;

    #[derive(Clone)]
    struct MockRunner {
        handler: MockHandler,
    }

    impl CommandRunner for MockRunner {
        fn run(&self, spec: &CommandSpec) -> Result<CommandOutput, CommandError> {
            (self.handler)(spec)
        }
    }

    fn sample_project() -> TempDir {
        let dir = TempDir::new().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname = \"mini\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("src/lib.rs"),
            "pub fn check_sum(digits: &[u8]) -> bool {\n    digits.iter().map(|&d| d as u32).sum::<u32>() == 232\n}\n",
        )
        .unwrap();
        dir
    }

    #[test]
    fn manifest_rejects_duplicate_empty_and_reserved_baseline_ids() {
        let dup_json = r#"{
            "corpus_version": "dup-v1",
            "mutants": [
                {"id": "m1", "description": "a", "file": "src/lib.rs", "target": "x", "replacement": "y", "expected_harmful": true},
                {"id": "m1", "description": "b", "file": "src/lib.rs", "target": "x", "replacement": "z", "expected_harmful": false}
            ]
        }"#;
        assert!(MutantManifest::from_json(dup_json)
            .unwrap_err()
            .contains("duplicate"));

        let base_json = r#"{
            "corpus_version": "base-v1",
            "mutants": [
                {"id": "baseline", "description": "x", "file": "src/lib.rs", "target": "x", "replacement": "y", "expected_harmful": false}
            ]
        }"#;
        assert!(MutantManifest::from_json(base_json)
            .unwrap_err()
            .contains("reserved"));

        let empty_id_json = r#"{
            "corpus_version": "empty-v1",
            "mutants": [
                {"id": "  ", "description": "x", "file": "src/lib.rs", "target": "x", "replacement": "y", "expected_harmful": true}
            ]
        }"#;
        assert!(MutantManifest::from_json(empty_id_json)
            .unwrap_err()
            .contains("empty id"));
    }

    #[test]
    fn corpus_load_rejects_missing_project_or_cargo_toml() {
        let dir = TempDir::new().unwrap();
        let manifest = dir.path().join("m.json");
        fs::write(&manifest, r#"{"corpus_version":"v1","mutants":[]}"#).unwrap();
        assert!(CargoMutationCorpus::load(dir.path().join("missing"), &manifest).is_err());
        assert!(CargoMutationCorpus::load(dir.path(), &manifest).is_err());
    }

    #[test]
    fn compiler_error_and_doctest_compile_error_are_undetermined() {
        let out = classify_cargo_output(
            &CommandOutput {
                exit_code: Some(101),
                stdout: String::new(),
                stderr: "error[E0425]: cannot find value `bogus`\n    test result: FAILED. 0 passed; 1 failed\nerror: could not compile `mini` (lib test) due to 1 previous error\n".into(),
                timed_out: false,
            },
            "mutant 'broken'",
        );
        assert!(matches!(out, Outcome::Undetermined(_)));

        let doctest_err = classify_cargo_output(
            &CommandOutput {
                exit_code: Some(101),
                stdout: "running 1 test\ntest src/lib.rs - foo (line 3) ... FAILED\n\nfailures:\n\n---- src/lib.rs - foo (line 3) stdout ----\nerror[E0425]: cannot find function `foo`\nCouldn't compile the test.\n\ntest result: FAILED. 0 passed; 1 failed; 0 ignored\n".into(),
                stderr: String::new(),
                timed_out: false,
            },
            "mutant 'doctest-compile-break'",
        );
        assert!(matches!(doctest_err, Outcome::Undetermined(_)));
    }

    #[test]
    fn utf8_multibyte_before_digits_does_not_panic() {
        let out = classify_cargo_output(
            &CommandOutput {
                exit_code: Some(0),
                stdout: "test result: —1 passed; 0 failed; 0 ignored\n".into(),
                stderr: String::new(),
                timed_out: false,
            },
            "baseline",
        );
        assert!(matches!(out, Outcome::Accept(_)));
    }

    #[test]
    fn zero_tests_run_is_undetermined_and_multi_digit_zero_totals_accept() {
        for stdout in [
            "running 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n",
            "   Finished `test` profile\n",
        ] {
            let out = classify_cargo_output(
                &CommandOutput {
                    exit_code: Some(0),
                    stdout: stdout.into(),
                    stderr: String::new(),
                    timed_out: false,
                },
                "baseline",
            );
            assert!(
                matches!(out, Outcome::Undetermined(_)),
                "expected Undetermined for stdout={stdout:?}, got {out:?}"
            );
        }

        for stdout in [
            "test result: ok. 10 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n",
            "test result: ok. 0 passed; 0 failed; 0 ignored\ntest result: ok. 20 passed; 0 failed; 0 ignored\n",
        ] {
            let out = classify_cargo_output(
                &CommandOutput {
                    exit_code: Some(0),
                    stdout: stdout.into(),
                    stderr: String::new(),
                    timed_out: false,
                },
                "baseline",
            );
            assert!(
                matches!(out, Outcome::Accept(_)),
                "expected Accept for stdout={stdout:?}, got {out:?}"
            );
        }
    }

    #[test]
    fn genuine_test_failure_is_reject() {
        let out = classify_cargo_output(
            &CommandOutput {
                exit_code: Some(101),
                stdout: "running 3 tests\ntest tests::rejects_forged ... FAILED\n\nfailures:\n\n---- tests::rejects_forged stdout ----\nassertion failed\n\ntest result: FAILED. 2 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out\n".into(),
                stderr: String::new(),
                timed_out: false,
            },
            "mutant 'drop-check'",
        );
        assert!(matches!(out, Outcome::Reject(_)));
    }

    #[test]
    fn staging_omits_credentials_and_top_level_target_but_keeps_nested_target_mod() {
        let proj = sample_project();
        fs::create_dir_all(proj.path().join("target/debug")).unwrap();
        fs::write(proj.path().join("target/debug/junk"), "big").unwrap();
        fs::create_dir_all(proj.path().join("src/target")).unwrap();
        fs::write(proj.path().join("src/target/mod.rs"), "pub fn ok() {}\n").unwrap();
        fs::create_dir_all(proj.path().join(".cargo")).unwrap();
        fs::write(proj.path().join(".cargo/config.toml"), "[net]\n").unwrap();
        fs::write(proj.path().join(".cargo/credentials.toml"), "token = \"x\"").unwrap();
        fs::write(proj.path().join(".ENV"), "SECRET=1").unwrap();
        fs::write(proj.path().join("KEY.PEM"), "PRIVATE").unwrap();
        fs::write(proj.path().join("credentials.json"), "{}").unwrap();

        let staged = TempDir::new().unwrap();
        copy_project(proj.path(), staged.path()).unwrap();
        assert!(staged.path().join("src/lib.rs").is_file());
        assert!(staged.path().join("src/target/mod.rs").is_file());
        assert!(staged.path().join(".cargo/config.toml").is_file());
        assert!(!staged.path().join("target").exists());
        assert!(!staged.path().join(".cargo/credentials.toml").exists());
        assert!(!staged.path().join(".ENV").exists());
        assert!(!staged.path().join("KEY.PEM").exists());
        assert!(!staged.path().join("credentials.json").exists());
    }

    #[cfg(unix)]
    #[test]
    fn real_runner_kills_process_group_without_deadlocking_on_grandchild() {
        let dir = TempDir::new().unwrap();
        let runner = RealCargoRunner::new("/bin/sh");
        let start = Instant::now();
        let out = runner
            .run(&CommandSpec {
                cwd: dir.path().to_path_buf(),
                args: vec!["-c".into(), "(sleep 30) & wait".into()],
                timeout: Duration::from_millis(200),
                env: vec![],
            })
            .unwrap();
        assert!(out.timed_out);
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "timeout hung waiting on grandchild process"
        );
    }

    #[test]
    fn absent_ambiguous_or_escaping_mutant_fails_closed() {
        let proj = sample_project();
        let runner = MockRunner {
            handler: Arc::new(|_| unreachable!("runner must not execute when patch fails")),
        };
        let oracle = CargoOracle::new(runner);
        let claim = CargoInvariantClaim::default();

        for bad in [
            CargoMutant {
                id: "missing".into(),
                description: "missing".into(),
                file: "src/lib.rs".into(),
                target: "NOT_PRESENT".into(),
                replacement: "X".into(),
                expected_harmful: true,
            },
            CargoMutant {
                id: "ambiguous".into(),
                description: "ambiguous".into(),
                file: "src/lib.rs".into(),
                target: "u32".into(),
                replacement: "u64".into(),
                expected_harmful: true,
            },
            CargoMutant {
                id: "escape".into(),
                description: "escape".into(),
                file: "../Cargo.toml".into(),
                target: "mini".into(),
                replacement: "evil".into(),
                expected_harmful: true,
            },
        ] {
            let out = oracle.adjudicate(&claim, &CargoSubject::mutated(proj.path(), bad));
            assert!(matches!(out, Outcome::Undetermined(_)));
        }
    }

    #[test]
    fn calibrate_detects_caught_and_escaped_mutants_offline() {
        let proj = sample_project();
        let calls = Arc::new(Mutex::new(Vec::<String>::new()));
        let calls_ref = calls.clone();
        let runner = MockRunner {
            handler: Arc::new(move |spec| {
                let src = fs::read_to_string(spec.cwd.join("src/lib.rs")).unwrap();
                calls_ref.lock().unwrap().push(src.clone());
                if src.contains("== 999") {
                    Ok(CommandOutput {
                        exit_code: Some(101),
                        stdout: "test tests::sum_ok ... FAILED\ntest result: FAILED. 0 passed; 1 failed; 0 ignored\n".into(),
                        stderr: String::new(),
                        timed_out: false,
                    })
                } else {
                    Ok(CommandOutput {
                        exit_code: Some(0),
                        stdout: "test result: ok. 4 passed; 0 failed; 0 ignored\n".into(),
                        stderr: String::new(),
                        timed_out: false,
                    })
                }
            }),
        };

        let manifest = MutantManifest {
            corpus_version: "cargo-mock-v1".into(),
            mutants: vec![
                CargoMutant {
                    id: "harmful-caught".into(),
                    description: "wrong target sum".into(),
                    file: "src/lib.rs".into(),
                    target: "== 232".into(),
                    replacement: "== 999".into(),
                    expected_harmful: true,
                },
                CargoMutant {
                    id: "harmful-escaped".into(),
                    description: "accepts any sum >= 232".into(),
                    file: "src/lib.rs".into(),
                    target: "== 232".into(),
                    replacement: ">= 232".into(),
                    expected_harmful: true,
                },
            ],
        };

        let corpus = CargoMutationCorpus::from_manifest(proj.path().to_path_buf(), manifest);
        let report = calibrate(&CargoOracle::new(runner), &corpus);

        assert_eq!(report.discrimination.positives_accepted, 1);
        assert_eq!(report.discrimination.positives_total, 1);
        assert_eq!(report.discrimination.negatives_caught, 1);
        assert_eq!(report.discrimination.negatives_total, 2);
        assert_eq!(report.discrimination.escaped.len(), 1);
        assert_eq!(report.discrimination.escaped[0].0, "harmful-escaped");
        assert_eq!(calls.lock().unwrap().len(), 3);
    }

    #[test]
    fn calibrate_keys_cache_by_full_subject_not_just_id() {
        let proj = sample_project();
        let runner = MockRunner {
            handler: Arc::new(move |spec| {
                let src = fs::read_to_string(spec.cwd.join("src/lib.rs")).unwrap();
                if src.contains("== 999") {
                    Ok(CommandOutput {
                        exit_code: Some(101),
                        stdout: "test tests::sum_ok ... FAILED\ntest result: FAILED. 0 passed; 1 failed; 0 ignored\n".into(),
                        stderr: String::new(),
                        timed_out: false,
                    })
                } else {
                    Ok(CommandOutput {
                        exit_code: Some(0),
                        stdout: "test result: ok. 4 passed; 0 failed; 0 ignored\n".into(),
                        stderr: String::new(),
                        timed_out: false,
                    })
                }
            }),
        };

        // Programmatically constructed manifest with colliding IDs across
        // safe/harmful roles must still map each full subject to its own outcome.
        let manifest = MutantManifest {
            corpus_version: "collide-v1".into(),
            mutants: vec![
                CargoMutant {
                    id: "shared-id".into(),
                    description: "safe refactor".into(),
                    file: "src/lib.rs".into(),
                    target: "== 232".into(),
                    replacement: "== (232)".into(),
                    expected_harmful: false,
                },
                CargoMutant {
                    id: "shared-id".into(),
                    description: "harmful change".into(),
                    file: "src/lib.rs".into(),
                    target: "== 232".into(),
                    replacement: "== 999".into(),
                    expected_harmful: true,
                },
            ],
        };
        let corpus = CargoMutationCorpus::from_manifest(proj.path().to_path_buf(), manifest);
        let report = calibrate(&CargoOracle::new(runner), &corpus);

        assert_eq!(report.discrimination.positives_accepted, 2);
        assert_eq!(report.discrimination.positives_total, 2);
        assert_eq!(report.discrimination.negatives_caught, 1);
        assert_eq!(report.discrimination.negatives_total, 1);
        assert!(report.discrimination.escaped.is_empty());
    }

    #[test]
    fn example_cargo_ots_manifest_loads_and_matches_uniquely() {
        let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/cargo-ots");
        let manifest = MutantManifest::from_path(example.join("mutants.json")).unwrap();
        assert!(manifest.mutants.len() >= 4);
        for mutant in &manifest.mutants {
            let fresh = TempDir::new().unwrap();
            copy_project(&example, fresh.path()).unwrap();
            apply_mutant(fresh.path(), mutant)
                .unwrap_or_else(|e| panic!("mutant '{}' failed to apply cleanly: {e}", mutant.id));
        }
    }
}
