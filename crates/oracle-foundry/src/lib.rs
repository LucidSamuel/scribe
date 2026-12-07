//! Foundry test-suite calibration oracle for Scribe.
//!
//! Treats a Solidity project's Foundry (`forge test`) suite as an [`Oracle`]
//! over [`FoundryInvariantClaim`] and grades its discrimination power against a
//! manifest of known-safe controls and known-harmful mutants using
//! [`scribe_core::validate`].
//!
//! Crucially, compiler errors, missing binaries, ambiguous mutant patches, and
//! timeouts always return [`Outcome::Undetermined`] — never a false
//! [`Outcome::Reject`]. Only genuine Foundry test failures count as catching a
//! harmful mutant, and any harmful mutant where `forge test` exits 0 surfaces
//! as an **escape alarm** in [`DiscriminationReport::escaped`].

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
pub struct FoundryMutant {
    pub id: String,
    pub description: String,
    /// Relative path inside the Foundry project (e.g. `"src/SimpleVault.sol"`).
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
    pub mutants: Vec<FoundryMutant>,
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

/// Subject adjudicated by [`FoundryOracle`]: a Foundry project directory plus an
/// optional single-site mutation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundrySubject {
    pub project_dir: PathBuf,
    pub mutant: Option<FoundryMutant>,
}

impl FoundrySubject {
    pub fn baseline(project_dir: impl Into<PathBuf>) -> Self {
        Self {
            project_dir: project_dir.into(),
            mutant: None,
        }
    }

    pub fn mutated(project_dir: impl Into<PathBuf>, mutant: FoundryMutant) -> Self {
        Self {
            project_dir: project_dir.into(),
            mutant: Some(mutant),
        }
    }
}

/// Claim that a Foundry test suite enforces its protocol invariants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundryInvariantClaim {
    pub name: String,
}

impl FoundryInvariantClaim {
    pub fn new(name: impl Into<String>) -> Self {
        Self { name: name.into() }
    }
}

impl Default for FoundryInvariantClaim {
    fn default() -> Self {
        Self {
            name: "foundry-test-suite".into(),
        }
    }
}

impl Claim for FoundryInvariantClaim {
    type Subject = FoundrySubject;

    fn kind(&self) -> &'static str {
        "foundry-invariant"
    }

    fn describe(&self) -> String {
        format!(
            "Foundry test suite '{}' accepts baseline/safe controls and rejects harmful mutants",
            self.name
        )
    }
}

/// Calibration corpus built from a Foundry project and its [`MutantManifest`].
///
/// - `positives()` contains the unmodified `"baseline"` plus every mutant with
///   `expected_harmful == false`.
/// - `negatives()` contains every mutant with `expected_harmful == true`.
#[derive(Debug, Clone)]
pub struct FoundryMutationCorpus {
    pub project_dir: PathBuf,
    pub manifest: MutantManifest,
    pub claim: FoundryInvariantClaim,
}

impl FoundryMutationCorpus {
    pub fn load(
        project_dir: impl Into<PathBuf>,
        manifest_path: impl AsRef<Path>,
    ) -> Result<Self, String> {
        let manifest = MutantManifest::from_path(manifest_path)?;
        Ok(Self::from_manifest(project_dir.into(), manifest))
    }

    pub fn from_manifest(project_dir: PathBuf, manifest: MutantManifest) -> Self {
        let name = project_dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("foundry-project")
            .to_string();
        Self {
            project_dir,
            manifest,
            claim: FoundryInvariantClaim::new(name),
        }
    }
}

impl Corpus<FoundryInvariantClaim> for FoundryMutationCorpus {
    fn negatives(&self) -> Vec<Instance<FoundryInvariantClaim>> {
        self.manifest
            .mutants
            .iter()
            .filter(|m| m.expected_harmful)
            .map(|m| Instance {
                id: m.id.clone().into(),
                claim: self.claim.clone(),
                subject: FoundrySubject::mutated(self.project_dir.clone(), m.clone()),
            })
            .collect()
    }

