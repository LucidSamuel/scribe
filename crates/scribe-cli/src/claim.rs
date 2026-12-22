use clap::{Args, Subcommand};
use scribe_claim::{ClaimPackage, Trust};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Component, Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};
use tempfile::TempDir;

mod coverage;
pub(crate) use coverage::print_text as print_coverage;

static PROBE_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Args)]
pub(crate) struct ClaimArgs {
    #[command(subcommand)]
    command: ClaimCommand,
}

#[derive(Subcommand)]
enum ClaimCommand {
    /// Write a sealed JSON envelope to stdout. This is not a proof verdict.
    Seal {
        #[arg(long)]
        package: PathBuf,
        #[arg(long)]
        root: PathBuf,
    },
    /// Recompute SHA-256 digests for all declared artifacts (and optionally update source_revision).
    Sync {
        #[arg(long)]
        package: PathBuf,
        #[arg(long)]
        root: PathBuf,
        /// Write the refreshed claim package JSON back to `--package` instead of stdout.
        #[arg(long)]
        write: bool,
        /// Update `source_revision` to `git rev-parse HEAD` in `--root`.
        #[arg(long)]
        update_rev: bool,
    },
    /// Bind statements to Lean theorems, check transitive axioms, and run Lean.Environment.replay.
    /// Lake may generate build files and a manifest. No source edits are required.
    /// Runs trusted Lean projects and claim statements; does not verify heuristics or costs.
    Verify(VerificationArgs),
    /// Rerun verification on a trusted Lean project and report checked statements and gaps.
    Coverage {
        #[command(flatten)]
        inputs: VerificationArgs,
        #[arg(long, value_enum, default_value = "text")]
        format: CoverageFormat,
        /// Save this run's full receipt to a new file. Logs and host paths may be sensitive.
        #[arg(long, value_name = "FILE")]
        receipt_out: Option<PathBuf>,
    },
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum CoverageFormat {
    Text,
    Json,
}

#[derive(Args)]
struct VerificationArgs {
    #[arg(long)]
    package: PathBuf,
    #[arg(long)]
    root: PathBuf,
    /// Lake project directory (default: $LAKE_DIR, then lean).
    #[arg(long)]
    lake_dir: Option<PathBuf>,
    /// Optional Lean source root inside `--lake-dir` (e.g. `src` when `srcDir = "src"`).
    #[arg(long)]
    lean_src_dir: Option<PathBuf>,
}

fn read_package(path: &Path) -> Result<ClaimPackage, String> {
    serde_json::from_slice(&fs::read(path).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
}

fn resolve_src_root(lake: &Path, lean_src_dir: Option<&Path>) -> Result<PathBuf, String> {
    let Some(rel) = lean_src_dir else {
        return Ok(lake.to_path_buf());
    };
    let candidate = if rel.is_absolute() {
        rel.to_path_buf()
    } else {
        lake.join(rel)
    };
    let canonical = candidate
        .canonicalize()
        .map_err(|e| format!("invalid --lean-src-dir {}: {e}", candidate.display()))?;
    if !canonical.starts_with(lake) {
        return Err("--lean-src-dir must stay inside --lake-dir".into());
    }
    if !canonical.is_dir() {
        return Err("--lean-src-dir must be a directory".into());
    }
    Ok(canonical)
}

// Restrict module paths used in generated import commands.
fn module_name(src_root: &Path, source: &Path) -> Result<String, String> {
    let source = source.canonicalize().map_err(|e| e.to_string())?;
    let relative = source
        .strip_prefix(src_root)
        .map_err(|_| "proof must be inside Lake project source root")?;
    if relative.extension().is_none_or(|ext| ext != "lean") {
        return Err("proof must be a Lean source file".into());
    }
    let stem = relative.with_extension("");
    let parts: Vec<_> = stem.iter().map(|s| s.to_string_lossy()).collect();
    if parts.iter().any(|s| {
        s.is_empty()
            || !s.as_bytes()[0].is_ascii_alphabetic()
            || !s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    }) {
        return Err("proof module path must use ASCII Lean identifiers".into());
    }
    Ok(parts.join("."))
}

fn lean_string(value: &str) -> String {
    // JSON and Lean share these escapes; reject other controls at the boundary.
    let mut out = String::from("\"");
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

fn run_lake(lake: &Path, args: &[&str]) -> Result<String, String> {
    let result = proof_pilot::lean_runner::without_provider_credentials(&mut Command::new("lake"))
        .args(args)
        .current_dir(lake)
        .output()
        .map_err(|e| format!("cannot run lake: {e}"))?;
    let log = format!(
        "{}{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    if !result.status.success() {
        return Err(format!("Lean verification failed:\n{log}"));
    }
    Ok(log)
}

fn fresh_cmd_tag() -> String {
    let seq = PROBE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!(
        "#scribe_audit_claim_{}_{}_{}",
        std::process::id(),
        seq,
        nanos
    )
}

/// Self-contained claim audit command embedded directly in the ephemeral
/// verification probe using a fresh per-invocation command tag so imported
/// modules cannot shadow it with `elab (priority := high)`.
fn render_probe_prelude(cmd_tag: &str) -> String {
    PROBE_AUDIT_PRELUDE_TEMPLATE.replace("__SCRIBE_CMD_TAG__", cmd_tag)
}

const PROBE_AUDIT_PRELUDE_TEMPLATE: &str = r##"namespace ScribeClaimProbe
open Lean Elab Command Meta

private def trustedAxioms : List Name := [`propext, `Classical.choice, `Quot.sound]

private def untrustedAxioms (used : Array Name) : Array Name :=
  used.filter (fun a => !trustedAxioms.contains a)

private def freshProbeName (base : Name) (suffix : String) : CoreM Name := do
  let env ← getEnv
  let mut i := 1
  while env.contains (base ++ Name.mkSimple s!"{suffix}_{i}") do
    i := i + 1
  return base ++ Name.mkSimple s!"{suffix}_{i}"

private def addProbeTheorem (base : Name) (suffix : String) (type value : Expr) : MetaM Name := do
  let name ← freshProbeName base suffix
  addDecl <| .thmDecl { name, levelParams := [], type, value }
  return name

/-- Allow the kernel-driven `by decide` used in finite literals, while rejecting
arbitrary tactic blocks, `by_elab`, term-level `sorry`, holes, and debug/panic
elaborators before package text reaches the term elaborator. -/
private partial def permitsClaimSyntax (stx : Syntax) : Bool :=
  match stx with
  | `(term| by decide) => true
  | _ =>
    let kind := stx.getKind
    let kindStr := kind.toString
    kind != ``Lean.Parser.Term.byTactic &&
    kind != ``Lean.Parser.Term.byTactic' &&
    kind != ``Lean.Parser.Term.sorry &&
    kind != ``Lean.Parser.Term.hole &&
    kind != ``Lean.Parser.Term.syntheticHole &&
    kind != ``Lean.Parser.Term.panic &&
    kind != ``Lean.Parser.Term.unreachable &&
    kind != ``Lean.Parser.Term.dbgTrace &&
    kind != ``Lean.byElab &&
    !kindStr.startsWith "Lean.Parser.Tactic." &&
    (kindStr.splitOn "byElab").length == 1 &&
    stx.getArgs.all permitsClaimSyntax

elab (priority := high) "__SCRIBE_CMD_TAG__ " decl:str statement:str declaredAxioms:str expectedModule:str checkExactAxioms:str : command => do
  liftTermElabM do
    let name := decl.getString.toName
    let info ← getConstInfo name
    let env ← getEnv
    let some moduleIdx := env.getModuleIdxFor? name
      | throwError "claim declaration must come from an imported artifact module"
    unless env.header.moduleNames[moduleIdx.toNat]! == expectedModule.getString.toName do
      throwError "claim declaration is not defined in its artifact module"
    unless info.isTheorem do
      throwError "claim declaration must be a theorem"
    unless info.levelParams.isEmpty do
      throwError "claim audit currently requires a declaration without universe parameters"
    let stx ← match Parser.runParserCategory (← getEnv) `term statement.getString with
      | .ok stx => pure stx
      | .error error => throwError "invalid claim statement: {error}"
    unless permitsClaimSyntax stx do
      throwError "claim statements only support plain by decide tactic blocks (no sorry, by_elab, or tactics)"
    let expected ← Term.elabType stx
    Term.synthesizeSyntheticMVarsNoPostponing
    let expected ← instantiateMVars expected
    if expected.hasMVar then
      throwError "claim statement contains unresolved metavariables"
    unless ← isProp expected do
      throwError "claim statement must be a proposition"
    unless ← isDefEq info.type expected do
      throwError "claim statement does not match theorem type"
    -- Send the binding itself through the kernel as well as checking defeq.
    let bindingName ← addProbeTheorem name "claimBinding" expected (mkConst name)
    let used ← Lean.collectAxioms name
    unless (untrustedAxioms used).isEmpty do
      throwError "claim uses untrusted axioms: {used}"
    -- Also audit the generated binding theorem so `statement` itself cannot
    -- smuggle `sorryAx`, `Lean.ofReduceBool`, or any custom axiom.
    let bindingUsed ← Lean.collectAxioms bindingName
    unless (untrustedAxioms bindingUsed).isEmpty do
      throwError "claim statement uses untrusted axioms: {bindingUsed}"
    if checkExactAxioms.getString == "exact" then
      let actual := (used.toList.map toString).mergeSort
      let declared := if declaredAxioms.getString.isEmpty then []
        else (declaredAxioms.getString.splitOn ",").mergeSort
      unless actual == declared do
        throwError "declared axioms do not match actual dependencies: {actual}"

end ScribeClaimProbe
"##;

const REPLAY_MARKER: &str = "SCRIBE_CLAIM_REPLAY_OK ";

const REPLAY_SCRIPT: &str = r#"import Lean.Replay

open Lean

private def isUnder (dir file : System.FilePath) : IO Bool := do
  let d ← IO.FS.realPath dir
  let f ← IO.FS.realPath file
  let ds := d.toString
  let fs := f.toString
  return fs == ds || fs.startsWith (ds ++ System.FilePath.pathSeparator.toString)

/-- Replay any `.olean` belonging to the Lake project or local path dependencies
under `lakeRoot`, excluding fetched third-party packages under `.lake/packages`. -/
private def isLocalOlean (lakeRoot : System.FilePath) (olean : System.FilePath) : IO Bool := do
  if !(← isUnder lakeRoot olean) then
    return false
  let pkgsDir := lakeRoot / ".lake" / "packages"
  if ← pkgsDir.pathExists then
    if ← isUnder pkgsDir olean then
      return false
  return true

unsafe def collectLocalClosure
    (lakeRoot : System.FilePath)
    (modName : Name)
    (visited : NameSet)
    (order : Array Name)
    (extImports : Std.HashMap Name Import)
    (modCache : Std.HashMap Name ModuleData) :
    IO (NameSet × Array Name × Std.HashMap Name Import × Std.HashMap Name ModuleData) := do
  if visited.contains modName then
    return (visited, order, extImports, modCache)
  let olean ← findOLean modName
  if !(← isLocalOlean lakeRoot olean) then
    return (visited.insert modName, order, extImports.insert modName { module := modName }, modCache)
  let (modData, _) ← readModuleData olean
  let mut vis := visited.insert modName
  let mut ord := order
  let mut ext := extImports
  let mut cache := modCache.insert modName modData
  for imp in modData.imports do
    (vis, ord, ext, cache) ← collectLocalClosure lakeRoot imp.module vis ord ext cache
  ord := ord.push modName
  return (vis, ord, ext, cache)

private def collectKernelAxioms (env : Environment) (root : Name) : IO (List String) := do
  let kenv := env.toKernelEnv
  let mut pending : List Name := [root]
  let mut seen : NameSet := {}
  let mut axioms : List String := []
  while !pending.isEmpty do
    let n := pending.head!
    pending := pending.tail
    if seen.contains n then continue
    seen := seen.insert n
    let some ci := kenv.find? n | throw (IO.userError s!"missing kernel dependency {n}")
    if let .axiomInfo _ := ci then
      axioms := n.toString :: axioms
    for dep in ci.getUsedConstantsAsSet do
      pending := dep :: pending
  return axioms.mergeSort

unsafe def main (args : List String) : IO Unit := do
  let lakeRoot :: probeOlean :: specs := args
    | throw (IO.userError "usage: <lakeRoot> <probeOlean> <mod>|<decl>|<mode>|<axioms>...")
  initSearchPath (← findSysroot)
  let mut vis : NameSet := {}
  let mut ord : Array Name := #[]
  let mut ext : Std.HashMap Name Import := {}
  let mut cache : Std.HashMap Name ModuleData := {}
  let mut parsed : Array (Name × Name × String × List String) := #[]
  for spec in specs do
    match spec.splitOn "|" with
    | [modStr, declStr, modeStr, axStr] =>
      let modName := modStr.toName
      let declName := declStr.toName
      let declared := if axStr.isEmpty then [] else (axStr.splitOn ",").mergeSort
      parsed := parsed.push (modName, declName, modeStr, declared)
      (vis, ord, ext, cache) ← collectLocalClosure lakeRoot modName vis ord ext cache
    | _ => throw (IO.userError s!"malformed replay spec: {spec}")
  let (probeData, _) ← readModuleData probeOlean
  -- Ensure external sysroot/dependency imports used by Probe.olean (e.g. `Lean`)
  -- are present in the base environment before replaying local modules and probe.
  for imp in probeData.imports do
    (vis, ord, ext, cache) ← collectLocalClosure lakeRoot imp.module vis ord ext cache
  let extArr := ext.toArray.map (·.2)
  let mut env ← importModules extArr {} 0
  for m in ord do
    let some modData := cache.get? m | throw (IO.userError s!"missing module data for {m}")
    let mut constants : Std.HashMap Name ConstantInfo := {}
    for n in modData.constNames, ci in modData.constants do
      constants := constants.insert n ci
    env ← env.replay constants
  let mut probeConstants : Std.HashMap Name ConstantInfo := {}
  for n in probeData.constNames, ci in probeData.constants do
    probeConstants := probeConstants.insert n ci
  env ← env.replay probeConstants
  let allowed : List String := ["Classical.choice", "Quot.sound", "propext"]
  for (modName, declName, modeStr, declared) in parsed do
    let some modData := cache.get? modName
      | throw (IO.userError s!"target module {modName} was not replayed as a local artifact")
    unless modData.constNames.contains declName do
      throw (IO.userError s!"declaration {declName} is not defined in replayed module {modName}")
    let bindingPrefix := s!"{declName}.claimBinding_"
    let bindingNames := probeData.constNames.filter (fun n => n.toString.startsWith bindingPrefix)
    if bindingNames.isEmpty then
      throw (IO.userError s!"missing kernel-replayed statement binding for {declName}")
    let mut verifiedBinding := false
    for bName in bindingNames do
      if let some (.thmInfo bti) := env.toKernelEnv.find? bName then
        if bti.levelParams.isEmpty && bti.value == .const declName [] then
          let bindingAxioms ← collectKernelAxioms env bName
          for a in bindingAxioms do
            unless allowed.contains a do
              throw (IO.userError s!"replayed statement binding {bName} uses untrusted dependency {a}")
          verifiedBinding := true
    unless verifiedBinding do
      throw (IO.userError s!"statement binding for {declName} did not replay as a kernel theorem pointing to {declName}")
    let some ci := env.toKernelEnv.find? declName
      | throw (IO.userError s!"declaration {declName} missing from replayed kernel environment")
    match ci with
    | .thmInfo ti =>
      unless ti.levelParams.isEmpty do
        throw (IO.userError s!"declaration {declName} has universe parameters")
    | _ => throw (IO.userError s!"declaration {declName} is not a theorem")
    let actual ← collectKernelAxioms env declName
    for a in actual do
      unless allowed.contains a do
        throw (IO.userError s!"replayed theorem {declName} uses untrusted dependency {a}")
    if modeStr == "exact" then
      unless actual == declared do
        throw (IO.userError s!"replayed axioms for {declName} do not match declared axioms: {actual}")
  IO.println s!"SCRIBE_CLAIM_REPLAY_OK {String.intercalate " " (ord.toList.map toString)}"
"#;

fn parse_replayed_modules(
    log: &str,
    required_modules: &std::collections::BTreeSet<String>,
) -> Result<Vec<String>, String> {
    let line = log
        .lines()
        .find_map(|line| line.strip_prefix(REPLAY_MARKER))
        .ok_or("Lean kernel replay did not emit acceptance marker")?;
    let replayed: Vec<String> = line.split_whitespace().map(str::to_string).collect();
    if replayed.is_empty() {
        return Err("Lean kernel replay reported no replayed modules".into());
    }
    for module in required_modules {
        if !replayed.iter().any(|m| m == module) {
            return Err(format!(
                "target module {module} missing from kernel replay report"
            ));
        }
    }
    Ok(replayed)
}

/// Shared two-stage kernel verification (statement binding, `Lean.Environment.replay`,
/// and transitive kernel axiom check) used by `check::bind_and_audit` (`scribe judge`,
/// `scribe refute`, and `scribe check --record`).
pub(crate) fn kernel_verify_theorem(
    lake: &Path,
    module: &str,
    decl: &str,
    statement: &str,
) -> Result<(), String> {
    let lake = lake.canonicalize().map_err(|e| e.to_string())?;
    let cmd_tag = fresh_cmd_tag();
    let probe = format!(
        "import Lean\nimport {module}\n\n{}\n{cmd_tag} {} {} \"\" {} \"allowlist\"\n",
        render_probe_prelude(&cmd_tag),
        lean_string(decl),
        lean_string(statement),
        lean_string(module),
    );
    let scratch = TempDir::new().map_err(|e| format!("cannot create scratch directory: {e}"))?;
    let file = scratch.path().join("Probe.lean");
    let artifact = scratch.path().join("Probe.olean");
    let replay_file = scratch.path().join("Replay.lean");
    fs::write(&file, &probe).map_err(|e| e.to_string())?;
    run_lake(
        &lake,
        &[
            "env",
            "lean",
            "-R",
            scratch.path().to_str().ok_or("non-UTF8 scratch path")?,
            "-o",
            artifact.to_str().ok_or("non-UTF8 probe artifact path")?,
            file.to_str().ok_or("non-UTF8 probe path")?,
        ],
    )?;
    if !fs::symlink_metadata(&artifact).is_ok_and(|m| m.is_file() && m.len() > 0) {
        return Err("Lean probe did not produce a compiled verification artifact".into());
    }
    fs::write(&replay_file, REPLAY_SCRIPT).map_err(|e| e.to_string())?;
    let spec = format!("{module}|{decl}|allowlist|");
    let replay_log = run_lake(
        &lake,
        &[
            "env",
            "lean",
            "--run",
            replay_file.to_str().ok_or("non-UTF8 replay script path")?,
            lake.to_str().ok_or("non-UTF8 Lake path")?,
            artifact.to_str().ok_or("non-UTF8 probe artifact path")?,
            &spec,
        ],
    )?;
    let required: std::collections::BTreeSet<String> = [module.to_string()].into();
    parse_replayed_modules(&replay_log, &required)?;
    Ok(())
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn sync_package(
    mut package: ClaimPackage,
    root: &Path,
    update_rev: bool,
) -> Result<ClaimPackage, String> {
    let canonical_root = fs::canonicalize(root).map_err(|e| e.to_string())?;
    for (id, artifact) in &mut package.artifacts {
        let rel = Path::new(&artifact.path);
        if artifact.path.is_empty() || !rel.components().all(|c| matches!(c, Component::Normal(_)))
        {
            return Err(format!(
                "artifact {id}: expected a relative path without traversal"
            ));
        }
        let resolved = fs::canonicalize(canonical_root.join(rel))
            .map_err(|e| format!("artifact {id}: {e}"))?;
        if !resolved.starts_with(&canonical_root) {
            return Err(format!("artifact {id} escapes package root"));
        }
        let bytes = fs::read(&resolved).map_err(|e| format!("artifact {id}: {e}"))?;
        artifact.sha256 = sha256_hex(&bytes);
    }
    if update_rev {
        let output =
            proof_pilot::lean_runner::without_provider_credentials(&mut Command::new("git"))
                .args(["-c", "core.fsmonitor=false", "rev-parse", "HEAD"])
                .current_dir(&canonical_root)
                .output()
                .map_err(|e| format!("failed to run git rev-parse HEAD: {e}"))?;
        if !output.status.success() {
            return Err(format!(
                "git rev-parse HEAD failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        package.source_revision = String::from_utf8_lossy(&output.stdout).trim().to_string();
    }
    // Validate the resulting package invariants through seal().
    package.clone().seal(&canonical_root)?;
    Ok(package)
}

fn verify(
    package: &ClaimPackage,
    root: &Path,
    lake: &Path,
    lean_src_dir: Option<&Path>,
    companion: Option<(&str, &str)>,
) -> Result<serde_json::Value, String> {
    let sealed = package.clone().seal(root)?;
    if let Some((id, digest)) = companion {
        if package.claim_id != id || sealed.package_sha256() != digest {
            return Err("companion claim_id or claim_sha256 mismatch".into());
        }
    }
    let lake = lake.canonicalize().map_err(|e| e.to_string())?;
    let src_root = resolve_src_root(&lake, lean_src_dir)?;
    let toolchain = fs::read_to_string(lake.join("lean-toolchain")).map_err(|e| e.to_string())?;
    if package.toolchain != toolchain.trim() {
        return Err("package toolchain must equal the project's lean-toolchain".into());
    }
    let lake_str = lake.to_str().ok_or("non-UTF8 Lake path")?;
    let pre_build_sources =
        crate::cache::sources_fingerprint(lake_str).map_err(|e| e.to_string())?;
    let pre_build_env = if lake.join("lake-manifest.json").exists() {
        Some(crate::cache::environment_fingerprint(lake_str).map_err(|e| e.to_string())?)
    } else {
        None
    };
    let mut probe = String::from("import Lean\n");
    let mut modules = std::collections::BTreeSet::new();
    let mut replay_specs = Vec::with_capacity(package.propositions.len());
    for p in &package.propositions {
        if matches!(p.trust, Trust::NativeDecide) {
            return Err(
                "native_decide claims are not supported by the kernel-only verifier".into(),
            );
        }
        for value in std::iter::once(&p.declaration)
            .chain(std::iter::once(&p.statement))
            .chain(p.axioms.iter())
        {
            if value
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
            {
                return Err("claim strings contain unsupported control characters".into());
            }
        }
        if p.declaration.contains('|') {
            return Err("claim declaration must not contain '|'".into());
        }
        if p.axioms
            .iter()
            .any(|a| !["propext", "Classical.choice", "Quot.sound"].contains(&a.as_str()))
        {
            return Err("declared axioms must belong to the kernel trust allowlist".into());
        }
        let module = module_name(
            &src_root,
            &root.join(&package.artifacts[&p.artifact_id].path),
        )?;
        replay_specs.push(format!(
            "{}|{}|exact|{}",
            module,
            p.declaration,
            p.axioms.join(",")
        ));
        modules.insert(module);
    }
    let mut transcript = String::new();
    for module in &modules {
        transcript.push_str(&run_lake(&lake, &["build", module])?);
        probe.push_str(&format!("import {module}\n"));
    }
    // Re-seal package inputs and verify no Lean source/config file (nor any
    // pre-existing lake-manifest.json) drifted during `lake build`.
    package.clone().seal(root)?;
    if pre_build_sources
        != crate::cache::sources_fingerprint(lake_str).map_err(|e| e.to_string())?
    {
        return Err("Lean sources changed during build".into());
    }
    let environment = crate::cache::environment_fingerprint(lake_str).map_err(|e| e.to_string())?;
    if let Some(before) = pre_build_env {
        if before != environment {
            return Err("Lean environment changed during build".into());
        }
    }
    let cmd_tag = fresh_cmd_tag();
    probe.push('\n');
    probe.push_str(&render_probe_prelude(&cmd_tag));
    probe.push('\n');
    for p in &package.propositions {
        probe.push_str(&format!(
            "{cmd_tag} {} {} {} {} \"exact\"\n",
            lean_string(&p.declaration),
            lean_string(&p.statement),
            lean_string(&p.axioms.join(",")),
            lean_string(&module_name(
                &src_root,
                &root.join(&package.artifacts[&p.artifact_id].path),
            )?)
        ));
    }
    // Keep probes out of the source fingerprint. Lake may build .lake/ and
    // create lake-manifest.json even when project sources remain unchanged.
    let scratch = TempDir::new().map_err(|e| format!("cannot create scratch directory: {e}"))?;
    let file = scratch.path().join("Probe.lean");
    let artifact = scratch.path().join("Probe.olean");
    let replay_file = scratch.path().join("Replay.lean");
    fs::write(&file, &probe).map_err(|e| e.to_string())?;
    let mut probe_log = run_lake(
        &lake,
        &[
            "env",
            "lean",
            "-R",
            scratch.path().to_str().ok_or("non-UTF8 scratch path")?,
            "-o",
            artifact.to_str().ok_or("non-UTF8 probe artifact path")?,
            file.to_str().ok_or("non-UTF8 probe path")?,
        ],
    )?;
    // Lean code may exit successfully before the probe finishes. A fresh
    // compiled module is required in addition to the process exit status.
    if !fs::symlink_metadata(&artifact).is_ok_and(|m| m.is_file() && m.len() > 0) {
        return Err("Lean probe did not produce a compiled verification artifact".into());
    }
    // Independently replay every local Lake-project .olean (including local path
    // dependencies under `--lake-dir`, excluding fetched `.lake/packages`) plus
    // the compiled probe through Lean's kernel (`Lean.Environment.replay`) without
    // importing local modules.
    fs::write(&replay_file, REPLAY_SCRIPT).map_err(|e| e.to_string())?;
    let mut replay_args: Vec<&str> = vec![
        "env",
        "lean",
        "--run",
        replay_file.to_str().ok_or("non-UTF8 replay script path")?,
        lake_str,
        artifact.to_str().ok_or("non-UTF8 probe artifact path")?,
    ];
    for spec in &replay_specs {
        replay_args.push(spec);
    }
    let replay_log = run_lake(&lake, &replay_args)?;
    let replayed_modules = parse_replayed_modules(&replay_log, &modules)?;
    probe_log.push_str(&replay_log);
    drop(scratch);
    transcript.push_str(&probe_log);
    // Refuse receipts when inputs drifted during the check.
    package.clone().seal(root)?;
    if environment != crate::cache::environment_fingerprint(lake_str).map_err(|e| e.to_string())? {
        return Err("Lean environment changed during verification".into());
    }
    Ok(serde_json::json!({
        "sealed_package": sealed,
        "verification": {
            "kind": "lean_statement_and_axiom_check_v1",
            "environment_sha256": environment,
            "toolchain": toolchain.trim(),
            "probe": probe,
            "transcript": transcript,
            "declarations": package.propositions.iter().map(|p| &p.declaration).collect::<Vec<_>>(),
            "kernel_replay": {
                "mechanism": "Lean.Environment.replay",
                "replayed_modules": replayed_modules,
                "probe_replayed": true,
                "scope": "Replays all local Lake-project .olean modules (including local path dependencies under --lake-dir, excluding fetched .lake/packages) plus the compiled statement-binding probe through Lean's kernel without importing local modules."
            },
            "scope": "Theorem statement binding, kernel replay of local .olean closure, and allowed axioms only; heuristics and costs are not verified."
        }
    }))
}

/// Return the exact typed inputs alongside the report so a caller checking
/// separate ledger claims never needs to reload a potentially changed package.
pub(crate) fn coverage(
    package: &Path,
    root: &Path,
    lake_dir: &Path,
    lean_src_dir: Option<&Path>,
    receipt_out: Option<&Path>,
    companion: (&str, &str),
) -> Result<(ClaimPackage, serde_json::Value), String> {
    coverage::check(
        package,
        root,
        lake_dir,
        lean_src_dir,
        receipt_out,
        Some(companion),
    )
}

pub(crate) fn run(args: ClaimArgs) {
    let text = matches!(
        args.command,
        ClaimCommand::Coverage {
            format: CoverageFormat::Text,
            ..
        }
    );
    let result = (|| -> Result<serde_json::Value, String> {
        match args.command {
            ClaimCommand::Seal { package, root } => {
                serde_json::to_value(read_package(&package)?.seal(&root)?)
                    .map_err(|e| e.to_string())
            }
            ClaimCommand::Sync {
                package,
                root,
                write,
                update_rev,
            } => {
                let updated = sync_package(read_package(&package)?, &root, update_rev)?;
                if write {
                    let rendered =
                        serde_json::to_string_pretty(&updated).map_err(|e| e.to_string())?;
                    fs::write(&package, format!("{rendered}\n")).map_err(|e| e.to_string())?;
                }
                serde_json::to_value(updated).map_err(|e| e.to_string())
            }
            ClaimCommand::Verify(inputs) => verify(
                &read_package(&inputs.package)?,
                &inputs.root,
                &crate::orchestrate::resolve_lake_path(inputs.lake_dir),
                inputs.lean_src_dir.as_deref(),
                None,
            ),
            ClaimCommand::Coverage {
                inputs,
                receipt_out,
                ..
            } => coverage::check(
                &inputs.package,
                &inputs.root,
                &crate::orchestrate::resolve_lake_path(inputs.lake_dir),
                inputs.lean_src_dir.as_deref(),
                receipt_out.as_deref(),
                None,
            )
            .map(|(_, report)| report),
        }
    })();
    match result {
        Ok(value) if text => print_coverage(&value),
        Ok(value) => println!(
            "{}",
            serde_json::to_string_pretty(&value).expect("JSON value")
        ),
        Err(error) => {
            eprintln!("claim package rejected: {error}");
            std::process::exit(3);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use scribe_claim::{Artifact, Proposition};
    use std::collections::{BTreeMap, BTreeSet};

    #[test]
    fn parse_replayed_modules_accepts_marker_with_all_targets() {
        let required: BTreeSet<String> = ["ZkGadgets.PoseidonSbox".to_string()].into();
        let log = "info: build ok\nSCRIBE_CLAIM_REPLAY_OK ZkGadgets.Audit ZkGadgets.Field ZkGadgets.PoseidonSbox\n";
        let mods = parse_replayed_modules(log, &required).unwrap();
        assert_eq!(
            mods,
            vec![
                "ZkGadgets.Audit",
                "ZkGadgets.Field",
                "ZkGadgets.PoseidonSbox"
            ]
        );
    }

    #[test]
    fn parse_replayed_modules_rejects_missing_marker_or_target() {
        let required: BTreeSet<String> = ["ZkGadgets.PoseidonSbox".to_string()].into();
        assert!(parse_replayed_modules("all good\n", &required).is_err());
        assert!(
            parse_replayed_modules("SCRIBE_CLAIM_REPLAY_OK ZkGadgets.Audit\n", &required).is_err()
        );
    }

    #[test]
    fn module_name_supports_custom_lean_src_dir_and_rejects_escape() {
        let tmp = TempDir::new().unwrap();
        let lake = tmp.path().join("external-lake");
        let src = lake.join("src");
        let mod_dir = src.join("External");
        fs::create_dir_all(&mod_dir).unwrap();
        let file = mod_dir.join("Security.lean");
        fs::write(&file, "theorem ok : True := trivial\n").unwrap();

        let canonical_lake = lake.canonicalize().unwrap();
        let resolved_src = resolve_src_root(&canonical_lake, Some(Path::new("src"))).unwrap();
        assert_eq!(
            module_name(&resolved_src, &file).unwrap(),
            "External.Security"
        );

        // Escaping --lean-src-dir must fail closed.
        assert!(resolve_src_root(&canonical_lake, Some(Path::new(".."))).is_err());
    }

    #[test]
    fn sync_package_refreshes_hashes_and_rejects_traversal() {
        let tmp = TempDir::new().unwrap();
        let proof = tmp.path().join("Bounds.lean");
        fs::write(&proof, "theorem t : 1 + 1 = 2 := rfl\n").unwrap();

        let pkg = ClaimPackage {
            schema_version: 1,
            claim_id: "sync-test".into(),
            source_revision: "a".repeat(40),
            toolchain: "leanprover/lean4:v4.30.0-rc2".into(),
            parameters: BTreeMap::new(),
            artifacts: BTreeMap::from([(
                "proof".into(),
                Artifact {
                    path: "Bounds.lean".into(),
                    sha256: "0".repeat(64),
                },
            )]),
            propositions: vec![Proposition {
                declaration: "t".into(),
                statement: "1 + 1 = 2".into(),
                artifact_id: "proof".into(),
                trust: Trust::Kernel,
                axioms: vec![],
            }],
            heuristics: vec![],
            cost_ledger: vec![],
        };

        let synced = sync_package(pkg.clone(), tmp.path(), false).unwrap();
        assert_eq!(
            synced.artifacts["proof"].sha256,
            sha256_hex(b"theorem t : 1 + 1 = 2 := rfl\n")
        );
        // Sealed package succeeds after sync.
        assert!(synced.seal(tmp.path()).is_ok());

        // Traversal path fails closed.
        let mut bad = pkg;
        bad.artifacts.get_mut("proof").unwrap().path = "../Bounds.lean".into();
        assert!(sync_package(bad, tmp.path(), false).is_err());
    }
}
