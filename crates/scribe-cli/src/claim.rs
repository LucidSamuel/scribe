use clap::{Args, Subcommand};
use scribe_claim::{ClaimPackage, Trust};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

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
    /// Bind statements to Lean theorems and check their actual axioms.
    /// Runs trusted Lean projects and claim statements; does not verify heuristics or costs.
    Verify {
        #[arg(long)]
        package: PathBuf,
        #[arg(long)]
        root: PathBuf,
        /// Lake project directory (default: $LAKE_DIR, then lean).
        #[arg(long)]
        lake_dir: Option<PathBuf>,
    },
}

fn read_package(path: &Path) -> Result<ClaimPackage, String> {
    serde_json::from_slice(&fs::read(path).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
}

// Restrict module paths used in generated import commands.
fn module_name(root: &Path, source: &Path) -> Result<String, String> {
    let source = source.canonicalize().map_err(|e| e.to_string())?;
    let relative = source
        .strip_prefix(root)
        .map_err(|_| "proof must be inside Lake project")?;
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

const REPLAY_MARKER: &str = "SCRIBE_CLAIM_REPLAY_OK ";

const REPLAY_SCRIPT: &str = r#"import Lean.Replay

open Lean

private def isUnder (dir file : System.FilePath) : IO Bool := do
  let d ← IO.FS.realPath dir
  let f ← IO.FS.realPath file
  let ds := d.toString
  let fs := f.toString
  return fs == ds || fs.startsWith (ds ++ System.FilePath.pathSeparator.toString)

unsafe def collectLocalClosure
    (localLibDir : System.FilePath)
    (modName : Name)
    (visited : NameSet)
    (order : Array Name)
    (extImports : Std.HashMap Name Import)
    (modCache : Std.HashMap Name ModuleData) :
    IO (NameSet × Array Name × Std.HashMap Name Import × Std.HashMap Name ModuleData) := do
  if visited.contains modName then
    return (visited, order, extImports, modCache)
  let olean ← findOLean modName
  if !(← isUnder localLibDir olean) then
    return (visited.insert modName, order, extImports.insert modName { module := modName }, modCache)
  let (modData, _) ← readModuleData olean
  let mut vis := visited.insert modName
  let mut ord := order
  let mut ext := extImports
  let mut cache := modCache.insert modName modData
  for imp in modData.imports do
    (vis, ord, ext, cache) ← collectLocalClosure localLibDir imp.module vis ord ext cache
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
  let localLibDir :: probeOlean :: specs := args
    | throw (IO.userError "usage: <localLibDir> <probeOlean> <mod>|<decl>|<axioms>...")
  initSearchPath (← findSysroot)
  let mut vis : NameSet := {}
  let mut ord : Array Name := #[]
  let mut ext : Std.HashMap Name Import := {}
  let mut cache : Std.HashMap Name ModuleData := {}
  let mut parsed : Array (Name × Name × List String) := #[]
  (vis, ord, ext, cache) ← collectLocalClosure localLibDir `ZkGadgets.ClaimAudit vis ord ext cache
  for spec in specs do
    match spec.splitOn "|" with
    | [modStr, declStr, axStr] =>
      let modName := modStr.toName
      let declName := declStr.toName
      let declared := if axStr.isEmpty then [] else (axStr.splitOn ",").mergeSort
      parsed := parsed.push (modName, declName, declared)
      (vis, ord, ext, cache) ← collectLocalClosure localLibDir modName vis ord ext cache
    | _ => throw (IO.userError s!"malformed replay spec: {spec}")
  let extArr := ext.toArray.map (·.2)
  let mut env ← importModules extArr {} 0
  for m in ord do
    let some modData := cache.get? m | throw (IO.userError s!"missing module data for {m}")
    let mut constants : Std.HashMap Name ConstantInfo := {}
    for n in modData.constNames, ci in modData.constants do
      constants := constants.insert n ci
    env ← env.replay constants
  let (probeData, _) ← readModuleData probeOlean
  let mut probeConstants : Std.HashMap Name ConstantInfo := {}
  for n in probeData.constNames, ci in probeData.constants do
    probeConstants := probeConstants.insert n ci
  env ← env.replay probeConstants
  let allowed : List String := ["Classical.choice", "Quot.sound", "propext"]
  for (modName, declName, declared) in parsed do
    let some modData := cache.get? modName
      | throw (IO.userError s!"target module {modName} was not replayed as a local artifact")
    unless modData.constNames.contains declName do
      throw (IO.userError s!"declaration {declName} is not defined in replayed module {modName}")
    let bindingPrefix := s!"{declName}.claimBinding_"
    unless probeData.constNames.any (fun n => n.toString.startsWith bindingPrefix) do
      throw (IO.userError s!"missing kernel-replayed statement binding for {declName}")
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

fn verify(package: ClaimPackage, root: &Path, lake: &Path) -> Result<serde_json::Value, String> {
    let sealed = package.clone().seal(root)?;
    let lake = lake.canonicalize().map_err(|e| e.to_string())?;
    let toolchain = fs::read_to_string(lake.join("lean-toolchain")).map_err(|e| e.to_string())?;
    if package.toolchain != toolchain.trim() {
        return Err("package toolchain must equal the project's lean-toolchain".into());
    }
    let lake_str = lake.to_str().ok_or("non-UTF8 Lake path")?;
    let environment = crate::cache::environment_fingerprint(lake_str).map_err(|e| e.to_string())?;
    let mut probe = String::from("import ZkGadgets.ClaimAudit\n");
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
        let module = module_name(&lake, &root.join(&package.artifacts[&p.artifact_id].path))?;
        replay_specs.push(format!(
            "{}|{}|{}",
            module,
            p.declaration,
            p.axioms.join(",")
        ));
        modules.insert(module);
    }
    let mut transcript = run_lake(&lake, &["build", "ZkGadgets.ClaimAudit"])?;
    for module in &modules {
        transcript.push_str(&run_lake(&lake, &["build", module])?);
        probe.push_str(&format!("import {module}\n"));
    }
    for p in &package.propositions {
        probe.push_str(&format!(
            "#audit_claim {} {} {} {}\n",
            lean_string(&p.declaration),
            lean_string(&p.statement),
            lean_string(&p.axioms.join(",")),
            lean_string(&module_name(
                &lake,
                &root.join(&package.artifacts[&p.artifact_id].path),
            )?)
        ));
    }
    // A fresh directory prevents concurrent invocations from sharing probes.
    let scratch = lake.join("ZkGadgets/Bench");
    fs::create_dir_all(&scratch).map_err(|e| e.to_string())?;
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let dir = scratch.join(format!("Claim{}_{nonce}", std::process::id()));
    fs::create_dir(&dir).map_err(|e| e.to_string())?;
    let file = dir.join("Probe.lean");
    let artifact = dir.join("Probe.olean");
    let replay_file = dir.join("Replay.lean");
    let local_lib_dir = lake.join(".lake/build/lib/lean");
    let result = (|| -> Result<(String, Vec<String>), String> {
        fs::write(&file, &probe).map_err(|e| e.to_string())?;
        let mut log = run_lake(
            &lake,
            &[
                "env",
                "lean",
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
        // Independently replay every local Lake-project .olean in the transitive
        // closure of the target artifacts plus the compiled probe through Lean's
        // kernel (Lean.Environment.replay) without importing local modules.
        fs::write(&replay_file, REPLAY_SCRIPT).map_err(|e| e.to_string())?;
        let mut replay_args: Vec<&str> = vec![
            "env",
            "lean",
            "--run",
            replay_file.to_str().ok_or("non-UTF8 replay script path")?,
            local_lib_dir
                .to_str()
                .ok_or("non-UTF8 local Lake lib path")?,
            artifact.to_str().ok_or("non-UTF8 probe artifact path")?,
        ];
        for spec in &replay_specs {
            replay_args.push(spec);
        }
        let replay_log = run_lake(&lake, &replay_args)?;
        let replayed_modules = parse_replayed_modules(&replay_log, &modules)?;
        log.push_str(&replay_log);
        Ok((log, replayed_modules))
    })();
    let _ = fs::remove_dir_all(&dir);
    let (probe_log, replayed_modules) = result?;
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
                "scope": "Replays all local Lake-project .olean modules in the transitive closure of the target artifacts plus the compiled statement-binding probe through Lean's kernel without importing local modules."
            },
            "scope": "Theorem statement binding, kernel replay of local .olean closure, and allowed axioms only; heuristics and costs are not verified."
        }
    }))
}

pub(crate) fn run(args: ClaimArgs) {
    let result = (|| -> Result<serde_json::Value, String> {
        match args.command {
            ClaimCommand::Seal { package, root } => {
                serde_json::to_value(read_package(&package)?.seal(&root)?)
                    .map_err(|e| e.to_string())
            }
            ClaimCommand::Verify {
                package,
                root,
                lake_dir,
            } => verify(
                read_package(&package)?,
                &root,
                &crate::orchestrate::resolve_lake_path(lake_dir),
            ),
        }
    })();
    match result {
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
    use std::collections::BTreeSet;

    #[test]
    fn parse_replayed_modules_accepts_marker_with_all_targets() {
        let required: BTreeSet<String> = ["ZkGadgets.PoseidonSbox".to_string()].into();
        let log = "info: build ok\nSCRIBE_CLAIM_REPLAY_OK ZkGadgets.Audit ZkGadgets.ClaimAudit ZkGadgets.Field ZkGadgets.PoseidonSbox\n";
        let mods = parse_replayed_modules(log, &required).unwrap();
        assert_eq!(
            mods,
            vec![
                "ZkGadgets.Audit",
                "ZkGadgets.ClaimAudit",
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
}