    fn positives(&self) -> Vec<Instance<FoundryInvariantClaim>> {
        let mut out = vec![Instance {
            id: "baseline".into(),
            claim: self.claim.clone(),
            subject: FoundrySubject::baseline(self.project_dir.clone()),
        }];
        for m in self.manifest.mutants.iter().filter(|m| !m.expected_harmful) {
            out.push(Instance {
                id: m.id.clone().into(),
                claim: self.claim.clone(),
                subject: FoundrySubject::mutated(self.project_dir.clone(), m.clone()),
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

/// Captured result of running `forge test`.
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
            CommandError::SpawnFailed(msg) => write!(f, "failed to launch forge: {msg}"),
            CommandError::Io(msg) => write!(f, "command I/O error: {msg}"),
        }
    }
}

/// Abstraction over process execution so [`FoundryOracle`] can be tested
/// deterministically offline without requiring `forge` in `PATH`.
pub trait CommandRunner {
    fn run(&self, spec: &CommandSpec) -> Result<CommandOutput, CommandError>;
}

/// Production [`CommandRunner`] that invokes a real `forge` binary with bounded
/// wall-clock timeout and process-group termination on timeout.
#[derive(Debug, Clone)]
pub struct RealForgeRunner {
    pub forge_bin: PathBuf,
    pub extra_args: Vec<String>,
    pub env: Vec<(String, String)>,
}

impl RealForgeRunner {
    pub fn new(forge_bin: impl Into<PathBuf>) -> Self {
        Self {
            forge_bin: forge_bin.into(),
            extra_args: Vec::new(),
            env: Vec::new(),
        }
    }

    /// Discover `forge` via `FORGE_BIN`, `PATH`, or `$HOME/.foundry/bin/forge`.
    pub fn discover() -> Self {
        if let Ok(explicit) = std::env::var("FORGE_BIN") {
            if !explicit.trim().is_empty() {
                return Self::new(explicit);
            }
        }
        if let Ok(path_var) = std::env::var("PATH") {
            for dir in std::env::split_paths(&path_var) {
                let candidate = dir.join("forge");
                if candidate.is_file() {
                    return Self::new(candidate);
                }
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            let candidate = PathBuf::from(home).join(".foundry/bin/forge");
            if candidate.is_file() {
                return Self::new(candidate);
            }
        }
        Self::new("forge")
    }
}

impl CommandRunner for RealForgeRunner {
    fn run(&self, spec: &CommandSpec) -> Result<CommandOutput, CommandError> {
        let log_dir = TempDir::new().map_err(|e| CommandError::Io(e.to_string()))?;
        let out_path = log_dir.path().join("stdout.log");
        let err_path = log_dir.path().join("stderr.log");

        let stdout_file =
            fs::File::create(&out_path).map_err(|e| CommandError::Io(e.to_string()))?;
        let stderr_file =
            fs::File::create(&err_path).map_err(|e| CommandError::Io(e.to_string()))?;

        let mut cmd = Command::new(&self.forge_bin);
        cmd.env_clear()
            .args(&spec.args)
            .args(&self.extra_args)
            .current_dir(&spec.cwd)
            .stdin(Stdio::null())
            .stdout(stdout_file)
            .stderr(stderr_file);
        // Keep tool discovery and the selected build profile. Additional
        // credentials or tool configuration require an explicit runner env.
        for name in [
            "PATH",
            "HOME",
            "USERPROFILE",
            "SYSTEMROOT",
            "TEMP",
            "TMP",
            "TMPDIR",
            "SVM_HOME",
            "FOUNDRY_PROFILE",
        ] {
            if let Some(value) = std::env::var_os(name) {
                cmd.env(name, value);
            }
        }
        for (k, v) in &self.env {
            cmd.env(k, v);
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
        let mut child = cmd.spawn().map_err(|e| {
            CommandError::SpawnFailed(format!("{} ({e})", self.forge_bin.display()))
        })?;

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

/// Oracle that runs `forge test` in an isolated temporary copy of a Foundry project.
#[derive(Debug, Clone)]
pub struct FoundryOracle<R: CommandRunner> {
    pub runner: R,
    pub timeout: Duration,
    pub forge_args: Vec<String>,
    pub env: Vec<(String, String)>,
}

impl<R: CommandRunner> FoundryOracle<R> {
    pub fn new(runner: R) -> Self {
        Self {
            runner,
            timeout: Duration::from_secs(60),
            forge_args: vec!["test".into(), "--color".into(), "never".into()],
            env: Vec::new(),
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn with_extra_args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.forge_args.extend(args.into_iter().map(Into::into));
        self
    }

    pub fn with_env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }
}

impl<R: CommandRunner> Oracle<FoundryInvariantClaim> for FoundryOracle<R> {
    fn adjudicate(&self, _claim: &FoundryInvariantClaim, subject: &FoundrySubject) -> Outcome {
        if !subject.project_dir.is_dir() {
            return Outcome::Undetermined(Reason {
                summary: format!(
                    "Foundry project directory does not exist: {}",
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
                summary: format!("failed to copy Foundry project into staging dir: {e}"),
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

        let spec = CommandSpec {
            cwd: staging.path().to_path_buf(),
            args: self.forge_args.clone(),
            timeout: self.timeout,
            env: self.env.clone(),
        };

        let output = match self.runner.run(&spec) {
            Ok(out) => out,
            Err(err) => {
                return Outcome::Undetermined(Reason {
                    summary: format!("{err}; {patch_note}"),
                })
            }
        };

        classify_forge_output(&output, &patch_note)
    }
}

fn copy_project(src: &Path, dst: &Path) -> Result<(), String> {
    let entries = fs::read_dir(src).map_err(|e| format!("read_dir {}: {e}", src.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if matches!(
            name_str.as_ref(),
            "out"
                | "cache"
                | ".git"
                | "target"
                | "broadcast"
                | ".local"
                | ".aws"
                | ".ssh"
                | ".envrc"
                | ".netrc"
                | "secrets"
                | ".secrets"
                | "credentials.json"
                | "secrets.json"
        ) || name_str.ends_with(".env")
            || name_str.contains(".env.")
            || name_str.starts_with(".envrc.")
        {
            continue;
        }
        let src_path = entry.path();
        let dst_path = dst.join(&name);
        let file_type = entry.file_type().map_err(|e| e.to_string())?;
        if file_type.is_dir() {
            fs::create_dir_all(&dst_path).map_err(|e| e.to_string())?;
            copy_project(&src_path, &dst_path)?;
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

fn apply_mutant(staging_root: &Path, mutant: &FoundryMutant) -> Result<String, String> {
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

/// Classify `forge test` output conservatively:
/// - timeout → `Undetermined`
/// - exit 0 with executed tests → `Accept`
/// - exit 0 with zero tests run → `Undetermined`
/// - compiler/build/config error (even with non-zero exit) → `Undetermined`
/// - non-zero exit with concrete `[FAIL` test lines → `Reject`
/// - non-zero exit without `[FAIL` lines → `Undetermined`
pub fn classify_forge_output(output: &CommandOutput, patch_note: &str) -> Outcome {
    if output.timed_out {
        return Outcome::Undetermined(Reason {
            summary: format!("forge test timed out ({patch_note})"),
        });
    }

    let combined = format!("{}\n{}", output.stdout, output.stderr);
    let trimmed_combined = combined.trim();

    if output.exit_code == Some(0) {
        if executed_zero_tests(&combined) {
            return Outcome::Undetermined(Reason {
                summary: format!("forge test exited 0 but executed no tests ({patch_note})"),
            });
        }
        let pass_lines: Vec<String> = output
            .stdout
            .lines()
            .filter(|l| l.contains("[PASS]"))
            .map(|l| l.trim().to_string())
            .collect();
        let mut details = vec![patch_note.to_string()];
        if let Some(summary_line) = output
            .stdout
            .lines()
            .rev()
            .find(|l| l.contains("Suite result:") || l.contains("tests passed"))
        {
            details.push(summary_line.trim().to_string());
        }
        details.extend(pass_lines.into_iter().take(20));
        return Outcome::Accept(Evidence {
            summary: format!("forge test passed ({patch_note})"),
            details,
        });
    }

    let compiler_markers = [
        "Compiler run failed",
        "ParserError:",
        "DeclarationError:",
        "TypeError:",
        "SyntaxError:",
        "DocstringParsingError:",
        "Failed to resolve",
        "failed to compile",
        "Solc exited with",
        "Invalid solc version",
        "Unable to download solc",
        "failed to parse foundry.toml",
    ];
    let has_compiler_error = compiler_markers.iter().any(|m| combined.contains(m))
        || combined.lines().any(|l| {
            let t = l.trim_start();
            t.starts_with("Error (") && t.contains("):")
        });

    let fail_lines: Vec<String> = combined
        .lines()
        .filter(|l| l.contains("[FAIL"))
        .map(|l| l.trim().to_string())
        .collect();

    if has_compiler_error && fail_lines.is_empty() {
        let excerpt = excerpt_lines(trimmed_combined, 6);
        return Outcome::Undetermined(Reason {
            summary: format!(
                "Foundry compilation/build error (never treated as test rejection; {patch_note}): {excerpt}"
            ),
        });
    }

    if !fail_lines.is_empty() {
        let mut details = vec![patch_note.to_string()];
        details.extend(fail_lines.iter().cloned());
        if let Some(suite_line) = combined.lines().rev().find(|l| l.contains("Suite result:")) {
            details.push(suite_line.trim().to_string());
        }
        let trace_excerpt = extract_trace_excerpt(&combined, 12);
        if !trace_excerpt.is_empty() {
            details.push(format!("trace excerpt:\n{trace_excerpt}"));
        }
        return Outcome::Reject(Diagnostics {
            summary: format!(
                "forge test rejected subject with {} failing test(s) ({patch_note})",
                fail_lines.len()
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
            "forge exited with code {code_str} without [FAIL] test lines (infrastructure/config error; {patch_note}): {excerpt}"
        ),
    })
}

fn executed_zero_tests(combined: &str) -> bool {
    if combined.contains("No tests to run") || combined.contains("Ran 0 test suites") {
        return true;
    }

    // Parse complete integer counts preceding `" total tests"` so multi-digit
    // totals ending in zero (e.g., `10 total tests`, `20 total tests`) are
    // never misclassified as zero-test runs.
    let bytes = combined.as_bytes();
    let marker = " total tests";
    let mut saw_total_tests = false;
    let mut total_tests_sum: u64 = 0;
    let mut search_from = 0;

    while let Some(rel) = combined[search_from..].find(marker) {
        let idx = search_from + rel;
        let mut start = idx;
        while start > 0 && bytes[start - 1].is_ascii_digit() {
            start -= 1;
        }
        if start < idx {
            if let Ok(count) = combined[start..idx].parse::<u64>() {
                saw_total_tests = true;
                total_tests_sum = total_tests_sum.saturating_add(count);
            }
        }
        search_from = idx + marker.len();
    }

    saw_total_tests && total_tests_sum == 0
}

fn excerpt_lines(text: &str, max_lines: usize) -> String {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .take(max_lines)
        .collect::<Vec<_>>()
        .join(" | ")
}

fn extract_trace_excerpt(text: &str, max_lines: usize) -> String {
    let mut collecting = false;
    let mut lines = Vec::new();
    for line in text.lines() {
        if line.contains("Failing tests:") || line.contains("Traces:") || line.contains("[FAIL") {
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

/// Per-case result inside [`FoundryCalibrationReport`].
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
pub struct FoundryCalibrationReport {
    pub schema_version: u32,
    pub corpus_version: String,
    pub discrimination: DiscriminationReport,
    pub cases: Vec<MutantCaseReport>,
}

/// Run the Foundry oracle once per corpus instance, measure discrimination via
/// [`scribe_core::validate`], and attach the measured [`Discrimination`] to every
/// emitted [`Verdict`].
pub fn calibrate<R: CommandRunner>(
    oracle: &FoundryOracle<R>,
    corpus: &FoundryMutationCorpus,
) -> FoundryCalibrationReport {
    let positives = corpus.positives();
    let negatives = corpus.negatives();

    struct EvaluatedRow {
        subject: FoundrySubject,
        id: String,
        description: String,
        expected_harmful: bool,
        elapsed_ms: u128,
        outcome: Outcome,
    }

    let mut evaluated: Vec<EvaluatedRow> = Vec::with_capacity(positives.len() + negatives.len());

    for inst in positives.iter().chain(negatives.iter()) {
        let start = Instant::now();
        let outcome = oracle.adjudicate(&inst.claim, &inst.subject);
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

    impl Oracle<FoundryInvariantClaim> for CachedOracle<'_> {
        fn adjudicate(&self, _claim: &FoundryInvariantClaim, subject: &FoundrySubject) -> Outcome {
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

    FoundryCalibrationReport {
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

    type MockResponder =
        Box<dyn Fn(&CommandSpec) -> Result<CommandOutput, CommandError> + Send + Sync>;

    struct MockRunner {
        responder: MockResponder,
    }

    impl MockRunner {
        fn new<F>(f: F) -> Self
        where
            F: Fn(&CommandSpec) -> Result<CommandOutput, CommandError> + Send + Sync + 'static,
        {
            Self {
                responder: Box::new(f),
            }
        }
    }

    impl CommandRunner for MockRunner {
        fn run(&self, spec: &CommandSpec) -> Result<CommandOutput, CommandError> {
            (self.responder)(spec)
        }
    }

    fn make_fixture_project() -> TempDir {
        let dir = TempDir::new().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(
            dir.path().join("foundry.toml"),
            "[profile.default]\nsrc = \"src\"\nout = \"out\"\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("src/Vault.sol"),
            "contract Vault {\n    function redeem(uint256 s) external returns (uint256) {\n        uint256 out = (s * totalAssets) / totalShares;\n        totalShares -= s;\n        return out;\n    }\n}\n",
        )
        .unwrap();
        dir
    }

    #[test]
    fn staging_keeps_project_sources_and_omits_local_credentials() {
        let project = make_fixture_project();
        fs::write(project.path().join(".env"), "EXAMPLE=value").unwrap();
        fs::write(project.path().join("src/.env.production"), "EXAMPLE=value").unwrap();
        fs::write(project.path().join("src/credentials.json"), "{}").unwrap();
        let staged = TempDir::new().unwrap();

        copy_project(project.path(), staged.path()).unwrap();

        assert!(staged.path().join("src/Vault.sol").is_file());
        assert!(!staged.path().join(".env").exists());
        assert!(!staged.path().join("src/.env.production").exists());
        assert!(!staged.path().join("src/credentials.json").exists());
    }

    #[test]
    fn calibrate_measures_caught_escaped_and_positives_offline() {
        let proj = make_fixture_project();
        let manifest = MutantManifest {
            corpus_version: "mock-vault-v1".into(),
            mutants: vec![
                FoundryMutant {
                    id: "safe-comment".into(),
                    description: "harmless comment".into(),
                    file: "src/Vault.sol".into(),
                    target: "return out;".into(),
                    replacement: "return out; // ok".into(),
                    expected_harmful: false,
                },
                FoundryMutant {
                    id: "harmful-missing-burn".into(),
                    description: "drops totalShares burn".into(),
                    file: "src/Vault.sol".into(),
                    target: "totalShares -= s;".into(),
                    replacement: "// dropped burn".into(),
                    expected_harmful: true,
                },
                FoundryMutant {
                    id: "harmful-ceil-escape".into(),
                    description: "rounding up escapes weak tests".into(),
                    file: "src/Vault.sol".into(),
                    target: "(s * totalAssets) / totalShares".into(),
                    replacement: "(s * totalAssets + totalShares - 1) / totalShares".into(),
                    expected_harmful: true,
                },
            ],
        };

        let seen_cwds = Arc::new(Mutex::new(Vec::<PathBuf>::new()));
        let seen_clone = Arc::clone(&seen_cwds);
        let runner = MockRunner::new(move |spec| {
            seen_clone.lock().unwrap().push(spec.cwd.clone());
            let sol = fs::read_to_string(spec.cwd.join("src/Vault.sol")).unwrap();
            if sol.contains("// dropped burn") {
                Ok(CommandOutput {
                    exit_code: Some(1),
                    stdout: "[FAIL: totalShares mismatch] test_redeem() (gas: 12000)\nSuite result: FAILED. 0 passed; 1 failed; 0 skipped\n".into(),
                    stderr: String::new(),
                    timed_out: false,
                })
            } else {
                Ok(CommandOutput {
                    exit_code: Some(0),
                    stdout: "[PASS] test_redeem() (gas: 12000)\nSuite result: ok. 1 passed; 0 failed; 0 skipped\n".into(),
                    stderr: String::new(),
                    timed_out: false,
                })
            }
        });

        let oracle = FoundryOracle::new(runner);
        let corpus = FoundryMutationCorpus::from_manifest(proj.path().to_path_buf(), manifest);
        let report = calibrate(&oracle, &corpus);

        assert_eq!(report.corpus_version, "mock-vault-v1");
        assert_eq!(report.discrimination.positives_total, 2);
        assert_eq!(report.discrimination.positives_accepted, 2);
        assert_eq!(report.discrimination.negatives_total, 2);
        assert_eq!(report.discrimination.negatives_caught, 1);
        assert!(report.discrimination.has_escapes());
        assert_eq!(
            report.discrimination.escaped,
            vec![scribe_core::InstanceId::from("harmful-ceil-escape")]
        );
        // Each run occurred in an isolated staging dir, never mutating the source project.
        let cwds = seen_cwds.lock().unwrap();
        assert_eq!(cwds.len(), 4);
        assert!(cwds.iter().all(|c| c != proj.path()));
        let orig = fs::read_to_string(proj.path().join("src/Vault.sol")).unwrap();
        assert!(orig.contains("totalShares -= s;"));

        // Verify every Verdict carries the escape alarm in Display output.
        for case in &report.cases {
            let rendered = case.verdict.to_string();
            assert!(rendered.contains("ESCAPED NEGATIVES: [harmful-ceil-escape]"));
        }
    }

    #[test]
    fn compiler_error_is_undetermined_never_false_reject() {
        let proj = make_fixture_project();
        let mutant = FoundryMutant {
            id: "broken-syntax".into(),
            description: "introduces syntax error".into(),
            file: "src/Vault.sol".into(),
            target: "totalShares -= s;".into(),
            replacement: "totalShares -= ;;;".into(),
            expected_harmful: true,
        };
        let runner = MockRunner::new(|_| {
            Ok(CommandOutput {
                exit_code: Some(1),
                stdout: String::new(),
                stderr: "Compiler run failed:\nError (2314): Expected primary expression.\n".into(),
                timed_out: false,
            })
        });
        let oracle = FoundryOracle::new(runner);
        let outcome = oracle.adjudicate(
            &FoundryInvariantClaim::default(),
            &FoundrySubject::mutated(proj.path(), mutant),
        );
        assert!(
            matches!(outcome, Outcome::Undetermined(_)),
            "compiler failure must be Undetermined, got {outcome:?}"
        );
    }

    #[test]
    fn missing_binary_and_timeout_are_undetermined() {
        let proj = make_fixture_project();
        let spawn_err_oracle = FoundryOracle::new(MockRunner::new(|_| {
            Err(CommandError::SpawnFailed("forge: not found".into()))
        }));
        let out = spawn_err_oracle.adjudicate(
            &FoundryInvariantClaim::default(),
            &FoundrySubject::baseline(proj.path()),
        );
        assert!(matches!(out, Outcome::Undetermined(_)));

        let timeout_oracle = FoundryOracle::new(MockRunner::new(|_| {
            Ok(CommandOutput {
                exit_code: None,
                stdout: String::new(),
                stderr: String::new(),
                timed_out: true,
            })
        }));
        let out = timeout_oracle.adjudicate(
            &FoundryInvariantClaim::default(),
            &FoundrySubject::baseline(proj.path()),
        );
        assert!(matches!(out, Outcome::Undetermined(_)));
    }

    #[test]
    fn absent_ambiguous_or_escaping_mutant_fails_closed_as_undetermined() {
        let proj = make_fixture_project();
        let oracle = FoundryOracle::new(MockRunner::new(|_| {
            panic!("runner must not execute when patch fails closed")
        }));

        // Absent target
        let absent = FoundryMutant {
            id: "absent".into(),
            description: "missing".into(),
            file: "src/Vault.sol".into(),
            target: "DOES_NOT_EXIST".into(),
            replacement: "X".into(),
            expected_harmful: true,
        };
        let out = oracle.adjudicate(
            &FoundryInvariantClaim::default(),
            &FoundrySubject::mutated(proj.path(), absent),
        );
        assert!(matches!(out, Outcome::Undetermined(_)));

        // Ambiguous target (appears multiple times)
        let ambiguous = FoundryMutant {
            id: "ambiguous".into(),
            description: "matches multiple times".into(),
            file: "src/Vault.sol".into(),
            target: "totalShares".into(),
            replacement: "totalAssets".into(),
            expected_harmful: true,
        };
        let out = oracle.adjudicate(
            &FoundryInvariantClaim::default(),
            &FoundrySubject::mutated(proj.path(), ambiguous),
        );
        assert!(matches!(out, Outcome::Undetermined(_)));

        // Path traversal attempt
        let traversal = FoundryMutant {
            id: "traversal".into(),
            description: "escapes root".into(),
            file: "../escape.sol".into(),
            target: "x".into(),
            replacement: "y".into(),
            expected_harmful: true,
        };
        let out = oracle.adjudicate(
            &FoundryInvariantClaim::default(),
            &FoundrySubject::mutated(proj.path(), traversal),
        );
        assert!(matches!(out, Outcome::Undetermined(_)));
    }

    #[test]
    fn zero_tests_run_is_undetermined_not_accept() {
        let proj = make_fixture_project();
        let oracle = FoundryOracle::new(MockRunner::new(|_| {
            Ok(CommandOutput {
                exit_code: Some(0),
                stdout: "No tests to run\n".into(),
                stderr: String::new(),
                timed_out: false,
            })
        }));
        let out = oracle.adjudicate(
            &FoundryInvariantClaim::default(),
            &FoundrySubject::baseline(proj.path()),
        );
        assert!(matches!(out, Outcome::Undetermined(_)));
    }

    #[test]
    fn multi_digit_total_tests_ending_in_zero_are_accepted_not_zero_test_undetermined() {
        for stdout in [
            "Ran 1 test suite in 4.2ms: 10 tests passed, 0 failed, 0 skipped (10 total tests)\n",
            "Ran 2 test suites in 8.1ms: 20 tests passed, 0 failed, 0 skipped (20 total tests)\n",
            "Ran 4 test suites in 12.0ms: 100 tests passed, 0 failed, 0 skipped (100 total tests)\n",
            "Ran 1 test suite: 0 tests passed (0 total tests)\nRan 1 test suite: 10 tests passed (10 total tests)\n",
        ] {
            let out = classify_forge_output(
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

        for stdout in [
            "Ran 1 test suite in 1.0ms: 0 tests passed, 0 failed, 0 skipped (0 total tests)\n",
            "Ran 0 test suites in 0.2ms: 0 tests passed, 0 failed, 0 skipped (0 total tests)\n",
        ] {
            let out = classify_forge_output(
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
                "expected Undetermined for zero-test stdout={stdout:?}, got {out:?}"
            );
        }
    }

    #[test]
    fn manifest_rejects_duplicate_empty_and_reserved_baseline_ids() {
        let dup_json = r#"{
            "corpus_version": "dup-v1",
            "mutants": [
                {
                    "id": "same-id",
                    "description": "first",
                    "file": "src/Vault.sol",
                    "target": "totalShares -= s;",
                    "replacement": "// a",
                    "expected_harmful": true
                },
                {
                    "id": "same-id",
                    "description": "second",
                    "file": "src/Vault.sol",
                    "target": "return out;",
                    "replacement": "return 0;",
                    "expected_harmful": true
                }
            ]
        }"#;
        let err = MutantManifest::from_json(dup_json).unwrap_err();
        assert!(
            err.contains("duplicate mutant id 'same-id'"),
            "unexpected error: {err}"
        );

        let baseline_json = r#"{
            "corpus_version": "base-v1",
            "mutants": [
                {
                    "id": "baseline",
                    "description": "collides with baseline",
                    "file": "src/Vault.sol",
                    "target": "return out;",
                    "replacement": "return 0;",
                    "expected_harmful": true
                }
            ]
        }"#;
        let err = MutantManifest::from_json(baseline_json).unwrap_err();
        assert!(err.contains("reserved"), "unexpected error: {err}");

        let empty_id_json = r#"{
            "corpus_version": "empty-v1",
            "mutants": [
                {
                    "id": "   ",
                    "description": "blank id",
                    "file": "src/Vault.sol",
                    "target": "return out;",
                    "replacement": "return 0;",
                    "expected_harmful": true
                }
            ]
        }"#;
        let err = MutantManifest::from_json(empty_id_json).unwrap_err();
        assert!(err.contains("empty id"), "unexpected error: {err}");
    }

    #[test]
    fn calibrate_keys_cache_by_full_subject_not_just_id() {
        let proj = make_fixture_project();
        let manifest = MutantManifest {
            corpus_version: "dup-programmatic-v1".into(),
            mutants: vec![
                FoundryMutant {
                    id: "dup-id".into(),
                    description: "first mutant is caught".into(),
                    file: "src/Vault.sol".into(),
                    target: "totalShares -= s;".into(),
                    replacement: "// dropped burn".into(),
                    expected_harmful: true,
                },
                FoundryMutant {
                    id: "dup-id".into(),
                    description: "second mutant escapes".into(),
                    file: "src/Vault.sol".into(),
                    target: "(s * totalAssets) / totalShares".into(),
                    replacement: "(s * totalAssets + totalShares - 1) / totalShares".into(),
                    expected_harmful: true,
                },
            ],
        };
        let runner = MockRunner::new(|spec| {
            let sol = fs::read_to_string(spec.cwd.join("src/Vault.sol")).unwrap();
            if sol.contains("// dropped burn") {
                Ok(CommandOutput {
                    exit_code: Some(1),
                    stdout: "[FAIL: burn] test_redeem()\nSuite result: FAILED. 0 passed; 1 failed; 0 skipped\n".into(),
                    stderr: String::new(),
                    timed_out: false,
                })
            } else {
                Ok(CommandOutput {
                    exit_code: Some(0),
                    stdout: "[PASS] test_redeem()\nRan 1 test suite: 10 tests passed, 0 failed, 0 skipped (10 total tests)\n".into(),
                    stderr: String::new(),
                    timed_out: false,
                })
            }
        });

        let oracle = FoundryOracle::new(runner);
        let corpus = FoundryMutationCorpus::from_manifest(proj.path().to_path_buf(), manifest);
        let report = calibrate(&oracle, &corpus);

        assert_eq!(report.discrimination.negatives_total, 2);
        assert_eq!(report.discrimination.negatives_caught, 1);
        assert!(report.discrimination.has_escapes());
        assert_eq!(
            report.discrimination.escaped,
            vec![scribe_core::InstanceId::from("dup-id")]
        );
    }

    #[test]
    fn nonzero_exit_without_fail_lines_is_undetermined() {
        let proj = make_fixture_project();
        let oracle = FoundryOracle::new(MockRunner::new(|_| {
            Ok(CommandOutput {
                exit_code: Some(101),
                stdout: String::new(),
                stderr: "Error: unexpected RPC failure".into(),
                timed_out: false,
            })
        }));
        let out = oracle.adjudicate(
            &FoundryInvariantClaim::default(),
            &FoundrySubject::baseline(proj.path()),
        );
        assert!(matches!(out, Outcome::Undetermined(_)));
    }

    #[test]
    fn example_foundry_erc4626_manifest_loads_and_matches_uniquely() {
        let example_dir =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/foundry-erc4626");
        let manifest = MutantManifest::from_path(example_dir.join("mutants.json")).unwrap();
        assert_eq!(manifest.corpus_version, "foundry-erc4626-v1");
        assert!(manifest.mutants.len() >= 4);
        for m in &manifest.mutants {
            let content = fs::read_to_string(example_dir.join(&m.file)).unwrap();
            assert_eq!(
                content.matches(&m.target).count(),
                1,
                "mutant '{}' target must match exactly once in {}",
                m.id,
                m.file
            );
        }
    }
}
